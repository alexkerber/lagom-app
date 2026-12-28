//! HTML mail in the reading view. One platform web view per window (WKWebView on macOS, WebView2
//! on Windows) covers the body area under the GPUI header. The trusted header (subject, sender,
//! date) never goes into the web view: mail CSS such as `position:fixed` paints over anything in
//! the same document, so the document holds only the CSP, the theme CSS and the mail.
//!
//! Linux draws the HTML in GPUI instead (`crate::rich`): wry's child web view there needs GTK's
//! main loop and X11, and GPUI runs neither.
//!
//! HTML mail is untrusted. Nothing is sanitized by hand. Page JavaScript is off, a CSP meta that
//! comes before the mail blocks scripts, frames, fonts and every remote load (images only after
//! "Load remote images"), and the web view navigates nowhere: only the load the app starts is
//! allowed. Links reach the system browser through a click listener the app injects (app
//! scripts run with page scripts off), never through navigation, so a `<meta refresh>` goes
//! nowhere.

use gpui::{Bounds, Pixels, Rgba};
use std::sync::Arc;

use super::*;

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

/// Whether this machine renders HTML mail: macOS always, Windows with the WebView2 runtime.
#[cfg(not(target_os = "windows"))]
pub(crate) fn supported() -> bool { cfg!(target_os = "macos") }

#[cfg(target_os = "windows")]
pub(crate) fn supported() -> bool {
    static RUNTIME: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RUNTIME.get_or_init(webview2_installed)
}

/// Microsoft's documented check, the same one the installer makes: a `pv` other than empty or
/// 0.0.0.0 under the runtime's EdgeUpdate client, per machine (32-bit view) or per user.
#[cfg(target_os = "windows")]
fn webview2_installed() -> bool {
    use windows::{core::w, Win32::System::Registry::*};
    [(HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY), (HKEY_CURRENT_USER, REG_ROUTINE_FLAGS(0))].into_iter().any(|(root, view)| {
        let mut buf = [0u16; 64];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        let found = unsafe {
            RegGetValueW(root, w!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"), w!("pv"),
                RRF_RT_REG_SZ | view, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes))
        }.is_ok();
        let pv = String::from_utf16_lossy(&buf[..(bytes as usize / 2).min(buf.len())]);
        let pv = pv.trim_end_matches('\0');
        found && !pv.is_empty() && pv != "0.0.0.0"
    })
}

/// WebView2 is missing: say so once per run, the first time an HTML message falls back to text.
#[cfg(target_os = "windows")]
static TOLD_NO_WEBVIEW2: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

use lagom_core::html::{csp, link_allowed, styled, has_remote, inert_tags};

fn css(c: Rgba) -> String {
    let ch = |v: f32| (v * 255.).round() as u8;
    format!("rgba({},{},{},{})", ch(c.r), ch(c.g), ch(c.b), c.a)
}

/// The web view's document for one mail: the CSP first, then the theme CSS, then the mail as
/// sent. The mail's own `<html>`, `<head>` and `<body>` merge into this document, as in a
/// browser; its CSS may restyle anything here, as nothing here is trusted UI.
/// `place`: where the reader was in this mail before it loaded again, for `fit.js`.
/// `quote`: the quote under a reply, which gives up its own colours in dark mode to match the sheet.
fn document(html: &str, t: &Theme, remote: bool, place: &str, quote: bool) -> (String, bool) {
    let (bg, ink, accent) = (css(t.raised), css(t.ink), css(t.accent));
    let scheme = if t.dark { "dark" } else { "light" };
    let base = format!("html{{background:{bg}}}body{{margin:0;font:14px/1.4 -apple-system,system-ui,\"Segoe UI\",sans-serif;overflow-wrap:break-word}}");
    // Mail that sets its own colours assumes white paper: in dark mode a rounded white card.
    // Other HTML takes the theme's ink and accent and blends in.
    let recolour = quote && t.dark && styled(html);
    let paper = styled(html) && !recolour;
    let look = match (paper, t.dark) {
        // Links as on light paper: the dark scheme's own link colour is pale on white.
        (true, true) => "body{background:#fff;color:#000;border-radius:10px;padding:16px}a{color:#0000ee}".to_string(),
        (true, false) => "body{background:#fff;color:#000}".to_string(),
        (false, _) => format!("body{{color:{ink}}}a{{color:{accent}}}img{{max-width:100%;height:auto}}"),
    };
    let look = if recolour {
        let line = css(t.line);
        format!("{look}body *{{color:inherit!important;background:none!important;border-color:{line}!important}}body a{{color:{accent}!important}}")
    } else { look };
    // The quote's frame has no margin of its own.
    let look = if quote { format!("{look}body{{padding:12px 16px}}") } else { look };
    // An inline `!important` would beat the rule above. The quote is sanitized, so ` style="` is always an attribute.
    let unlocked = recolour.then(|| html.split(" style=\"").enumerate().map(|(i, part)| match part.split_once('"') {
        Some((style, rest)) if i > 0 => {
            let colour = |d: &str| ["color", "background", "border"].iter().any(|p| d.trim_start().to_ascii_lowercase().starts_with(p));
            let style: Vec<_> = style.split(';').map(|d| if colour(d) { d.replace('!', ";x:") } else { d.to_owned() }).collect();
            format!(" style=\"{}\"{rest}", style.join(";"))
        }
        _ => part.to_owned(),
    }).collect::<String>());
    let html = unlocked.as_deref().unwrap_or(html);
    let doc = format!(
        r#"<!DOCTYPE html><html data-place="{place}"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{csp}"><meta http-equiv="x-dns-prefetch-control" content="off"><meta name="color-scheme" content="{scheme}"><style>{base}{look}</style></head>{mail}"#,
        csp = csp(remote, if cfg!(target_os = "windows") { "http://lagom-cid.localhost" } else { "lagom-cid:" }),
        mail = inert_tags(html),
    );
    (doc, paper && t.dark)
}

/// What the web view received: a finished load, a link click, Esc.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) enum Msg {
    Loaded,
    /// The document's height in CSS pixels, from the app's `fit.js`, and how far down the text
    /// that the reader has at the top moved.
    Height(f32, f32),
    /// The reader's place in the document, for the next load of the same mail.
    Place(String),
    /// A vertical wheel or scroll key over the page: the reading pane scrolls.
    Wheel(Step),
    Open(String),
    Escape,
    CloseWindow,
    NewTask,
    MailAction(Run),
    Hints { over: bool, command: bool, shift: bool },
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn hint_event(state: &str) -> Option<Msg> {
    match state.split_whitespace().collect::<Vec<_>>().as_slice() {
        [over @ ("0" | "1"), command @ ("0" | "1"), shift @ ("0" | "1")] => Some(Msg::Hints {
            over: *over == "1", command: *command == "1", shift: *shift == "1",
        }),
        _ => None,
    }
}

/// The body is as tall as its document, so the reading pane scrolls and the page does not.
/// Mail taller than this scrolls inside the view: a native view several times the screen height
/// costs memory, and Windows limits a child window to about 32,767 device pixels a side.
pub(crate) const MAX_HEIGHT: f32 = 10_000.;
/// Before the first document reports its height.
const DEFAULT_HEIGHT: f32 = 480.;

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn height_event(height: &str) -> Option<Msg> {
    let number = |n: &str| n.parse().ok().filter(|n: &f32| n.is_finite());
    let (height, moved) = height.split_once(' ').unwrap_or((height, "0"));
    let (height, moved) = (number(height)?, number(moved)?);
    Some(Msg::Height(height.clamp(1., MAX_HEIGHT), moved))
}

/// `<path> <top>` from `fit.js`, or nothing at the top. It goes into the next document.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn place_event(place: &str) -> Option<Msg> {
    (place.len() <= 4096 && place.bytes().all(|b| b.is_ascii_alphanumeric() || b" .-".contains(&b))).then(|| Msg::Place(place.into()))
}

/// How far the reading pane scrolls, in the DOM's sign: down is positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Pixels(f32),
    Lines(f32),
    Pages(f32),
    /// The text moved by this much: the reader's place moves with it.
    Moved(f32),
}

/// `<deltaY> <deltaMode>` from `fit.js`: the DOM's wheel delta and unit.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn wheel_event(wheel: &str) -> Option<Msg> {
    let (dy, mode) = wheel.split_once(' ')?;
    let dy: f32 = dy.parse().ok().filter(|dy: &f32| dy.is_finite())?;
    Some(Msg::Wheel(match mode {
        "0" => Step::Pixels(dy),
        "1" => Step::Lines(dy),
        "2" => Step::Pages(dy),
        _ => return None,
    }))
}

/// Scrolls `scroll` by `step`, within its range. A page is most of the visible height, as in a browser.
pub(crate) fn scroll_by(scroll: &gpui::ScrollHandle, step: Step, window: &Window) {
    let down = match step {
        Step::Pixels(dy) => px(dy),
        Step::Lines(dy) => window.line_height() * dy,
        Step::Pages(dy) => scroll.bounds().size.height * (0.9 * dy),
        Step::Moved(dy) => {
            // The range is still that of the old height; the next frame clamps to the new one.
            // At the top there is no place to hold: the mail grows downward.
            let offset = scroll.offset();
            if offset.y < px(0.) { scroll.set_offset(gpui::point(offset.x, (offset.y - px(dy)).min(px(0.)))); }
            return;
        }
    };
    let (offset, max) = (scroll.offset(), scroll.max_offset());
    scroll.set_offset(gpui::point(offset.x, (offset.y - down).clamp(-max.height, px(0.))));
}

/// Runs in every document before the mail, as an app script: the CSP and the page-script switch
/// do not apply to it. Clicks inside the shadow root reach `document` retargeted to the host,
/// so the link comes from the event path.
#[cfg(any(target_os = "macos", target_os = "windows"))]
const BRIDGE: &str = r#"
let overMail = false;
const hints = e => {
  if (e.isTrusted) window.ipc.postMessage(`hints ${Number(overMail)} ${Number(!!e[closeModifier])} ${Number(!!e.shiftKey)}`);
};
addEventListener('mouseover', e => { overMail = true; hints(e); }, true);
addEventListener('mouseout', e => { if (!e.relatedTarget) { overMail = false; hints(e); } }, true);
addEventListener('keyup', hints, true);
addEventListener('blur', e => { overMail = false; hints(e); });
addEventListener('click', e => {
  const a = e.composedPath().find(n => (n.tagName === 'A' || n.tagName === 'AREA') && typeof n.href === 'string' && n.href);
  if (a) { e.preventDefault(); if (e.isTrusted) window.ipc.postMessage('open ' + a.href); }
}, true);
addEventListener('keydown', e => {
  hints(e);
  if (e.isTrusted && e[closeModifier] && !(e.metaKey && e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'w') {
    e.preventDefault();
    window.ipc.postMessage('close-window');
    return;
  }
  if (e.key === 'Escape') window.ipc.postMessage('escape');
  if (!e.isTrusted || e.metaKey || e.ctrlKey || e.altKey || e.target.closest?.('input,textarea,[contenteditable]')) return;
  const key = e.key.toLowerCase();
  const command = !e.shiftKey && key === 't' ? 'task' : !e.shiftKey && key === 'f' ? 'forward' : e.shiftKey && key === 'r' ? 'reply-all' : e.shiftKey && key === 'u' ? 'toggle-read' : null;
  if (command) { e.preventDefault(); window.ipc.postMessage(command); }
}, true);
"#;

/// A navigation passes only when the app has just started a load and `url` is that load:
/// `loadHTMLString` with no base URL is `about:blank`. Another URL never takes the flag, so a
/// `<meta refresh>` that fires as the user switches mail cannot spend the app's load.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn allow_navigation(ours: &std::cell::Cell<bool>, url: &str) -> bool {
    // shortcut: WebView2 `NavigateToString` is documented as `about:blank` and has been seen as a `data:text/html` URI; both pass on Windows. Not run on Windows: measure it there and keep one.
    (url == "about:blank" || (cfg!(target_os = "windows") && url.starts_with("data:text/html"))) && ours.replace(false)
}

fn placement(bounds: Bounds<Pixels>, mask: Bounds<Pixels>) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let mut clip = bounds.intersect(&mask);
    clip.size.width = clip.size.width.max(px(0.));
    clip.size.height = clip.size.height.max(px(0.));
    (bounds, clip)
}

/// (message id, HTML length, remote images, dark, inline parts): the document on screen.
type Key = (usize, usize, bool, bool, usize);
type Inline = std::sync::Arc<std::sync::Mutex<Option<(i64, std::sync::Arc<Vec<lagom_core::inline::InlinePart>>)>>>;
type Placement = (Bounds<Pixels>, Bounds<Pixels>, f32, Pixels);

/// The window's web view and what it shows.
#[derive(Default)]
pub(crate) struct Web {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    view: Option<Rc<native::View>>,
    /// Windows: the web view is on its way, or could not start. Either way no second one starts.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    creating: bool,
    /// Set just before the app loads a document: the one navigation the web view may make.
    ours: Rc<std::cell::Cell<bool>>,
    /// The document asked for last.
    shown: Option<Key>,
    inline: Inline,
    /// A document finished loading since the view was last hidden for plain text.
    ready: bool,
    /// The document asked for last did not load: the reading view shows the text part.
    pub(crate) failed: bool,
    visible: Rc<std::cell::Cell<bool>>,
    drawable: Rc<std::cell::Cell<bool>>,
    /// Styled HTML has its own white paper over the raised message card.
    white_paper: bool,
    /// The document is the quote under a reply.
    pub(crate) quote: bool,
    /// The shown mail has remote images.
    pub(crate) has_remote: bool,
    /// The last document's measured height; kept across loads, so switching mail does not jump
    /// before the next one reports.
    height: Option<f32>,
    /// The reading view around the body, which scrolls instead of the page, and the message it
    /// shows: another message starts at the top.
    pub(crate) scroll: gpui::ScrollHandle,
    scroll_for: Option<usize>,
    /// The reader's place in the message, from `fit.js`.
    reader: String,
    /// Bounds and scale factor last applied: a move to a display with another scale needs new
    /// device-pixel bounds on Windows.
    place: Rc<std::cell::Cell<Option<Placement>>>,
    /// The page as it looked when an overlay hid the view, with the request it answers.
    cover: Rc<std::cell::RefCell<Option<(u64, Arc<gpui::Image>)>>>,
    /// The document a snapshot was asked for during this overlay, and that request's number.
    asked: Option<(Key, u64)>,
    /// Snapshot requests so far: a late answer to an earlier overlay never shows in a later one.
    asks: u64,
    /// The document asked for last has finished loading; until then the view may still show the
    /// previous one, so no snapshot is taken.
    // shortcut: a Loaded for the previous document that is still queued when the next load starts
    // counts for the new one; wry's load event names no document. Tag loads if a wrong picture shows.
    settled: bool,
}

/// What stands in for the web view while an overlay hides it.
pub(crate) enum Cover {
    /// A picture of the page, so the mail looks unchanged under the overlay.
    Picture(Arc<gpui::Image>),
    /// The picture is on its way; draw nothing rather than switch to text for a frame.
    Pending,
}

/// A window with a mail web view: the main window and each message window.
pub(crate) trait WebHost: 'static + Sized {
    fn web(&mut self) -> &mut Web;
    /// Where the keys go when Esc leaves the web view.
    fn keys(&self) -> FocusHandle;
    fn new_task(&mut self, cx: &mut Context<Self>);
    fn mail_action(&mut self, action: Run, window: &mut Window, cx: &mut Context<Self>);
    fn hints(&mut self, over: bool, command: bool, shift: bool, cx: &mut Context<Self>);
    /// A wheel over the page scrolls what holds the body: by default the reading view.
    fn wheel(&mut self, step: Step, window: &mut Window, _cx: &mut Context<Self>) {
        scroll_by(&self.web().scroll, step, window);
    }
    /// The text that the reader has at the top moved: what holds the body follows it.
    fn moved(&mut self, by: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.wheel(Step::Moved(by), window, cx);
    }
}

impl WebHost for MainWindow {
    fn hints(&mut self, over: bool, command: bool, shift: bool, cx: &mut Context<Self>) {
        self.update_hints(over, super::polish::web_modifiers(command, shift), cx);
    }
    fn mail_action(&mut self, action: Run, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.inbox.current() { self.mail_action_on(id, action, window, cx); }
    }
    fn new_task(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.inbox.single() { self.task_from_mail(id, cx); }
    }
    fn web(&mut self) -> &mut Web {
        &mut self.web
    }

    fn keys(&self) -> FocusHandle {
        self.focus.clone()
    }
}

impl MainWindow {
    /// Before a frame: the selected HTML message. Overlays draw in GPUI, under any native view,
    /// so the web view hides while one is open.
    pub(crate) fn web_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self.inbox.list().is_empty() && self.inbox.open.is_none();
        let want = self.inbox.single().filter(|_| matches!(self.page, Page::Mail) && !empty && (!self.inbox.group || self.reading_members.len() <= 1)).map(|id| (id, &self.inbox.mail[id]));
        let overlay = self.message_menu.is_some() || self.mailbox_popover || self.palette.is_some() || self.compose.is_some() || !self.sending.is_empty();
        #[cfg(target_os = "windows")]
        let text_fallback = !supported() && want.is_some_and(|(_, m)| m.html.is_some());
        self.web.frame(want, &self.theme, overlay, window, cx);
        #[cfg(target_os = "windows")]
        if text_fallback && !TOLD_NO_WEBVIEW2.swap(true, std::sync::atomic::Ordering::Relaxed) {
            self.notify("Formatted mail needs Microsoft Edge WebView2. Showing plain text.", cx);
        }
        let overlay = overlay || !matches!(self.page, Page::Mail) || self.toast.is_some() || self.live.as_ref().is_some_and(|l| !l.failed.is_empty());
        for body in self.expanded.values() {
            body.update(cx, |body, cx| body.prepare(self.theme, overlay, window, cx));
        }
    }
}

impl Web {
    /// Reserve enough room for the initial offset until WebKit measures the sample.
    pub(super) fn demo_scrolled(&mut self, id: usize, down: Pixels) {
        self.height = Some(1400.);
        self.scroll_for = Some(id);
        self.scroll.set_offset(gpui::point(px(0.), -down));
    }

    /// Before a frame: load `want` if it is HTML, and show the web view once it has loaded.
    /// `overlay`: something in GPUI covers the body, so the web view hides.
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_variables))]
    pub(crate) fn frame<T: WebHost>(&mut self, want: Option<(usize, &Mail)>, theme: &Theme, overlay: bool, window: &mut Window, cx: &mut Context<T>) {
        let id = want.map(|(id, _)| id);
        if self.scroll_for != id {
            self.scroll_for = id;
            self.scroll.set_offset(gpui::Point::default());
            self.reader.clear();
        }
        if !supported() {
            // GPUI draws the HTML (`rich`); only the "Load remote images" button needs this.
            self.has_remote = want.and_then(|(_, m)| m.rich.as_ref()).is_some_and(|rich| rich.has_remote);
            return;
        }
        let Some((id, m, html)) = want.and_then(|(id, m)| m.html.as_ref().map(|h| (id, m, h))) else {
            // A cold web content process takes about a second to start: start it with the window,
            // on an empty page, so the first HTML message opens as fast as the rest.
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if self.view.is_none() {
                self.create(theme, window, cx);
                if let Some(view) = &self.view {
                    self.ours.set(view.load_html("<!DOCTYPE html><title></title>").is_ok());
                }
            }
            // Plain text: the next HTML message waits for its own load, never shows a stale one.
            *self.inline.lock().unwrap() = None;
            self.shown = None;
            self.ready = false;
            self.drawable.set(false);
            self.set_visible(false);
            return;
        };
        let key = (id, html.len(), m.remote, theme.dark, m.inline.len());
        if self.shown != Some(key) {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                if self.view.is_none() { self.create(theme, window, cx); }
                let Some(view) = self.view.clone() else { return };
                let message = m.store.unwrap_or(-(id as i64) - 1);
                *self.inline.lock().unwrap() = Some((message, m.inline.clone()));
                let html = lagom_core::inline::rewrite(html, message, cfg!(target_os = "windows"));
                let (doc, white_paper) = document(&html, theme, m.remote, &self.reader, self.quote);
                self.white_paper = white_paper;
                self.ours.set(true);
                let _ = view.set_background_color(rgba8(theme.bg));
                // WebView2 refuses documents over 2 MB: the text part shows, never the last mail's body.
                self.failed = view.load_html(&doc).is_err();
                if self.failed {
                    self.ours.set(false);
                    self.ready = false;
                }
                self.settled = false;
            }
            self.shown = Some(key);
            self.has_remote = has_remote(html);
            // Shown already: the previous message stays until this one has loaded, no flash.
            self.ready &= self.visible.get();
        }
        // `failed`: a late load event for the previous document must not show it again.
        self.drawable.set(self.ready && !overlay && !self.failed);
        self.snapshot(overlay, cx);
        // Native children outside the scroll viewport must stay hidden until their slot is painted.
        self.set_visible(false);
    }

    /// While an overlay is open, ask once for a picture of the page the reader was looking at.
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_variables))]
    fn snapshot<T: WebHost>(&mut self, overlay: bool, cx: &mut Context<T>) {
        if !overlay {
            self.asked = None;
            self.cover.borrow_mut().take();
            return;
        }
        // `visible`: the view was on screen in the last frame, so the picture matches what was seen.
        if self.asked.is_some() || !self.visible.get() || !self.settled { return; }
        let Some(key) = self.shown else { return };
        self.asks += 1;
        let ask = self.asks;
        self.asked = Some((key, ask));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(view) = &self.view {
            let (tx, rx) = tokio::sync::oneshot::channel();
            view.snapshot(move |png| { let _ = tx.send(png); });
            cx.spawn(async move |this, cx| {
                let png = rx.await.ok().flatten();
                this.update(cx, |this, cx| {
                    let web = this.web();
                    if web.asked.map(|(_, a)| a) != Some(ask) { return; }
                    match png {
                        Some(png) => *web.cover.borrow_mut() = Some((ask, Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)))),
                        // No picture (Windows, or WebKit failed): the text part stands in, as before.
                        None => web.asked = None,
                    }
                    cx.notify();
                }).ok();
            }).detach();
        }
    }

    /// The body area: the web view's slot, or its picture while an overlay hides it. `inset`:
    /// room the web view leaves at the bottom of the visible area, for toasts.
    pub(crate) fn surface(&self, inset: Pixels, fade: Pixels) -> gpui::AnyElement {
        match self.cover() {
            Some(Cover::Picture(picture)) => gpui::img(picture).size_full().into_any_element(),
            Some(Cover::Pending) => div().into_any_element(),
            None => self.slot(inset, fade).into_any_element(),
        }
    }

    /// The next document starts unseen and unmeasured: for a host that switches the view to
    /// another kind of document, where the last one may not stay up until the next has loaded.
    pub(crate) fn restart(&mut self) {
        self.ready = false;
        self.drawable.set(false);
        self.height = None;
    }

    /// The last document's height in CSS pixels, once the web view has measured one.
    pub(crate) fn height(&self) -> Option<f32> { self.height }

    /// The reading body: the surface at the document's height, inside the reading pane's scroll.
    pub(crate) fn body(&self, inset: Pixels) -> gpui::AnyElement {
        div().w_full().flex_shrink_0().h(px(self.height.unwrap_or(DEFAULT_HEIGHT)))
            .debug_selector(|| "html-body".into())
            .child(self.surface(inset, READING_FADE)).into_any_element()
    }

    /// What to draw in the web view's place while an overlay hides it; `None` means the text part.
    pub(crate) fn cover(&self) -> Option<Cover> {
        let (key, ask) = self.asked?;
        // Another message or theme under the same overlay: no picture of it exists, so the text.
        if self.shown != Some(key) { return None; }
        Some(match &*self.cover.borrow() {
            Some((answer, picture)) if *answer == ask => Cover::Picture(picture.clone()),
            _ => Cover::Pending,
        })
    }

    /// Off screen now, for a host that may not draw again soon (a compose sheet that closed).
    pub(crate) fn hide(&mut self) {
        self.drawable.set(false);
        self.set_visible(false);
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible.replace(visible) == visible {
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(view) = &self.view {
            let _ = view.set_visible(visible);
        }
    }

    /// The element that keeps the web view over the body area: its bounds every frame.
    fn slot(&self, inset: Pixels, fade: Pixels) -> impl IntoElement {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let view = self.view.clone();
        let paper = cfg!(target_os = "macos") && self.white_paper && self.drawable.get();
        let place = self.place.clone();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let drawable = self.drawable.clone();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let visible = self.visible.clone();
        gpui::canvas(
            move |bounds, window, _| {
                let mut mask = window.content_mask().bounds;
                mask.size.height -= inset;
                let (bounds, clip) = placement(bounds, mask);
                // Only the part of the body inside the pane's fade needs a native mask.
                let edge = (mask.top() + fade - clip.top()).clamp(px(0.), fade);
                let now = Some((bounds, clip, window.scale_factor(), edge));
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if let Some(view) = &view {
                    let show = drawable.get() && clip.size.width > px(0.) && clip.size.height > px(0.);
                    visible.set(show);
                    let _ = view.set_visible(show);
                }
                let strip = (paper && edge > px(0.) && clip.size.height > px(0.) && clip.size.width > px(0.)).then(|| {
                    let mut strip = clip;
                    strip.size.height = strip.size.height.min(edge);
                    gpui::ContentMask { bounds: strip }
                });
                if place.get() == now { return strip; }
                place.set(now);
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if let Some(view) = &view {
                    if view.place(bounds, clip, window.scale_factor(), edge).is_err() {
                        visible.set(false);
                        let _ = view.set_visible(false);
                        place.set(None);
                        return None;
                    }
                    let _ = view.evaluate_script(&format!("readAt({}, {})", f32::from(clip.top() - bounds.top()), f32::from(clip.size.height)));
                }
                strip
            },
            |bounds, strip, window, _| {
                // Match the rounded paper in document() only where the WebKit mask reveals it.
                let Some(strip) = strip else { return };
                window.with_content_mask(Some(strip), |window| {
                    window.paint_quad(gpui::fill(bounds, gpui::white()).corner_radii(px(10.)));
                });
            },
        )
        .size_full()
    }

    /// A click anywhere in GPUI takes the keys back from the web view. GPUI's view does not take
    /// first responder on a click by itself.
    pub(crate) fn unfocus(&self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(view) = &self.view {
            let _ = view.focus_parent();
        }
    }

    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn event<T: WebHost>(host: &mut T, msg: Msg, window: &mut Window, cx: &mut Context<T>) {
        match msg {
            Msg::Hints { over, command, shift } => host.hints(over, command, shift, cx),
            Msg::MailAction(action) => {
                host.web().unfocus();
                window.focus(&host.keys());
                host.mail_action(action, window, cx);
            }
            Msg::NewTask => {
                host.web().unfocus();
                window.focus(&host.keys());
                host.new_task(cx);
            }
            Msg::Height(height, moved) => {
                host.web().height = Some(height);
                if moved != 0. { host.moved(moved, window, cx); }
            }
            Msg::Place(place) => {
                host.web().reader = place;
                return;
            }
            Msg::Wheel(step) => host.wheel(step, window, cx),
            Msg::Loaded => {
                host.web().ready = true;
                host.web().settled = true;
            }
            Msg::CloseWindow => {
                host.web().unfocus();
                window.focus(&host.keys());
                window.dispatch_action(Box::new(super::CloseWindow), cx);
            }
            Msg::Open(url) if link_allowed(&url) => cx.open_url(&url),
            Msg::Open(_) => {}
            Msg::Escape => {
                host.web().unfocus();
                window.focus(&host.keys());
            }
        }
        cx.notify();
    }

    /// Starts the window's web view. macOS has it on return. Windows gets it from a task, so a
    /// frame draws without it first: wry creates WebView2 inside a nested message loop, which runs
    /// GPUI's tasks and window events. Those borrow the app, so the loop must start where nothing
    /// holds that borrow. A frame and `update` hold it; a task between its `update` calls does not.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn create<T: WebHost>(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<T>) {
        // GPUI's test windows have no native handle.
        if cfg!(test) || self.creating { return; }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        #[cfg(target_os = "macos")]
        { self.view = Self::build(window, self.ours.clone(), self.inline.clone(), rgba8(theme.bg), tx).map(Rc::new); }
        #[cfg(target_os = "windows")]
        let (ours, inline, background) = (self.ours.clone(), self.inline.clone(), rgba8(theme.bg));
        #[cfg(target_os = "windows")]
        { self.creating = true; }
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "windows")]
            {
                // The window can close before this task runs.
                let Ok(Some(parent)) = cx.update(|window, _| native::Parent::of(window)) else { return };
                let view = Self::build(&parent, ours, inline, background, tx).map(Rc::new);
                let stored = this.update(cx, |this, cx| {
                    let web = this.web();
                    // No web view: the reading view shows the text part.
                    web.failed = view.is_none();
                    web.view = view;
                    // The slot kept the bounds it drew without a view: place this one.
                    web.place.set(None);
                    cx.notify();
                });
                if stored.is_err() {
                    // wry's loop takes a quit message for itself, and GPUI quits with its last window.
                    let _ = gpui::AsyncApp::update(cx, |cx| if cx.windows().is_empty() { cx.quit() });
                    return;
                }
            }
            while let Some(msg) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| Self::event(this, msg, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The web view, hidden and unfocused, with page scripts, navigation and downloads off and
    /// nothing kept on disk. `tx` gets its events.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn build(parent: &impl wry::raw_window_handle::HasWindowHandle, ours: Rc<std::cell::Cell<bool>>, inline: Inline, background: (u8, u8, u8, u8), tx: tokio::sync::mpsc::UnboundedSender<Msg>) -> Option<native::View> {
        let (load_tx, ipc_tx) = (tx.clone(), tx);
        let view = wry::WebViewBuilder::new()
            .with_javascript_disabled()
            .with_incognito(true)
            .with_focused(false)
            .with_visible(false)
            .with_background_color(background)
            .with_custom_protocol("lagom-cid".into(), move |_, request| {
                let state = inline.lock().unwrap();
                let part = state.as_ref().and_then(|(message, parts)| {
                    (request.method() == "GET").then(|| lagom_core::inline::resolve(*message, parts, &request.uri().to_string())).flatten()
                });
                let response = wry::http::Response::builder()
                    .header("Content-Security-Policy", "default-src 'none'; sandbox")
                    .header("X-Content-Type-Options", "nosniff")
                    .header("Cache-Control", "no-store");
                match part {
                    Some(part) => response.header("Content-Type", &part.mime_type).body(std::borrow::Cow::Owned(part.data.clone()))
                        .unwrap_or_else(|_| wry::http::Response::builder().status(404).body(std::borrow::Cow::Owned(Vec::new())).unwrap()),
                    None => response.status(404).body(std::borrow::Cow::Owned(Vec::new())).unwrap(),
                }
            })
            .with_initialization_script(format!("const closeModifier = '{}', maxHeight = {MAX_HEIGHT};\n{BRIDGE}\n{}",
                if cfg!(target_os = "macos") { "metaKey" } else { "ctrlKey" }, include_str!("html/fit.js")))
            .with_navigation_handler(move |url| allow_navigation(&ours, &url))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_on_page_load_handler(move |e, _| {
                if matches!(e, wry::PageLoadEvent::Finished) {
                    let _ = load_tx.send(Msg::Loaded);
                }
            })
            .with_ipc_handler(move |req| {
                let body = req.body();
                let msg = match body.split_once(' ') {
                    Some(("open", url)) => Msg::Open(url.to_string()),
                    Some(("hints", state)) => match hint_event(state) { Some(msg) => msg, None => return },
                    Some(("place", place)) => match place_event(place) { Some(msg) => msg, None => return },
                    _ if body == "place" => Msg::Place(String::new()),
                    Some(("height", height)) => match height_event(height) { Some(msg) => msg, None => return },
                    Some(("wheel", wheel)) => match wheel_event(wheel) { Some(msg) => msg, None => return },
                    _ if body == "escape" => Msg::Escape,
                    _ if body == "close-window" => Msg::CloseWindow,
                    _ if body == "task" => Msg::NewTask,
                    _ if body == "forward" => Msg::MailAction(Run::Forward),
                    _ if body == "reply-all" => Msg::MailAction(Run::ReplyAll),
                    _ if body == "toggle-read" => Msg::MailAction(Run::ToggleRead),
                    _ => return,
                };
                let _ = ipc_tx.send(msg);
            })
            .build_as_child(parent)
            .ok()?;
        native::View::new(view)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn rgba8(c: Rgba) -> (u8, u8, u8, u8) {
    let ch = |v: f32| (v * 255.).round() as u8;
    (ch(c.r), ch(c.g), ch(c.b), ch(c.a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn cover_shows_only_the_picture_of_the_document_asked_for() {
        let mut web = Web::default();
        assert!(web.cover().is_none(), "no overlay: the slot or the text");
        let (shown, dark) = ((1, 10, false, true, 0), (1, 10, false, false, 0));
        web.shown = Some(shown);
        web.asked = Some((shown, 2));
        assert!(matches!(web.cover(), Some(Cover::Pending)));
        let picture = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![]));
        *web.cover.borrow_mut() = Some((1, picture.clone()));
        assert!(matches!(web.cover(), Some(Cover::Pending)), "an earlier overlay's picture never shows");
        *web.cover.borrow_mut() = Some((2, picture));
        assert!(matches!(web.cover(), Some(Cover::Picture(_))));
        web.shown = Some(dark);
        assert!(web.cover().is_none(), "a theme or message change under the overlay falls back to text");
    }

    #[gpui::test]
    fn html_slot_stays_inside_the_reading_card(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "html-simple", window, cx));
        cx.run_until_parked();
        let card = cx.debug_bounds("message-card").unwrap();
        let subject = cx.debug_bounds("reading-subject").unwrap();
        let bounds = view.read_with(cx, |v, _| v.web.place.get().unwrap().0);
        assert!(subject.bottom() <= card.top());
        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
        assert!(bounds.left() > card.left() && bounds.right() < card.right());
        assert!(bounds.top() > card.top() && bounds.bottom() < card.bottom());
    }

    #[gpui::test]
    fn remote_images_button_does_not_move_the_mail(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "html", window, cx));
        let id = view.update(cx, |v, _| {
            let id = v.inbox.single().unwrap();
            // The web view reports the remote images, and test windows have none. Linux reads them from `rich`.
            v.web.has_remote = true;
            let mut rich = crate::rich::Rich::new("");
            rich.has_remote = true;
            v.inbox.mail[id].rich = Some(Arc::new(rich));
            id
        });
        for width in [super::super::MIN_WINDOW.0, 800., 900., 1000., 1200., 1440.] {
            cx.simulate_resize(size(px(width), px(800.)));
            let mut top = |loaded| {
                view.update(cx, |v, cx| { v.inbox.mail[id].remote = loaded; cx.notify(); });
                cx.run_until_parked();
                cx.debug_bounds("reading-subject").unwrap().top()
            };
            assert_eq!(top(true), top(false), "window {width} px wide");
            assert!(cx.debug_bounds("Load remote images").is_some());
        }
    }

    #[gpui::test]
    fn html_reply_keeps_the_quote_under_the_editor(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "compose-quote", window, cx));
        cx.run_until_parked();
        let compose = view.read_with(cx, |v, _| v.compose.clone().unwrap());
        let (body, quoted) = compose.read_with(cx, |c, cx| (c.body_text(cx), c.outgoing(cx).quoted));
        let quoted = quoted.expect("an HTML original is quoted apart from the body");
        assert!(!body.contains("> "), "the editable body holds no quote: {body:?}");
        assert!(quoted.html.contains("<blockquote type=\"cite\"") && quoted.html.contains("Version 0.4 is out"));
        assert!(!quoted.html.contains("<style") && !quoted.html.contains("svg+xml"), "sanitized: {}", quoted.html);
        // The quote always opens, and nothing removes it.
        assert!(compose.read_with(cx, |c, _| c.quote_open()), "open by default");
        assert!(cx.debug_bounds("quote-toggle").is_some() && cx.debug_bounds("quote-preview").is_some(), "open by default");
        assert!(cx.debug_bounds("remove-quote").is_none(), "no control removes the quote");
        // The keyboard reaches the toggle: Tab from the body, then Space or Enter, released, presses.
        let press = |cx: &mut gpui::VisualTestContext, keys: &str, key: &str| {
            cx.simulate_keystrokes(keys);
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        cx.update(|window, cx| { window.activate_window(); compose.read(cx).focus_body(window, cx); });
        press(cx, "tab space", "space");
        // Debug bounds outlive the frame that drew them: read the state.
        assert!(!compose.read_with(cx, |c, _| c.quote_open()), "Space on the toggle hides the quote");
        press(cx, "enter", "enter");
        assert!(compose.read_with(cx, |c, _| c.quote_open()), "Enter shows it again");
        press(cx, "space", "space");
        assert!(compose.read_with(cx, |c, cx| c.outgoing(cx).quoted.is_some()), "a hidden quote still goes with the reply");
        assert!(!compose.read_with(cx, |c, _| c.quote_open()));
        // A reopened draft opens its quote again, though it was hidden: the kept sheet and one read from the store.
        compose.update_in(cx, |c, window, cx| c.reopen(window, cx));
        assert!(compose.read_with(cx, |c, _| c.quote_open()), "the kept sheet reopens with its quote open");
        let path = std::env::temp_dir().join(format!("lagom-quote-open-{}.db", std::process::id()));
        let store = std::rc::Rc::new(lagom_core::store::Store::open(&path).unwrap());
        let (imap, smtp) = lagom_core::presets::servers("self@gmail.com").unwrap();
        let account = lagom_core::account::Account::new("self@gmail.com".into(), imap, smtp).unwrap();
        let draft = lagom_core::outbox::Draft { id: "quote-open".into(), quoted: Some(quoted), ..Default::default() };
        let reopened = cx.update(|window, cx| cx.new(|cx| crate::compose::Compose::restore(draft, account, store, window, cx)));
        assert!(reopened.read_with(cx, |c, _| c.quote_open()), "a reopened draft opens its quote");
        drop(reopened);
        let _ = std::fs::remove_file(&path);
        // A plain-text original quotes into the body, as before.
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "compose", window, cx));
        cx.run_until_parked();
        let compose = view.read_with(cx, |v, _| v.compose.clone().unwrap());
        let (body, quoted) = compose.read_with(cx, |c, cx| (c.body_text(cx), c.outgoing(cx).quoted));
        assert!(quoted.is_none() && body.contains("\n> "), "{body:?}");
    }

    #[test]
    fn html_modifier_messages_are_bounded_flags() {
        assert!(matches!(hint_event("1 1 0"), Some(Msg::Hints { over: true, command: true, shift: false })));
        assert!(matches!(hint_event("0 0 0"), Some(Msg::Hints { over: false, command: false, shift: false })));
        for invalid in ["", "1 0", "1 1 1 0", "1 NaN 0", "2 0 0", "1 true false"] { assert!(hint_event(invalid).is_none()); }
    }

    #[test]
    fn height_and_wheel_messages_are_bounded() {
        assert!(matches!(height_event("1700"), Some(Msg::Height(h, m)) if h == 1700. && m == 0.));
        assert!(matches!(height_event("0"), Some(Msg::Height(h, _)) if h == 1.));
        assert!(matches!(height_event("1e9"), Some(Msg::Height(h, _)) if h == MAX_HEIGHT));
        assert!(matches!(height_event("1700 -40"), Some(Msg::Height(h, m)) if h == 1700. && m == -40.));
        assert!(matches!(place_event("0.12.3 -4.5"), Some(Msg::Place(p)) if p == "0.12.3 -4.5"));
        for invalid in ["0\" onload=\"x", "0><script>", &"1.".repeat(3000)] { assert!(place_event(invalid).is_none()); }
        for invalid in ["", "NaN", "inf", "-inf", "12px", "1 x", "1 NaN", "1 2 3"] { assert!(height_event(invalid).is_none()); }
        assert!(matches!(wheel_event("40 0"), Some(Msg::Wheel(Step::Pixels(40.)))));
        assert!(matches!(wheel_event("-3 1"), Some(Msg::Wheel(Step::Lines(-3.)))));
        assert!(matches!(wheel_event("1 2"), Some(Msg::Wheel(Step::Pages(1.)))));
        for invalid in ["", "40", "40 3", "NaN 0", "inf 0", "40 0 1", "x 0"] { assert!(wheel_event(invalid).is_none()); }
    }

    fn wheel(dy: f32) -> Msg { Msg::Wheel(Step::Pixels(dy)) }

    #[gpui::test]
    fn html_body_takes_its_document_height_and_the_pane_scrolls(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "html-tall", window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| Web::event(v, Msg::Height(3000., 0.), window, cx));
        cx.run_until_parked();
        let body = cx.debug_bounds("html-body").unwrap();
        assert_eq!(body.size.height, px(3000.));
        assert!(cx.debug_bounds("reply-box").unwrap().top() > body.bottom(), "attachments and reply follow the whole body");
        let (document, clip, _, edge) = view.read_with(cx, |v, _| v.web.place.get().unwrap());
        assert_eq!(edge, px(0.));
        assert_eq!(document.size.height, px(3000.));
        assert!(clip.size.height > px(0.) && clip.size.height < document.size.height, "the pane shows part and scrolls, not the page");
        // A wheel over the page scrolls the pane under it, and stops at the end.
        let until_edge = view.read_with(cx, |v, _| f32::from(document.top() - v.web.scroll.bounds().top()) - 6.);
        view.update_in(cx, |v, window, cx| Web::event(v, wheel(until_edge), window, cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.web.place.get().unwrap().3), px(6.));
        view.update_in(cx, |v, window, cx| Web::event(v, wheel(300. - until_edge), window, cx));
        cx.run_until_parked();
        let (moved, _, _, edge) = view.read_with(cx, |v, _| v.web.place.get().unwrap());
        assert_eq!(edge, READING_FADE);
        assert_eq!(moved.top(), document.top() - px(300.));
        view.update_in(cx, |v, window, cx| Web::event(v, wheel(100_000.), window, cx));
        cx.run_until_parked();
        let (offset, max) = view.read_with(cx, |v, _| (v.web.scroll.offset().y, v.web.scroll.max_offset().height));
        assert!(max > px(0.) && offset == -max);
        view.update_in(cx, |v, window, cx| Web::event(v, Msg::Wheel(Step::Pages(-1.)), window, cx));
        let page = view.read_with(cx, |v, _| v.web.scroll.bounds().size.height * 0.9);
        assert_eq!(view.read_with(cx, |v, _| v.web.scroll.offset().y), -max + page);
        // Another message opens at its top, not where the last one was left.
        view.update(cx, |v, cx| { v.inbox.select(3); cx.notify(); });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.web.scroll.offset().y), px(0.));
    }

    #[gpui::test]
    fn an_image_that_loads_above_the_reader_moves_the_pane_not_the_text(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "html-tall", window, cx));
        cx.run_until_parked();
        let event = |cx: &mut gpui::VisualTestContext, msg| view.update_in(cx, |v, window, cx| Web::event(v, msg, window, cx));
        let offset = |cx: &mut gpui::VisualTestContext| { cx.run_until_parked(); view.read_with(cx, |v, _| v.web.scroll.offset().y) };
        event(cx, Msg::Height(3000., 0.));
        cx.run_until_parked();
        event(cx, Msg::Height(3200., 200.));
        assert_eq!(offset(cx), px(0.), "at the top the mail grows downward");
        // From the very end, the pane needs the range of the new height.
        event(cx, wheel(1e9));
        let end = offset(cx);
        event(cx, Msg::Place("0.1 2900".into()));
        event(cx, Msg::Height(3700., 500.));
        assert_eq!(offset(cx), end - px(500.));
        event(cx, Msg::Height(3600., -100.));
        assert_eq!(offset(cx), end - px(400.));
        assert_eq!(view.read_with(cx, |v, _| v.web.reader.clone()), "0.1 2900");
    }

    #[gpui::test]
    fn expanded_html_takes_its_document_height_and_the_conversation_scrolls(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (main, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "html-tall", window, cx));
        cx.run_until_parked();
        let id = main.read_with(cx, |m, _| m.inbox.single().unwrap());
        main.update(cx, |m, cx| {
            m.inbox.group = true;
            m.reading_members = vec![0, id];
            m.toggle_message(id, false, cx);
        });
        cx.run_until_parked();
        let body = main.read_with(cx, |m, _| m.expanded[&id].clone());
        body.update_in(cx, |b, window, cx| Web::event(b, Msg::Height(3000., 0.), window, cx));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("html-body").unwrap().size.height, px(3000.));
        body.update_in(cx, |b, window, cx| Web::event(b, wheel(200.), window, cx));
        cx.run_until_parked();
        assert_eq!(main.read_with(cx, |m, _| m.reading_scroll.offset().y), px(-200.));
        body.update_in(cx, |b, window, cx| Web::event(b, wheel(400.), window, cx));
        cx.run_until_parked();
        let (_, clip, _, edge) = body.update(cx, |b, _| b.web().place.get().unwrap());
        assert_eq!(edge, READING_FADE);
        assert_eq!(clip.top(), main.read_with(cx, |m, _| m.reading_scroll.bounds().top()));
    }

    #[gpui::test]
    fn rich_mail_offers_remote_images_until_loaded(cx: &mut gpui::TestAppContext) {
        // Where a web view runs, it reports remote images instead; test windows have none.
        if supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        let id = view.update_in(cx, |v, window, cx| {
            v.open_box(None, cx);
            let id = v.inbox.current().unwrap();
            let html = r#"<p>Sale <a href="https://shop.example">now</a></p><img src="https://t.example/banner.png">"#;
            v.inbox.mail[id].html = Some(html.into());
            v.inbox.mail[id].rich = Some(Arc::new(crate::rich::Rich::new(html)));
            v.web_frame(window, cx);
            id
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Load remote images").is_some());
        view.update(cx, |v, cx| { v.inbox.mail[id].remote = true; cx.notify(); });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Load remote images").is_none());
    }

    #[gpui::test]
    fn mail_off_screen_drops_its_decoded_images(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let (first, rich) = view.update(cx, |v, cx| {
            v.open_box(None, cx);
            v.inbox.group = false;
            v.inbox.select(0);
            let first = v.inbox.current().unwrap();
            let rich = Arc::new(crate::rich::Rich::new(&format!("<img src='data:image/png;base64,{png}'>")));
            // No HTML part: the reading pane draws `rich` on every platform.
            v.inbox.mail[first].html = None;
            v.inbox.mail[first].rich = Some(rich.clone());
            cx.notify();
            (first, rich)
        });
        cx.run_until_parked();
        assert_eq!(rich.decoded(), 1, "the shown mail decodes its image");
        view.update_in(cx, |v, window, cx| v.open_popout(window, cx));
        cx.run_until_parked();
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        view.update(cx, |v, cx| { v.inbox.select(1); cx.notify(); });
        cx.run_until_parked();
        assert_ne!(view.read_with(cx, |v, _| v.inbox.current()), Some(first));
        assert_eq!(rich.decoded(), 1, "still shown in its pop-out");
        cx.update_window(popout.into(), |_, window, _| window.remove_window()).unwrap();
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(rich.decoded(), 0, "off screen everywhere: its images go");
    }

    #[gpui::test]
    fn close_window_from_html_uses_the_window_action(cx: &mut gpui::TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        view.update_in(cx, |v, window, cx| v.open_popout(window, cx));
        cx.run_until_parked();
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        cx.update_window(popout.into(), |_, window, cx| window.draw(cx).clear()).unwrap();
        popout.update(cx, |v, window, cx| {
            Web::event(v, Msg::CloseWindow, window, cx);
        }).unwrap();
        cx.run_until_parked();
        assert!(popout.read_with(cx, |_, _| ()).is_err());
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
        view.update_in(cx, |v, window, cx| Web::event(v, Msg::CloseWindow, window, cx));
        cx.run_until_parked();
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn html_mail_actions_use_compose_and_unread_paths(cx: &mut gpui::TestAppContext) {
        for action in [Run::Forward, Run::ReplyAll, Run::ToggleRead] {
            let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
            view.update_in(cx, |v, window, cx| {
                v.open_box(None, cx);
                let id = v.inbox.current().unwrap();
                let unread = v.inbox.mail[id].unread;
                Web::event(v, Msg::MailAction(action), window, cx);
                if action == Run::ToggleRead { assert_eq!(v.inbox.mail[id].unread, !unread); }
                else { assert!(v.compose.is_some()); }
            });
        }
    }

    #[gpui::test]
    fn review_cmd_toggle_keeps_sole_selected_html(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        view.update_in(cx, |v, window, cx| {
            v.open_box(None, cx);
            v.inbox.group = false;
            v.inbox.select(0);
            let id = v.inbox.current().unwrap();
            v.inbox.mail[id].html = Some("<p>Selected</p>".into());
            v.web.shown = Some((id, v.inbox.mail[id].html.as_ref().unwrap().len(), false, v.theme.dark, v.inbox.mail[id].inline.len()));
            v.web.ready = true;
            v.inbox.click(1, false, true);
            v.inbox.click(1, false, true);
            v.open_current(false, cx);
            v.web_frame(window, cx);
            assert_eq!(v.web.shown.map(|key| key.0), Some(id));
        });
    }

    #[gpui::test]
    fn review_task_toast_keeps_html_drawable(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        view.update_in(cx, |v, window, cx| {
            v.open_box(None, cx);
            let id = v.inbox.current().unwrap();
            v.inbox.mail[id].html = Some("<p>Still visible</p>".into());
            v.web.shown = Some((id, v.inbox.mail[id].html.as_ref().unwrap().len(), v.inbox.mail[id].remote, v.theme.dark, v.inbox.mail[id].inline.len()));
            v.web.ready = true;
            v.notify("Task created", cx);
            v.task_undo = vec![TaskChange::Delete(1)];
            v.toast.as_mut().unwrap().1 = true;
            v.web_frame(window, cx);
            assert!(v.web.drawable.get(), "task toast must not blank the HTML body");
        });
    }

    #[gpui::test]
    fn late_load_after_failed_load_keeps_text(cx: &mut gpui::TestAppContext) {
        if !supported() { return; }
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        view.update_in(cx, |v, window, cx| {
            v.open_box(None, cx);
            let id = v.inbox.current().unwrap();
            v.inbox.mail[id].html = Some("<p>Too large for WebView2</p>".into());
            v.web.shown = Some((id, v.inbox.mail[id].html.as_ref().unwrap().len(), v.inbox.mail[id].remote, v.theme.dark, v.inbox.mail[id].inline.len()));
            v.web.failed = true;
            // The previous message's load event arrives after this one failed.
            Web::event(v, Msg::Loaded, window, cx);
            v.web_frame(window, cx);
            assert!(!v.web.drawable.get(), "a failed load must not show the previous body");
        });
    }

    #[test]
    fn scrolling_clips_without_resizing_or_reanchoring_the_document() {
        let mask = Bounds::new(point(px(20.), px(100.)), size(px(300.), px(400.)));
        for (x, y) in [(20., 100.), (10., 50.), (20., 400.), (20., -500.)] {
            let full = Bounds::new(point(px(x), px(y)), size(px(320.), px(480.)));
            let (document, clip) = placement(full, mask);
            assert_eq!(document, full);
            assert!(clip.size.width >= px(0.) && clip.size.height >= px(0.));
            if clip.size.height > px(0.) {
                assert!(clip.origin.y >= mask.origin.y);
                assert!(clip.bottom() <= mask.bottom());
            }
        }
    }

    #[test]
    fn the_document_blocks_scripts_and_remote_loads() {
        let (doc, _) = document("<p>Hi</p>", &Theme::light(DEFAULT_ACCENT), false, "", false);
        // The CSP comes before anything from the mail, and allows no network source.
        assert!(doc.find("Content-Security-Policy").unwrap() < doc.find("<p>Hi</p>").unwrap());
        let local = if cfg!(target_os = "windows") { "http://lagom-cid.localhost" } else { "lagom-cid:" };
        assert_eq!(csp_of(&doc), format!("default-src 'none'; img-src data: {local}; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"));
        // The wrapper itself loads nothing and runs nothing.
        assert!(!doc.contains("src=") && !doc.contains("<script") && !doc.contains("<link"));
        // Remote images, when asked for: images only.
        let (doc, _) = document("", &Theme::light(DEFAULT_ACCENT), true, "", false);
        assert_eq!(csp_of(&doc), format!("default-src 'none'; img-src data: {local} https: http:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"));
    }

    fn csp_of(doc: &str) -> &str {
        let start = doc.find("Content-Security-Policy\" content=\"").unwrap() + 34;
        &doc[start..start + doc[start..].find('"').unwrap()]
    }

    #[test]
    fn mail_cannot_reach_the_header() {
        // Breaking out of a wrapper, or painting over the viewport, finds no header: the
        // document is the CSP, the theme CSS and the mail, nothing the app vouches for.
        for evil in [
            "</template><h1>Your bank</h1>",
            "</body><script>alert(1)</script></html><p>after</p>",
            r#"<div style="position:fixed;inset:0;z-index:2147483647;background:#fff">From: ceo@bank.example</div>"#,
        ] {
            let (doc, _) = document(evil, &Theme::dark(DEFAULT_ACCENT), false, "", false);
            let head = &doc[..doc.find(evil).unwrap()];
            assert!(head.ends_with("</head>"), "only the head comes before the mail: {head}");
            for header in ["<main", "<h1", "avatar", "class=\"from\"", "<template"] {
                assert!(!head.contains(header), "{header} in {head}");
            }
        }
    }

    #[test]
    fn styled_mail_gets_white_paper_in_dark_mode() {
        let dark = Theme::dark(DEFAULT_ACCENT);
        let (doc, white) = document(r##"<table bgcolor="#f4f4f4">"##, &dark, false, "", false);
        assert!(white && doc.contains("body{background:#fff;color:#000;border-radius:10px") && doc.contains("a{color:#0000ee}"), "dark links are pale on white");
        // Simple HTML blends: theme ink, accent links.
        let (doc, white) = document("<div dir=ltr>Lunch?</div>", &dark, false, "", false);
        assert!(!white && !doc.contains("background:#fff") && doc.contains("a{color:rgba(138,176,245,1)}"));
    }

    #[test]
    fn a_styled_quote_takes_the_dark_sheets_colours() {
        let mail = r##"<table bgcolor="#ffffff"><tr><td style="color:#333 !important;display:block!important;display:none">Hi!</td></tr></table>"##;
        let (doc, white) = document(mail, &Theme::dark(DEFAULT_ACCENT), false, "", true);
        assert!(!white && !doc.contains("background:#fff") && doc.contains("body *{color:inherit!important;background:none!important"));
        assert!(doc.contains(r#"<td style="color:#333 ;x:important;display:block!important;display:none">Hi!</td>"#), "{doc}");
        let light = Theme::light(DEFAULT_ACCENT);
        let (doc, _) = document(mail, &light, false, "", true);
        assert!(doc.contains(mail) && !doc.contains("body *{"), "light mode shows the mail's own colours");
    }

    #[test]
    fn resource_hints_are_inert() {
        let mail = r#"<LINK rel="preconnect" href="https://t.example"><link rel=dns-prefetch href=//t.example><p>&lt;link</p>"#;
        let (doc, _) = document(mail, &Theme::light(DEFAULT_ACCENT), false, "", false);
        assert!(doc.contains(r#"<x-LINK rel="preconnect""#) && doc.contains("<x-link rel=dns-prefetch") && doc.contains("<p>&lt;link</p>"));
        assert!(!doc.to_ascii_lowercase().contains("<link"));
        assert!(doc.contains(r#"<meta http-equiv="x-dns-prefetch-control" content="off">"#));
    }

    #[test]
    fn only_the_apps_own_load_navigates() {
        let ours = std::cell::Cell::new(false);
        assert!(!allow_navigation(&ours, "about:blank"), "no load started");
        ours.set(true);
        for evil in ["https://evil.example/", "about:srcdoc", "lagom-cid:x"] {
            assert!(!allow_navigation(&ours, evil), "{evil}");
        }
        assert_eq!(allow_navigation(&ours, "data:text/html,x"), cfg!(target_os = "windows"));
        ours.set(true);
        assert!(ours.get(), "a denied URL leaves the app's load its flag");
        assert!(allow_navigation(&ours, "about:blank"));
        assert!(!allow_navigation(&ours, "about:blank"), "one load, one navigation");
    }

    #[test]
    fn links_open_only_for_web_and_mail() {
        for ok in ["https://example.com", "HTTP://x", "mailto:a@b.se"] {
            assert!(link_allowed(ok), "{ok}");
        }
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "about:blank", "ftp://x", "lagom://x", "nocolon"] {
            assert!(!link_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn remote_content_is_detected() {
        assert!(has_remote(r#"<img src="https://t.example/p.gif">"#));
        assert!(has_remote("<td background='http://x/bg.png'>"));
        assert!(has_remote(r#"<div style="background:url( //cdn.example/a.png)">"#));
        assert!(!has_remote(r#"<a href="https://example.com">x</a><img src="data:image/png;base64,AA" alt="">"#));
    }
}
