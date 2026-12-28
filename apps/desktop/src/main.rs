// Release builds start without a console window on Windows; debug builds keep it for logs.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#[cfg(target_os = "macos")]
mod icon;
mod accounts;
pub mod agent;
mod badge;
mod cli;
mod command_palette;
mod compose;
#[cfg(target_os = "macos")]
mod default_mail;
mod folders;
mod mail;
mod main_window;
mod markdown;
mod motion;
mod settings;
mod shortcuts;
mod notifications;
mod sync;
#[cfg(target_os = "macos")]
mod menus;
mod rich;
mod text_input;
mod theme;
#[cfg(lagom_sparkle)]
mod updates;

use std::borrow::Cow;

use gpui::{
    point, prelude::*, px, size, App, Application, AssetSource, Bounds, SharedString,
    TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowOptions,
};

use main_window::MainWindow;

/// Icons and fonts compiled into the binary.
struct Assets;

/// Bundled faces, all OFL; licences sit next to them. macOS sets body text in the system face, so
/// only Windows and Linux carry Inter.
const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Hauora-Regular.ttf"),
    include_bytes!("../assets/fonts/Hauora-Medium.ttf"),
    include_bytes!("../assets/fonts/Hauora-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Hauora-Bold.ttf"),
    include_bytes!("../assets/fonts/Hauora-ExtraBold.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Medium.ttf"),
    #[cfg(not(target_os = "macos"))]
    include_bytes!("../assets/fonts/Inter-Regular.otf"),
    #[cfg(not(target_os = "macos"))]
    include_bytes!("../assets/fonts/Inter-Medium.otf"),
    #[cfg(not(target_os = "macos"))]
    include_bytes!("../assets/fonts/Inter-SemiBold.otf"),
    #[cfg(not(target_os = "macos"))]
    include_bytes!("../assets/fonts/Inter-Bold.otf"),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
            "icons/new-task.svg" => include_bytes!("../assets/icons/new-task.svg"),
            "icons/new-list.svg" => include_bytes!("../assets/icons/new-list.svg"),
            "icons/rename.svg" => include_bytes!("../assets/icons/rename.svg"),
            "icons/delete-list.svg" => include_bytes!("../assets/icons/delete-list.svg"),
            "icons/linked-mail.svg" => include_bytes!("../assets/icons/linked-mail.svg"),
            "icons/complete-task.svg" => include_bytes!("../assets/icons/complete-task.svg"),
            "icons/open-task.svg" => include_bytes!("../assets/icons/open-task.svg"),
            "icons/previous.svg" => include_bytes!("../assets/icons/previous.svg"),
            "icons/next.svg" => include_bytes!("../assets/icons/next.svg"),
            "icons/camera.svg" => include_bytes!("../assets/icons/camera.svg"),
            "icons/sun.svg" => include_bytes!("../assets/icons/sun.svg"),
            "icons/external.svg" => include_bytes!("../assets/icons/external.svg"),
            "icons/close.svg" => include_bytes!("../assets/icons/close.svg"),
            "icons/account-add.svg" => include_bytes!("../assets/icons/account-add.svg"),
            "icons/account-remove.svg" => include_bytes!("../assets/icons/account-remove.svg"),
            "icons/access.svg" => include_bytes!("../assets/icons/access.svg"),
            "icons/send.svg" => include_bytes!("../assets/icons/send.svg"),
            "icons/compose.svg" => include_bytes!("../assets/icons/compose.svg"),
            "icons/settings.svg" => include_bytes!("../assets/icons/settings.svg"),
            "icons/keyboard.svg" => include_bytes!("../assets/icons/keyboard.svg"),
            "icons/insert-file.svg" => include_bytes!("../assets/icons/insert-file.svg"),
            "icons/bold.svg" => include_bytes!("../assets/icons/bold.svg"),
            "icons/italic.svg" => include_bytes!("../assets/icons/italic.svg"),
            "icons/cc.svg" => include_bytes!("../assets/icons/cc.svg"),
            "icons/terminal.svg" => include_bytes!("../assets/icons/terminal.svg"),
            "icons/app-window.svg" => include_bytes!("../assets/icons/app-window.svg"),
            "icons/connect.svg" => include_bytes!("../assets/icons/connect.svg"),
            "icons/filter-all.svg" => include_bytes!("../assets/icons/filter-all.svg"),
            "icons/add-account.svg" => include_bytes!("../assets/icons/add-account.svg"),
            "icons/chevron-left.svg" => include_bytes!("../assets/icons/chevron-left.svg"),
            "icons/cloud-off.svg" => include_bytes!("../assets/icons/cloud-off.svg"),
            "icons/cloud.svg" => include_bytes!("../assets/icons/cloud.svg"),
            "icons/download.svg" => include_bytes!("../assets/icons/download.svg"),
            "icons/forward.svg" => include_bytes!("../assets/icons/forward.svg"),
            "icons/image.svg" => include_bytes!("../assets/icons/image.svg"),
            "icons/more.svg" => include_bytes!("../assets/icons/more.svg"),
            "icons/move.svg" => include_bytes!("../assets/icons/move.svg"),
            "icons/new-event.svg" => include_bytes!("../assets/icons/new-event.svg"),
            "icons/new-folder.svg" => include_bytes!("../assets/icons/new-folder.svg"),
            "icons/read.svg" => include_bytes!("../assets/icons/read.svg"),
            "icons/reply-all.svg" => include_bytes!("../assets/icons/reply-all.svg"),
            "icons/reply.svg" => include_bytes!("../assets/icons/reply.svg"),
            "icons/undo.svg" => include_bytes!("../assets/icons/undo.svg"),
            "icons/unread.svg" => include_bytes!("../assets/icons/unread.svg"),
            "icons/video.svg" => include_bytes!("../assets/icons/video.svg"),
            "icons/attachment.svg" => include_bytes!("../assets/icons/attachment.svg"),
            "icons/sync.svg" => include_bytes!("../assets/icons/sync.svg"),
            "icons/calendar-panel.svg" => include_bytes!("../assets/icons/calendar-panel.svg"),
            "icons/calendar-day.svg" => include_bytes!("../assets/icons/calendar-day.svg"),
            "icons/calendar-week.svg" => include_bytes!("../assets/icons/calendar-week.svg"),
            "icons/calendar-month.svg" => include_bytes!("../assets/icons/calendar-month.svg"),
            "icons/calendar-today.svg" => include_bytes!("../assets/icons/calendar-today.svg"),
            "icons/guests.svg" => include_bytes!("../assets/icons/guests.svg"),
            "icons/remove-guest.svg" => include_bytes!("../assets/icons/remove-guest.svg"),
            "icons/meet.svg" => include_bytes!("../assets/icons/meet.svg"),
            "icons/all-day.svg" => include_bytes!("../assets/icons/all-day.svg"),
            "icons/synced.svg" => include_bytes!("../assets/icons/synced.svg"),
            "icons/sync-failed.svg" => include_bytes!("../assets/icons/sync-failed.svg"),
            "icons/save-event.svg" => include_bytes!("../assets/icons/save-event.svg"),
            "icons/open-calendar.svg" => include_bytes!("../assets/icons/open-calendar.svg"),
            "icons/new-message.svg" => include_bytes!("../assets/icons/new-message.svg"),
            "icons/mark-read.svg" => include_bytes!("../assets/icons/mark-read.svg"),
            "icons/mark-unread.svg" => include_bytes!("../assets/icons/mark-unread.svg"),
            "icons/images.svg" => include_bytes!("../assets/icons/images.svg"),
            "icons/load-more.svg" => include_bytes!("../assets/icons/load-more.svg"),
            "icons/remove-account.svg" => include_bytes!("../assets/icons/remove-account.svg"),
            "icons/keep-account.svg" => include_bytes!("../assets/icons/keep-account.svg"),
            "icons/allow-calendar.svg" => include_bytes!("../assets/icons/allow-calendar.svg"),
            "icons/allow-tasks.svg" => include_bytes!("../assets/icons/allow-tasks.svg"),
            "icons/discard-draft.svg" => include_bytes!("../assets/icons/discard-draft.svg"),
            "icons/add-cc.svg" => include_bytes!("../assets/icons/add-cc.svg"),
            "icons/home.svg" => include_bytes!("../assets/icons/home.svg"),
            "icons/cloud-synced.svg" => include_bytes!("../assets/icons/cloud-synced.svg"),
            "icons/cloud-failed.svg" => include_bytes!("../assets/icons/cloud-failed.svg"),
            "icons/cloud-syncing.svg" => include_bytes!("../assets/icons/cloud-syncing.svg"),
            "icons/copy.svg" => include_bytes!("../assets/icons/copy.svg"),
            "icons/restore.svg" => include_bytes!("../assets/icons/restore.svg"),
            "icons/cancel.svg" => include_bytes!("../assets/icons/cancel.svg"),
            "icons/retry-send.svg" => include_bytes!("../assets/icons/retry-send.svg"),
            "icons/edit-draft.svg" => include_bytes!("../assets/icons/edit-draft.svg"),
            "icons/empty-trash.svg" => include_bytes!("../assets/icons/empty-trash.svg"),
            "icons/mail.svg" => include_bytes!("../assets/icons/mail.svg"),
            "icons/calendar.svg" => include_bytes!("../assets/icons/calendar.svg"),
            "icons/todo.svg" => include_bytes!("../assets/icons/todo.svg"),
            "icons/inbox.svg" => include_bytes!("../assets/icons/inbox.svg"),
            "icons/later.svg" => include_bytes!("../assets/icons/later.svg"),
            "icons/sent.svg" => include_bytes!("../assets/icons/sent.svg"),
            "icons/done.svg" => include_bytes!("../assets/icons/done.svg"),
            "icons/search.svg" => include_bytes!("../assets/icons/search.svg"),
            "icons/sidebar.svg" => include_bytes!("../assets/icons/sidebar.svg"),
            "icons/chevron.svg" => include_bytes!("../assets/icons/chevron.svg"),
            "icons/chevron-right.svg" => include_bytes!("../assets/icons/chevron-right.svg"),
            "icons/folder.svg" => include_bytes!("../assets/icons/folder.svg"),
            "icons/plus.svg" => include_bytes!("../assets/icons/plus.svg"),
            "icons/trash.svg" => include_bytes!("../assets/icons/trash.svg"),
            "icons/link.svg" => include_bytes!("../assets/icons/link.svg"),
            "icons/pop-out.svg" => include_bytes!("../assets/icons/pop-out.svg"),
            "app-icon.png" => include_bytes!("../../../brand/app-icon/export/lagom-512.png"),
            "icons/list-bullets.svg" => include_bytes!("../assets/icons/list-bullets.svg"),
            "icons/list-numbers.svg" => include_bytes!("../assets/icons/list-numbers.svg"),
            "logos/google.svg" => include_bytes!("../assets/logos/google.svg"),
            "logos/microsoft.svg" => include_bytes!("../assets/logos/microsoft.svg"),
            "logos/cursor.svg" => include_bytes!("../assets/logos/cursor.svg"),
            "logos/hermes-black.svg" => include_bytes!("../assets/logos/hermes-black.svg"),
            "logos/hermes-white.svg" => include_bytes!("../assets/logos/hermes-white.svg"),
            "logos/openai-black.svg" => include_bytes!("../assets/logos/openai-black.svg"),
            "logos/openai-white.svg" => include_bytes!("../assets/logos/openai-white.svg"),
            "logos/openclaw.svg" => include_bytes!("../assets/logos/openclaw.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

fn open_main_window(demo: bool, cx: &mut App) -> anyhow::Result<gpui::WindowHandle<MainWindow>> {
    // Screen captures open behind the person's work, so their typing never lands in the demo window.
    let capture = std::env::var_os("LAGOM_SCREEN").is_some();
    if !capture { cx.activate(true); }
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<MainWindow>()) {
        handle.update(cx, |_, window, _| window.activate_window())?;
        return Ok(handle);
    }
    // Demo captures can exercise narrow layouts without reading saved window preferences.
    let demo_size = |key: &str, default: f32, min: f32| if demo {
        std::env::var(key).ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(default).max(min)
    } else { default };
    let width = demo_size("LAGOM_DEMO_WIDTH", 1440., main_window::MIN_WINDOW.0);
    let height = demo_size("LAGOM_DEMO_HEIGHT", 900., main_window::MIN_WINDOW.1);
    let saved = if demo { None } else { main_window::saved_window(cx) };
    let display_id = saved.map(|(_, display)| display);
    let bounds = saved.map_or_else(|| WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx)), |(bounds, _)| bounds);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            display_id,
            window_min_size: Some(size(px(main_window::MIN_WINDOW.0), px(main_window::MIN_WINDOW.1))),
            // macOS: no visible title bar, traffic lights inside the sidebar. The invisible
            // system title bar still moves the window. Windows and Linux keep their native bar.
            titlebar: Some(TitlebarOptions {
                // The list on screen; MainWindow keeps it current.
                title: Some("Inbox".into()),
                appears_transparent: cfg!(target_os = "macos"),
                traffic_light_position: cfg!(target_os = "macos").then(|| point(px(18.), px(18.))),
            }),
            // Linux: matches the desktop file, so docks show its icon and focus this window.
            app_id: Some("app.lagommail.desktop".into()),
            focus: !capture,
            window_background: if cfg!(target_os = "macos") { WindowBackgroundAppearance::Transparent } else { WindowBackgroundAppearance::Blurred },
            ..Default::default()
        },
        // `LAGOM_DEMO=1`: the sample mail, for screenshots and design work. No store, no network.
        move |window, cx| {
            // GPUI's test windows panic on a raw window handle.
            #[cfg(all(target_os = "windows", not(test)))]
            badge::attach(window);
            // WebKit suspends painting in a fully covered window. Show the sample without taking focus.
            #[cfg(all(target_os = "macos", not(test)))]
            if demo && std::env::var("LAGOM_SCREEN").as_deref() == Ok("fade-html") {
                if let Some(window) = main_window::native_window(window) { window.orderFrontRegardless(); }
            }
            cx.new(|cx| MainWindow::new(demo, window, cx))
        },
    )
}

fn reopen_main_window(demo: bool, cx: &mut App) {
    if let Err(error) = open_main_window(demo, cx) { eprintln!("Could not reopen mail: {error}"); }
}

/// Windows and Linux start lagom with the link as an argument; macOS sends it as an Apple event.
fn mailto_args(args: impl Iterator<Item = String>) -> Vec<String> {
    args.skip(1).filter(|a| a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:"))).collect()
}

fn open_mailto(url: &str, demo: bool, cx: &mut App) {
    let Some(link) = lagom_core::compose::parse_mailto(url) else { return eprintln!("Could not read a mail link") };
    match open_main_window(demo, cx) {
        Ok(handle) => { handle.update(cx, |view, window, cx| view.compose_mailto(link, window, cx)).ok(); }
        Err(error) => eprintln!("Could not open mail: {error}"),
    }
}

fn main() {
    if let Some(status) = cli::dispatch() { std::process::exit(status); }
    let env_demo = std::env::var_os("LAGOM_DEMO").is_some_and(|v| v == "1");
    // The store-review demo starts and ends while lagom runs, so each new window asks again.
    let demo = move |cx: &App| env_demo || main_window::review_demo_on(cx);
    let app = Application::new().with_assets(Assets);
    app.on_reopen(move |cx| reopen_main_window(demo(cx), cx));
    // A link that launches lagom arrives before `run`; the channel holds it until the window exists.
    // shortcut: on Windows and Linux a link while lagom runs starts a second process; forward it to the first one when that matters.
    let (links, mut incoming) = tokio::sync::mpsc::unbounded_channel();
    for url in mailto_args(std::env::args()) { links.send(url).ok(); }
    app.on_open_urls(move |urls| for url in urls { links.send(url).ok(); });
    app.run(move |cx: &mut App| {
        // Hauora for headings, Geist Mono for labels and key caps, Inter for body text off macOS.
        cx.text_system().add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect()).expect("bundled fonts load");
        main_window::bind_keys(cx);
        text_input::bind_keys(cx);
        // Before the menu: it shows Check for Updates only when Sparkle loaded.
        #[cfg(lagom_sparkle)]
        updates::start();
        // After bind_keys: the macOS menu reads its shortcuts from the keymap when it is built.
        #[cfg(target_os = "macos")]
        {
            menus::init(cx);
            // Deferred: from the main window itself, GPUI holds that window while the action runs.
            cx.on_action(move |_: &menus::ShowMainWindow, cx| cx.defer(move |cx| reopen_main_window(demo(cx), cx)));
        }
        // The review demo can end in live mail, which needs notifications.
        if !env_demo { notifications::init(cx, move |cx| open_main_window(demo(cx), cx)); }
        open_main_window(demo(cx), cx).expect("open main window");
        cx.spawn(async move |cx| {
            while let Some(url) = incoming.recv().await {
                if cx.update(|cx| open_mailto(&url, demo(cx), cx)).is_err() { return; }
            }
        }).detach();
        #[cfg(target_os = "macos")]
        icon::install();
    });
}

#[cfg(test)]
mod action_icon_tests {
    use super::*;

    #[test]
    fn only_mailto_arguments_open_compose() {
        let args = ["lagom", "MAILTO:a@example.test", "--flag", "mailto:", "https://example.test", "mail"].map(String::from);
        assert_eq!(mailto_args(args.into_iter()), ["MAILTO:a@example.test", "mailto:"]);
    }

    #[test]
    fn action_icons_are_distinct_and_embedded_in_the_house_stroke_style() {
        let labels = ["Reply", "Reply all", "Forward", "Later", "Done", "New event", "New task", "Day", "Week", "Month", "Today",
            "Join", "Save event", "Open in Google Calendar", "Cancel", "Add list", "Rename", "Delete list", "Open mail",
            "Move", "Move to Inbox", "Mark read", "Mark unread", "Undo", "Send", "Load remote images", "Load more",
            "Add account", "Sign in", "Allow Google Tasks access"];
        let mut paths = std::collections::HashSet::new();
        for label in labels {
            let path = main_window::action_icon(label).expect("action icon");
            assert!(paths.insert(path), "different actions must have different icons: {label}");
            let bytes = Assets.load(path).unwrap().expect("embedded action icon");
            let svg = std::str::from_utf8(&bytes).unwrap();
            assert!(svg.contains("viewBox=\"0 0 16 16\"") && svg.contains("stroke-width=\"1.5\""), "{path}");
        }
        for path in ["icons/discard-draft.svg", "icons/add-cc.svg", "icons/chevron-left.svg", "icons/calendar-panel.svg", "icons/guests.svg", "icons/remove-guest.svg", "icons/all-day.svg", "icons/sync.svg", "icons/synced.svg", "icons/sync-failed.svg"] {
            assert!(Assets.load(path).unwrap().is_some(), "{path}");
        }
    }
}
