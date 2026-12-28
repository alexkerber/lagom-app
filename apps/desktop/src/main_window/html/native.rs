use gpui::{Bounds, Pixels};
#[cfg(target_os = "macos")]
use objc2_quartz_core::{CAGradientLayer, CATransaction};
use wry::dpi::{LogicalPosition, LogicalSize};

pub(super) struct View {
    web: wry::WebView,
    #[cfg(target_os = "macos")]
    clip: objc2::rc::Retained<objc2_app_kit::NSView>,
    #[cfg(target_os = "macos")]
    fade: objc2::rc::Retained<CAGradientLayer>,
}

/// The GPUI window a web view becomes a child of, for a task that holds no `Window`.
#[cfg(target_os = "windows")]
pub(super) struct Parent(wry::raw_window_handle::RawWindowHandle);

#[cfg(target_os = "windows")]
impl Parent {
    pub(super) fn of(window: &gpui::Window) -> Option<Self> {
        Some(Self(wry::raw_window_handle::HasWindowHandle::window_handle(window).ok()?.as_raw()))
    }
}

#[cfg(target_os = "windows")]
impl wry::raw_window_handle::HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: an HWND is an identifier, not a pointer. The window was open when `of` read it,
        // just before; if it closes while WebView2 starts, Windows rejects the handle.
        Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

impl std::ops::Deref for View {
    type Target = wry::WebView;
    fn deref(&self) -> &Self::Target { &self.web }
}

impl View {
    pub(super) fn new(web: wry::WebView) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            use wry::WebViewExtMacOS;
            let native = web.webview();
            // A force-click preview would fetch the link outside the navigation gate and the CSP.
            let _: () = unsafe { objc2::msg_send![&*native, setAllowsLinkPreview: false] };
            let parent = unsafe { native.superview() }?;
            let clip = objc2_app_kit::NSView::new(objc2::MainThreadMarker::new()?);
            clip.setWantsLayer(true);
            clip.layer()?.setMasksToBounds(true);
            clip.setHidden(true);
            parent.addSubview(&clip);
            clip.addSubview(&native);
            let fade = CAGradientLayer::layer();
            let clear = objc2_core_graphics::CGColor::new_generic_gray(0., 0.);
            let solid = objc2_core_graphics::CGColor::new_generic_gray(0., 1.);
            let colors = objc2_foundation::NSArray::from_slice(&[clear.as_ref(), solid.as_ref()]);
            // SAFETY: both entries are CGColors, retained by the array.
            unsafe { fade.setColors(Some(&colors)); }
            Some(Self { web, clip, fade })
        }
        #[cfg(target_os = "windows")]
        Some(Self { web })
    }

    /// The page as it looks now, as PNG, through `done` on the main thread. GPUI draws it while an
    /// overlay hides the view. `None` where the platform has no snapshot yet (Windows).
    pub(super) fn snapshot(&self, done: impl FnOnce(Option<Vec<u8>>) + 'static) {
        #[cfg(target_os = "macos")]
        {
            use objc2::{msg_send, rc::Retained, runtime::AnyObject};
            use objc2_app_kit::NSImage;
            use objc2_foundation::{NSData, NSError};
            use wry::WebViewExtMacOS;
            fn png(image: &NSImage) -> Option<Vec<u8>> {
                let tiff: Option<Retained<NSData>> = unsafe { msg_send![image, TIFFRepresentation] };
                let rep: Option<Retained<AnyObject>> = unsafe { msg_send![objc2::class!(NSBitmapImageRep), imageRepWithData: &*tiff?] };
                let properties: Retained<AnyObject> = unsafe { msg_send![objc2::class!(NSDictionary), new] };
                // 4 is NSBitmapImageFileTypePNG.
                let data: Option<Retained<NSData>> = unsafe { msg_send![&*rep?, representationUsingType: 4usize, properties: &*properties] };
                Some(data?.to_vec())
            }
            let done = std::cell::Cell::new(Some(done));
            let block = block2::RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
                if let Some(done) = done.take() { done(unsafe { image.as_ref() }.and_then(png)); }
            });
            let native = self.web.webview();
            let _: () = unsafe { msg_send![&*native, takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(), completionHandler: &*block] };
        }
        #[cfg(target_os = "windows")]
        done(None);
    }

    pub(super) fn set_visible(&self, visible: bool) -> wry::Result<()> {
        #[cfg(target_os = "macos")]
        self.clip.setHidden(!visible);
        self.web.set_visible(visible)?;
        // AppKit gives the keys of a hidden view to the window, where typing goes nowhere, and a
        // click in GPUI does not take them back. Frames hide the view too, so return them here.
        #[cfg(target_os = "macos")]
        if !visible && self.clip.window().is_some_and(|w| w.firstResponder().is_some_and(|r| std::ptr::addr_eq(&*r, &*w))) {
            return self.web.focus_parent();
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn fade_edge(&self, edge: Pixels, size: objc2_foundation::NSSize) {
        use objc2_foundation::{NSPoint, NSRect};
        let Some(layer) = self.clip.layer() else { return };
        let height = size.height;
        let show = edge > gpui::px(0.) && height > 0.;
        if !show && layer.mask().is_none() { return; }
        // The clip view is unflipped. Keep the mask fixed to the pane as the document moves.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if show {
            let end = 1. - f64::from(f32::from(edge)) / height;
            self.fade.setFrame(NSRect::new(NSPoint::default(), size));
            self.fade.setStartPoint(NSPoint::new(0.5, end + f64::from(f32::from(super::READING_FADE)) / height));
            self.fade.setEndPoint(NSPoint::new(0.5, end));
        }
        // SAFETY: this mask belongs only to the clip layer and has no superlayer.
        unsafe { layer.setMask(show.then_some(&self.fade)); }
        CATransaction::commit();
    }

    pub(super) fn place(&self, bounds: Bounds<Pixels>, clip: Bounds<Pixels>, _scale: f32, _edge: Pixels) -> wry::Result<()> {
        #[cfg(target_os = "windows")]
        let origin = bounds.origin;
        #[cfg(target_os = "macos")]
        let origin = {
            use objc2_foundation::{NSPoint, NSRect, NSSize};
            let parent = unsafe { self.clip.superview() }.expect("attached clip view");
            let x = f64::from(f32::from(clip.origin.x));
            let mut y = f64::from(f32::from(clip.origin.y));
            let width = f64::from(f32::from(clip.size.width));
            let height = f64::from(f32::from(clip.size.height));
            if !parent.isFlipped() { y = parent.bounds().size.height - y - height; }
            let size = NSSize::new(width, height);
            self.clip.setFrame(NSRect::new(NSPoint::new(x, y), size));
            self.fade_edge(_edge, size);
            bounds.origin - clip.origin
        };
        self.web.set_bounds(wry::Rect {
            position: LogicalPosition::new(f64::from(f32::from(origin.x)), f64::from(f32::from(origin.y))).into(),
            size: LogicalSize::new(f64::from(f32::from(bounds.size.width)), f64::from(f32::from(bounds.size.height))).into(),
        })?;
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
            use wry::WebViewExtWindows;
            let offset = clip.origin - bounds.origin;
            let pixel = |value: Pixels| (f32::from(value) * _scale).round() as i32;
            unsafe {
                let region = CreateRectRgn(pixel(offset.x), pixel(offset.y), pixel(offset.x + clip.size.width), pixel(offset.y + clip.size.height));
                if region.is_invalid() { return Err(std::io::Error::last_os_error().into()); }
                // Windows owns the region only after a successful SetWindowRgn.
                if SetWindowRgn(windows::Win32::Foundation::HWND(self.web.hwnd().0), Some(region), true) == 0 {
                    let error = std::io::Error::last_os_error();
                    let _ = DeleteObject(region.into());
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for View {
    fn drop(&mut self) { self.clip.removeFromSuperview(); }
}
