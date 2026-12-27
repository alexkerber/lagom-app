//! Main window, Concept D (MainWindowD on the Claude design canvas).
//! Sidebar, message list and reading pane. Real mail from the local store (`Live`), or the
//! sample mail in demo mode (`LAGOM_DEMO=1`, screenshots and tests).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    actions, div, ease_out_quint, prelude::*, px, relative, svg, Animation, AnimationExt, AnyElement,
    App, Context, CursorStyle, Div, ElementId, Entity, FocusHandle, Focusable, FontFeatures, FontWeight, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba, ScrollDelta, ScrollHandle,
    ScrollWheelEvent, SharedString, Stateful, Task, TouchPhase, Window,
};
use lagom_core::{account::Account, store::Store};

use crate::accounts::{AddAccount, Connect};
use crate::command_palette::{CommandPalette, MoveTo, Run};
use crate::compose::{Compose, ComposeEvent};
use crate::folders::{self, Folder, Kind};
use crate::mail::{self, LaterWhen, Mail, ComposeKind, INBOX_LEN};
use crate::motion::{spring, travel};
use crate::sync::{Act, Bridge, Cmd, Delivery, Event, SyncState};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::{font, radius, size, Theme, DEFAULT_ACCENT, LEADING, READING_LEADING};

actions!(main_window, [SelectNext, SelectPrev, ExtendNext, ExtendPrev, ToggleRead, Done, Later, DeleteMessage, Undo, OpenPalette, OpenMovePalette, Reply, ReplyAll, Forward, Cancel, CloseWindow, NewMessage, OpenSettings, ToggleSidebar, ToggleRail, OpenInWindow, NewTask, ShowHome, ShowMail, ShowCalendar, ShowTodo, ShowShortcuts, SyncNow]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("secondary-w", CloseWindow, None)]);
    tasks::bind_keys(cx);
    week::bind_keys(cx);
    let ctx = Some("MainWindow");
    // Plain keys type into a focused text field instead. The cmd keys stay: the overlay guard
    // hands them on, and a field handles ⌘Z itself because it sits deeper in the dispatch path.
    let keys = Some("MainWindow && !TextInput && !Tasks && !Calendar");
    cx.bind_keys([
        KeyBinding::new("secondary-1", ShowHome, ctx),
        KeyBinding::new("secondary-2", ShowMail, ctx),
        KeyBinding::new("secondary-3", ShowCalendar, ctx),
        KeyBinding::new("secondary-4", ShowTodo, ctx),
        KeyBinding::new("j", SelectNext, keys),
        KeyBinding::new("down", SelectNext, keys),
        KeyBinding::new("k", SelectPrev, keys),
        KeyBinding::new("up", SelectPrev, keys),
        KeyBinding::new("shift-down", ExtendNext, keys),
        KeyBinding::new("shift-up", ExtendPrev, keys),
        KeyBinding::new("secondary-a", crate::text_input::SelectAll, keys),
        KeyBinding::new("secondary-shift-u", ToggleRead, keys),
        KeyBinding::new("shift-u", ToggleRead, keys),
        KeyBinding::new("e", Done, keys),
        KeyBinding::new("t", NewTask, keys),
        // Arrows mirror the swipe directions: right is Done, left is Later.
        KeyBinding::new("right", Done, keys),
        KeyBinding::new("l", Later, keys),
        KeyBinding::new("left", Later, keys),
        // The macOS menu shows an action's first binding, so the cmd variants come first.
        // ⌘⌫ in a field reaches Compose, which discards with it.
        KeyBinding::new("secondary-backspace", DeleteMessage, keys),
        KeyBinding::new("backspace", DeleteMessage, keys),
        KeyBinding::new("delete", DeleteMessage, keys),
        KeyBinding::new("secondary-z", Undo, ctx),
        KeyBinding::new("secondary-k", OpenPalette, ctx),
        KeyBinding::new("m", OpenMovePalette, keys),
        KeyBinding::new("secondary-r", Reply, ctx),
        KeyBinding::new("r", Reply, keys),
        KeyBinding::new("shift-r", ReplyAll, keys),
        KeyBinding::new("f", Forward, keys),
        KeyBinding::new("secondary-n", NewMessage, ctx),
        KeyBinding::new("shift-secondary-n", SyncNow, ctx),
        KeyBinding::new("c", NewMessage, keys),
        KeyBinding::new("secondary-,", OpenSettings, ctx),
        KeyBinding::new("secondary-/", ShowShortcuts, ctx),
        KeyBinding::new("alt-secondary-s", ToggleSidebar, ctx),
        KeyBinding::new("shift-alt-secondary-s", ToggleRail, ctx),
        KeyBinding::new("escape", Cancel, keys),
        KeyBinding::new("tab", crate::text_input::FocusNext, Some("Settings && !TextInput")),
        KeyBinding::new("shift-tab", crate::text_input::FocusPrev, Some("Settings && !TextInput")),
        KeyBinding::new("secondary-o", OpenInWindow, ctx),
    ]);
    // A message window takes the keys that act on its message. Esc does nothing there.
    let message = Some("MessageWindow && !TextInput");
    cx.bind_keys([
        KeyBinding::new("e", Done, message),
        KeyBinding::new("t", NewTask, message),
        KeyBinding::new("l", Later, message),
        KeyBinding::new("secondary-backspace", DeleteMessage, message),
        KeyBinding::new("backspace", DeleteMessage, message),
        KeyBinding::new("delete", DeleteMessage, message),
        KeyBinding::new("secondary-r", Reply, message),
        KeyBinding::new("r", Reply, message),
        KeyBinding::new("shift-r", ReplyAll, message),
        KeyBinding::new("f", Forward, message),
        KeyBinding::new("shift-u", ToggleRead, message),
        KeyBinding::new("m", OpenMovePalette, message),
    ]);
}

// Motion per docs/motion.md: the state changes at once, the animation only paints on top.
// Under reduced motion (`motion::reduced`) nothing travels: rows fade and close the gap.
const MOTION: Duration = crate::theme::motion::ROW;
const SLIDE: Duration = crate::theme::motion::SPRING;
/// Colour change behind a swiped row when it crosses a threshold.
const TINT_FADE: Duration = crate::theme::motion::TINT;
/// How long a message shows before it counts as read: a glance or a list switch reads nothing.
const READ_PAUSE: Duration = Duration::from_millis(1500);
/// Vertical padding and line gap inside a message row.
const ROW_PAD: f32 = 8.;
const ROW_GAP: f32 = 2.;
/// Preview lines under the subject, as in Mail.
const SNIPPET_LINES: usize = 2;
// The root sets the line height to LEADING x font size. A row is two BASE lines, two SNIPPET
// lines, gaps and padding. Every row is exactly this tall, so off-screen rows can stand in as boxes.
const ROW_H: f32 = 2. * ROW_PAD + 2. * ROW_GAP + (2. * size::BASE + SNIPPET_LINES as f32 * size::SNIPPET) * LEADING;

/// Selection highlight moving to the row J, K or a click selected.
const GLIDE: Duration = crate::theme::motion::GLIDE;
/// A press while the highlight still glides (a held arrow key) takes this shorter curve, so the
/// highlight keeps up with key repeat instead of trailing rows behind.
const GLIDE_REPEAT: Duration = crate::theme::motion::GLIDE_REPEAT;
/// Padding around the rows in the list.
const LIST_PAD: f32 = 6.;
/// Sidebar rows, the macOS medium sidebar size.
const SIDEBAR_ROW: f32 = 28.;
/// The Folders group fits its heading (28 px button + 6 px) and six rows, so "N more" is never cut; more rows scroll.
const FOLDERS_MAX: f32 = 34. + 6. * (SIDEBAR_ROW + 2.);
/// Every page header and the reading pane's toolbar, a macOS toolbar's height.
const HEADER_H: f32 = 52.;
/// The list header's second row, for the filter and New message when one row is too narrow.
const LIST_CONTROLS_ROW: f32 = 36.;
/// "Inbox" with its count about 70 pt, All and Unread about 150, New message 28, two gaps 16.
const LIST_HEADER_ONE_ROW: f32 = 270.;
/// The left and right margin of every page: titles, row content and the hint bar start on it.
pub(crate) const PAGE_GUTTER: f32 = 24.;
/// The space between a page and the window's right and bottom edges.
const PANEL_EDGE: f32 = 8.;
/// The hint bar at the foot of a page.
const HINT_H: f32 = 32.;
/// Mail rows pad their content by 10; the list's side inset puts that content on the gutter.
const LIST_INSET: f32 = PAGE_GUTTER - 10.;
/// Toolbar buttons pad their label by 12; the first one's drawing starts on the gutter, its hover plate past it.
const TOOLBAR_LEAD: f32 = PAGE_GUTTER - 12.;
/// Compact windows scroll the sidebar groups beneath the title-bar row.
pub const MIN_WINDOW: (f32, f32) = (720., 600.);

mod glass;
mod polish;
pub(crate) use polish::action_icon;
mod panes;
use panes::{default_list, Panes, StartPage, RAIL_W, SIDEBAR_DEFAULT};
mod rail;

/// The main window's frame from last time and its display, if that display is still connected
/// and holds most of the frame.
pub fn saved_window(cx: &App) -> Option<(gpui::WindowBounds, gpui::DisplayId)> {
    let path = Store::default_path().ok()?.with_file_name("window.json");
    let saved = panes::Writes::load(&path, 1440., cx).ok()?.window?;
    let display = match saved.display {
        Some(id) => cx.displays().into_iter().find(|d| d.uuid().is_ok_and(|u| u.as_u128() == id))?,
        None => cx.primary_display()?,
    };
    Some((saved.bounds(display.bounds(), MIN_WINDOW)?, display.id()))
}

#[derive(Clone, Copy)]
enum Divider { Sidebar, List }

#[derive(Clone, Copy)]
struct Resize {
    divider: Divider,
    start_x: Pixels,
    start_width: f32,
    start_panes: Panes,
    moved: bool,
}

fn motion() -> Animation {
    Animation::new(MOTION).with_easing(ease_out_quint())
}

/// Rows that leave, come back or spring back: long enough to read the motion (see `motion::spring`).
const SPRING: Duration = crate::theme::motion::SPRING;

/// The selection highlight on its way between rows: y positions inside the list.
#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    at: Instant,
    dur: Duration,
    seq: usize,
}

impl Glide {
    /// A glide to `to` that starts where `prev` is now, so a new key press never jumps.
    fn new(prev: Option<Glide>, from: f32, to: f32, now: Instant, seq: usize) -> Self {
        let dur = if prev.is_some_and(|g| !g.landed(now)) { GLIDE_REPEAT } else { GLIDE };
        Glide { from: prev.map_or(from, |g| g.y(now)), to, at: now, dur, seq }
    }

    fn y(&self, now: Instant) -> f32 {
        let d = (now.saturating_duration_since(self.at).as_secs_f32() / self.dur.as_secs_f32()).min(1.);
        self.from + (self.to - self.from) * ease_out_quint()(d)
    }

    fn landed(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) >= self.dur
    }
}

fn row_y(ix: usize) -> f32 {
    LIST_PAD + ix as f32 * ROW_H
}

pub(crate) mod html;
mod conversation;
mod selection;
mod live;
#[cfg(test)]
thread_local! {
    /// Fixture tests that assert right after a reload read the store inline, through the same
    /// completion code. Off, reads run on the background executor as in the app.
    static INLINE_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}
mod tasks;
mod agenda;
mod week;
mod new_event;
mod home;
mod drafts;
pub(crate) use tasks::TaskChange;
mod agents;
pub(crate) use agents::AgentChange;
mod popout;
pub use live::Live;
pub(crate) use live::{notify_without_window, review_demo_on};
use live::Then;
use popout::MessageWindow;

/// The section rows' tooltips: the label and its key.
fn section_tip(ix: usize) -> SharedString {
    crate::shortcuts::tip(SECTIONS[ix].0, ["secondary-1", "secondary-2", "secondary-3", "secondary-4"][ix])
}

const SECTIONS: [(&str, &str); 4] = [
    ("Today", "icons/home.svg"),
    ("Mail", "icons/mail.svg"),
    ("Calendar", "icons/calendar.svg"),
    ("To-do", "icons/todo.svg"),
];

/// What fills the main panel.
enum Page {
    Mail,
    Drafts,
    Home,
    Calendar,
    Todo,
    AddAccount(Entity<AddAccount>),
    /// Settings, with the account whose removal waits for a confirm.
    Settings(Option<String>),
}

/// A removed row that still paints its exit motion. It is not in the inbox any more.
struct Ghost {
    id: usize,
    ix: usize,
    what: Move,
    at: Instant,
    // Where a swipe let go of the row, so the exit motion starts there. 0 for E and L.
    dx: f32,
}

impl Ghost {
    fn progress(&self, now: Instant) -> f32 {
        spring(now.saturating_duration_since(self.at).as_secs_f32() / SPRING.as_secs_f32())
    }
}

/// A row that arrives or leaves with a store read (new mail, a move on another device): it fades
/// and grows or closes in place. `Move::Read` slides nowhere and paints no move colour behind it.
const ARRIVE: Move = Move::Read(true);
/// More rows than this changing in one read (a page loading, a big sync) appear at once.
const SETTLE_MAX: usize = 5;

/// The list as drawn before a store read, so `settle_list` can move rows instead of popping them.
struct ListBefore {
    key: (Option<usize>, Option<String>, bool, bool),
    ids: Vec<usize>,
    // The first row on screen (its index) and its distance from the top, when the list is scrolled.
    anchor: Option<(usize, f32)>,
}

fn row_scale(p: f32) -> f32 {
    1. - ((p - 0.3) / 0.7).clamp(0., 1.)
}

struct RowLayout {
    len: usize,
    headers: Vec<usize>,
    // Height changes after each index: exiting ghosts add space, entering rows subtract it.
    changes: Vec<(usize, f32)>,
}

impl RowLayout {
    fn y(&self, ix: usize) -> f32 {
        row_y(ix) + self.headers.partition_point(|&i| i <= ix) as f32 * polish::GROUP_H + self.changes.iter().filter(|&&(i, _)| i < ix).map(|&(_, h)| h).sum::<f32>()
    }

    fn bottom(&self) -> f32 {
        row_y(self.len) + self.headers.len() as f32 * polish::GROUP_H + self.changes.iter().map(|&(_, h)| h).sum::<f32>()
    }

    fn index_at(&self, y: f32) -> usize {
        let (mut lo, mut hi) = (0, self.len);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if self.y(mid) <= y { lo = mid; } else { hi = mid - 1; }
        }
        lo
    }

    fn visible(&self, top: f32, height: f32) -> std::ops::Range<usize> {
        let overscan = 2. * ROW_H;
        self.index_at(top - overscan)..(self.index_at(top + height + overscan) + 1).min(self.len)
    }
}

pub struct MainWindow {
    theme: Theme,
    inbox: Inbox,
    focus: FocusHandle,
    ghosts: Vec<Ghost>,
    // Rows that undo put back, still playing the reverse motion.
    entering: Vec<Ghost>,
    // The list the last store read drew. Only a read of that same list moves rows (`settle_list`).
    last_read: Option<(Option<usize>, Option<String>, bool, bool)>,
    /// `LAGOM_SCREEN=loading`: the demo inbox stays in its first read, for screenshots.
    demo_loading: bool,
    seq: usize,
    swipe: Swipe,
    // The row under the pointer for the current scroll event. Rows set it before the list reads it.
    under: Option<usize>,
    // Last pointer position while the left button is down on a row: a click, or a mouse swipe.
    drag: Option<Point<Pixels>>,
    // The row a mouse drag picked up for a folder: it carries GPUI's drag from the next move on.
    folder_drag: Option<usize>,
    // (message id, offset it springs back from, start) survives rows leaving the viewport.
    spring: Option<(usize, f32, Instant)>,
    // (move it was, move it is, seq) for the colour behind a swiped row. See `retint`.
    tint: (Option<Move>, Option<Move>, usize),
    // The toast: its text, whether it offers Undo, and its timer. Dropping the task cancels it.
    toast: Option<(SharedString, bool, Task<()>)>,
    palette: Option<gpui::Entity<CommandPalette>>,
    compose: Option<gpui::Entity<Compose>>,
    // Saved drafts, newest last. R reopens the selected message's, C the newest new message.
    drafts: Vec<gpui::Entity<Compose>>,
    draft_rows: Vec<lagom_core::outbox::DraftSummary>,
    draft_read: Option<Task<()>>,
    /// The Home unread count read in flight; a newer one replaces (cancels) it.
    unread_read: Option<Task<()>>,
    draft_open: Option<Task<()>>,
    /// A reply waiting in `draft_open` for this stored message's inline images.
    inline_wait: Option<(i64, tokio::sync::oneshot::Sender<()>)>,
    // Sheets after Send, in their Undo window: they show a toast and are no longer modal.
    sending: Vec<Entity<Compose>>,
    // The store and the mail worker. `None` in demo mode.
    live: Option<live::Live>,
    demo: bool,
    /// The demo came from the store-review account, not `LAGOM_DEMO=1`: removing an account ends it.
    review: bool,
    page: Page,
    today: tasks::Today,
    week: week::Week,
    /// The task changes the toast on screen can undo, the newest last.
    task_undo: Vec<tasks::TaskChange>,
    signatures: HashMap<String, Entity<TextInput>>,
    /// Accounts whose signature is HTML source, not Markdown.
    signature_html: HashSet<String>,
    nicknames: HashMap<String, Entity<TextInput>>,
    names: HashMap<String, Entity<TextInput>>,
    /// The open account's Remove waits for a yes.
    confirm_remove_account: bool,
    /// That question's second sentence: what removing deletes that the provider does not have.
    remove_note: String,
    /// macOS: whether lagom opens mailto links, read when Settings opens. `None`: not shown.
    default_mail: Option<bool>,
    /// "Change password" on an email-and-password account's page.
    new_password: Option<crate::settings::NewPassword>,
    /// Settings > AI Agents, and the sidebar row it can add.
    pub(crate) agents: crate::settings::agents::Agents,
    agent_sheets: crate::agent::confirm::Waiting,
    agent_deny: FocusHandle,
    agent_sends: Vec<String>,
    mailbox_expanded: [bool; 3],
    hints: polish::Hints,
    message_menu: Option<usize>,
    /// The message the toolbar's More opened on: a refresh can put another one under the selection.
    more_on: Option<usize>,
    // "N more" was clicked, so every folder row shows.
    all_folders: bool,
    confirm_empty_trash: bool,
    /// The store row whose "Unsubscribe from …" line has moved past its first state.
    unsubscribe: Option<(i64, Unsub)>,
    folder_name: Option<Entity<TextInput>>,
    folder_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,
    sidebar_mail: bool,
    sidebar_fade: Option<Instant>,
    /// When the sidebar started to slide in, out or between full and rail, its drawn width then, and
    /// whether the slide goes to or from hidden. It slides as an AppKit split view collapses.
    sidebar_slide: Option<(Instant, f32, bool)>,
    /// The rail's popover of mailboxes, folders and accounts is open.
    mailbox_popover: bool,
    /// The sidebar's drawn width this frame; it narrows while the sidebar slides.
    sidebar_shown_w: f32,
    /// Where page headers start this frame: the gutter, or after the window controls when the sidebar does not cover them.
    header_lead: f32,
    /// `header_lead` with the window buttons shown: the list header picks its rows by it, so they hold still
    /// while the buttons fade in and out.
    header_lead_max: f32,
    scroll: ScrollHandle,
    // (list offset when the trackpad gesture started, hold it): a sideways swipe and its momentum
    // keep the list where it was, including the drift before the direction locked.
    scroll_hold: (Pixels, bool),
    glide: Option<Glide>,
    // The list has the keys and the window is active: selection in the accent. Set each render.
    list_focused: bool,
    window_active: bool,
    /// The sidebar is hidden, so the window buttons show only on hover (`traffic_lights_on_hover`).
    lights_on_hover: bool,
    /// The window buttons are shown; in `lights_on_hover` a capsule then sits behind them.
    lights_shown: bool,
    /// The window was active at the last frame; on return the pointer is read again.
    lights_active: bool,
    /// The pointer left the window. GPUI keeps the last position inside it, so that position cannot tell.
    pointer_out: bool,
    /// The buttons' capsule and the header's step aside, 0 to 1, eased (`Fade`).
    lights_fade: Fade,
    // The list column's width for this render's window size.
    list_w: f32,
    sidebar_w: f32,
    glass: glass::Glass,
    panes: Panes,
    preferences_path: Option<std::path::PathBuf>,
    resize: Option<Resize>,
    // The window title last set, so render sets it only when the list changes.
    title: SharedString,
    // The web view for HTML mail.
    web: html::Web,
    reading_thread: Option<usize>,
    reading_dirty: bool,
    /// READ_PAUSE; zero in tests, which test the pause on their own.
    read_pause: Duration,
    /// The store id whose pause ran out, and the timer for the one shown now.
    read_ready: Option<i64>,
    read_wait: Option<(i64, Task<()>)>,
    reading_scroll: ScrollHandle,
    reading_members: Vec<usize>,
    expanded: HashMap<usize, Entity<conversation::MessageBody>>,
    // Messages open in their own windows: (message id, window).
    popouts: Vec<(usize, gpui::WindowHandle<MessageWindow>)>,
    /// The mail on screen last frame: the selected one, expanded bodies and pop-outs. Others
    /// drop their decoded HTML images.
    rich_shown: Vec<usize>,
    _appearance: gpui::Subscription,
    _activation: gpui::Subscription,
    _bounds: gpui::Subscription,
    /// The pending write of a moved or resized window frame.
    bounds_save: Option<gpui::Task<()>>,
}

impl MainWindow {
    /// `demo`: the sample mail, no store and no network.
    pub fn new(demo: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // `LAGOM_SCREEN` opens one screen at launch, for screenshots.
        let screen = std::env::var("LAGOM_SCREEN").unwrap_or_default();
        Self { review: demo && std::env::var_os("LAGOM_DEMO").is_none_or(|v| v != "1"), ..Self::with_screen(demo, &screen, window, cx) }
    }

    fn with_screen(demo: bool, screen: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.theme = Theme::for_appearance(window.appearance(), DEFAULT_ACCENT);
            cx.notify();
        });
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Flush local edits before close; queued sends need no network wait.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| this.update(cx, |this, cx| !this.hold_exit(cx)).unwrap_or(true));
        let (live, problem) = match demo {
            true => (None, None),
            false => match Live::start(cx) {
                Ok(live) => (Some(live), None),
                Err(e) => (None, Some(format!("Could not open your saved mail: {e}"))),
            },
        };
        let inbox = match &live {
            Some(_) => Inbox::live(),
            None => Inbox::demo(if matches!(screen, "empty" | "loading") { 0 } else { INBOX_LEN }),
        };
        let viewport = f32::from(window.viewport_size().width);
        // Demo mode never resolves a store path or reads/writes preferences.
        let preferences = if demo { Ok(None) } else {
            live.as_ref().map(|live| live.store.path().to_path_buf())
                .map_or_else(Store::default_path, Ok).map(|p| Some(p.with_file_name("window.json")))
        };
        let mut preference_problem = None;
        let preferences_path = match preferences {
            Ok(path) => path,
            Err(e) => {
                preference_problem = Some(format!("Could not find the window layout: {e}"));
                None
            }
        };
        let panes = match preferences_path.as_ref().map(|p| panes::Writes::load(p, viewport, cx)).transpose() {
            Ok(panes) => panes.unwrap_or_else(|| Panes::new(viewport)),
            Err(e) => {
                eprintln!("lagom: window layout: {e:#}");
                preference_problem = Some("Could not read the window layout.".into());
                Panes::new(viewport)
            }
        };
        let (sidebar_w, list_w) = panes.fit(viewport);
        panes.appearance.choose();
        #[cfg(target_os = "macos")]
        apply_appearance_later(cx);
        let mut this = Self {
            theme: Theme::for_appearance(window.appearance(), DEFAULT_ACCENT),
            inbox,
            focus,
            ghosts: Vec::new(),
            entering: Vec::new(),
            last_read: None,
            demo_loading: demo && screen == "loading",
            seq: 0,
            swipe: Swipe::Idle,
            under: None,
            drag: None,
            folder_drag: None,
            spring: None,
            tint: (None, None, 0),
            toast: None,
            palette: None,
            compose: None,
            drafts: Vec::new(),
            draft_rows: Vec::new(),
            draft_read: None,
            unread_read: None,
            draft_open: None,
            inline_wait: None,
            sending: Vec::new(),
            live,
            demo,
            review: false,
            page: Page::restore(panes.start_page),
            today: tasks::Today::default(),
            week: week::Week::default(),
            task_undo: Vec::new(),
            signatures: HashMap::new(),
            signature_html: HashSet::new(),
            nicknames: HashMap::new(),
            names: HashMap::new(),
            confirm_remove_account: false,
            remove_note: String::new(),
            default_mail: None,
            new_password: None,
            agents: crate::settings::agents::Agents::new(),
            agent_sheets: Default::default(),
            agent_deny: cx.focus_handle(),
            agent_sends: Vec::new(),
            mailbox_expanded: [true, false, false],
            hints: polish::Hints::default(),
            message_menu: None,
            more_on: None,
            all_folders: false,
            confirm_empty_trash: false,
            unsubscribe: None,
            folder_name: None,
            folder_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            sidebar_mail: false,
            sidebar_fade: None,
            sidebar_slide: None,
            mailbox_popover: false,
            sidebar_shown_w: 0.,
            header_lead: PAGE_GUTTER,
            header_lead_max: PAGE_GUTTER,
            scroll: ScrollHandle::new(),
            scroll_hold: (Pixels::ZERO, false),
            glide: None,
            list_focused: false,
            window_active: false,
            lights_on_hover: false,
            lights_shown: true,
            lights_active: true,
            pointer_out: false,
            lights_fade: Fade::default(),
            list_w,
            sidebar_w,
            glass: glass::Glass::new(window),
            panes,
            preferences_path,
            resize: None,
            title: SharedString::default(),
            web: html::Web::default(),
            reading_thread: None,
            reading_dirty: false,
            read_pause: if cfg!(test) { Duration::ZERO } else { READ_PAUSE },
            read_ready: None,
            read_wait: None,
            reading_scroll: ScrollHandle::new(),
            reading_members: Vec::new(),
            expanded: HashMap::new(),
            popouts: Vec::new(),
            rich_shown: Vec::new(),
            _appearance: appearance,
            _activation: cx.observe_window_activation(window, |this, _, cx| {
                { this.agent_sheets.front_since = None; this.agent_sheets.pressed = None; }
                cx.notify();
            }),
            _bounds: cx.observe_window_bounds(window, |this, window, cx| {
                // macOS reports the frame relative to its display, so the display goes with it.
                // X11 gives every display the nil id; that falls back to the primary display.
                // shortcut: separate X11 screens reopen on the primary one, key on DisplayId if anyone runs that.
                let display = window.display(cx).and_then(|d| d.uuid().ok()).filter(|u| !u.is_nil()).map(|u| u.as_u128());
                let Some(saved) = panes::SavedWindow::from_bounds(window.window_bounds(), display) else { return };
                if this.preferences_path.is_none() || this.panes.window == Some(saved) { return; }
                this.panes.window = Some(saved);
                // Live resizing reports every frame; write once the window settles.
                // shortcut: a quit within the delay keeps the previous frame, flush in hold_exit if that bites.
                this.bounds_save = Some(cx.spawn(async |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    this.update(cx, |this, cx| this.save_panes(cx)).ok();
                }));
            }),
            bounds_save: None,
        };
        if let Some(problem) = problem.or(preference_problem) {
            this.notify(problem, cx);
        }
        this.inbox.group = this.panes.group_conversations;
        this.inbox.regroup();
        if this.live.is_some() {
            this.reload(cx);
            this.reload_agents(cx);
            this.restore_drafts(window, cx);
            // No account yet: Welcome first, as on iOS and Android.
            if screen.starts_with("add-account") || this.live.as_ref().is_some_and(|l| l.accounts.is_empty()) {
                this.add_account(window, cx);
            }
        }
        match screen {
            "home" => this.show_section(0, window, cx),
            "calendar" => this.show_section(2, window, cx),
            // An event open in the side panel, for screenshots.
            "calendar-event" if demo => {
                this.show_section(2, window, cx);
                this.reload_week(cx);
                if let Some(entry) = this.week.days.iter().flatten().find(|e| e.event.join_url.is_some()).cloned() { this.show_event(entry); }
            }
            "calendar-month" => {
                this.show_section(2, window, cx);
                this.calendar_date(this.week.anchor, week::View::Month, cx);
            }
            "new-event" if demo => {
                this.show_section(2, window, cx);
                this.new_event_default(window, cx);
            }
            "todo" => this.show_section(3, window, cx),
            // A task's menu, opened from its button once the first frame has placed it.
            "todo-menu" if demo => {
                this.show_section(3, window, cx);
                cx.on_next_frame(window, |this, window, cx| this.demo_task_menu(window, cx));
            }
            // The compact sidebar, its mailbox popover, and no sidebar.
            "rail" | "rail-mailboxes" => {
                this.panes.sidebar_rail = true;
                this.mailbox_popover = screen == "rail-mailboxes";
            }
            "sidebar-hidden" => this.panes.sidebar_hidden = true,
            "palette" => this.open_palette("done", window, cx),
            // Three adjacent rows and one apart: the joined selection block and a separate one.
            "multi" => {
                this.inbox.click(0, false, false);
                this.inbox.click(2, true, false);
                this.inbox.click(4, false, true);
            }
            "later" => this.open_palette("later", window, cx),
            // The demo Trash is empty: an empty mailbox's own line.
            "trash" => this.open_kind(Kind::Trash, cx),
            "trash-confirm" => {
                for _ in 0..2 { this.inbox.act_at(0, Move::Delete); }
                this.open_kind(Kind::Trash, cx);
                this.confirm_empty_trash = true;
            }
            "folders" => {
                let first = folders::tree(&this.inbox.folders, false).first().map(|r| r.0);
                this.open_box(first, cx);
            }
            "settings" => this.set_page(Page::Settings(None), cx),
            "settings-account" if demo => this.open_account_settings("personal".into(), window, cx),
            "settings-agents" => this.open_agents(window, cx),
            // Agent access switched off: connected agents show as paused.
            "settings-agents-off" if demo => {
                this.open_agents(window, cx);
                this.agents.enabled = false;
            }
            // One agent's own matrix, scrolled to the activity log.
            "settings-agents-agent" if demo => {
                this.open_agents(window, cx);
                let first = this.agents.agents.first().map(|a| a.id.clone());
                this.agent_change(AgentChange::Select(first), cx);
                this.settings_scroll.scroll_to_bottom();
            }
            // The second Connect step: the files it writes and the consent line.
            "settings-agents-connect" if demo => {
                this.open_agents(window, cx);
                this.agents.pending = Some(("Codex".into(), vec!["~/Library/Application Support/lagom/agents/<agent>.token".into(), "~/.codex/config.toml".into(), "~/.agents/skills/lagom/SKILL.md".into()]));
            }
            "agent-confirm-send" | "agent-confirm-event" | "agent-confirm-delete" if demo => {
                this.agent_sheets.sheets.extend(crate::agent::confirm::demo(screen));
                this.watch_agent_sheets(window, cx);
            }
            "shortcuts" => this.show_shortcuts(window, cx),
            "fade" | "fade-html" if demo => {
                let html = screen == "fade-html";
                mail::demo_minutes(&mut this.inbox.mail[0], html);
                // Keep the same line in the fade despite the dark HTML card's extra padding.
                let down = match (html, this.theme.dark) {
                    (true, true) => 265.,
                    (true, false) => 249.,
                    _ => 255.,
                };
                this.web.demo_scrolled(0, px(down));
            }
            // The HTML newsletter and a simple HTML message.
            "html" => this.inbox.select(INBOX_LEN - 1),
            "html-simple" => this.inbox.select(3),
            // HTML mail that is one tall inline image, with attachments under it.
            "html-tall" => {
                mail::demo_tall(&mut this.inbox.mail[INBOX_LEN - 1]);
                this.inbox.select(INBOX_LEN - 1);
            }
            // A message window over the main window: plain text, or the HTML newsletter.
            "popout" | "popout-html" => {
                if screen == "popout-html" {
                    this.inbox.select(INBOX_LEN - 1);
                }
                cx.defer_in(window, |this, window, cx| this.open_popout(window, cx));
            }
            "move" => this.open_palette("move tr", window, cx),
            // "move" typed with mail from two accounts selected.
            "move-accounts" => {
                this.inbox.mail[0].account = "other".into();
                this.inbox.select_all();
                this.open_palette("", window, cx);
                if let Some(palette) = this.palette.clone() { palette.update(cx, |p, cx| p.fill("move ", cx)); }
            }
            "compose" => this.open_compose(true, window, cx),
            // A reply to the HTML newsletter: the quote open under the editor.
            "compose-quote" => {
                this.inbox.select(INBOX_LEN - 1);
                this.open_compose(true, window, cx);
            }
            // New mail from accounts with an HTML signature, its preview open under the editor.
            "compose-signature" => {
                this.prepare_signatures(window, cx);
                let html = "<table cellpadding=\"0\" style=\"font-size:13px;color:#3a3a3a\"><tr>\
                    <td style=\"padding-right:12px;border-right:2px solid #e8a04c\"><b>You</b><br>Home</td>\
                    <td style=\"padding-left:12px\"><a href=\"https://home.example\">home.example</a><br><a href=\"tel:+15550100\">+1 555 0100</a></td></tr></table>";
                for (id, input) in &this.signatures {
                    this.signature_html.insert(id.clone());
                    input.update(cx, |input, cx| { input.set_markdown(false, cx); input.set_text(html, cx); });
                }
                this.open_compose(true, window, cx);
                if let Some(c) = this.compose.clone() { c.update(cx, |c, cx| c.toggle_signature(cx)); }
            }
            // A written reply with a word selected, Cc open with its focus ring, and live Markdown.
            "compose-text" | "compose-cc" | "compose-md" | "compose-md-bar" => {
                this.open_compose(true, window, cx);
                if let Some(c) = this.compose.clone() {
                    c.update(cx, |c, cx| match screen {
                        "compose-text" => c.sample(cx),
                        "compose-cc" => c.add_cc(window, cx),
                        s => c.sample_markdown(s == "compose-md-bar", cx),
                    });
                }
            }
            // Selects the last inbox row once the list has a layout, as J would; the list scrolls to it
            // in a short window.
            "glide" => cx
                .spawn(async |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    this.update(cx, |this, cx| this.select(|inbox| inbox.select(INBOX_LEN - 1), cx)).ok();
                })
                .detach(),
            // A row held mid-swipe in each state, for screenshots.
            "swipe-neutral" => this.swipe = Swipe::Row { id: 1, dx: 70. },
            "swipe" => this.swipe = Swipe::Row { id: 1, dx: 150. },
            "swipe-later" => this.swipe = Swipe::Row { id: 1, dx: -160. },
            "swipe-delete" => this.swipe = Swipe::Row { id: 1, dx: -280. },
            // The first message just deleted: the "Deleted" toast.
            "deleted" => this.act(Move::Delete, cx),
            _ => {}
        }
        this.retint();
        if this.live.is_some() {
            this.agent_sheets=std::mem::take(cx.default_global::<crate::agent::confirm::Waiting>());
            this.watch_agent_sheets(window,cx);
        }
        this
    }

    /// First launch: the add-account flow fills the window; there is nothing for a sidebar yet.
    fn welcome(&self) -> bool {
        matches!(self.page, Page::AddAccount(_)) && self.live.as_ref().is_some_and(|l| l.accounts.is_empty())
    }

    // Overlays sit inside this key context, so its bindings fire first: hand the key on to them.
    // A sheet in its Undo window after Send is not an overlay: the inbox keys work, and ⌘Z still
    // reaches the sheet, which holds focus. Another page (add account, settings) takes no inbox keys.
    fn overlay_open(&self, cx: &mut Context<Self>) -> bool {
        let open = self.palette.is_some() || self.mailbox_popover || self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) || !matches!(self.page, Page::Mail);
        if open {
            cx.propagate();
        }
        open
    }

    /// A toast without Undo, for 5 s.
    pub(crate) fn notify(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.task_undo.clear();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::compose::UNDO_WINDOW).await;
            this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            })
            .ok();
        });
        self.toast = Some((text.into(), false, task));
        cx.notify();
    }

    fn open_palette(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_on(self.picked(), query, window, cx);
    }

    /// `picked`: the messages the person chose. A read can land under the palette and select
    /// others, which it must not act on.
    fn open_palette_on(&mut self, picked: Vec<(usize, Option<i64>)>, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut other = None;
        if crate::command_palette::move_query(query).is_some() {
            other = match self.move_account().and_then(|account| account.map(|a| self.other_targets(&a)).transpose()) {
                Ok(targets) => targets,
                Err(e) => return self.notify(e, cx),
            };
        }
        self.mailbox_popover = false;
        // A task menu paints above the palette; it would stay clickable under it.
        self.today.menu = None;
        // The overlay swallows the gesture's Ended, so end a swipe now.
        self.release(false, cx);
        // The overlay takes ⌘Z, so the toast's Undo would not work while it is open.
        self.toast = None;
        self.folder_name = None;
        // The open folder stays listed, so its name never offers "New folder". Moving there is a no-op.
        let on_mail = matches!(self.page, Page::Mail);
        let targets = match other {
            _ if !on_mail => Vec::new(),
            Some(targets) => targets,
            None => folders::tree(&self.inbox.folders, true).into_iter().map(|(f, _)| (f, folders::path(&self.inbox.folders, f))).collect(),
        };
        let subject = self.inbox.single().filter(|_| on_mail).map(|id| self.inbox.mail[id].subject.clone());
        let search = self.live.as_ref().filter(|_| on_mail).and_then(|l| l.search());
        let composing = self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal());
        let palette = cx.new(|cx| CommandPalette::new(query, composing, on_mail, targets, subject, search, window, cx));
        cx.subscribe_in(&palette, window, |this, _, _: &gpui::DismissEvent, window, cx| this.close_palette(window, cx)).detach();
        let (for_reopen, for_move, for_run) = (picked.clone(), picked.clone(), picked);
        cx.subscribe_in(&palette, window, move |this, palette, query: &crate::command_palette::PrepareMove, window, cx| {
            if let Err(e) = this.move_account().and_then(|other| other.map(|a| this.other_targets(&a)).transpose()) {
                return palette.update(cx, |p, cx| p.refuse_move(e, cx));
            }
            this.close_palette(window, cx);
            this.open_palette_on(for_reopen.clone(), &query.0, window, cx);
        }).detach();
        cx.subscribe_in(&palette, window, move |this, _, target: &MoveTo, _, cx| {
            if !this.still_picked(&for_move, cx) { return; }
            let f = match target {
                MoveTo::Folder(f) => *f,
                MoveTo::New(name) => {
                    let name = name.trim();
                    let other = match this.move_account().and_then(|other| this.validate_folder_name(name, other.as_deref()).map(|_| other)) {
                        Ok(other) => other,
                        Err(e) => return this.notify(e, cx),
                    };
                    let f = this.inbox.create_folder(name);
                    if other.is_some() {
                        // Another account's folder never shows in this sidebar.
                        this.inbox.folders[f].gone = true;
                    } else {
                        this.all_folders = true;
                        this.folder_scroll.scroll_to_bottom();
                        this.sidebar_scroll.scroll_to_item(1);
                    }
                    f
                }
            };
            this.act(Move::Folder(f), cx);
        })
        .detach();
        cx.subscribe_in(&palette, window, move |this, _, run: &Run, window, cx| {
            // The palette closes after this; its dismiss would take focus back from a new sheet.
            let run = *run;
            if run.on_selection() && !this.still_picked(&for_run, cx) { return; }
            cx.defer_in(window, move |this, window, cx| this.run(run, window, cx));
        })
        .detach();
        window.focus(&gpui::Focusable::focus_handle(&palette, cx));
        self.palette = Some(palette);
        cx.notify();
    }

    fn picked(&self) -> Vec<(usize, Option<i64>)> {
        self.inbox.selected_members().into_iter().map(|id| (id, self.inbox.mail[id].store)).collect()
    }

    fn still_picked(&mut self, picked: &[(usize, Option<i64>)], cx: &mut Context<Self>) -> bool {
        let same = self.picked() == picked;
        if !same { self.notify("The selection changed. Nothing was done; try again", cx); }
        same
    }

    /// The keys go back to the sheet under the palette, or to the inbox.
    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        if let Some(compose) = self.compose.as_ref().filter(|c| c.read(cx).is_modal()) {
            compose.update(cx, |c, cx| c.focus_body(window, cx));
        } else {
            window.focus(&self.focus);
        }
        cx.notify();
    }

    fn run(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        match run {
            Run::NewTask => self.new_task(window, cx),
            Run::Done => self.act(Move::Done, cx),
            Run::Later(when) => self.act_selected(Move::Later, when, cx),
            Run::Delete => self.act(Move::Delete, cx),
            Run::ReplyAll => self.compose_selected(ComposeKind::ReplyAll, window, cx),
            Run::Forward => self.compose_selected(ComposeKind::Forward, window, cx),
            Run::ToggleRead => self.toggle_read(cx),
            Run::Reply => self.open_compose(true, window, cx),
            Run::Compose => self.open_compose(false, window, cx),
            Run::InsertFile => {
                if self.compose.is_none() { self.open_compose(false, window, cx); }
                if let Some(compose) = &self.compose {
                    compose.update(cx, |c, cx| c.insert_file(window, cx));
                }
            }
            Run::Sync => self.sync_now(),
            Run::Settings => self.open_settings(window, cx),
            Run::AddAccount => self.add_account(window, cx),
            Run::Shortcuts => self.show_shortcuts(window, cx),
            Run::Open(id) => self.open_found(id, None, cx),
        }
    }

    /// `reply`: to the selected message. R brings back the draft Esc closed on this message,
    /// C the newest closed new message; anything else starts a fresh draft.
    fn open_compose(&mut self, reply: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_for(self.inbox.single().filter(|_| reply), window, cx);
    }

    /// `reply`: to this message id. See `open_compose`.
    fn compose_for(&mut self, reply: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_kind(reply, ComposeKind::Reply, window, cx);
    }

    fn mail_action_on(&mut self, id: usize, action: Run, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_open(cx) { return; }
        match action {
            Run::Forward => self.compose_kind(Some(id), ComposeKind::Forward, window, cx),
            Run::ReplyAll => self.compose_kind(Some(id), ComposeKind::ReplyAll, window, cx),
            Run::ToggleRead => self.toggle_read_on(id, window, cx),
            _ => {}
        }
    }

    fn compose_selected(&mut self, kind: ComposeKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.inbox.single() { self.compose_kind(Some(id), kind, window, cx); }
    }

    fn compose_kind(&mut self, reply: Option<usize>, kind: ComposeKind, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_with(reply, kind, None, None, window, cx);
    }

    /// A new message from a mailto link, never a reopened draft.
    pub(crate) fn compose_mailto(&mut self, link: lagom_core::compose::Mailto, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_with(None, ComposeKind::Reply, Some(link), None, window, cx);
    }

    /// A new message from `account` when it is still there, else as `compose_mailto`.
    pub(super) fn compose_from(&mut self, account: &str, link: lagom_core::compose::Mailto, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_with(None, ComposeKind::Reply, Some(link), Some(account), window, cx);
    }

    fn compose_with(&mut self, reply: Option<usize>, kind: ComposeKind, link: Option<lagom_core::compose::Mailto>, from: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() || self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) {
            if link.is_some() { self.notify("Close the open message, then open the link again", cx); }
            return;
        }
        self.draft_open = None;
        let saved = (kind == ComposeKind::Reply && link.is_none()).then(|| {
            let parent = reply.map(|id| (mail::reply_headers(&self.inbox.mail[id].message_id, &self.inbox.mail[id].thread_key).0, &self.inbox.mail[id].account));
            // A message without a Message-ID cannot be told apart, so it always gets a fresh reply.
            if matches!(parent, Some((None, _))) { return None; }
            self.drafts.iter().rposition(|c| {
                let c = c.read(cx);
                match &parent {
                    // The same message can arrive in two accounts; each copy has its own reply.
                    Some((parent, account)) => c.in_reply_to() == parent.as_deref() && c.account_id().is_none_or(|a| a == account.as_str()),
                    None => c.in_reply_to().is_none(),
                }
            })
        }).flatten();
        if saved.is_none() {
            if let Some(id) = reply.filter(|&id| self.live.is_some() && self.inbox.mail[id].store.is_some()) {
                self.open_message(id, false, cx);
                let Some(mut text) = self.inbox.mail[id].text.clone() else {
                    self.notify("Could not read message", cx);
                    return;
                };
                if text.borrow().is_none() {
                    let selected = self.inbox.single();
                    self.draft_open = Some(cx.spawn_in(window, async move |this, cx| {
                        if text.changed().await.is_err() { return; }
                        this.update_in(cx, |this, window, cx| {
                            this.draft_open = None;
                            if this.inbox.single() == selected && this.inbox.mail.get(id)
                                .and_then(|m| m.text.as_ref()).is_some_and(|current| current.same_channel(&text)) {
                                this.compose_kind(Some(id), kind, window, cx);
                            }
                        }).ok();
                    }));
                    return;
                }
                // The quote is a snapshot: an image still loading would be missing from it for good.
                if let Some(store) = self.inbox.mail[id].store.filter(|_| self.inbox.mail[id].inline_pending) {
                    let (done, loaded) = tokio::sync::oneshot::channel();
                    self.inline_wait = Some((store, done));
                    let selected = self.inbox.single();
                    self.draft_open = Some(cx.spawn_in(window, async move |this, cx| {
                        if loaded.await.is_err() { return; }
                        this.update_in(cx, |this, window, cx| {
                            this.draft_open = None;
                            if this.inbox.single() == selected && this.inbox.mail.get(id).is_some_and(|m| m.store == Some(store)) {
                                this.compose_kind(Some(id), kind, window, cx);
                            }
                        }).ok();
                    }));
                    return;
                }
            }
        }
        self.release(false, cx);
        self.toast = None;
        let saved = saved.map(|ix| self.drafts.remove(ix));
        let compose = match saved {
            Some(compose) => {
                compose.update(cx, |c, cx| c.reopen(window, cx));
                compose
            }
            None => {
                let m = reply.map(|id| &self.inbox.mail[id]);
                let account = match &self.live {
                    Some(live) => m.map(|m| m.account.as_str()).or(from).and_then(|id| live.accounts.iter().find(|a| a.id == id)).or_else(|| live.account()).cloned(),
                    None => {
                        let accounts = mail::demo_accounts();
                        m.and_then(|m| accounts.iter().find(|a| a.id == m.account)).or_else(|| accounts.first()).cloned()
                    }
                };
                let from = account.as_ref().map_or("you@home.example", |a| a.email.as_str());
                let (to, cc) = if let Some(link) = &link { (link.to.join(", "), link.cc.join(", ")) } else { match (m, kind) {
                    (Some(m), ComposeKind::ReplyAll) => {
                        // shortcut: own addresses are the account email and logins; include aliases when accounts store them.
                        let own = account.as_ref().map(|a| vec![a.email.as_str(), a.imap.username.as_str(), a.smtp.username.as_str()]).unwrap_or_default();
                        mail::reply_all(&m.address, &m.to, &m.cc, &own)
                    }
                    (Some(m), ComposeKind::Reply) => (m.address.clone(), String::new()),
                    _ => (String::new(), String::new()),
                } };
                let subject = if let Some(link) = &link { link.subject.clone() } else { m.map_or(String::new(), |m| if kind == ComposeKind::Forward { mail::forward_subject(&m.subject) } else { mail::reply_subject(&m.subject) }) };
                let headers = m.filter(|_| kind != ComposeKind::Forward).map(|m| mail::reply_headers(&m.message_id, &m.thread_key));
                let signature = match (&self.live, &account) {
                    (Some(live), Some(account)) => match live.store.signature_text(&account.id) {
                        Ok(signature) => signature,
                        Err(e) => { self.notify(format!("Could not read signature: {e}"), cx); return; }
                    },
                    (None, Some(account)) => self.signatures.get(&account.id).map_or_else(String::new, |input| {
                        let text = input.read(cx).text();
                        if self.signature_html.contains(&account.id) { lagom_core::compose::signature_text(text) } else { text.to_string() }
                    }),
                    _ => String::new(),
                };
                let original = m.map(|m| m.text.as_ref().and_then(|text| text.borrow().clone())
                    .unwrap_or_else(|| m.body.join("\n\n").into()));
                // An HTML original stays HTML under the editor; plain text quotes into the body.
                let quoted = m.zip(original.as_deref()).and_then(|(m, text)| mail::quote(m, text, kind));
                let mut body = mail::compose_body(&signature, m.zip(original.as_deref()).filter(|_| quoted.is_none()), kind);
                if let Some(link) = &link { body.insert_str(0, &link.body); }
                let source = m.filter(|_| kind == ComposeKind::Forward).and_then(|m| m.store);
                let compose = cx.new(|cx| Compose::new(from, &to, &subject, headers, window, cx));
                let bcc = link.as_ref().map_or_else(String::new, |l| l.bcc.join(", "));
                let html_signature = match (&self.live, &account) {
                    (Some(live), Some(account)) if live.store.signature_html(&account.id).unwrap_or(false) => live.store.signature(&account.id).ok(),
                    (None, Some(account)) if self.signature_html.contains(&account.id) => self.signatures.get(&account.id).map(|input| input.read(cx).text().to_string()),
                    _ => None,
                };
                compose.update(cx, |c, cx| {
                    c.set_quote(quoted, cx);
                    c.set_signature(html_signature.as_deref());
                    c.initialize(&cc, &bcc, &body, source, cx);
                });
                if let (Some(live), Some(account)) = (&self.live, account) {
                    compose.update(cx, |c, cx| c.persist(live.store.clone(), account, cx));
                }
                self.watch_compose(&compose, window, cx);
                compose
            }
        };
        self.compose = Some(compose);
        cx.notify();
    }

    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        if let Some(compose) = self.compose.as_ref().filter(|c| c.read(cx).is_modal()) {
            if compose.update(cx, |c, cx| c.close_window(window, cx)) { self.notify("Draft saved", cx); }
            return;
        }
        if matches!(self.page, Page::Calendar) && self.week.editor.is_some() {
            self.cancel_new_event(window, cx);
            return;
        }
        if matches!(self.page, Page::Home | Page::Todo) && self.close_task_overlay(window, cx) { return; }
        // The rail's popover is on top of everything else here, so it goes first.
        if std::mem::take(&mut self.mailbox_popover) || (matches!(self.page, Page::Calendar) && self.week.detail.take().is_some()) || self.folder_name.take().is_some()
            || self.message_menu.take().is_some() || std::mem::take(&mut self.confirm_empty_trash) {
            window.focus(&self.focus);
            cx.notify();
            return;
        }
        match &self.page {
            Page::AddAccount(add) => { add.update(cx, |add, cx| add.back(window, cx)); }
            Page::Settings(Some(_)) => self.close_account_settings(window, cx),
            Page::Settings(None) => self.show_section(1, window, cx),
            _ => hide_main_window(window),
        }
    }

    /// Only a failed local write can hold an exit; drafts and sends need no network wait.
    pub(crate) fn hold_exit(&mut self, cx: &mut Context<Self>) -> bool {
        let mut saved = true;
        // A field still in focus at quit gets no blur.
        let ids: Vec<String> = self.names.keys().cloned().collect();
        for id in ids {
            saved &= self.save_name(&id, cx);
            saved &= self.save_nickname(&id, cx);
        }
        if let Some(live) = &self.live {
            for (id, input) in &self.signatures {
                if live.accounts.iter().any(|a| &a.id == id) {
                    saved &= live.store.with_short_lock_wait(|store| store.set_signature(id, input.read(cx).text())).is_ok();
                }
            }
        }
        for compose in self.drafts.iter().chain(self.compose.iter()) {
            if compose.read(cx).is_modal() || compose.read(cx).keeps_draft() {
                saved &= compose.update(cx, |c, cx| {
                    let saved = c.save(cx);
                    if saved { c.sync_draft(cx); }
                    saved
                });
            }
        }
        if !saved { self.notify("Could not save local edits. Check local storage before closing.", cx); }
        !saved
    }

    fn watch_compose(&mut self, compose: &Entity<Compose>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(compose, window, |this, compose, _: &gpui::DismissEvent, window, cx| {
            if this.compose.as_ref() == Some(compose) {
                this.compose = None;
                if compose.read(cx).keeps_draft() {
                    this.drafts.push(compose.clone());
                }
            }
            this.reload_draft_rows(cx);
            this.sending.retain(|c| c != compose);
            if this.compose.is_none() && this.palette.is_none() {
                window.focus(&this.focus);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe_in(compose, window, |this, compose, e: &ComposeEvent, window, cx| {
            match e {
                // The sheet leaves the modal slot but stays alive for its Undo window. The inbox
                // takes the keys meanwhile.
                ComposeEvent::DraftsChanged(account) => {
                    if let Some(live) = &this.live {
                        if !live.bridge.send(Cmd::Drafts(account.clone())) { this.worker_gone(cx); }
                    }
                    this.reload_draft_rows(cx);
                }
                ComposeEvent::Sending => {
                    if this.compose.as_ref() == Some(compose) {
                        this.compose = None;
                    }
                    this.sending.push(compose.clone());
                    if this.compose.is_none() && this.palette.is_none() {
                        window.focus(&this.focus);
                    }
                }
                ComposeEvent::Restored => {
                    let compose = compose.clone();
                    this.sending.retain(|c| *c != compose);
                    // A sheet opened meanwhile becomes the kept draft.
                    if let Some(other) = this.compose.replace(compose) {
                        this.drafts.push(other);
                    }
                }
                ComposeEvent::Send(id) => this.send_mail(id.clone(), cx),
                ComposeEvent::LoadForward(draft, id) => {
                    if let Some(live) = &this.live {
                        if !live.bridge.send(Cmd::ForwardAttachments { draft: draft.clone(), id: *id }) { this.worker_gone(cx); }
                    }
                }
            }
            cx.notify();
        })
        .detach();
        compose.update(cx, |c, cx| c.load_forward(cx));
    }

    fn act(&mut self, what: Move, cx: &mut Context<Self>) {
        self.act_selected(what, LaterWhen::Tomorrow, cx);
    }

    fn act_at(&mut self, ix: usize, what: Move, dx: f32, cx: &mut Context<Self>) {
        self.act_with(ix, what, dx, LaterWhen::Tomorrow, cx);
    }

    /// Optimistic: the row leaves at once, then the worker applies the move on the server.
    /// `when`: the time a Later move brings the message back.
    fn act_with(&mut self, ix: usize, what: Move, dx: f32, when: LaterWhen, cx: &mut Context<Self>) {
        if self.emptying_trash() { return; }
        let Some((id, ix)) = self.inbox.act_at(ix, what) else { return };
        let members = self.inbox.batches.last().cloned().unwrap_or_default();
        if matches!(what, Move::Read(_)) {
            let mut destinations = HashMap::new();
            let mut sent = true;
            for member in members { sent &= self.server(what, member, when, &mut destinations, cx); }
            self.clear_motion();
            if !sent { return; }
            self.notify(if what == Move::Read(true) { "Marked read" } else { "Marked unread" }, cx);
            if let Some(toast) = &mut self.toast { toast.1 = true; }
            cx.notify();
            return;
        }
        // The list changes height under the highlight; rows paint the selection until it settles.
        self.glide = None;
        for g in &mut self.ghosts {
            if g.ix > ix {
                g.ix -= 1;
            }
        }
        self.entering.retain(|g| g.id != id);
        self.spring = self.spring.filter(|s| s.0 != id);
        self.ghosts.push(Ghost { id, ix, what, at: Instant::now(), dx });
        let mut destinations = HashMap::new();
        let mut sent = true;
        for member in members {
            sent &= self.server(what, member, when, &mut destinations, cx);
            self.close_popouts(Some(member), cx);
        }
        if !sent { return; }
        // The toast's Undo is ⌘Z, so it only shows while ⌘Z would undo this delete.
        if what == Move::Delete {
            self.notify("Deleted", cx);
            if let Some(toast) = &mut self.toast {
                toast.1 = true;
            }
        } else if self.toast.as_ref().is_some_and(|t| t.1) {
            self.toast = None;
        }
        cx.notify();
    }

    /// Shows the inbox (`None`) or a folder in the list.
    fn open_box(&mut self, f: Option<usize>, cx: &mut Context<Self>) {
        self.release(false, cx);
        self.clear_motion();
        self.set_page(Page::Mail, cx);
        self.inbox.open(f);
        self.reading_thread = None;
        if let Some(live) = &mut self.live {
            live.pin = None;
            // Another list replaces a pending jump; `open_found` sets its own after this.
            live.cancel_jump();
        }
        // Selection is row 0 of the new list; the old list's offset would hide it.
        self.scroll.set_offset(Point::default());
        self.reload(cx);
        cx.notify();
    }

    fn list_key(&self) -> (Option<usize>, Option<String>, bool, bool) {
        (self.inbox.open, self.inbox.account_filter.clone(), self.inbox.group, self.inbox.unread_only)
    }

    fn list_before(&self) -> ListBefore {
        let layout = self.row_layout(Instant::now());
        let top = -f32::from(self.scroll.offset().y);
        let anchor = (top > 0.).then(|| layout.index_at(top)).filter(|&ix| ix < layout.len).map(|ix| (ix, layout.y(ix) - top));
        ListBefore { key: self.list_key(), ids: self.inbox.list().clone(), anchor }
    }

    /// After a store read of the same list: new rows grow in and removed rows fade out where they
    /// are, and the first row on screen stays put while rows above it change (no layout pop).
    fn settle_list(&mut self, before: ListBefore) {
        let list = self.inbox.list().clone();
        // A list just opened draws at once, even when it held rows from an earlier visit.
        let opened = self.last_read.replace(self.list_key()) != Some(before.key.clone());
        if opened || before.key != self.list_key() || before.ids.is_empty() || before.ids == list {
            return;
        }
        // Positions moved under the highlight; the rows paint the selection.
        self.glide = None;
        let pos: HashMap<usize, usize> = list.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        // Where old slot `k` is now: the first old row from `k` on that is still listed.
        let remap = |k: usize| before.ids.get(k..).unwrap_or_default().iter().find_map(|id| pos.get(id).copied()).unwrap_or(list.len());
        for g in &mut self.ghosts {
            g.ix = remap(g.ix);
        }
        let (old_from, from) = before.anchor.map_or((0, 0), |(k, _)| (k, remap(k)));
        let old: HashSet<usize> = before.ids.iter().copied().collect();
        let arrived: Vec<(usize, usize)> = list.iter().enumerate().skip(from).filter(|(_, id)| !old.contains(id)).map(|(ix, &id)| (id, ix)).collect();
        let left: Vec<(usize, usize)> = before.ids.iter().enumerate().skip(old_from)
            .filter(|&(_, id)| !pos.contains_key(id) && !self.ghosts.iter().any(|g| g.id == *id))
            .map(|(k, &id)| (id, remap(k))).collect();
        // A row back before its exit finished: the real row replaces its ghost.
        self.ghosts.retain(|g| !arrived.iter().any(|&(id, _)| id == g.id));
        if arrived.len() + left.len() <= SETTLE_MAX {
            let at = Instant::now();
            self.ghosts.extend(left.into_iter().map(|(id, ix)| Ghost { id, ix, what: ARRIVE, at, dx: 0. }));
            // Entering rows are listed already, so none of these is among them.
            self.entering.extend(arrived.into_iter().map(|(id, ix)| Ghost { id, ix, what: ARRIVE, at, dx: 0. }));
        }
        if let Some((_, y)) = before.anchor {
            let top = self.row_layout(Instant::now()).y(from) - y;
            self.scroll.set_offset(gpui::point(px(0.), px(-top.max(0.))));
        }
    }

    // Ghosts and springs sit at indices in the list on screen, so they go when the list changes.
    fn clear_motion(&mut self) {
        self.message_menu = None;
        self.confirm_empty_trash = false;
        self.glide = None;
        self.ghosts.clear();
        self.entering.clear();
        self.spring = None;
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.toast.as_ref().is_some_and(|t| t.1) {
            if !self.task_undo.is_empty() { return self.undo_task(cx); }
        }
        if self.emptying_trash() { return; }
        let open = self.inbox.open;
        let members = self.inbox.batches.last().cloned().unwrap_or_default();
        let Some((what, id, ix)) = self.inbox.undo() else { return };
        let members_len = members.len();
        for member in members { self.unserver(what, member, cx); }
        self.inbox.regroup();
        let (id, ix) = if self.inbox.group { (self.inbox.current().unwrap_or(id), self.inbox.selected) } else { (id, ix) };
        self.toast = None;
        if members_len > 1 || matches!(what, Move::Read(_)) {
            self.clear_motion();
            self.reveal_row(self.inbox.selected);
            cx.notify();
        } else {
            self.come_back(what, id, ix, self.inbox.open != open, cx);
        }
    }

    /// The reverse motion of `what` for a row put back at `ix`, after undo or a failed move.
    fn come_back(&mut self, what: Move, id: usize, ix: usize, list_changed: bool, cx: &mut Context<Self>) {
        self.glide = None;
        // Undo goes back to the list the message left, as the reverse motion needs it on screen.
        if list_changed {
            self.swipe = Swipe::Idle;
            self.clear_motion();
        }
        self.ghosts.retain(|g| g.id != id);
        // Otherwise a finished spring on this row would hide the undo motion.
        self.spring = self.spring.filter(|s| s.0 != id);
        for g in &mut self.ghosts {
            if g.ix > ix {
                g.ix += 1;
            }
        }
        self.entering.push(Ghost { id, ix, what, at: Instant::now(), dx: 0. });
        // The row comes back where it was, which may be scrolled off, or in another list.
        if self.inbox.selected == ix {
            self.reveal_row(ix);
        }
        cx.notify();
    }

    /// Two-finger swipe on the list. Rows bubble first (GPUI paints child listeners after the
    /// parent's), so `under` already names the row when this runs.
    fn on_scroll(&mut self, e: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let under = self.under.take();
        // Line deltas come from a classic wheel: no phases and no horizontal gesture to follow.
        let ScrollDelta::Pixels(d) = e.delta else { return };
        // A mouse press owns the swipe; trackpad momentum must not move or release it.
        if self.drag.is_some() || self.resize.is_some() || self.overlay_open(cx) {
            return;
        }
        let before = self.swipe;
        match e.touch_phase {
            TouchPhase::Started => {
                // The list's own scroll listener runs first and already applied d.y.
                self.scroll_hold = (self.scroll.offset().y - d.y, false);
                // A new swipe starts neutral, not with the fade the last acted swipe never showed.
                self.tint = (None, None, self.tint.2);
                self.swipe = under.map_or(Swipe::Idle, Swipe::start);
                self.swipe.moved(d.x.into(), d.y.into());
            }
            // Momentum events after Ended also arrive as Moved; Idle ignores them, so none re-acts.
            TouchPhase::Moved => self.swipe.moved(d.x.into(), d.y.into()),
            TouchPhase::Ended => self.release(true, cx),
            // The system took the gesture (Mission Control, a lost touch): spring back, as Esc does.
            TouchPhase::Cancelled => self.release(false, cx),
        }
        tick_crossings(before, self.swipe);
        // A row under the fingers keeps the list still, as in native lists, until the next gesture.
        if matches!(self.swipe, Swipe::Row { .. }) {
            self.scroll_hold.1 = true;
        }
        if self.scroll_hold.1 {
            self.scroll.set_offset(gpui::point(self.scroll.offset().x, self.scroll_hold.0));
        }
        self.retint();
        if self.swipe != before {
            cx.notify();
        }
    }

    /// Mouse down on a row: maybe a click, maybe the start of a mouse swipe.
    fn press(&mut self, id: usize, at: Point<Pixels>) {
        self.tint = (None, None, self.tint.2);
        self.swipe = Swipe::start(id);
        self.drag = Some(at);
    }

    /// Pointer moves with the button down: the same state machine as a trackpad swipe.
    fn drag_to(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(last) = self.drag else { return };
        // The button came up where we did not see it: end the drag as a release.
        if e.pressed_button != Some(MouseButton::Left) {
            return self.drop_drag(cx);
        }
        self.drag = Some(e.position);
        let before = self.swipe;
        self.swipe.moved_with((e.position.x - last.x).into(), (e.position.y - last.y).into(), MOUSE_SLOP);
        // A drag that locks vertical, or a swipe carried onto the sidebar, picks the message up for a folder.
        // shortcut: GPUI starts its drag on the move after this one, so a release on the very move that
        // crosses onto the sidebar lands nowhere; fine while the sidebar's padding sits before its folders.
        let over_sidebar = f32::from(e.position.x) < self.sidebar_shown_w && self.panes.full_sidebar();
        let picked = match (before, self.swipe) {
            (Swipe::Undecided { id, .. }, Swipe::Scroll) => Some(id),
            (_, Swipe::Row { id, dx }) if over_sidebar => {
                self.swipe = Swipe::Scroll;
                self.spring = Some((id, dx, Instant::now()));
                Some(id)
            }
            _ => None,
        };
        // Only the full sidebar shows folders to drop on.
        if let Some(id) = picked.filter(|_| self.panes.full_sidebar()) {
            self.folder_drag = Some(id);
            // The drop moves the selection; an unselected row becomes it, as in Finder and Mail.
            if !self.inbox.is_selected(id) {
                if let Some(ix) = self.inbox.list().iter().position(|&i| i == id) { self.select(|inbox| inbox.select(ix), cx); }
            }
            cx.notify();
        }
        tick_crossings(before, self.swipe);
        self.retint();
        if self.swipe != before {
            cx.notify();
        }
    }

    fn mouse_swiping(&self) -> bool {
        self.drag.is_some() && matches!(self.swipe, Swipe::Row { .. })
    }

    /// Mouse up, inside the window or out: the same decision as lifting the fingers.
    fn drop_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            self.release(true, cx);
        }
    }

    /// A picked-up message lands on folder `f`: the same move as the palette's, with its undo.
    fn drop_on_folder(&mut self, f: usize, rows: &[usize], cx: &mut Context<Self>) {
        // Esc cancelled the drag; GPUI still carries it until the button comes up.
        if self.folder_drag.is_none() { return; }
        // The drop stops the mouse up before the root sees it, so end the press here.
        self.release(false, cx);
        // The keys changed the selection mid-drag: the card no longer names what would move.
        if self.inbox.selected_rows() != rows { return; }
        let accounts: HashSet<_> = self.inbox.selected_members().into_iter().map(|id| self.inbox.mail[id].account.clone()).collect();
        if accounts.len() > 1 {
            return self.notify("Select messages from one account to move to a folder", cx);
        }
        // The sidebar lists the open account's folders.
        let open = self.live.as_ref().and_then(|l| l.account()).map(|a| a.id.clone());
        if open.is_some_and(|open| accounts.iter().any(|a| *a != open)) {
            return self.notify("Choose a folder in the message's account", cx);
        }
        self.act(Move::Folder(f), cx);
    }

    /// Starts a short cross-fade when the move a release would make changes.
    fn retint(&mut self) {
        let to = match self.swipe {
            Swipe::Row { dx, .. } => reach(dx),
            _ => None,
        };
        if to != self.tint.1 {
            self.seq += 1;
            self.tint = (self.tint.1, to, self.seq);
        }
    }

    /// Fingers lift (`act`) or Esc (not `act`): past the threshold the row goes, else it springs back.
    fn release(&mut self, act: bool, cx: &mut Context<Self>) {
        // Esc mid-drag ends the drag too; the later mouse up then does nothing.
        self.drag = None;
        self.folder_drag = None;
        let Some((id, dx, what)) = self.swipe.end() else { return };
        self.retint();
        let ix = self.inbox.list().iter().position(|&i| i == id);
        match (what.filter(|_| act), ix) {
            (Some(what), Some(ix)) => self.act_at(ix, what, dx, cx),
            _ => self.spring = Some((id, dx, Instant::now())),
        }
        cx.notify();
    }

    /// Finished ghosts paint nothing; drop them, so the next render and `select` agree on the rows.
    fn prune(&mut self) {
        self.ghosts.retain(|g| g.at.elapsed() < SPRING);
        self.entering.retain(|g| g.at.elapsed() < SPRING);
        self.spring = self.spring.filter(|s| s.2.elapsed() < SPRING);
    }

    fn row_layout(&self, now: Instant) -> RowLayout {
        let mut changes: Vec<_> = self.ghosts.iter().map(|g| (g.ix, ROW_H * row_scale(g.progress(now)))).collect();
        for g in &self.entering {
            // Swipe and spring-back render at full height instead of playing the entry motion.
            if self.swipe.offset(g.id).is_some() || self.spring.is_some_and(|s| s.0 == g.id) {
                continue;
            }
            if let Some(ix) = self.inbox.list().iter().position(|&id| id == g.id) {
                changes.push((ix, ROW_H * (row_scale(1. - g.progress(now)) - 1.)));
            }
        }
        RowLayout { len: self.inbox.list().len(), headers: self.inbox.date_headers.iter().map(|h| h.0).collect(), changes }
    }

    fn reveal_row(&self, ix: usize) {
        let now = Instant::now();
        let y = self.row_layout(now).y(ix)
            + self.ghosts.iter().filter(|g| g.ix == ix).map(|g| ROW_H * row_scale(g.progress(now))).sum::<f32>();
        let top = -f32::from(self.scroll.offset().y);
        let height = f32::from(self.scroll.bounds().size.height);
        // Reserve the full row for Undo, even while it is still expanding.
        let top = if y < top { y } else { top.max(y + ROW_H - height) };
        self.scroll.set_offset(gpui::point(px(0.), px(-top.max(0.))));
    }

    fn select(&mut self, f: impl FnOnce(&mut Inbox), cx: &mut Context<Self>) {
        self.draft_open = None;
        let before = self.inbox.selected;
        f(&mut self.inbox);
        let ix = self.inbox.selected;
        // The toolbar More belongs to the message, or the selection, it opened on.
        if (ix != before || self.inbox.multi()) && self.message_menu == Some(polish::TOOLBAR_MENU) {
            self.message_menu = None;
        }
        if ix == before || self.inbox.multi() {
            self.glide = None;
            self.reveal_row(ix);
            self.near_end(cx);
            cx.notify();
            return;
        }
        self.prune();
        // While rows leave or come back, the rows paint the selection; a glide would start late.
        // Reduced motion: the highlight moves at once, so the rows paint it.
        self.glide = (!crate::motion::reduced() && self.ghosts.is_empty() && self.entering.is_empty()).then(|| {
            self.seq += 1;
            Glide::new(self.glide, self.row_layout(Instant::now()).y(before), self.row_layout(Instant::now()).y(ix), Instant::now(), self.seq)
        });
        self.reveal_row(ix);
        self.near_end(cx);
        cx.notify();
    }
}

/// p = 0 is a resting row, p = 1 is fully gone. Undo plays the same curve backwards.
fn away<E: Styled>(row: E, t: Theme, what: Move, p: f32, dx: f32) -> E {
    if p == 0. && dx == 0. {
        return row; // At rest: keep the selection background.
    }
    // Slide first, then close the gap. Padding shrinks too, or the row keeps 20 px.
    let scale = row_scale(p);
    let row = row
        .relative()
        .h(px(ROW_H * scale))
        .py(px(ROW_PAD * scale))
        .overflow_hidden()
        // The spring overshoots a little past 0 and 1; position follows it, opacity stops at the ends.
        .opacity((1. - p).clamp(0., 1.));
    // Opaque, so the colour of the move shows only where the row has left (see `with_behind`).
    let row = row.bg(t.subtle);
    match what {
        Move::Read(_) => row,
        // A move to a folder leaves like Done.
        Move::Inbox | Move::Done | Move::Folder(_) => row.left(px(dx + travel(p * 200.))),
        // Delete leaves the other way, at the same speed.
        Move::Delete => row.left(px(dx - travel(p * 200.))),
        // Towards Later in the sidebar: lift (shadow), shrink and move left.
        Move::Later if travel(1.) > 0. => row.left(px(dx - p * 80.)).w(relative(1. - 0.3 * p)).shadow_md(),
        Move::Later => row.left(px(dx)),
    }
}

/// The colour behind a row for the move it commits to, and the ink on it. `None`: short of a threshold.
fn swipe_colors(t: &Theme, what: Option<Move>) -> (Rgba, Rgba) {
    match what {
        None | Some(Move::Read(_)) => (t.sel, t.ink2),
        Some(Move::Inbox | Move::Done | Move::Folder(_)) => (t.swipe_done, t.accent_ink),
        Some(Move::Later) => (t.swipe_later, t.accent_ink),
        Some(Move::Delete) => (t.danger, t.accent_ink),
    }
}

/// What shows behind a moving row: the colour of `what`, and its icon on the side the row uncovers.
fn behind(t: Theme, what: Option<Move>, right: bool) -> Div {
    let (bg, ink) = swipe_colors(&t, what);
    let path = match what {
        Some(Move::Delete) => "icons/trash.svg",
        Some(Move::Later) => "icons/later.svg",
        Some(_) => "icons/done.svg",
        None if right => "icons/done.svg",
        None => "icons/later.svg",
    };
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .when(!right, |d| d.justify_end())
        .px(px(20.))
        .rounded(px(radius::CONTROL))
        .bg(bg)
        .child(icon(path, ink, 18.))
}

/// A row that leaves (or comes back) over the colour of its move, so E, L and ⌫ look like a swipe.
/// The colour fades with the row; at rest (p = 0) it is gone, as resting rows are not opaque.
fn with_behind(row: AnyElement, t: Theme, what: Move, p: f32) -> AnyElement {
    if what == ARRIVE {
        return row;
    }
    let right = !matches!(what, Move::Later | Move::Delete);
    div()
        .relative()
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(radius::CONTROL))
        .child(behind(t, Some(what), right).opacity(if p > 0. { (1. - p).max(0.) } else { 0. }))
        .child(row)
        .into_any_element()
}

/// Counts roll in from below when they change. The id holds the value, so a new value restarts it.
fn roll(el: Div, id: String) -> AnyElement {
    el.with_animation(ElementId::Name(id.into()), motion(), |el, d| {
        el.relative().top(px((1. - d) * travel(6.))).opacity(d)
    })
    .into_any_element()
}

/// A loading note that appears only when the wait outlasts `motion::CALM`, so fast loads never flash.
fn calm(el: Div, id: impl Into<ElementId>) -> AnyElement {
    el.with_animation(id, Animation::new(2 * crate::motion::CALM), |el, d| el.opacity(crate::motion::calm(d))).into_any_element()
}

/// Placeholder rows while a list's first read runs, shaped like message rows and fading down
/// the list. A slow pulse shows work; under reduced motion they stay still.
fn loading_rows(t: &Theme) -> Div {
    let bar = |w: f32, h: f32| div().w(gpui::relative(w)).h(px(h)).rounded(px(radius::KEY)).bg(t.line);
    let rows = div().flex().flex_col().children([0.42, 0.3, 0.5, 0.36, 0.46].into_iter().enumerate().map(|(i, w)| {
        // Lined up with a row's text: past the 7 px unread dot and its 6 px gap.
        div().h(px(ROW_H)).flex_shrink_0().flex().flex_col().justify_center().gap(px(8.)).pl(px(23.)).pr(px(10.))
            .opacity(1. - i as f32 * 0.18)
            .child(bar(w, 10.)).child(bar(w + 0.3, 10.)).child(bar(0.9, 8.)).child(bar(0.62, 8.))
    }));
    let rows = match crate::motion::reduced() {
        true => rows.into_any_element(),
        false => rows.with_animation("list-pulse", Animation::new(crate::theme::motion::PULSE).repeat(), |el, d| {
            el.opacity(0.7 + 0.3 * (std::f32::consts::TAU * d).cos())
        }).into_any_element(),
    };
    div().debug_selector(|| "list-loading".into()).child(rows)
}

/// Times, counts and other secondary labels: the system font with tabular figures, so digits
/// line up and a changing count never shifts its neighbours.
pub(crate) fn mono(text: impl Into<SharedString>, color: Rgba) -> Div {
    let mut el = div().text_size(px(size::SMALL)).text_color(color).child(text.into());
    el.text_style().get_or_insert_with(Default::default).font_features = Some(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])));
    el
}

pub(crate) fn icon(path: &'static str, color: Rgba, s: f32) -> gpui::Svg {
    let icon = svg().path(path).size(px(s)).flex_shrink_0().text_color(color);
    #[cfg(test)]
    let icon = icon.debug_selector(move || format!("icon-{path}"));
    icon
}

pub(crate) fn app_mark(size: f32) -> gpui::Img {
    // The app icon as the Dock shows it. Its plate fills 824 of 1024 px, so 20 px draws a ~16 px tile.
    // Named as embedded: GPUI would read the bare string "app-icon.png" as a URI host and fetch it.
    gpui::img(gpui::ImageSource::Resource(gpui::Resource::Embedded("app-icon.png".into())))
        .size(px(size))
        .flex_shrink_0()
}

/// One line that ends in "…" when it does not fit. GPUI's `truncate()` measures nowrap text once,
/// before the width is known, so it clips mid-glyph in flex rows; wrapping text clamped to one
/// line is measured again at its final width and gets the ellipsis.
pub(crate) trait OneLine: Styled + Sized {
    fn one_line(self) -> Self {
        self.line_clamp(1).text_ellipsis()
    }
}

impl<E: Styled> OneLine for E {}

/// Instant hover and press feedback; the arrow pointer follows the house controls.
/// `selected` rows keep their selection fill while pressed.
pub(crate) fn pressable(el: Stateful<Div>, t: &Theme, selected: bool) -> Stateful<Div> {
    let press = t.press;
    let ink = t.ink;
    el.when(!selected, |el| el.hover(move |s| s.bg(Rgba { a: press.a / 2., ..press }).text_color(ink)).active(move |s| s.bg(press)))
}

/// A push button. `fill`: the colour of a primary button; `None` is a borderless one that fills on hover. Shortcuts
/// live in the menus and the command palette, not on the button.
/// The title a page header shows, as on iOS and Android: Calendar's month, at the height of its buttons.
pub(crate) fn page_title(text: impl Into<SharedString>) -> Div {
    div().min_h(px(30.)).flex().items_center().font_family(font::DISPLAY).font_weight(FontWeight::BOLD).text_size(px(size::SUBJECT)).child(text.into())
}

/// The header every page starts with: the title at the left gutter, an optional quiet line under it, and the
/// page's actions, added with `.child`, at the right end. `lead` clears the window controls when the sidebar
/// does not cover them (`MainWindow::header_lead`). Top-aligned, so a title sits at one height with or without a
/// subtitle, and the actions meet its line.
pub(crate) fn page_header(lead: f32, title: impl IntoElement, subtitle: Option<AnyElement>) -> Div {
    div().debug_selector(|| "page-header".into()).h(px(HEADER_H)).flex_shrink_0().flex().items_start().pt(px(4.)).gap(px(8.))
        .pl(px(lead)).pr(px(PAGE_GUTTER))
        .child(div().debug_selector(|| "page-title".into()).flex_1().min_w(px(0.)).flex().flex_col().child(title).children(subtitle))
}

/// The keys a page answers to, bottom left on the gutter: "J K select · E done". Keys follow the platform.
pub(crate) fn hint_bar(t: &Theme, hints: &[(&[&str], &str)]) -> Div {
    let text = hints.iter()
        .map(|(keys, action)| format!("{} {action}", keys.iter().map(|k| crate::shortcuts::label(k)).collect::<Vec<_>>().join(" ")))
        .collect::<Vec<_>>().join(" · ");
    div().debug_selector(|| "hint-bar".into()).h(px(HINT_H)).flex_shrink_0().px(px(PAGE_GUTTER)).flex().items_center()
        .child(mono(text, t.ink2).font_family(font::MONO).one_line())
}

/// Every empty page and pane: an icon, a short title with a full stop and one quiet line, centred in the space
/// it is given, a little above the middle. It fades in once, calmly; a fade only, so reduced motion keeps it.
pub(crate) fn empty_state(t: &Theme, path: &'static str, title: &'static str, line: Option<&'static str>) -> Div {
    empty_state_sized(t, path, title, line, size::TITLE)
}

/// An empty state with a larger title: only the empty inbox, the goal of the app.
pub(crate) fn empty_state_sized(t: &Theme, path: &'static str, title: &'static str, line: Option<&'static str>, title_size: f32) -> Div {
    let content = div().flex().flex_col().items_center().text_center().gap(px(6.))
        .child(div().mb(px(10.)).child(icon(path, t.ink2, 32.)))
        .child(div().font_family(font::DISPLAY).font_weight(FontWeight::BOLD).text_size(px(title_size)).text_color(t.ink).child(title))
        .children(line.map(|line| div().text_color(t.ink2).child(line)))
        .with_animation(title, Animation::new(crate::theme::motion::EMPTY).with_easing(ease_out_quint()), |el, delta| el.opacity(delta));
    div().debug_selector(|| "empty-state".into()).flex_1().min_w(px(0.)).flex().flex_col().items_center().justify_center()
        .gap(px(12.)).px(px(PAGE_GUTTER)).pb(px(48.)).child(content)
}

/// The width of a form sheet (New event, an agent's request). Compose is wider: it is for writing.
pub(crate) const SHEET_W: f32 = 560.;

/// Where a sheet sits: centred across, its top edge at a fixed height, so a sheet that grows only grows down.
/// A row, not a column: in a column the sheet is a flex item, and the fields inside it lose their definite height.
pub(crate) fn sheet_layer() -> Div {
    div().absolute().inset_0().flex().justify_center().items_start().pt(px(SHEET_TOP))
}

/// How far below the window's top edge every sheet starts: clear of the page header.
pub(crate) const SHEET_TOP: f32 = 72.;

/// A sheet's title, after its Close button: the display face at the size of an empty state's title.
pub(crate) fn sheet_title(title: impl Into<SharedString>) -> Div {
    div().min_w(px(0.)).font_family(font::DISPLAY).font_weight(FontWeight::BOLD).text_size(px(size::TITLE)).child(title.into())
}

/// New message from any page, beside Search: in the sidebar's title row and the hidden sidebar's row (the rail has its own).
/// It opens the sheet as the palette's New message does; the C key only works on Mail, so the tip names none.
fn new_message_button(t: &Theme, cx: &mut Context<MainWindow>) -> Stateful<Div> {
    icon_button(t, "new-message", "icons/new-message.svg", "New message")
        .on_click(cx.listener(|this, _, window, cx| this.new_message(window, cx)))
}

impl MainWindow {
    /// The New message buttons. Not over the event editor: closing the sheet would take its focus.
    pub(super) fn new_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !(matches!(self.page, Page::Calendar) && self.week.editor.is_some()) { self.open_compose(false, window, cx); }
    }
}

pub(crate) fn button(t: &Theme, label: &'static str, fill: Option<Rgba>) -> Stateful<Div> {
    button_label(t, label, fill, None)
}

fn button_label(t: &Theme, label: &'static str, fill: Option<Rgba>, shortcut: Option<usize>) -> Stateful<Div> {
    let theme = *t;
    let base = div()
        .id(label).group("action")
        .debug_selector(move || label.into())
        .flex()
        .items_center()
        .h(px(28.))
        .px(px(12.))
        .rounded(px(radius::CONTROL))
        .text_size(px(size::BASE))
        .font_weight(FontWeight::MEDIUM)
        .gap(px(6.))
        .children(action_icon(label).filter(|_| shows_icon(label)).map(|path| action_glyph(t, path, fill)))
        .child(gpui::StyledText::new(label).with_highlights(shortcut.map(|ix| (ix..ix + 1, gpui::HighlightStyle {
            underline: Some(gpui::UnderlineStyle { thickness: px(1.), color: None, wavy: false }), ..Default::default()
        }))))
        .tooltip(move |_, cx| cx.new(|_| Tip(theme, if matches!(label, "Send" | "Sign in") {
            format!("{label} · {}", crate::shortcuts::submit().hint).into()
        } else { label.into() })).into());
    match fill {
        // A translucent tint would replace the fill, so a filled button dims a little instead.
        // The accent fill is the primary button: the solid token fill, not the pale dark-mode accent.
        Some(bg) if bg == t.accent => base.bg(t.accent_fill).text_color(t.accent_fill_ink).hover(|s| s.opacity(0.92)).active(|s| s.opacity(0.8)),
        Some(bg) => base.bg(bg).text_color(t.accent_ink).hover(|s| s.opacity(0.92)).active(|s| s.opacity(0.8)),
        None => pressable(base.text_color(t.ink), t, false),
    }
}

/// Text buttons are text, as macOS push buttons are. The message
/// actions keep theirs: they are the reading pane's toolbar, and its More menu shares the drawings.
pub(crate) fn shows_icon(label: &str) -> bool {
    matches!(label, "Reply" | "Reply all" | "Forward" | "Later" | "Done" | "Move" | "Move to Inbox" | "Mark unread" | "Mark read" | "Delete")
}

fn action_glyph(t: &Theme, path: &'static str, fill: Option<Rgba>) -> gpui::Svg {
    // GPUI's SVG paint path requires an explicit color on the SVG itself.
    icon(path, match fill { Some(bg) if bg == t.accent => t.accent_fill_ink, Some(_) => t.accent_ink, None => t.ink2 }, 16.)
        .when(fill.is_none(), |s| s.group_hover("action", |s| s.text_color(t.ink)))
}

#[cfg(test)]
mod icon_tests;

impl MainWindow {
    pub(crate) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        self.panes.notifications = !self.panes.notifications;
        self.save_panes(cx);
        cx.notify();
    }

    pub(crate) fn toggle_today_mail(&mut self, cx: &mut Context<Self>) {
        self.panes.today_mail = !self.panes.today_mail;
        self.save_panes(cx);
        cx.notify();
    }

    pub(crate) fn set_appearance(&mut self, appearance: crate::theme::Appearance, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.appearance = appearance;
        appearance.choose();
        // macOS: every window follows the app's appearance and redraws itself.
        #[cfg(target_os = "macos")]
        apply_appearance_later(cx);
        // shortcut: on Windows and Linux other open windows keep their theme until they reopen; refresh them when
        // those platforms ship.
        self.theme = Theme::for_appearance(window.appearance(), DEFAULT_ACCENT);
        self.save_panes(cx);
        cx.notify();
    }

    fn save_panes(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.preferences_path {
            panes::Writes::save(self.panes, path.clone(), cx);
        }
    }

    fn finish_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(resize) = self.resize.take() {
            if resize.moved {
                self.save_panes(cx);
            }
            cx.notify();
        }
    }

    fn resize_to(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let Some(resize) = self.resize.as_mut() else { return };
        if x == resize.start_x && !resize.moved { return; }
        resize.moved = true;
        self.panes = Panes { start_page: self.panes.start_page, appearance: self.panes.appearance, window: self.panes.window, ..resize.start_panes };
        let width = resize.start_width + f32::from(x - resize.start_x);
        let viewport = f32::from(window.viewport_size().width);
        match resize.divider {
            Divider::Sidebar => self.panes.resize_sidebar(width, viewport),
            Divider::List => self.panes.resize_list(width, viewport),
        }
        cx.notify();
    }

    fn divider(&self, divider: Divider, left: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(match divider { Divider::Sidebar => "sidebar-divider", Divider::List => "list-divider" })
            .absolute()
            .left(px(left))
            .top(px(8.))
            .bottom(px(8.))
            .w(px(6.))
            .occlude()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.release(false, cx);
                let viewport = f32::from(window.viewport_size().width);
                if e.click_count == 2 {
                    match divider {
                        Divider::Sidebar => {
                            this.panes.sidebar = SIDEBAR_DEFAULT;
                            this.panes.sidebar_hidden = false;
                            this.panes.sidebar_rail = false;
                        }
                        Divider::List => this.panes.list = default_list(viewport, this.sidebar_w),
                    }
                    this.resize = None;
                    this.save_panes(cx);
                } else {
                    this.resize = Some(Resize {
                        divider,
                        start_x: e.position.x,
                        start_width: match divider { Divider::Sidebar => this.sidebar_w, Divider::List => this.list_w },
                        start_panes: this.panes,
                        moved: false,
                    });
                }
                cx.notify();
            }))
    }

    /// Window listeners retain the drag when the pointer leaves the divider or the window.
    fn resize_events(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let resizing = self.resize.is_some();
        let on_move = cx.listener(|this, e: &MouseMoveEvent, window, cx| {
            if this.resize.is_some() {
                if e.pressed_button == Some(MouseButton::Left) {
                    this.resize_to(e.position.x, window, cx);
                } else {
                    this.finish_resize(cx);
                }
            }
        });
        let on_up = cx.listener(|this, e: &MouseUpEvent, window, cx| {
            if e.button == MouseButton::Left && this.resize.is_some() {
                this.resize_to(e.position.x, window, cx);
                this.finish_resize(cx);
            }
        });
        gpui::canvas(|_, _, _| (), move |_, _, window, _| {
            if resizing { window.set_window_cursor_style(CursorStyle::ResizeLeftRight); }
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() { on_move(e, window, cx); }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase.bubble() { on_up(e, window, cx); }
            });
        }).absolute().size(px(0.))
    }

    /// Mailboxes, folders and accounts: the full sidebar's Mail part, and the rail's popover.
    fn mail_nav(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        let heading = |label: &'static str| {
            div()
                .flex()
                .items_center()
                .px(px(10.))
                .pb(px(6.))
                .text_size(px(size::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.ink2)
                .child(div().flex_1().child(label))
        };
        let nav = |path, label, count, active| sidebar_nav(t, path, label, count, active, self.window_active, false);
        let accounts = self.accounts();
        let account = |ix: usize, a: &Account, active: bool| {
            pressable(div().id(("account", ix)), t, false)
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(40.))
                .px(px(10.))
                .rounded(px(radius::CONTROL))
                .child(
                    div()
                        .size(px(8.))
                        .flex_shrink_0()
                        .rounded_full()
                        .when(active, |d| d.bg(self.account_accent(ix)))
                        .when(!active, |d| d.border_1().border_color(t.ink2)),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .child(div().text_color(t.ink).font_weight(FontWeight::MEDIUM).one_line().child(a.short_label(&accounts)))
                        .when(a.label() != a.email, |d| d.child(div().text_size(px(size::SMALL)).text_color(t.ink2).one_line().child(a.email.clone()))),
                )
        };
        let current = self.live.as_ref().map_or(0, |live| live.current);
        let open_kind = |kind| matches!(self.page, Page::Mail) && self.inbox.open.is_some() && self.inbox.open == self.inbox.find_kind(kind);
        let mut account_rows = div().flex().flex_col().flex_shrink_0().gap(px(2.)).child(heading("Accounts"));
        for (i, a) in accounts.iter().enumerate() {
            account_rows = account_rows.child(div().flex().flex_col()
                .child(account(i, a, i == current).on_click(cx.listener(move |this, _, _, cx| this.switch_account(i, cx))))
                .children(self.reauth_control(i, "account-reauth", cx)));
        }
        div().flex().flex_col().gap(px(2.))
            .child(self.mailbox_row(0, cx))
            .child(nav("icons/later.svg", "Later", Some(self.inbox.later), open_kind(Kind::Later))
                .on_click(cx.listener(|this, _, _, cx| if matches!(this.page, Page::Mail | Page::Drafts) {
                    // Like Inbox: Later holds every account, so it opens without an account filter.
                    this.inbox.account_filter = None;
                    this.open_kind(Kind::Later, cx);
                })))
            .child(self.mailbox_row(2, cx))
            .child(self.mailbox_row(1, cx))
            .child(nav("icons/edit-draft.svg", "Drafts", Some(self.draft_rows.len()), matches!(self.page, Page::Drafts))
                .debug_selector(|| "nav-Drafts".into())
                .on_click(cx.listener(|this, _, window, cx| this.show_drafts(window, cx))))
            .child(nav("icons/trash.svg", "Trash", None, open_kind(Kind::Trash)).on_click(cx.listener(|this, _, _, cx| if matches!(this.page, Page::Mail | Page::Drafts) { this.open_kind(Kind::Trash, cx); })))
            .child(self.folder_group(heading("Folders"), cx).mt(px(18.)).flex_shrink_0().max_h(px(FOLDERS_MAX)))
            .child(account_rows.mt(px(18.)))
    }

    /// The Mail section's count: unread in the inbox.
    fn mail_unread(&self) -> usize {
        if self.live.is_none() { self.inbox.items.iter().filter(|&&id| self.inbox.mail[id].unread).count() } else { self.today.unread }
    }

    /// Which footer row is lit: (AI Agents, Settings). With its own row, AI Agents lights that row instead of Settings.
    fn footer_active(&self) -> (bool, bool) {
        let in_agents = self.agents.sidebar && matches!(&self.page, Page::Settings(Some(id)) if id == crate::settings::agents::AGENTS);
        (in_agents, matches!(self.page, Page::Settings(_)) && !in_agents)
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        let active_icon = if self.window_active { t.sel_icon } else { t.ink2 };
        let on_mail = matches!(self.page, Page::Mail | Page::Drafts);
        let fade = self.sidebar_fade.map(|at| ease_out_quint()((at.elapsed().as_secs_f32() / MOTION.as_secs_f32()).min(1.))).unwrap_or(1.);
        let show_mail = on_mail || self.sidebar_fade.is_some();
        let unread = self.mail_unread();
        let (in_agents, in_settings) = self.footer_active();
        let footer = |id: &'static str, path: &'static str, label: &'static str, active: bool| {
            pressable(div().id(id).group(id), t, active)
                .flex()
                .flex_shrink_0()
                .debug_selector(move || id.into())
                .items_center()
                .h(px(SIDEBAR_ROW))
                .px(px(10.))
                .rounded(px(radius::CONTROL))
                .text_color(t.ink)
                .when(active, |d| d.bg(t.sel))
                .gap(px(8.)).child(icon(path, if active { active_icon } else { t.ink2 }, 16.)
                    .when(!active, |icon| icon.group_hover(id, { let ink = t.ink; move |s| s.text_color(ink) })))
                .child(div().flex_1().child(label))
        };

        div()
            .debug_selector(|| "sidebar".into())
            .w(px(self.sidebar_w))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            .px(px(12.))
            .pb(px(14.))
            // The title-bar row, y 11..39: the traffic lights and the sidebar button on the left (macOS), search on the right.
            // Elsewhere the same row tops the sidebar. The sidebar button floats above it (`sidebar_button`).
            .pt(px(if cfg!(target_os = "macos") { 11. } else { 12. }))
            // No tab stop: Tab would leave Compose's field cycle. ⌘K and the menu are the keyboard route.
            // 2 pt into the sidebar's padding. New message is the Mail header's create action, with ⌘N.
            .child(div().flex().flex_shrink_0().justify_end().mr(px(-2.))
                .child(icon_button(t, "search", "icons/search.svg", crate::shortcuts::tip("Search", "secondary-k"))
                    // The same action as ⌘K and the menu, so all three open it on the same pages.
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx))))
            .child(div().id("sidebar-content").flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.sidebar_scroll).flex().flex_col().gap(px(20.))
                .child(div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_shrink_0()
                    .children(SECTIONS.iter().enumerate().map(|(ix, &(label, path))| {
                        let active = matches!((&self.page, ix), (Page::Home, 0) | (Page::Mail | Page::Drafts, 1) | (Page::Calendar, 2) | (Page::Todo, 3));
                        let (theme, tip) = (*t, section_tip(ix));
                        // No ⌘ keys on the rows; the tooltip still names them.
                        sidebar_nav(t, path, label, None, active, self.window_active, true).debug_selector(move || format!("section-{ix}"))
                            // A quiet number, as on every other row; no filled pill. Under Mail, Inbox shows the same number.
                            .when(ix == 1 && unread > 0 && !show_mail, |d| d.child(roll(
                                mono(unread.to_string(), t.ink2).debug_selector(|| "mail-unread-badge".into()), format!("mail-{unread}"))))
                            .tooltip(move |_, cx| cx.new(|_| Tip(theme, tip.clone())).into())
                            .on_click(cx.listener(move |this, _, window, cx| this.show_section(ix, window, cx)))
                    })))
                .when(show_mail, |d| d.child(self.mail_nav(cx).id("mail-sidebar").debug_selector(|| "mail-sidebar".into())
                    .opacity(if on_mail { fade } else { 1. - fade })
                    .capture_any_mouse_down(cx.listener(|this, _, _, cx| { if !matches!(this.page, Page::Mail | Page::Drafts) { cx.stop_propagation(); } }))
                    .capture_any_mouse_up(cx.listener(|this, _, _, cx| { if !matches!(this.page, Page::Mail | Page::Drafts) { cx.stop_propagation(); } })))))
            .child(div().flex().flex_col().flex_shrink_0().gap(px(2.))
                .when(self.agents.sidebar, |d| d.child(footer("ai-agents", "icons/connect.svg", "AI Agents", in_agents)
                    // A quiet number of connected agents, as on the mailbox rows.
                    .when(self.agents.active() > 0, |d| d.child(mono(self.agents.active().to_string(), t.ink2)))
                    .on_click(cx.listener(|this, _, window, cx| this.open_agents(window, cx)))))
                .child(footer("settings", "icons/settings.svg", "Settings", in_settings)
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))))
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_open(cx) { return; }
        let input = self.folder_name.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new(window, cx).placeholder("Folder name").bordered());
            cx.subscribe_in(&input, window, |this, input, event: &TextInputEvent, window, cx| {
                match event {
                    TextInputEvent::Enter => {
                        let name = input.read(cx).text().trim().to_string();
                        if let Err(e) = this.create_folder(&name, cx) {
                            this.notify(e, cx);
                            return;
                        }
                    }
                    TextInputEvent::Escape => {}
                    TextInputEvent::Changed => return,
                }
                this.folder_name = None;
                window.focus(&this.focus);
                cx.notify();
            }).detach();
            input
        });
        window.focus(&gpui::Focusable::focus_handle(input, cx));
        cx.notify();
    }

    /// The "Folders" group: the nav row style, subfolders indented, "N more" past six rows.
    fn folder_group(&self, heading: Div, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        let all = &self.inbox.folders;
        let row = |id: ElementId, active: bool| {
            polish::mailbox_style(div().id(id), t, active).flex().flex_shrink_0().items_center().gap(px(8.)).h(px(SIDEBAR_ROW)).px(px(10.)).rounded(px(radius::CONTROL))
        };
        // A plain plus in a 20 px button: the heading is small text, so a folder glyph at full size outweighed it.
        // The glyph ends where the row counts and chevrons end. Folder controls stop their click, so the rail's
        // popover stays open around them.
        let add = icon_button(t, "add-folder", "icons/plus.svg", "New folder").size(px(20.)).mr(px(-2.))
            .on_click(cx.listener(|this, _, window, cx| { cx.stop_propagation(); this.new_folder(window, cx) }));
        #[cfg(test)]
        let add = add.debug_selector(|| "add-folder".into());
        let group = div().flex().flex_col().min_h(px(0.)).gap(px(2.)).child(heading.flex_shrink_0().child(add))
            .children(self.folder_name.as_ref().map(|input| div().flex_shrink_0().px(px(10.)).child(input.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())));
        if !all.iter().any(Folder::listed) {
            let new = row("new-folder".into(), false).text_color(t.ink2).child(icon("icons/new-folder.svg", t.ink2, 16.)).child("New folder")
                .on_click(cx.listener(|this, _, window, cx| { cx.stop_propagation(); this.new_folder(window, cx) }));
            #[cfg(test)]
            let new = new.debug_selector(|| "new-folder".into());
            return group.when(self.folder_name.is_none(), |group| group.child(new));
        }
        let rows = folders::tree(all, false);
        let shown = folders::shown(rows.len(), self.all_folders);
        let sel = t.sel;
        let mut list = div().id("folder-rows").flex().flex_col().min_h(px(0.)).gap(px(2.))
            .overflow_y_scroll().track_scroll(&self.folder_scroll);
        for &(f, depth) in &rows[..shown] {
            let unread = self.inbox.unread(f);
            let active = matches!(self.page, Page::Mail) && self.inbox.open == Some(f);
            let color = if active { t.accent } else if unread > 0 { t.ink } else { t.ink2 };
            let chevron = folders::has_children(all, f).then(|| {
                let path = if all[f].open { "icons/chevron.svg" } else { "icons/chevron-right.svg" };
                icon_button(t, "folder-disclosure", path, if all[f].open { "Collapse folder" } else { "Expand folder" }).id(("chevron", f)).size(px(16.))
                    .debug_selector(move || format!("folder-{f}-chevron"))
.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.inbox.folders[f].open ^= true;
                    cx.notify();
                }))
            });
            list = list.child(
                row(("folder", f).into(), active)
                    .debug_selector(move || format!("folder-{f}"))
                    // Top-level icons line up with Inbox; each level adds one icon width.
                    .pl(px(10. + 16. * depth as f32))
                    .text_color(color)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_box(Some(f), cx)))
                    // The open folder is no target: a move there changes nothing.
                    .when(!active, |d| d.drag_over::<DragMail>(move |s, _, _, _| s.bg(sel))
                        .on_drop(cx.listener(move |this, drag: &DragMail, _, cx| this.drop_on_folder(f, &drag.rows, cx))))
                    .child(icon("icons/folder.svg", color, 16.))
                    .child(div().flex_1().min_w(px(0.)).one_line()
                        .debug_selector(move || format!("folder-{f}-{}", if active { "accent" } else { "idle" }))
                        .child(all[f].name.clone()))
                    // A zero count is calm: no number at all.
                    .when(unread > 0, |d| d.child(roll(mono(unread.to_string(), t.ink2), format!("folder-{f}-{unread}"))))
                    // Trailing, as on Sent and Done: 6 px right padding puts the centre on a one-digit count's.
                    // A negative margin here collapsed the label to a few letters.
                    .when(chevron.is_some(), |d| d.pr(px(6.)))
                    .children(chevron.map(|c| div().flex_shrink_0().child(c))),
            );
        }
        if shown < rows.len() {
            list = list.child(
                row("folders-more".into(), false)
                    .text_color(t.ink2)
                    .child(icon("icons/chevron.svg", t.ink2, 16.))
                    .child(format!("{} more", rows.len() - shown))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.all_folders = true;
                        cx.notify();
                    })),
            );
        }
        group.child(list)
    }

    fn message_list(&self, height: f32, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        // The focused list in the active window selects in the accent with white text; otherwise grey.
        let (sel_bg, sel_ink, sel_ink2, dot) = if self.list_focused {
            let white = gpui::rgb(0xFFFFFF);
            (t.sel_focus, white, Rgba { a: 0.85, ..white }, white)
        } else {
            (t.sel, t.ink, t.ink2, t.accent)
        };
        // `bg`: paints the selection fill; `on_sel`: text colours for a row on the selection fill.
        // Unread is a dot and a semibold sender; the sender truncates, so nothing beside it moves.
        let accounts = self.accounts();
        let row = |id: usize, bg: bool, on_sel: bool| {
            let m = &self.inbox.mail[id];
            let members = self.inbox.members(id);
            let unread = members.iter().any(|&id| self.inbox.mail[id].unread);
            let (ink, ink2) = if on_sel { (sel_ink, sel_ink2) } else { (t.ink, t.ink2) };
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .h(px(ROW_H))
                .gap(px(ROW_GAP))
                .px(px(10.))
                .py(px(ROW_PAD))
                .rounded(px(radius::CONTROL))
                .text_color(ink)
                .when(bg, |d| d.bg(sel_bg))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().size(px(7.)).flex_shrink_0().rounded_full().when(unread, |d| d.bg(if on_sel { dot } else { t.accent })))
                        .when(accounts.len() > 1, |d| d.child(div().w(px(3.)).h(px(14.)).rounded(px(radius::KEY)).flex_shrink_0()
                            .bg(self.account_accent(accounts.iter().position(|a| a.id == m.account).unwrap_or(0)))
                            .debug_selector(move || format!("account-bar-{id}"))))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .one_line()
                                .when(unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(m.from.clone()),
                        )
                        .when(members.len() > 1, |d| d.child(mono(members.len().to_string(), ink2).px(px(5.)).rounded(px(radius::CONTROL))
                            // White text on the accent needs no chip.
                            .when(!(on_sel && self.list_focused), |d| d.bg(t.bg))))
                        .child(mono(m.time.clone(), ink2)),
                )
                .child(div().pl(px(13.)).one_line().child(m.subject.clone()))
                .child(
                    div()
                        .pl(px(13.))
                        .text_size(px(size::SNIPPET))
                        .text_color(ink2)
                        .line_clamp(SNIPPET_LINES)
                        .text_ellipsis()
                        .child(m.snippet.clone()),
                )
        };
        let theme = self.theme;
        let now = Instant::now();
        let layout = self.row_layout(now);
        let top = (-f32::from(self.scroll.offset().y)).clamp(0., (layout.bottom() + LIST_PAD - height).max(0.));
        self.scroll.set_offset(gpui::point(px(0.), px(-top)));
        let visible = layout.visible(top, height);
        let ghosts_at = |ix: usize| {
            self.ghosts.iter().filter(move |g| g.ix == ix).map(move |g| {
                let (what, dx) = (g.what, g.dx);
                let p = g.progress(now);
                let el = away(row(g.id, false, false), theme, what, p, dx).into_any_element();
                with_behind(el, theme, what, p)
            })
        };
        // The selection highlight glides between rows while nothing else moves the list.
        let gliding = self.glide.filter(|_| !self.inbox.multi() && self.inbox.chosen.is_none() && self.ghosts.is_empty() && self.entering.is_empty());
        // One reading of the clock per frame: the highlight, its copies below and the row colours
        // agree. Each with_animation would start when its element first appears instead.
        let (landed, fill_y) = gliding.map_or((true, 0.), |g| (g.landed(now), g.y(now)));
        let mut rows: Vec<AnyElement> = vec![match gliding {
            // First child, so it paints under the rows.
            Some(g) => {
                let fill = div()
                    .absolute()
                    .top(px(fill_y))
                    .left(px(LIST_INSET))
                    .right(px(LIST_INSET))
                    .h(px(ROW_H))
                    .rounded(px(radius::CONTROL))
                    .bg(sel_bg);
                // This render places the highlight; the animation only asks for the next frame. It
                // repeats until a render sees the glide land, so a late frame cannot end it early.
                match landed {
                    true => fill.into_any_element(),
                    false => fill.with_animation(("glide", g.seq), Animation::new(g.dur).repeat(), |el, _| el).into_any_element(),
                }
            }
            None => div().into_any_element(),
        }];
        let dragging = self.mouse_swiping();
        // White text waits for the gliding fill to arrive; until then its copies below show it.
        let spacer = |height| div().flex_shrink_0().h(px(height)).into_any_element();
        rows.push(spacer(layout.y(visible.start) - LIST_PAD - if layout.headers.contains(&visible.start) { polish::GROUP_H } else { 0. }));
        for i in visible.clone() {
            let id = self.inbox.list()[i];
            if let Some((_, label)) = self.inbox.date_headers.iter().find(|h| h.0 == i) {
                // shortcut: headers scroll with virtual rows; add sticky positioning when the virtualizer supports it directly.
                rows.push(div().h(px(polish::GROUP_H)).flex_shrink_0().flex().items_center().px(px(10.))
                    .child(home::label(&t, label.clone()))
                    .debug_selector(move || format!("date-group-{i}")).into_any_element());
            }
            rows.extend(ghosts_at(i));
            let selected = self.inbox.is_selected(id);
            // A row under the fingers or springing back paints its own fill and gets no copy.
            let moving = self.swipe.offset(id).is_some() || self.spring.is_some_and(|s| s.0 == id);
            // Adjacent selected rows join into one block, as in Finder and Mail: only its outer corners round.
            let list = self.inbox.list();
            let joined_above = selected && !layout.headers.contains(&i) && i > 0 && self.inbox.is_selected(list[i - 1]);
            let joined_below = selected && !layout.headers.contains(&(i + 1)) && list.get(i + 1).is_some_and(|&next| self.inbox.is_selected(next));
            let el = row(id, selected && gliding.is_none(), selected && (landed || moving))
                .when(joined_above, |d| d.rounded_t(px(0.)))
                .when(joined_below, |d| d.rounded_b(px(0.)))
                .id(("row", id))
                // Arrow at rest, as in native lists.
                // Every row, not only the dragged one: the topmost hovered row's cursor wins.
                .when(dragging, |d| d.cursor(CursorStyle::ClosedHand))
                // A double-click opens the message in its own window instead of starting a swipe.
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| match e.click_count {
                    2 => {
                        this.select(|inbox| inbox.select(i), cx);
                        this.open_popout(window, cx);
                    }
                    _ => this.press(id, e.position),
                }))
                // Runs before the window's mouse up ends the drag: a dragged row is not a click.
                .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                    if this.swipe.offset(id).is_none() {
                        window.focus(&this.focus);
                        let modifiers = e.modifiers();
                        this.select(|inbox| inbox.click(i, modifiers.shift, modifiers.secondary()), cx)
                    }
                }))
                .on_scroll_wheel(cx.listener(move |this, _, _, _| this.under = Some(id)))
                .when(self.folder_drag == Some(id), |d| {
                    let rows = self.inbox.selected_rows();
                    let subject = rows.first().map_or_else(|| self.inbox.mail[id].subject.clone(), |&r| self.inbox.mail[r].subject.clone());
                    let drag = DragMail { subject: subject.into(), rows, theme: *t, offset: Point::default() };
                    d.on_drag(drag, |drag, offset, _, cx| cx.new(|_| DragMail { offset, ..drag.clone() }))
                });
            #[cfg(test)]
            let el = el.debug_selector(move || format!("row-{id}"));
            // Under the fingers the row follows dx; after a short swipe it springs back from it.
            let spring_back = self.spring.filter(|s| s.0 == id).map(|(_, dx, at)| (dx, Some(at)));
            if let Some((dx, at)) = self.swipe.offset(id).map(|dx| (dx, None)).or(spring_back) {
                // Opaque, so the action behind shows only where the row has moved away.
                let el = el.relative().bg(if selected { sel_bg } else { t.subtle });
                let p = at.map_or(0., |at| spring(now.saturating_duration_since(at).as_secs_f32() / SPRING.as_secs_f32()));
                let el = el.left(px(dx * (1. - p)));
                // The colour of the move the row would make, cross-faded from the last one so a
                // change of state never cuts hard. The row itself never waits for it.
                let (from, to, tint) = self.tint;
                rows.push(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .rounded(px(radius::CONTROL))
                        .child(behind(theme, from, dx >= 0.))
                        .child(behind(theme, to, dx >= 0.).with_animation(
                            ("tint", tint),
                            Animation::new(TINT_FADE).with_easing(ease_out_quint()),
                            |el, d| el.opacity(d),
                        ))
                        .child(el)
                        .into_any_element(),
                );
                continue;
            }
            rows.push(match self.entering.iter().find(|g| g.id == id) {
                Some(g) => {
                    let what = g.what;
                    let p = 1. - g.progress(now);
                    let el = away(el, theme, what, p, 0.).into_any_element();
                    with_behind(el, theme, what, p)
                }
                // Selection keeps its fill under the pointer.
                None => {
                    let press = t.press;
                    el.when(!selected, |el| el.hover(move |s| s.bg(Rgba { a: press.a / 2., ..press })).active(move |s| s.bg(press))).into_any_element()
                }
            });
        }
        if visible.end == layout.len {
            rows.extend(ghosts_at(layout.len));
        }
        rows.push(spacer(if visible.end == layout.len { 0. } else { layout.bottom() - layout.y(visible.end) + if layout.headers.contains(&visible.end) { polish::GROUP_H } else { 0. } }));
        // The eased fill reaches the selected row long before the glide ends, but row text turns
        // white only then, and the row it leaves turns dark at once. Until it lands, copies of the
        // rows it crosses, in selection colours, show through the fill, clipped to each row: text
        // keeps its contrast wherever the fill is. Only rows near the viewport, as above.
        if let Some(g) = gliding.filter(|_| !landed) {
            // The fill starts on one row, or across two after a glide was cut short.
            let from = layout.index_at(g.from) as isize;
            let sel = self.inbox.selected as isize;
            let (lo, hi) = (from.min(sel).max(visible.start as isize), (from + 1).max(sel).min(visible.end as isize - 1));
            for ix in (lo..=hi).map(|i| i as usize) {
                let Some(&id) = self.inbox.list().get(ix) else { continue };
                // A row under the fingers moves sideways; a copy would stay put over it.
                if self.swipe.offset(id).is_some() || self.spring.is_some_and(|s| s.0 == id) {
                    continue;
                }
                let y = layout.y(ix);
                let ink = row(id, false, true)
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(y - fill_y));
                let fill = div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .h(px(ROW_H))
                    .rounded(px(radius::CONTROL))
                    .overflow_hidden()
                    .bg(sel_bg)
                    .top(px(fill_y - y))
                    .child(ink);
                rows.push(
                    div()
                        .absolute()
                        .top(px(y))
                        .left(px(LIST_INSET))
                        .right(px(LIST_INSET))
                        .h(px(ROW_H))
                        .overflow_hidden()
                        .child(fill)
                        .into_any_element(),
                );
            }
        }
        let loading = self.inbox.list().is_empty() && self.list_loading();
        if loading { rows.push(calm(loading_rows(t), "list-loading")); }

        let two_rows = self.list_header_two_rows();
        let filter = div().debug_selector(|| "list-filter".into())
            // Light has no surface darker than the list, so the line colour sets off the white choice.
            .flex().p(px(2.)).rounded(px(radius::CONTROL)).bg(if t.dark { t.bg } else { t.line })
            .border_1().border_color(t.line).text_size(px(size::SMALL))
            .children([("All", false, "filter-all"), ("Unread", true, "filter-unread")].into_iter().map(|(label, unread, id)| {
                let control = pressable(div().id(id).group(id), t, false)
                    .h(px(22.)).px(px(10.)).flex().items_center().gap(px(6.)).rounded(px(6.))
                    .child(icon(if unread { "icons/unread.svg" } else { "icons/filter-all.svg" }, if self.inbox.unread_only == unread { t.ink } else { t.ink2 }, 16.)
                        .group_hover(id, { let ink = t.ink; move |s| s.text_color(ink) }))
                    .when(self.inbox.unread_only == unread, |d| d.bg(t.raised))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.filter_unread(unread, cx)));
                #[cfg(test)]
                let control = control.debug_selector(move || id.into());
                control
            }));

        // Title and subtitle as in a macOS toolbar: a quiet sync status. No count: beside "synced" it read as mail left to sync.
        let subtitle = if self.confirm_empty_trash && self.inbox.open_kind() == Some(Kind::Trash) {
            "Delete all permanently?".to_string()
        } else {
            let fallback = if loading { "Loading…" } else { "" };
            self.sync_state().map_or_else(|| fallback.into(), String::from)
        };
        div()
            .debug_selector(|| "list-pane".into())
            .relative()
            .w(px(self.list_w))
            .mb(px(PANEL_EDGE))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child({
                let header = page_header(self.header_lead, page_title(self.list_title()).one_line(), Some(div().id("sync-status").flex().items_center().gap(px(6.))
                        // The sync button spins while a sync runs; the cloud shows only when one fails.
                        .when(self.sync_icon() == "icons/cloud-failed.svg", |d| d.child(icon(self.sync_icon(), t.ink2, 16.)))
                        .child(mono(subtitle, t.ink2).debug_selector(|| "list-subtitle".into()).one_line())
                        // A failed sync says why on hover and tries again on click.
                        .when_some(self.sync_error(), |d, error| {
                            let theme = *t;
                            let tip: SharedString = format!("{}. Click to try again.", error.trim_end_matches('.')).into();
                            d.cursor_pointer()
                                .tooltip(move |_, cx| cx.new(|_| Tip(theme, tip.clone())).into())
                                .on_click(cx.listener(|this, _, _, cx| { this.sync_now(); cx.notify(); }))
                        }).into_any_element()))
                    .h(px(self.list_header_height() - if two_rows { LIST_CONTROLS_ROW } else { 0. }));
                let controls = div().flex().items_center().gap(px(8.)).child(if self.inbox.open_kind() == Some(Kind::Trash) {
                        let controls = div().flex().gap(px(8.));
                        if self.emptying_trash() {
                            controls.child(mono("Emptying…", t.ink2))
                        } else if !self.can_empty_trash() {
                            controls.child(calm(mono("Updating…", t.ink2), "trash-updating"))
                        } else if self.confirm_empty_trash {
                            controls
                                .child(button(t, "Cancel", None).on_click(cx.listener(|this, _, _, cx| { this.confirm_empty_trash = false; cx.notify(); })))
                                .child(button(t, "Delete all", Some(t.danger)).on_click(cx.listener(|this, _, _, cx| this.empty_trash(cx))))
                        } else {
                            controls.child(button(t, "Empty Trash", None).on_click(cx.listener(|this, _, _, cx| { this.confirm_empty_trash = this.can_empty_trash(); cx.notify(); })))
                        }
                    } else { filter })
                    // Sync, then the create action, which ends the header as on every page. Icons: Done is the reading pane's one filled button.
                    .child(div().flex().items_center().gap(px(8.))
                        .child(glyph_button(t, "sync-now", sync_glyph(t, self.syncing()), crate::shortcuts::tip("Sync now", "shift-secondary-n"))
                            .on_click(cx.listener(|this, _, _, cx| { this.sync_now(); cx.notify(); })))
                        .when(self.inbox.open_kind() != Some(Kind::Trash), |d| d.child(new_message_button(t, cx).debug_selector(|| "New message".into()))));
                // A narrow list, or one beside the window controls, keeps its title and count on the first row and
                // moves the filter and the create action to a second.
                if two_rows {
                    div().flex().flex_col().flex_shrink_0().child(header)
                        .child(controls.h(px(LIST_CONTROLS_ROW)).flex_shrink_0().px(px(PAGE_GUTTER)).justify_between())
                } else { header.child(controls) }
            })
            .child(
                {
                    let mut list = div()
                        .id("rows")
                        .h(px(height))
                        .flex_shrink_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .flex()
                        .flex_col()
                        .py(px(LIST_PAD))
                        .px(px(LIST_INSET))
                        .on_scroll_wheel(cx.listener(|this, e, _, cx| this.on_scroll(e, cx)))
                        .children(rows);
                    // A sideways swipe must never scroll the list vertically by its x delta.
                    list.style().restrict_scroll_to_axis = Some(true);
                    list
                },
            )
            // The modifier chip takes the hint bar's place while it shows.
            .child(hint_bar(t, &[(&["j", "k"], "select"), (&["e"], "done"), (&["l"], "later"), (&["r"], "reply")])
                .when(self.hints.visible, |d| d.opacity(0.)))
            .when(self.hints.visible, |d| d.child(self.hint_chip()))
    }

    fn list_header_height(&self) -> f32 {
        HEADER_H + if self.list_header_two_rows() { LIST_CONTROLS_ROW } else { 0. }
    }

    /// The title, its count, the filter and the create action need about this much on one row.
    /// The Empty Trash question needs the first row for itself.
    fn list_header_two_rows(&self) -> bool {
        self.confirm_empty_trash && self.inbox.open_kind() == Some(Kind::Trash)
            || self.list_w - self.header_lead_max - PAGE_GUTTER < LIST_HEADER_ONE_ROW
    }

    /// The list on screen, for its header and the window title.
    fn list_title(&self) -> SharedString {
        if self.inbox.open_kind() == Some(Kind::Trash) { return "Trash".into(); }
        self.inbox.open.map_or("Inbox".into(), |f| self.inbox.folders[f].name.clone().into())
    }

    pub(super) fn toggle_conversations(&mut self, cx: &mut Context<Self>) {
        self.panes.group_conversations = !self.panes.group_conversations;
        self.inbox.group = self.panes.group_conversations;
        self.inbox.regroup();
        self.clear_motion();
        self.reading_thread = None;
        self.save_panes(cx);
        self.reload(cx);
        cx.notify();
    }

    fn reading_pane(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        if self.inbox.multi() { return self.selection_pane(cx); }
        let Some(id) = self.inbox.single() else {
            // Nothing to say before the list is known.
            if self.inbox.list().is_empty() && self.list_loading() { return div().flex_1(); }
            let more = self.has_more();
            // An empty inbox is the goal; an empty Later, Sent, Done or Trash says what lands there, as on iOS and Android.
            let mailbox = (!self.inbox.unread_only && self.inbox.list().is_empty()).then(|| match self.inbox.open {
                None => Some(("icons/inbox.svg", "Nothing left.", "Not too much. Not too little. Just right.")),
                Some(_) => self.inbox.open_kind().and_then(Kind::empty),
            }).flatten();
            let (path, title, line) = match (mailbox, self.inbox.unread_only, more) {
                (Some((path, title, line)), _, _) => (path, title, Some(line)),
                // A Cmd- or Ctrl-click can clear the selection of a mailbox that still has mail.
                _ if !self.inbox.list().is_empty() => ("icons/mail.svg", "No message selected.", None),
                (None, false, _) => ("icons/inbox.svg", "No messages.", None),
                (None, true, true) => ("icons/unread.svg", "No unread messages in loaded mail.", None),
                (None, true, false) => ("icons/unread.svg", "No unread messages.", None),
            };
            let inbox_zero = mailbox.is_some() && self.inbox.open.is_none();
            let title_size = if inbox_zero { size::SUBJECT } else { size::TITLE };
            return empty_state_sized(t, path, title, line, title_size).debug_selector(|| "empty-mailbox".into())
                .when(self.inbox.unread_only && more, |d| d.child(button(t, "Load more", None)
                    .on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))));
        };
        let m = &self.inbox.mail[id];
        let trash = self.inbox.open_kind() == Some(Kind::Trash);
        let this = cx.entity().downgrade();
        let on_download = move |command, _: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.download(command, cx)).ok();
        };
        // HTML mail: the web view covers only the body. While an overlay hides it, a picture of the
        // page stands in; the text shows only where there is no picture (Windows, a page not yet shown).
        let web = html::supported() && m.html.is_some();
        let text = !web || self.web.failed || (self.message_menu.is_some() || self.palette.is_some() || self.compose.is_some()) && self.web.cover().is_none();
        let thread = self.inbox.group && self.reading_members.len() > 1;
        // Toasts sit just above the reply field; the web view would cover them.
        let toasts = self.toast.is_some() as usize + self.sending.iter().filter(|c| c.read(cx).undoable()).count()
            + self.live.as_ref().map_or(0, |live| live.failed.len());
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(
                toolbar()
                    // The first row centres on the page title's line (y 26), as the list's filter does.
                    .flex_wrap().h_auto().min_h(px(HEADER_H)).pb(px(16.))
                    .pl(px(TOOLBAR_LEAD)).pr(px(PAGE_GUTTER))
                    // Reply, Later, More and Done, in the same order as iOS and Android.
                    .child(polish::shortcut_button(t, "Reply", None, self.hints.visible).on_click(cx.listener(|this, _, window, cx| this.open_compose(true, window, cx))))
                    .when(!trash, |d| d.child(
                        polish::shortcut_button(t, "Later", None, self.hints.visible).on_click(cx.listener(|this, _, _, cx| this.act(Move::Later, cx))),
                    ))
                    .child(polish::toolbar_menu(t, self.message_menu == Some(polish::TOOLBAR_MENU), trash, self.inbox.selection_unread(), false,
                        cx.listener(|this, action: &polish::MessageAction, window, cx| this.toolbar_action(*action, window, cx))))
                    .when((web || m.rich.is_some()) && self.web.has_remote && !m.remote, |d| {
                        // An icon: the words wrapped the row in a narrow window and pushed the mail down.
                        d.child(icon_button(t, "Load remote images", "icons/image.svg", "Load remote images").on_click(cx.listener(move |this, _, _, cx| {
                            this.inbox.mail[id].remote = true;
                            cx.notify();
                        })))
                    })
                    .child(div().flex_1())
                    .child(
                        icon_button(t, "pop-out", "icons/pop-out.svg", crate::shortcuts::tip("Open in new window", "secondary-o"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_popout(window, cx))),
                    )
                    .child(
                        // The step that finishes a message sits last, as a primary button does in macOS.
                        polish::shortcut_button(t, if trash { "Move to Inbox" } else { "Done" }, Some(t.accent), self.hints.visible)
                            .on_click(cx.listener(move |this, _, _, cx| this.act(if trash { Move::Inbox } else { Move::Done }, cx))),
                    ),
            )
            .when(thread, |d| d.child(self.conversation(cx)))
            .when(!thread, |d| d.child(reading_view(t, (id, m), text, &self.web, toast_room(toasts), self.reading_menu(id, cx), on_download, cx.listener(|this, _, window, cx| this.open_compose(true, window, cx)), self.unsubscribe_line(m, cx))))
    }

    /// Mail that left the screen drops its decoded images (up to 128 MiB each): checked only
    /// when what is on screen changes.
    fn forget_hidden_images(&mut self, cx: &App) {
        // A closed pop-out shows nothing.
        self.popouts.retain(|(_, h)| h.read(cx).is_ok());
        let mut shown: Vec<usize> = self.inbox.single().into_iter().chain(self.expanded.keys().copied()).chain(self.popouts.iter().map(|(id, _)| *id)).collect();
        shown.sort_unstable();
        shown.dedup();
        if shown == self.rich_shown { return; }
        for (id, mail) in self.inbox.mail.iter().enumerate() {
            if let Some(rich) = mail.rich.as_ref().filter(|_| shown.binary_search(&id).is_err()) { rich.forget(); }
        }
        self.rich_shown = shown;
    }

    /// One quiet line above the message body: "Unsubscribe from …", a confirm step, then the outcome.
    // shortcut: single messages in the main reading pane only; add it to conversations and pop-outs if newsletters thread.
    fn unsubscribe_line(&self, m: &Mail, cx: &mut Context<Self>) -> Option<Div> {
        let (store, choice) = (m.store?, m.unsubscribe.as_ref()?);
        let t = &self.theme;
        let line = div().flex().flex_wrap().items_center().gap(px(8.)).flex_shrink_0()
            .text_size(px(size::SMALL)).text_color(t.ink2);
        Some(match self.unsubscribe.as_ref().filter(|(id, _)| *id == store).map(|(_, step)| step) {
            None => line.child(pressable(div().id("unsubscribe"), t, false).debug_selector(|| "unsubscribe".into())
                .px(px(6.)).py(px(2.)).rounded(px(radius::CONTROL)).child(format!("Unsubscribe from {}", m.from))
                .on_click(cx.listener(move |this, _, _, cx| { this.unsubscribe = Some((store, Unsub::Confirm)); cx.notify(); }))),
            Some(Unsub::Confirm) => line.child(choice.explain())
                .child(button(t, "Cancel", None).on_click(cx.listener(|this, _, _, cx| { this.unsubscribe = None; cx.notify(); })))
                .child(button(t, "Unsubscribe", None).on_click(cx.listener(move |this, _, _, cx| this.confirm_unsubscribe(store, cx)))),
            Some(Unsub::Working) => line.child(calm(div().child("Unsubscribing…"), ("unsubscribing", store as usize))),
            // shortcut: no "Move all from this sender to Trash" offer; there is no sender-wide bulk move to reuse yet.
            Some(Unsub::Done) => line.child(div().debug_selector(|| "unsubscribed".into()).child("Unsubscribed")),
        })
    }
}

/// The steps after "Unsubscribe from …" is clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unsub { Confirm, Working, Done }

const READING_FADE: Pixels = px(12.);

fn fade_quad(surface: gpui::Bounds<Pixels>, viewport: gpui::Bounds<Pixels>, bg: Rgba) -> Option<gpui::PaintQuad> {
    // Each surface moves with the message. The first pixel of a thread scroll fades just one pixel.
    let scrolled = viewport.top() - surface.top();
    let mut bounds = surface.intersect(&viewport);
    bounds.size.height = bounds.size.height.min(READING_FADE).min(scrolled);
    if bounds.size.height <= px(0.) || bounds.size.width <= px(0.) { return None; }
    let top = gpui::linear_color_stop(bg, 0.);
    let bottom = gpui::linear_color_stop(Rgba { a: 0., ..bg }, 1.);
    Some(gpui::fill(bounds, gpui::linear_gradient(180., top, bottom)))
}

// The content mask includes both the reading viewport and any outer conversation scroll.
fn reading_fade(bg: Rgba) -> impl IntoElement + Styled {
    gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| {
        if let Some(quad) = fade_quad(bounds, window.content_mask().bounds, bg) { window.paint_quad(quad); }
    }).absolute().inset_0()
}

/// The bar above a message: buttons on a macOS toolbar's height.
fn toolbar() -> Div {
    div().flex().items_center().gap(px(8.)).h(px(HEADER_H)).flex_shrink_0()
}

/// A borderless glyph button with a tooltip, as in a macOS toolbar.
pub(crate) fn icon_button(t: &Theme, id: &'static str, path: &'static str, tip: impl Into<SharedString>) -> Stateful<Div> {
    glyph_button(t, id, action_glyph(t, path, None).into_any_element(), tip)
}

/// The sync glyph turns once a second while a sync runs. With reduced motion it pulses, as loading rows do.
fn sync_glyph(t: &Theme, syncing: bool) -> AnyElement {
    let glyph = action_glyph(t, "icons/sync.svg", None);
    match (syncing, crate::motion::reduced()) {
        (false, _) => glyph.into_any_element(),
        (true, true) => glyph.with_animation("sync-pulse", Animation::new(crate::theme::motion::PULSE).repeat(), |s, d| {
            s.opacity(0.7 + 0.3 * (std::f32::consts::TAU * d).cos())
        }).into_any_element(),
        (true, false) => glyph.with_animation("sync-spin", Animation::new(Duration::from_secs(1)).repeat(), |s, d| {
            s.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::TAU * d)))
        }).into_any_element(),
    }
}

fn glyph_button(t: &Theme, id: &'static str, glyph: AnyElement, tip: impl Into<SharedString>) -> Stateful<Div> {
    let (theme, tip) = (*t, tip.into());
    pressable(div().id(id), t, false).group("action")
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(radius::CONTROL))
        .text_color(t.ink2)
        .child(glyph)
        .tooltip(move |_, cx| cx.new(|_| Tip(theme, tip.clone())).into())
}

pub(crate) struct Tip(pub(crate) Theme, pub(crate) SharedString);

/// What the pointer carries on the way to a folder: the subject, and a count for several.
#[derive(Clone)]
struct DragMail {
    subject: SharedString,
    // The selection when it was picked up. The drop moves it only if it is still the selection.
    rows: Vec<usize>,
    theme: Theme,
    // Where the row was grabbed. GPUI places the view that far up and left of the pointer.
    offset: Point<Pixels>,
}

impl Render for DragMail {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div().pl(self.offset.x + px(12.)).pt(self.offset.y + px(8.)).child(
            div().flex().items_center().gap(px(8.)).max_w(px(280.)).px(px(10.)).py(px(6.))
                .rounded(px(radius::CONTROL)).border_1().border_color(t.line).bg(t.raised).shadow_md()
                .text_color(t.ink).text_size(px(size::SMALL)).font_family(font::ui())
                .child(div().min_w(px(0.)).one_line().child(self.subject.clone()))
                .when(self.rows.len() > 1, |d| d.child(
                    div().flex_shrink_0().h(px(16.)).min_w(px(16.)).px(px(5.)).rounded_full()
                        .flex().items_center().justify_center().bg(t.accent).text_color(t.accent_ink)
                        .font_weight(FontWeight::SEMIBOLD).child(self.rows.len().to_string()))),
        )
    }
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.0;
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(t.line)
            .bg(t.raised)
            .text_color(t.ink)
            .text_size(px(size::SMALL))
            .font_family(font::ui())
            .shadow_md()
            .child(self.1.clone())
    }
}

fn sidebar_nav(t: &Theme, path: &'static str, label: &'static str, count: Option<usize>, active: bool, window_active: bool, section: bool) -> Stateful<Div> {
    let active_icon = if section { if window_active { t.sel_icon } else { t.ink2 } } else { t.accent };
    let row = div().id(SharedString::from(format!("nav-{label}")));
    let row = if section { pressable(row, t, active).text_color(t.ink).when(active, |d| d.bg(t.sel)) }
        else { polish::mailbox_style(row, t, active) };
    row.debug_selector(move || format!("nav-{label}"))
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(SIDEBAR_ROW))
        .px(px(10.))
        .rounded(px(radius::CONTROL))
        .child(icon(path, if active { active_icon } else { t.ink2 }, 16.))
        .child(div().flex_1().debug_selector(move || format!("nav-{label}-{}", if !active { "idle" } else if section { "filled" } else { "accent" })).child(label))
        // A zero count is calm: no number at all.
        .when_some(count.filter(|&c| c > 0), |d, c| d.child(roll(mono(c.to_string(), t.ink2), format!("{label}-{c}"))))
}

fn attachment_size(bytes: u32) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}

/// Room at the bottom of the reading pane that the web view leaves for `toasts`: the toast
/// layer's offset (see `render`) and 40 px toasts 8 px apart.
fn toast_room(toasts: usize) -> Pixels {
    px(if toasts == 0 { 0. } else { 20. + 36. + 12. + 48. * toasts as f32 - 8. })
}

/// One message below its toolbar: the trusted header in GPUI, the body as text (`text`) or the
/// web view at its document's height, the attachment and the reply field. The reading pane and
/// message windows both show this; the whole view scrolls, never the body alone. `toasts`: room
/// the web view leaves for toasts above the reply field.
fn reading_view(
    t: &Theme,
    (id, m): (usize, &Mail),
    text: bool,
    web_view: &html::Web,
    toasts: Pixels,
    menu: impl IntoElement,
    on_download: impl Fn(Cmd, &mut Window, &mut App) + 'static,
    on_reply: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    notice: Option<Div>,
) -> Stateful<Div> {
    let theme = *t;
    let address: SharedString = m.address.clone().into();
    let web = html::supported() && m.html.is_some();
    let fade = !cfg!(target_os = "windows") || !web || text;
    let initials: String = m.from.split_whitespace().take(2).filter_map(|w| w.chars().next()).collect();
    let to = if m.to.is_empty() { "you".to_string() } else { m.to.clone() };
    let on_download = std::rc::Rc::new(on_download);
    let attachment = || m.attachments.iter().enumerate().map(|(index, part)| {
        let on_download = on_download.clone();
        let section = part.section.clone();
        // The extension never truncates, so a long name cannot hide `.exe`.
        let (stem, extension) = match part.filename.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => (stem.to_owned(), format!(".{extension}")),
            _ => (part.filename.clone(), String::new()),
        };
        pressable(div().id(("attachment", index)), t, false)
            .flex().items_center().gap(px(12.)).min_w(px(0.)).flex_shrink_0()
            .px(px(14.)).py(px(10.)).rounded(px(radius::ATTACHMENT))
            .bg(t.subtle)
            .text_size(px(size::SNIPPET)).line_height(relative(LEADING))
            .child(icon("icons/attachment.svg", t.ink2, 16.))
            .child(div().flex_1().min_w(px(0.)).flex().font_weight(FontWeight::MEDIUM)
                .child(div().min_w(px(0.)).truncate().child(stem))
                .child(div().flex_shrink_0().child(extension)))
            .child(mono(attachment_size(part.size), t.ink2))
            .when_some(m.store, |d, id| d.cursor_pointer().on_click(move |_, window, cx| on_download(Cmd::Download { id, section: section.clone() }, window, cx)))
    }).collect::<Vec<_>>();
    // The text is still being read (the body then holds only `live::LOADING`).
    let loading = m.text.as_ref().is_some_and(|t| t.borrow().is_none());
    div().id(("reading", id)).flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&web_view.scroll)
        .flex().flex_col().gap(px(16.)).p(px(24.))
        .child(div().flex_shrink_0().font_family(font::DISPLAY).text_size(px(size::SUBJECT)).font_weight(FontWeight::BOLD)
            .debug_selector(|| "reading-subject".into()).child(m.subject.clone())
            .when(fade, |d| d.child(reading_fade(t.bg))))
        .child(div().flex().flex_col().gap(px(20.)).p(px(20.))
            .bg(t.raised).rounded(px(radius::CARD))
            .debug_selector(|| "message-card".into())
            .flex_shrink_0()
            .child(div().flex().items_center().gap(px(12.)).flex_shrink_0()
                .child(div().size(px(32.)).flex_shrink_0().rounded_full().flex().items_center().justify_center()
                    .bg(t.subtle).border_1().border_color(t.line).text_size(px(size::SMALL))
                    .font_weight(FontWeight::SEMIBOLD).child(initials.to_uppercase()))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).one_line().child(m.from.clone()))
                    .child(div().id(("sender-address", id)).text_size(px(size::SMALL)).text_color(t.ink2)
                        // Wraps, so a long lookalike address still shows its real domain at the end.
                        .debug_selector({ let address = address.clone(); move || format!("sender-address-{address}") })
                        .child(address.clone()).tooltip(move |_, cx| cx.new(|_| Tip(theme, address.clone())).into()))
                    .child(div().flex().gap(px(3.)).text_size(px(size::SMALL)).text_color(t.ink2)
                        .child("to").child(div().min_w(px(0.)).one_line().child(to))))
                .child(div().text_size(px(size::SMALL)).text_color(t.ink2).child(mail::reading_date(m.date, chrono::Local::now())))
                .child(menu)
                .when(fade && !text, |d| d.child(reading_fade(t.raised))))
            .children(notice)
            // The card and the reply field span the pane; only the text keeps a readable line length.
            // A width that can shrink, not `max_w`: with that, taffy keeps the height of the unwrapped text.
            .child(div().flex().child(div().w(px(672.)).min_w(px(0.)).debug_selector(|| "message-body".into()).flex().flex_col().gap(px(12.)).text_size(px(size::BODY)).line_height(relative(READING_LEADING))
                .when(m.body.is_empty() && text, |d| d.child(div().text_color(t.ink2).child(m.snippet.clone())))
                // The preview stands in while the text loads; the note shows only for a slow load.
                .when(text && loading, |d| d
                    .child(div().text_color(t.ink2).child(m.snippet.clone()))
                    .child(calm(div().text_size(px(size::SMALL)).text_color(t.ink2).child(live::LOADING), ("loading-message", id))))
                .when_some(m.store.filter(|_| m.oversized), |d, id| {
                    let open = on_download.clone();
                    d.child("This message is too large to display.")
                        .child(button(t, "Open in another app", None).on_click(move |_, window, cx| open(Cmd::OpenMessage(id), window, cx)))
                })
                .when(text && !loading && !m.oversized, |d| match &m.rich {
                    Some(rich) => d.children(rich.view(m, t)),
                    None => d.children(m.body.iter().map(|p| div().debug_selector(|| "message-paragraph".into()).child(p.clone()))),
                })
                .when(web && !text, |d| d.child(web_view.body(toasts)))))
            .children(attachment())
            .when(text, |d| d.child(reading_fade(t.raised).top(px(radius::CARD)).bottom(px(radius::CARD)))))
        .child(div().flex_1())
        .child(pressable(div().id("reply-box"), t, false).debug_selector(|| "reply-box".into())
            .flex().flex_shrink_0().items_center().gap(px(8.)).w_full().h(px(36.)).px(px(12.))
            .rounded(px(radius::CONTROL)).bg(t.subtle).text_color(t.ink2)
            .tooltip(move |_, cx| cx.new(|_| Tip(theme, "Reply · R".into())).into()).on_click(on_reply)
            .child(icon("icons/reply.svg", t.ink2, 16.))
            .child(div().min_w(px(0.)).one_line()
                .debug_selector({ let from = m.from.clone(); move || format!("Reply to {from}") })
                .child(format!("Reply to {}", m.from))))
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        {
            self.agent_sheets.prune(cx.default_global::<crate::agent::confirm::Denials>());
            if let Some(sheet) = self.agent_sheets.sheets.front() {
                if self.agent_sheets.front_since.is_none_or(|(id, _)| id != sheet.serial) {
                    self.agent_sheets.front_since = Some((sheet.serial, std::time::Instant::now()));
                }
                self.web.hide();
                // The sheet has no hover listener, so its buttons stay shown.
                window.set_traffic_lights_visible(true);
                (self.lights_on_hover, self.lights_shown) = (false, true);
                return self.agent_sheet(window,cx).into_any_element();
            }
        }
        // Reveal the final height before pruning, even if a late frame skipped the expansion.
        if self.entering.iter().any(|g| Some(g.id) == self.inbox.current()) {
            self.reveal_row(self.inbox.selected);
        }
        self.prune();
        if self.message_menu.is_some_and(|id| if id == polish::TOOLBAR_MENU { self.inbox.single().is_none() && !self.inbox.multi() || self.inbox.single() != self.more_on || !matches!(self.page, Page::Mail) }
            else { self.inbox.single() != Some(id) && !self.expanded.contains_key(&id) && !self.popouts.iter().any(|(open, _)| *open == id) }) {
            self.message_menu = None;
        }
        // Off-screen motion must still advance and finish, even without an animated element.
        if !self.ghosts.is_empty() || !self.entering.is_empty() || self.spring.is_some() {
            window.request_animation_frame();
        }
        if matches!(self.page, Page::Mail) { self.open_current(window.is_window_active(), cx); } else { self.drop_read_pause(); }
        self.window_active = window.is_window_active();
        if !self.window_active || !matches!(self.page, Page::Mail) || self.palette.is_some() || self.compose.is_some() {
            self.hints.visible = false; self.hints.timer = None;
        }
        self.list_focused = self.window_active && self.focus.is_focused(window);
        // A definite pixel width keeps ellipses intact during row motion and live resizing.
        // The sidebar's drawn width eases from where it was to its state's width: none, the rail or full.
        let viewport = f32::from(window.viewport_size().width);
        let target = self.panes.fit(viewport).0;
        let slide = self.sidebar_slide.and_then(|(at, from, hiding)| {
            let t = at.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
            (t < 1.).then(|| (ease_out_quint()(t), from, hiding))
        });
        if slide.is_some() { window.request_animation_frame(); } else { self.sidebar_slide = None; }
        // Beside the rail the window buttons show only while the pointer is at the top: the rail then runs to
        // the top with the sidebar button in it, and the page header takes the row (`rail::LIGHTS_END`).
        let on_hover = cfg!(target_os = "macos") && target > 0. && target <= RAIL_W + 0.5 && !self.welcome();
        if on_hover != self.lights_on_hover {
            self.lights_on_hover = on_hover;
            self.lights_shown = !on_hover || !self.pointer_out && in_lights_zone(window.mouse_position(), window);
        }
        // A window in the background gets no pointer moves, so it would keep them shown.
        // Back in front, a pointer left in the top strip shows them again.
        let active = window.is_window_active();
        if on_hover && active != self.lights_active { self.lights_shown = active && !self.pointer_out && in_lights_zone(window.mouse_position(), window); }
        self.lights_active = active;
        if on_hover && !active { self.lights_shown = false; }
        // Every frame, so the buttons always match the capsule; unchanged, the call does nothing.
        window.set_traffic_lights_visible(!on_hover || self.lights_shown);
        let from = slide.map_or(target, |s| s.1);
        let drawn = slide.map_or(target, |(p, from, _)| from + (target - from) * p);
        // A sliding sidebar keeps its wider end's width; only its clip narrows. Full shows at either end: `wide`.
        let wide = from.max(target) > RAIL_W + 0.5;
        let layout = if slide.is_some() { Panes { sidebar_hidden: false, sidebar_rail: !wide, ..self.panes } } else { self.panes };
        (self.sidebar_w, self.list_w) = layout.fit(viewport);
        let content_w = if wide { self.sidebar_w } else { RAIL_W };
        // To or from nothing, the sidebar slides; between full and rail it stays put and cross-fades.
        let hiding = slide.map_or(target == 0., |s| s.2);
        // How much the rail shows against the full sidebar, 0 to 1: full and rail cross-fade by width.
        let rail_part = match (hiding, wide) {
            (true, wide) => if wide { 0. } else { 1. },
            (false, true) => ((self.sidebar_w - drawn) / (self.sidebar_w - RAIL_W)).clamp(0., 1.),
            (false, false) => 1.,
        };
        let rail_at_rest = slide.is_none() && self.panes.sidebar_rail && !self.panes.sidebar_hidden;
        if self.mailbox_popover && !(rail_at_rest && matches!(self.page, Page::Mail | Page::Drafts)) { self.mailbox_popover = false; }
        self.web_frame(window, cx);
        self.forget_hidden_images(cx);
        crate::rich::release(window, cx);
        let welcome = self.welcome();
        self.sidebar_shown_w = if welcome { 0. } else { drawn };
        // The page header shares the window controls' row in every sidebar state.
        // Beside the full sidebar or with none, it starts after the controls (`header_lead`).
        let classic = (rail::controls_end(self.panes.sidebar_hidden) - drawn).max(PAGE_GUTTER);
        // macOS: the rail runs to the top and holds the sidebar button, so the header starts at the rail.
        // The window buttons fade in over its start, and it steps aside while they show.
        let shown = self.lights_fade.step(if self.lights_on_hover && self.lights_shown { 1. } else { 0. }, window);
        let rail_lead = PAGE_GUTTER + shown * (rail::LIGHTS_END + 16. - drawn - PAGE_GUTTER).max(0.);
        // The sidebar button over the title row: none beside the rail, faded by how much the rail shows.
        let (rail_shows, toggle_alpha) = if cfg!(target_os = "macos") {
            let rail_shows = rail_part * (drawn / RAIL_W).min(1.);
            (rail_shows, 1. - rail_shows)
        } else { (0., 1.) };
        self.header_lead = if welcome { PAGE_GUTTER } else { rail_lead + (classic - rail_lead) * toggle_alpha };
        let rail_lead_max = PAGE_GUTTER + (rail::LIGHTS_END + 16. - drawn - PAGE_GUTTER).max(0.);
        self.header_lead_max = if welcome { PAGE_GUTTER } else { rail_lead_max + (classic - rail_lead_max) * toggle_alpha };
        // Add Account has no page header: its Back button starts below the controls when they reach into the page.
        let below_controls = matches!(self.page, Page::AddAccount(_)) && self.header_lead > PAGE_GUTTER;
        let mail = matches!(self.page, Page::Mail);
        // The colour that meets the sidebar.
        let beside = if mail { t.subtle } else { t.bg };
        let panel_top = if welcome { 36. } else if below_controls { rail::TITLE_ROW } else { 8. };
        let list_height = (f32::from(window.viewport_size().height) - panel_top - PANEL_EDGE - 2. - self.list_header_height() - HINT_H).max(0.);
        let title = match &self.page {
            Page::Mail => self.list_title(),
            Page::Drafts => "Drafts".into(),
            Page::Home => "Today".into(),
            Page::Todo => "To-do".into(),
            Page::Calendar => "Calendar".into(),
            Page::Settings(_) => "Settings".into(),
            Page::AddAccount(_) => "Add Account".into(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let reading = matches!(self.page, Page::Mail) && self.inbox.current().is_some();
        if matches!(self.page, Page::Settings(_)) { self.prepare_signatures(window, cx); }
        let on_mail = matches!(self.page, Page::Mail | Page::Drafts);
        if self.sidebar_mail != on_mail { self.sidebar_mail = on_mail; self.sidebar_fade = Some(Instant::now()); }
        if self.sidebar_fade.is_some_and(|at| at.elapsed() < MOTION) { window.request_animation_frame(); }
        else { self.sidebar_fade = None; }
        let panel = match &self.page {
            Page::Drafts => self.drafts_view(cx),
            Page::Home | Page::Todo => self.tasks_view(window, cx),
            Page::Calendar => self.week_view(window, cx),
            Page::AddAccount(add) => div().flex_1().min_w(px(0.)).child(add.clone()),
            Page::Settings(open) => {
                let demo = mail::demo_accounts();
                let accounts = self.live.as_ref().map_or(&demo[..], |l| &l.accounts);
                let signing_in = self.signing_in_accounts();
                crate::settings::view(&t, crate::settings::Data {
                    accounts,
                    colors: (0..accounts.len()).map(|ix| self.account_accent(ix)).collect(),
                    open: open.as_deref(),
                    confirm: self.confirm_remove_account,
                    remove_note: &self.remove_note,
                    default_mail: self.default_mail,
                    #[cfg(lagom_sparkle)]
                    updates: crate::updates::automatic(),
                    #[cfg(not(lagom_sparkle))]
                    updates: None,
                    signing_in,
                    group: self.panes.group_conversations,
                    notifications: self.panes.notifications,
                    today_mail: self.panes.today_mail,
                    appearance: self.panes.appearance,
                    task_lists: &self.today.lists,
                    default_list: self.today.default,
                    nicknames: &self.nicknames,
                    names: &self.names,
                    signatures: &self.signatures,
                    signature_html: &self.signature_html,
                    password: self.new_password.as_ref(),
                    scroll: &self.settings_scroll,
                    agents: &self.agents,
                    lead: self.header_lead,
                }, cx)
            }
            Page::Mail => div().flex_1().min_w(px(0.)).flex().child(div().id("mail-content").flex_1().min_w(px(0.)).flex()
                .on_hover(cx.listener(|this, over: &bool, window, cx| this.update_hints(*over, window.modifiers(), cx)))
                .child(self.message_list(list_height, cx)).child(self.reading_pane(cx))),
        };
        // Toasts sit bottom-centre in the reading pane, above its reply field, so they never cover
        // the list or the divider. A spacer the list's width stands in for the list.
        let toasts = self.toasts(window, cx);
        let toasts = (!toasts.is_empty()).then(|| {
            let layer = |bottom| crate::compose::toast_layer(bottom).children(toasts);
            match reading {
                true => div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .child(div().w(px(self.list_w)).flex_shrink_0())
                    // Pane padding, reply field and a gap.
                    .child(div().flex_1().relative().child(layer(20. + 36. + 12.))),
                false => layer(24.),
            }
        });
        if welcome || drawn == 0. { self.glass.hide(); }
        let viewport_h = f32::from(window.viewport_size().height);
        div()
            .key_context(match self.page { Page::Home | Page::Todo => "MainWindow Tasks", Page::Calendar => "MainWindow Calendar", Page::Settings(_) => "MainWindow Settings", _ => "MainWindow" })
            .map(|d| Self::week_keys(d, cx))
            .on_action(|_: &crate::text_input::FocusNext, window, _| window.focus_next())
            .on_action(|_: &crate::text_input::FocusPrev, window, _| window.focus_prev())
            .on_action(cx.listener(|this, _: &ShowHome, window, cx| this.show_section(0, window, cx)))
            .on_action(cx.listener(|this, _: &ShowMail, window, cx| this.show_section(1, window, cx)))
            .on_action(cx.listener(|this, _: &ShowCalendar, window, cx| this.show_section(2, window, cx)))
            .on_action(cx.listener(|this, _: &ShowTodo, window, cx| this.show_section(3, window, cx)))
            .map(|d| Self::task_keys(d, cx))
            // Mouse swipe: the root sees every move inside the window; `on_mouse_up_out` catches a
            // release outside it. shortcut: moves outside the window are not followed (the row waits
            // at the edge); a window-level listener via `window.on_mouse_event` would follow them.
            .on_modifiers_changed(cx.listener(|this, e: &gpui::ModifiersChangedEvent, _, cx| this.update_hints(this.hints.over, e.modifiers, cx)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.drag_to(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.drop_drag(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.drop_drag(cx)))
            .when(self.mouse_swiping(), |d| d.cursor(CursorStyle::ClosedHand))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.web.unfocus()))
            .track_focus(&self.focus)
            // In every sidebar mode, so a switch to the rail knows whether the pointer has left.
            .child(traffic_lights_on_hover(cx))
            .on_action(cx.listener(|this, _: &NewTask, window, cx| if this.palette.is_none() && !this.mailbox_popover && !this.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) && matches!(this.page, Page::Mail | Page::Home | Page::Todo) { this.new_task(window, cx); }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| if !this.overlay_open(cx) { this.select(Inbox::next, cx) }))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| if !this.overlay_open(cx) { this.select(Inbox::prev, cx) }))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| if !this.overlay_open(cx) { this.select(|inbox| inbox.extend(1), cx) }))
            .on_action(cx.listener(|this, _: &ExtendPrev, _, cx| if !this.overlay_open(cx) { this.select(|inbox| inbox.extend(-1), cx) }))
            .on_action(cx.listener(|this, _: &crate::text_input::SelectAll, _, cx| if !this.overlay_open(cx) { this.select(Inbox::select_all, cx) }))
            .on_action(cx.listener(|this, _: &Done, _, cx| if !this.overlay_open(cx) { this.act(Move::Done, cx) }))
            .on_action(cx.listener(|this, _: &Later, _, cx| if !this.overlay_open(cx) { this.act(Move::Later, cx) }))
            // The guard hands ⌫ to the palette, where it edits the query.
            .on_action(cx.listener(|this, _: &DeleteMessage, _, cx| if !this.overlay_open(cx) { this.act(Move::Delete, cx) }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.palette.is_none() && this.compose.is_none() {
                    if let Some(id)=this.agent_sends.pop() {this.edit_failed(&id,window,cx);return;}
                }
                if this.palette.is_some() || this.mailbox_popover || this.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) || matches!(this.page, Page::AddAccount(_) | Page::Settings(_)) {
                    cx.propagate();
                    return;
                }
                // The newest send in its Undo window goes first: its toast is the one on top.
                let sent = this.sending.iter().rev().find(|c| c.read(cx).undoable()).cloned();
                if !sent.is_some_and(|c| c.update(cx, |c, cx| c.undo(window, cx))) {
                    if matches!(this.page, Page::Home | Page::Todo | Page::Calendar) && !this.toast.as_ref().is_some_and(|t| t.1) { return; }
                    this.undo(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
                // Welcome hides the sidebar and its search icon; the palette waits for an account.
                if this.palette.is_none() && !this.welcome() { this.open_palette("", window, cx); }
            }))
            .on_action(cx.listener(|this, _: &OpenMovePalette, window, cx| if !this.overlay_open(cx) { this.open_palette("move ", window, cx) }))
            .on_action(cx.listener(|this, _: &ReplyAll, window, cx| if !this.overlay_open(cx) { this.compose_selected(ComposeKind::ReplyAll, window, cx) }))
            .on_action(cx.listener(|this, _: &Forward, window, cx| if !this.overlay_open(cx) { this.compose_selected(ComposeKind::Forward, window, cx) }))
            .on_action(cx.listener(|this, _: &ToggleRead, _, cx| if !this.overlay_open(cx) { this.toggle_read(cx) }))
            .on_action(cx.listener(|this, _: &Reply, window, cx| if !this.overlay_open(cx) { this.open_compose(true, window, cx) }))
            .on_action(cx.listener(|this, _: &NewMessage, window, cx| if !this.overlay_open(cx) { this.open_compose(false, window, cx) }))
            .on_action(cx.listener(|this, _: &OpenInWindow, window, cx| if !this.overlay_open(cx) { this.open_popout(window, cx) }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| if this.palette.is_none() && this.compose.is_none() { this.open_settings(window, cx) }))
            .on_action(cx.listener(|this, _: &SyncNow, _, cx| { this.sync_now(); cx.notify(); }))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| if this.palette.is_none() && this.compose.is_none() { this.show_shortcuts(window, cx) }))
            // Show or hide, keeping full or rail. The rail toggle goes between the two and shows a hidden sidebar as the rail.
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.set_sidebar(!this.panes.sidebar_hidden, this.panes.sidebar_rail, cx)))
            .on_action(cx.listener(|this, _: &ToggleRail, _, cx| {
                let rail = this.panes.sidebar_hidden || !this.panes.sidebar_rail;
                this.set_sidebar(false, rail, cx);
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| if this.mailbox_popover {
                this.mailbox_popover = false;
                cx.notify();
            } else if matches!(this.page, Page::Settings(Some(_))) && this.palette.is_none() {
                // Esc on an account's Settings page goes back to the list.
                this.close_account_settings(window, cx);
            } else if !this.overlay_open(cx) {
                // Esc first closes an open menu, so a multi-selection survives it.
                if this.message_menu.take().is_some() { cx.notify(); return; }
                this.select(|inbox| inbox.select(inbox.selected), cx);
                this.confirm_empty_trash = false;
                this.finish_resize(cx);
                this.release(false, cx);
                cx.notify();
            }))
            .map(|d| exit_actions(d, cx))
            .size_full()
            .relative()
            .flex()
            .text_color(t.ink)
            .font_family(font::ui())
            .text_size(px(size::BASE))
            .line_height(relative(LEADING))
            .when(!welcome && drawn > 0., |d| {
                // The sidebar keeps its width and slides under a clip, so no row reflows.
                // Light frost covers more of the glass: over a dark desktop 55 % turned the light sidebar mid-grey.
                let frost = if t.dark { Rgba { a: 0.55, ..gpui::rgb(crate::theme::SIDEBAR_DARK) } } else { Rgba { a: 0.9, ..gpui::rgb(crate::theme::SIDEBAR_LIGHT) } };
                // macOS: the sidebar and the rail float, a panel inset from the window edge with rounded corners.
                // Their content keeps the full inset's width; only the margin shrinks in the last
                // points of a slide out, so no row reflows.
                let full_inset = if cfg!(target_os = "macos") { SIDEBAR_INSET } else { 0. };
                let inset = full_inset.min(drawn / 2.);
                let radius = PANEL_RADIUS * inset / SIDEBAR_INSET;
                let clip = div().relative().flex_1().min_h(px(0.)).flex().overflow_hidden()
                    .ml(px(inset)).my(px(inset))
                    .child(self.glass.background(frost, rail_part, radius));
                let sidebar = |cx: &mut Context<Self>| self.sidebar(cx).w(px(self.sidebar_w - full_inset))
                    // The title-bar row stays at y 11..39, beside the traffic lights.
                    .when(cfg!(target_os = "macos"), |d| d.pt(px(11. - full_inset)))
                    // Settings stays on the page footer's line.
                    .pb(px(14. - full_inset));
                let rail = |cx: &mut Context<Self>| self.rail(viewport_h, cx).w(px(RAIL_W - full_inset))
                    .when(cfg!(target_os = "macos"), |d| d.pt(px(rail::TITLE_ROW - 2. - full_inset))
                        // Settings sits as far from the plate's bottom as from its sides.
                        .pb(px((RAIL_W - full_inset - rail::BUTTON) / 2.)));
                let clip = if hiding {
                    let content = if wide { sidebar(cx) } else { rail(cx) };
                    clip.child(content.ml(px(drawn - content_w)))
                } else {
                    clip.when(rail_part < 1., |d| d.child(sidebar(cx).opacity(1. - rail_part)))
                        .when(rail_part > 0., |d| d.child(div().absolute().top_0().left_0().h_full().opacity(rail_part).child(rail(cx))))
                };
                d.child(div().w(px(drawn)).h_full().flex_shrink_0().flex().flex_col().relative()
                    .when(inset > 0., |d| d.child(glass::gutter(beside, inset, radius)))
                    // The title row above the rail has the tone of the page beside it: the page header continues across it to the
                    // window controls. The window itself is transparent.
                    .when(!cfg!(target_os = "macos"), |d| d.child(div().h(px(rail::TITLE_ROW * rail_part)).flex_shrink_0().bg(beside))).child(clip))
            })
            .child(
                // The content meets the sidebar or the rail at a straight edge.
                div().flex_1().min_w(px(0.)).h_full().relative().flex().bg(t.bg)
                    // The list is told from the message by its tone, to the window's top and bottom edges. No line.
                    .when(mail, |d| d.child(div().absolute().top_0().bottom_0().left_0().w(px(self.list_w)).bg(t.subtle)))
                    .child(div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .mt(px(panel_top))
                    // The reading pane reaches the window's edge, so its gutter is the same on every side.
                    .when(!mail, |d| d.mb(px(PANEL_EDGE)).mr(px(PANEL_EDGE)).bg(t.bg))
                    .when(welcome, |d| d.ml(px(8.)))
                    .overflow_hidden()
                    .relative()
                    .child(panel)
                    .children(toasts)
                    // The list divider waits for a slide to end, so a drag never moves under the pointer.
                    .when(matches!(self.page, Page::Mail) && self.sidebar_slide.is_none(), |d| d.child(self.divider(Divider::List, self.list_w - 3., cx)))),
            )
            .when(!welcome && slide.is_none() && drawn > 0., |d| d.child(self.divider(Divider::Sidebar, self.sidebar_w - 3., cx)))
            // One place in every state, so the way back never moves.
            .when(shown > 0.01, |d| d.child(self.controls_capsule().opacity(shown * rail_shows)))
            .when(!welcome && toggle_alpha > 0.01, |d| d.child(self.sidebar_button().opacity(toggle_alpha)))
            // With no sidebar, Search and New message stay on screen beside the sidebar button.
            .when(!welcome && self.panes.sidebar_hidden && drawn == 0., |d| d.child(self.hidden_row()))
            // A click anywhere outside the rail's popover closes it, and does nothing else.
            .when(self.mailbox_popover, |d| d.child(div().id("mailbox-popover-backdrop").absolute().inset_0().occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.mailbox_popover = false; cx.notify(); }))))
            .child(self.resize_events(cx))
            .children(self.palette.clone())
            .children(self.sending.clone())
            .children(self.compose.clone()).into_any_element()
    }
}

impl MainWindow {
    /// The window's toast and a "Sending" toast for each send in its Undo window, newest last.
    fn toasts(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = self.theme;
        let undo = || button(&t, "Undo", None);
        // Each toast in its own id scope, so their entry animations stay apart.
        let scoped = |i: usize, el: AnyElement| div().id(("toast", i)).child(el).into_any_element();
        let mut out = Vec::new();
        for (i, c) in self.sending.iter().enumerate().filter(|(_, c)| c.read(cx).undoable()) {
            let c = c.clone();
            let on_undo = window.listener_for(&c, |c, _, window, cx| {
                c.undo(window, cx);
            });
            // Nothing has left yet: it goes when the Undo window ends.
            out.push(scoped(i, crate::compose::toast(&t, "Sending", Some(undo().on_click(on_undo).into_any_element())).into_any_element()));
        }
        for id in &self.agent_sends {
            let id=id.clone();
            out.push(crate::compose::toast(&t,"Sending",Some(undo().on_click(cx.listener(move |this,_,window,cx| {
                this.agent_sends.retain(|d|d!=&id);
                this.edit_failed(&id,window,cx);
            })).into_any_element())).into_any_element());
        }
        if let Some(live) = &self.live {
            for (i, pending) in live.failed.iter().enumerate() {
                let id = pending.id.clone();
                let edit_id = id.clone();
                let status = match pending.state.as_str() {
                    "uncertain" => "Delivery uncertain — sending again may duplicate delivery",
                    "failed" => "Not sent — automatic retry stopped",
                    _ => "Not sent — retry scheduled",
                };
                let actions = div().flex().flex_shrink_0().gap(px(8.))
                    .child(button(&t, "Send again", None).on_click(cx.listener(move |this, _, _, cx| this.retry_failed(&id, cx))))
                    .child(button(&t, "Edit draft", None).on_click(cx.listener(move |this, _, window, cx| this.edit_failed(&edit_id, window, cx))));
                out.push(scoped(self.sending.len() + i, crate::compose::toast(&t,
                    format!("{}: {}", status, if pending.mail.subject.is_empty() { pending.mail.to.join(", ") } else { pending.mail.subject.clone() }), Some(actions.into_any_element())).into_any_element()));
            }
        }
        if let Some((text, offers_undo, _)) = &self.toast {
            let action = offers_undo.then(|| undo().on_click(cx.listener(|this, _, _, cx| this.undo(cx))).into_any_element());
            out.push(scoped(usize::MAX, crate::compose::toast(&t, text.clone(), action).into_any_element()));
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Move {
    Inbox,
    Done,
    Later,
    /// Into the folder at this index in `Inbox::folders`.
    Folder(usize),
    /// To Trash.
    Delete,
    Read(bool),
}

/// Finger travel before the swipe locks to one direction.
const SLOP: f32 = 8.;
/// Pointer travel before a mouse press on a row becomes a drag. Below it, the press is a click.
const MOUSE_SLOP: f32 = 6.;
/// docs/motion.md: about 35 % of the 408 px row, or 120 px, whichever is less.
const THRESHOLD: f32 = 120.;
/// A long left swipe deletes: about 60 % of the 408 px row in the widest (420 px) list. A
/// narrower list keeps the same distance, so the swipe runs further past the row's width.
const DELETE_THRESHOLD: f32 = 0.6 * 408.;

/// The move a swipe released at `dx` makes. Right has one stage (Done), left has two (Later, Delete).
fn reach(dx: f32) -> Option<Move> {
    match dx {
        dx if dx >= THRESHOLD => Some(Move::Done),
        dx if dx <= -DELETE_THRESHOLD => Some(Move::Delete),
        dx if dx <= -THRESHOLD => Some(Move::Later),
        _ => None,
    }
}

/// Thresholds a moving row crossed from `before` to `after`, in either direction. One event can
/// cross two (Later and Delete). Ending the swipe crosses none: the row is no longer under the fingers.
fn crossings(before: Swipe, after: Swipe) -> u32 {
    let stage = |s: Swipe| match s {
        Swipe::Row { dx, .. } => match reach(dx) {
            Some(Move::Delete) => -2i32,
            Some(Move::Later) => -1,
            None => 0,
            Some(_) => 1,
        },
        _ => 0,
    };
    if matches!(after, Swipe::Row { .. }) { stage(after).abs_diff(stage(before)) } else { 0 }
}

/// One haptic tick per threshold crossed. Haptics are not motion, so reduced motion keeps them.
fn tick_crossings(before: Swipe, after: Swipe) {
    for _ in 0..crossings(before, after) {
        threshold_tick();
    }
}

/// The trackpad tick. Windows and Linux have no trackpad haptics.
fn threshold_tick() {
    #[cfg(test)]
    TICKS.with(|t| t.set(t.get() + 1));
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use objc2_app_kit::{NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime, NSHapticFeedbackPerformer};
        NSHapticFeedbackManager::defaultPerformer()
            .performFeedbackPattern_performanceTime(NSHapticFeedbackPattern::LevelChange, NSHapticFeedbackPerformanceTime::Now);
    }
}

#[cfg(test)]
thread_local!(static TICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// A two-finger swipe on one row, as ids into `INBOX`. Plain Rust, so tests run without a window.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Swipe {
    Idle,
    /// Fingers down on a row, direction not locked yet.
    Undecided { id: usize, dx: f32, dy: f32 },
    /// Locked horizontal: the row follows dx.
    Row { id: usize, dx: f32 },
    /// Locked vertical: a list scroll, not a swipe.
    Scroll,
}

impl Swipe {
    fn start(id: usize) -> Self {
        Swipe::Undecided { id, dx: 0., dy: 0. }
    }

    fn moved(&mut self, x: f32, y: f32) {
        self.moved_with(x, y, SLOP);
    }

    /// `slop`: travel before the direction locks. A mouse drag uses `MOUSE_SLOP`.
    fn moved_with(&mut self, x: f32, y: f32, slop: f32) {
        *self = match *self {
            Swipe::Undecided { id, dx, dy } => {
                let (dx, dy) = (dx + x, dy + y);
                if dx.abs().max(dy.abs()) < slop {
                    Swipe::Undecided { id, dx, dy }
                } else if dx.abs() > dy.abs() {
                    Swipe::Row { id, dx }
                } else {
                    Swipe::Scroll
                }
            }
            Swipe::Row { id, dx } => Swipe::Row { id, dx: dx + x },
            other => other,
        };
    }

    fn offset(&self, row: usize) -> Option<f32> {
        match *self {
            Swipe::Row { id, dx } if id == row => Some(dx),
            _ => None,
        }
    }

    /// Ends the swipe. Returns the row, its offset and the move it reached, if any.
    fn end(&mut self) -> Option<(usize, f32, Option<Move>)> {
        let Swipe::Row { id, dx } = std::mem::replace(self, Swipe::Idle) else { return None };
        Some((id, dx, reach(dx)))
    }
}

/// Only Quit propagates to the app; Close Window belongs to the active window.
fn exit_actions<E: InteractiveElement>(el: E, cx: &mut Context<MainWindow>) -> E {
    let el = el.on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)));
    #[cfg(target_os = "macos")]
    let el = el.on_action(cx.listener(|this, _: &crate::menus::Quit, _, cx| if !this.hold_exit(cx) { cx.propagate() }));
    el
}

fn hide_main_window(_window: &Window) {
    // GPUI has no per-window hide; keep its owner and background work alive until Dock reopen.
    #[cfg(all(target_os = "macos", not(test)))]
    if let Some(window) = native_window(_window) { window.orderOut(None); }
}

#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn native_window(window: &Window) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
    // GPUI owns the view for the lifetime of this borrowed Window.
    let view = unsafe { &*handle.ns_view.as_ptr().cast::<objc2_app_kit::NSView>() };
    view.window()
}

/// Inbox and folder state as ids into `mail`. Plain Rust, so tests run without a window.
struct Inbox {
    /// Every message the window has shown, by id. Ids stay valid across store reloads, so rows
    /// leaving, coming back and undo history never point at another message.
    mail: Vec<Mail>,
    /// Store id to id in `mail`.
    by_store: HashMap<i64, usize>,
    /// The inbox.
    items: Vec<usize>,
    folders: Vec<Folder>,
    /// The list on screen: the inbox (`None`) or a folder.
    open: Option<usize>,
    selected: usize,
    chosen: Option<HashSet<usize>>,
    anchor: Option<usize>,
    unread_only: bool,
    account_filter: Option<String>,
    account_unread: HashMap<String, [usize; 3]>,
    date_headers: Vec<(usize, String)>,
    // Explicitly unread messages stay unread until the user selects again.
    keep_unread: HashSet<usize>,
    /// Unread mail on Later in every account: the sidebar's Later count.
    later: usize,
    /// Deleted message ids, newest first.
    trash: Vec<usize>,
    // (what, message id, list it left, index it left from, worker operation).
    history: Vec<(Move, usize, Option<usize>, usize, Option<u64>)>,
    batches: Vec<Vec<usize>>,
    group: bool,
    rows: Vec<usize>,
    members: HashMap<usize, Vec<usize>>,
    /// The list (account, filter, view) whose store read landed last, or failed. Until the list
    /// on screen has one, its rows are unknown: loading rows, never "Nothing left.". A new
    /// `Inbox` starts without one.
    landed: Option<(String, Option<String>, mail::View)>,
    /// Accounts whose Inbox has never finished a sync, so an empty list is not Inbox Zero.
    unsynced: HashSet<String>,
}

impl Inbox {
    fn new(len: usize, later: usize) -> Self {
        Self { mail: mail::demo(), by_store: HashMap::new(), items: (0..len).collect(), folders: Vec::new(), open: None, selected: 0, chosen: None, anchor: None, unread_only: false, account_filter: None, account_unread: HashMap::new(), date_headers: Vec::new(), keep_unread: HashSet::new(), later, trash: Vec::new(), history: Vec::new(), batches: Vec::new(), group: false, rows: Vec::new(), members: HashMap::new(), landed: None, unsynced: HashSet::new() }
    }

    /// The sample inbox and folders, with their unread counts.
    fn demo(len: usize) -> Self {
        let mut inbox = Self { folders: folders::sample(), ..Self::new(len, 0) };
        let today = chrono::Local::now().date_naive();
        for (id, m) in inbox.mail.iter_mut().enumerate() {
            m.account = if id == 2 || id == 6 { "work" } else { "personal" }.into();
            m.to = format!("you@{}.example", if m.account == "work" { "work" } else { "home" });
            let days = match id { 0..=2 => 0, 3..=4 => 1, 5 => 3, _ => 8 + id as i64 };
            m.date = (today - chrono::Duration::days(days)).and_hms_opt(9, 42 - id as u32, 0).unwrap()
                .and_local_timezone(chrono::Local).earliest().unwrap().timestamp();
            m.time = mail::when(m.date, chrono::Local::now());
        }
        for (name, kind) in [("Done", Kind::Done), ("Sent", Kind::Sent)] {
            let mut ids = Vec::new();
            for account in ["personal", "work"] {
                let mut m = inbox.mail[0].clone();
                m.account = account.into();
                m.subject = format!("{name} sample");
                ids.push(inbox.mail.len());
                inbox.mail.push(m);
            }
            inbox.folders.push(Folder { kind, ..Folder::new(name, None, &ids) });
        }
        inbox.folders.push(Folder { kind: Kind::Trash, ..Folder::new("Trash", None, &[]) });
        for f in 0..inbox.folders.len() {
            inbox.folders[f].unread = inbox.folders[f].items.iter().filter(|&&id| inbox.mail[id].unread).count();
        }
        inbox
    }

    /// Empty until the first store read. Later is a local list, not a server folder.
    fn live() -> Self {
        let later = Folder { kind: Kind::Later, ..Folder::new("Later", None, &[]) };
        Self { mail: Vec::new(), folders: vec![later, Folder { kind: Kind::Trash, ..Folder::new("Trash", None, &[]) }], ..Self::new(0, 0) }
    }

    fn list(&self) -> &Vec<usize> {
        if self.group || self.unread_only || self.account_filter.is_some() { &self.rows } else { self.raw_list() }
    }

    fn members(&self, id: usize) -> Vec<usize> {
        if self.group { self.members.get(&id).cloned().unwrap_or_else(|| vec![id]) } else { vec![id] }
    }

    fn regroup(&mut self) {
        let keep = self.current();
        let chosen = self.chosen.as_ref().map(|ids| ids.iter().flat_map(|&id| self.members(id)).collect::<HashSet<_>>());
        let mut groups: HashMap<(String, mail::Place, String), usize> = HashMap::new();
        self.members.clear();
        let mut rows = Vec::new();
        for id in self.raw_list().clone() {
            let m = &self.mail[id];
            let key = (m.account.clone(), m.folder.clone(), if m.thread_id.is_empty() { format!("message:{id}") } else { m.thread_id.clone() });
            let rep = *groups.entry(key).or_insert_with(|| { rows.push(id); id });
            self.members.entry(rep).or_default().push(id);
        }
        for rep in &mut rows {
            let mut members = self.members.remove(rep).unwrap();
            members.sort_by_key(|&id| (self.mail[id].date, self.mail[id].store.unwrap_or(id as i64)));
            let latest = *members.last().unwrap();
            self.members.insert(latest, members);
            *rep = latest;
        }
        rows.sort_by_key(|&id| std::cmp::Reverse((self.mail[id].date, self.mail[id].store.unwrap_or(0))));
        if !self.group { rows = self.raw_list().clone(); }
        if self.unread_only {
            rows.retain(|&id| self.members(id).iter().any(|&id| self.mail[id].unread));
        }
        if let Some(account) = &self.account_filter { rows.retain(|&id| self.mail[id].account == *account); }
        self.rows = rows;
        if self.group || self.unread_only || self.account_filter.is_some() {
            self.selected = keep.and_then(|id| self.rows.iter().position(|&rep| self.members(rep).contains(&id)))
                .unwrap_or(self.selected).min(self.rows.len().saturating_sub(1));
        }
        if let Some(chosen) = chosen {
            self.chosen = Some(self.list().iter().copied().filter(|&rep| self.members(rep).iter().any(|id| chosen.contains(id))).collect());
        }
        let today = chrono::Local::now().date_naive();
        self.date_headers.clear();
        let mut previous = String::new();
        for (ix, id) in self.list().clone().into_iter().enumerate() {
            let label = mail::date_group(self.mail[id].date, today);
            if label != previous { self.date_headers.push((ix, label.clone())); previous = label; }
        }
    }

    fn raw_list(&self) -> &Vec<usize> {
        if self.open_kind() == Some(Kind::Trash) { return &self.trash; }
        self.open.map_or(&self.items, |f| &self.folders[f].items)
    }

    fn list_mut(&mut self) -> &mut Vec<usize> {
        if self.open_kind() == Some(Kind::Trash) { return &mut self.trash; }
        match self.open {
            Some(f) => &mut self.folders[f].items,
            None => &mut self.items,
        }
    }

    fn find_kind(&self, kind: Kind) -> Option<usize> {
        self.folders.iter().position(|f| f.kind == kind && !f.gone)
    }

    fn open_kind(&self) -> Option<Kind> {
        self.open.map(|f| self.folders[f].kind)
    }

    fn open(&mut self, f: Option<usize>) {
        self.open = f;
        if self.open_kind() == Some(Kind::Trash) { self.unread_only = false; }
        self.chosen = None;
        self.anchor = None;
        self.keep_unread.clear();
        self.selected = 0;
        self.regroup();
        self.selected = 0;
    }

    fn create_folder(&mut self, name: &str) -> usize {
        self.folders.push(Folder::new(name, None, &[]));
        self.folders.len() - 1
    }

    fn remove_pending_folder(&mut self, name: &str) {
        if let Some(f) = self.folders.iter().position(|f| f.store.is_none() && !f.gone && f.full == name) {
            self.folders[f].gone = true;
            if self.open == Some(f) { self.open(None); }
        }
    }

    fn unread(&self, f: usize) -> usize {
        self.folders[f].unread
    }

    fn current(&self) -> Option<usize> {
        self.list().get(self.selected).copied()
    }

    /// On Later now, whichever list it was loaded from.
    fn on_later(&self, id: usize) -> bool {
        self.mail[id].snoozed_until.is_some_and(|until| until > chrono::Local::now().timestamp())
    }

    fn select(&mut self, ix: usize) {
        self.selected = ix.min(self.list().len().saturating_sub(1));
        self.chosen = None;
        self.anchor = self.current();
        self.keep_unread.clear();
    }

    fn next(&mut self) {
        self.select(self.selected + 1);
    }

    fn prev(&mut self) {
        self.select(self.selected.saturating_sub(1));
    }

    /// Unread counts and the Later count follow a message that leaves the list `from` for
    /// `what`, or comes `back`.
    fn recount(&mut self, id: usize, from: Option<usize>, what: Move, back: bool) {
        let unread = self.mail[id].unread as usize;
        if unread > 0 {
            self.adjust_account_unread(id, from.map(|f| self.folders[f].kind), back);
            match what {
                Move::Inbox => self.adjust_account_unread(id, None, !back),
                Move::Done => self.adjust_account_unread(id, Some(Kind::Done), !back),
                Move::Folder(f) => self.adjust_account_unread(id, Some(self.folders[f].kind), !back),
                _ => {},
            }
        }
        let step = |n: &mut usize, k: usize, up: bool| if up { *n += k } else { *n = n.saturating_sub(k) };
        if let Some(f) = from {
            step(&mut self.folders[f].unread, unread, back);
            if self.folders[f].kind == Kind::Later {
                step(&mut self.later, unread, back);
            }
        }
        match what {
            Move::Later => step(&mut self.later, unread, !back),
            Move::Folder(f) => step(&mut self.folders[f].unread, unread, !back),
            Move::Inbox | Move::Done | Move::Delete | Move::Read(_) => {}
        }
    }

    /// Removes the message at `ix`. If it was selected, the one below it (above it at the end)
    /// becomes selected. A swipe can hit any row, so otherwise the selection stays on its message.
    fn act_at(&mut self, ix: usize, what: Move) -> Option<(usize, usize)> {
        let id = *self.list().get(ix)?;
        self.act_rows(&[id], what)?;
        Some((id, ix))
    }

    fn act_one(&mut self, ix: usize, what: Move) -> Option<(usize, usize)> {
        if what == Move::Inbox && self.open.is_none() { return None; }
        if let Move::Folder(f) = what {
            // A move into the open folder, or a folder that does not exist, changes nothing.
            if self.open == Some(f) || f >= self.folders.len() {
                return None;
            }
        }
        // Done in Done, Later in Later and Delete in Trash would move a message where it is.
        let here = match what {
            Move::Done => Some(Kind::Done),
            Move::Later => Some(Kind::Later),
            Move::Delete => Some(Kind::Trash),
            Move::Inbox | Move::Folder(_) | Move::Read(_) => None,
        };
        if here.is_some() && self.open_kind() == here {
            return None;
        }
        let id = *self.raw_list().get(ix)?;
        let unread = self.mail[id].unread;
        if let Move::Read(seen) = what {
            if unread == seen {
                self.set_unread(id, !seen);
                self.keep_unread.insert(id);
                self.history.push((what, id, self.open, ix, None));
                return Some((id, ix));
            }
            return None;
        }
        self.list_mut().remove(ix);
        if ix < self.selected {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.raw_list().len().saturating_sub(1));
        self.recount(id, self.open, what, false);
        match what {
            Move::Inbox => self.items.insert(0, id),
            Move::Folder(f) => self.folders[f].items.insert(0, id),
            Move::Delete => self.trash.insert(0, id),
            Move::Later | Move::Done | Move::Read(_) => {}
        }
        self.history.push((what, id, self.open, ix, None));
        Some((id, ix))
    }

    /// Puts the last moved message back where it was, opens that list and selects the message.
    fn undo(&mut self) -> Option<(Move, usize, usize)> {
        let batch = self.batches.pop()?;
        let mut result = None;
        self.chosen = None;
        for id in batch.iter().copied().rev() {
            if let Some(at) = self.history.iter().rposition(|h| h.1 == id) {
                result = self.restore(at, true);
            }
        }
        self.regroup();
        self.chosen = Some(self.list().iter().copied().filter(|&rep| self.members(rep).iter().any(|id| batch.contains(id))).collect());
        result.map(|(what, id, ix)| {
            let row = self.list().iter().position(|&rep| self.members(rep).contains(&id)).unwrap_or(ix).min(self.list().len().saturating_sub(1));
            self.selected = row;
            (what, self.list().get(row).copied().unwrap_or(id), row)
        })
    }

    /// A move of `id` failed on the server: take it back. Returns where the row reappears, if its
    /// list is on screen; otherwise the next store read shows it there.
    fn revert(&mut self, id: usize, op: Option<u64>) -> Option<(Move, usize, usize)> {
        let at = self.history.iter().rposition(|h| h.1 == id && (op.is_none() || h.4 == op))?;
        // The same message can belong to several undo batches.
        let newer = self.history[at + 1..].iter().filter(|h| h.1 == id).count();
        if let Some(batch) = self.batches.iter_mut().rev().filter(|batch| batch.contains(&id)).nth(newer) {
            batch.retain(|&member| member != id);
        }
        self.batches.retain(|batch| !batch.is_empty());
        let count = self.list().len();
        let keep = self.current();
        let result = self.restore(at, false);
        self.regroup();
        if let Some(ix) = keep.and_then(|id| self.list().iter().position(|&rep| self.members(rep).contains(&id))) { self.selected = ix; }
        if self.group && self.list().len() == count { return None; }
        result.map(|(what, id, ix)| {
            let row = self.list().iter().position(|&rep| self.members(rep).contains(&id)).unwrap_or(ix);
            (what, self.list().get(row).copied().unwrap_or(id), row)
        })
    }

    /// `switch`: open the list the message left (undo). Otherwise the selection stays on its message.
    fn restore(&mut self, at: usize, switch: bool) -> Option<(Move, usize, usize)> {
        let (what, id, from, ix, _) = self.history.remove(at);
        if let Move::Read(seen) = what {
            self.set_unread(id, seen);
            self.keep_unread.insert(id);
            return Some((what, id, ix));
        }
        self.recount(id, from, what, true);
        match what {
            Move::Inbox => self.items.retain(|&i| i != id),
            Move::Folder(f) => self.folders[f].items.retain(|&i| i != id),
            Move::Delete => self.trash.retain(|&i| i != id),
            Move::Later | Move::Done | Move::Read(_) => {}
        }
        if !switch && self.open != from {
            return None;
        }
        self.open = from;
        let was_empty = self.raw_list().is_empty();
        let list = self.list_mut();
        list.retain(|&i| i != id);
        let ix = ix.min(list.len());
        list.insert(ix, id);
        if switch || was_empty {
            self.selected = ix;
        } else if ix <= self.selected {
            self.selected += 1;
        }
        Some((what, id, ix))
    }

    /// An optimistic move of `id` left its folder for `target` (unknown for a new folder or
    /// Later, where the folder stays).
    fn left(&mut self, id: usize, target: Option<mail::Place>) {
        let m = &mut self.mail[id];
        m.was.push(m.folder.clone());
        m.was_snoozed.push(m.snoozed_until);
        if let Some(target) = target {
            m.folder = target;
        }
    }

    /// Undo or a failed move: back to the folder it left last. Returns that folder.
    fn back(&mut self, id: usize) -> mail::Place {
        let m = &mut self.mail[id];
        if let Some(folder) = m.was.pop() {
            m.folder = folder;
        }
        if let Some(until) = m.was_snoozed.pop() { m.snoozed_until = until; }
        m.folder.clone()
    }

    /// The id in `mail` for a store row, refreshed from the summary. A loaded body stays.
    fn intern(&mut self, m: &lagom_core::store::MessageSummary, seen: &HashSet<i64>, now: chrono::DateTime<chrono::Local>) -> usize {
        let mut fresh = Mail::from_summary(m, now);
        // Read here, and the server has not confirmed it yet.
        if seen.contains(&m.id) {
            fresh.unread = false;
        }
        match self.by_store.get(&m.id) {
            Some(&id) => {
                fresh.body = std::mem::take(&mut self.mail[id].body);
                fresh.text = self.mail[id].text.take();
                fresh.html = self.mail[id].html.take();
                fresh.rich = self.mail[id].rich.take();
                fresh.inline = self.mail[id].inline.clone();
                fresh.inline_referenced = self.mail[id].inline_referenced;
                fresh.oversized = self.mail[id].oversized;
                fresh.inline_pending = self.mail[id].inline_pending;
                fresh.inline_retry_after = self.mail[id].inline_retry_after;
                fresh.remote = self.mail[id].remote;
                fresh.attachments = std::mem::take(&mut self.mail[id].attachments);
                if m.has_attachments && fresh.attachments.is_empty() {
                    fresh.body.clear();
                }
                fresh.was = std::mem::take(&mut self.mail[id].was);
                fresh.was_snoozed = std::mem::take(&mut self.mail[id].was_snoozed);
                self.mail[id] = fresh;
                id
            }
            None => {
                self.mail.push(fresh);
                self.by_store.insert(m.id, self.mail.len() - 1);
                self.mail.len() - 1
            }
        }
    }

    /// Takes a store read. The selection stays on its message where it can.
    fn apply(&mut self, mut snap: mail::Snapshot, seen: &HashSet<i64>, now: chrono::DateTime<chrono::Local>) {
        self.unsynced = snap.unsynced;
        for (rows, slot) in [(&snap.inbox, Some(0)), (&snap.open, match self.open_kind() {
            Some(Kind::Done) => Some(1), Some(Kind::Sent) => Some(2), _ => None,
        })] {
            if let Some(slot) = slot {
                for m in rows.iter().filter(|m| !m.seen && seen.contains(&m.id)) {
                    if let Some(counts) = snap.account_unread.get_mut(&m.account) { counts[slot] = counts[slot].saturating_sub(1); }
                }
            }
        }
        self.account_unread = snap.account_unread;
        let keep = self.current().and_then(|id| self.mail[id].store);
        self.items = snap.inbox.iter().map(|m| self.intern(m, seen, now)).collect();
        // Like the unread counts above: a message read here may not be read in the store yet.
        self.later = snap.later_unread.iter().filter(|id| !seen.contains(id)).count();
        folders::merge(&mut self.folders, &snap.folders);
        if let Some(f) = self.open {
            if self.folders[f].gone && !matches!(self.folders[f].kind, Kind::Done | Kind::Sent) {
                self.open = None;
            } else {
                if self.folders[f].gone { self.folders[f].gone = false; self.folders[f].store = None; }
                *self.list_mut() = snap.open.iter().map(|m| self.intern(m, seen, now)).collect();
            }
        }
        self.regroup();
        let found = keep.and_then(|s| self.list().iter().position(|&id| self.members(id).iter().any(|&member| self.mail[member].store == Some(s))));
        self.selected = found.unwrap_or(self.selected).min(self.list().len().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_actions_and_undo_stay_in_the_folder() {
        for what in [Move::Done, Move::Later, Move::Delete, Move::Folder(0)] {
            let mut inbox = Inbox::demo(4);
            inbox.group = true;
            for mail in &mut inbox.mail { mail.date = 0; }
            for id in [0, 1, 7] {
                inbox.mail[id].thread_id = "conversation".into();
                inbox.mail[id].date = id as i64;
            }
            inbox.regroup();
            assert_eq!(inbox.list().len(), 3);
            assert_eq!(inbox.members(1), [0, 1]);
            inbox.selected = 1;
            let keep = inbox.current();
            inbox.act_at(0, what).unwrap();
            assert!(!inbox.items.contains(&0) && !inbox.items.contains(&1));
            assert!(inbox.folders[0].items.contains(&7));
            assert_eq!(inbox.current(), keep);
            assert_eq!(inbox.batches.last().unwrap(), &[0, 1]);
            let (_, id, _) = inbox.undo().unwrap();
            assert_eq!(id, 1);
            assert_eq!(inbox.members(id), [0, 1]);
            assert!(inbox.history.is_empty());
            assert_eq!(inbox.list().len(), 3);
            inbox.group = false;
            assert_eq!(inbox.list().len(), 4);
        }
    }

    #[test]
    fn failed_thread_member_does_not_undo_successful_members_twice() {
        let mut inbox = Inbox::demo(3);
        inbox.group = true;
        inbox.mail[0].thread_id = "thread".into();
        inbox.mail[1].thread_id = "thread".into();
        inbox.regroup();
        inbox.act_at(0, Move::Delete).unwrap();
        inbox.revert(0, None).unwrap();
        assert_eq!(inbox.batches, [vec![1]]);
        inbox.undo().unwrap();
        assert_eq!(inbox.items.iter().filter(|&&id| id == 0).count(), 1);
        assert_eq!(inbox.items.iter().filter(|&&id| id == 1).count(), 1);
        assert!(inbox.trash.is_empty());
        assert_eq!(inbox.list().len(), 2);
    }

    #[test]
    fn virtual_ranges_include_partial_rows_and_trailing_ghosts() {
        let empty = RowLayout { len: 0, headers: Vec::new(), changes: Vec::new() };
        assert_eq!(empty.visible(0., 600.), 0..0);
        assert_eq!(empty.bottom(), LIST_PAD);
        let layout = RowLayout { len: 10_000, headers: Vec::new(), changes: Vec::new() };
        assert_eq!(layout.visible(row_y(5000) + ROW_H / 2., 5. * ROW_H), 4998..5008);
        assert_eq!(layout.visible(row_y(9999), 5. * ROW_H), 9997..10_000);
        let moving = RowLayout { len: 10, headers: Vec::new(), changes: vec![(0, -ROW_H), (1, ROW_H / 2.), (10, ROW_H / 4.)] };
        assert_eq!(moving.y(1), LIST_PAD);
        assert!((moving.y(2) - LIST_PAD - 1.5 * ROW_H).abs() < 0.001);
        assert!((moving.bottom() - LIST_PAD - 9.75 * ROW_H).abs() < 0.001);
        assert_eq!(moving.index_at(moving.y(10) + ROW_H / 8.), 10);
    }

    #[test]
    fn held_arrow_key_highlight_keeps_up() {
        let t0 = Instant::now();
        let single = Glide::new(None, row_y(0), row_y(1), t0, 0);
        assert_eq!(single.dur, GLIDE);
        // macOS repeats a held key after a delay (225 ms at the shortest), then up to 30 times a
        // second. Each repeat starts from where the highlight is.
        let (delay, step) = (Duration::from_millis(225), Duration::from_millis(33));
        let mut glide = single;
        for n in 1..=20 {
            let now = t0 + delay + step * (n - 1);
            let lag = (row_y(n as usize) - glide.y(now)) / ROW_H;
            assert!(lag < 0.5, "press {n}: highlight {lag:.2} rows behind");
            glide = Glide::new(Some(glide), row_y(n as usize), row_y(n as usize + 1), now, n as usize);
            // The first glide lands before the key starts repeating, so the first repeat takes the full curve.
            assert_eq!(glide.dur, if n == 1 { GLIDE } else { GLIDE_REPEAT });
        }
        // Once it lands, the next single press takes the full curve again.
        let later = t0 + delay + step * 20 + GLIDE;
        assert_eq!(Glide::new(Some(glide), row_y(21), row_y(22), later, 21).dur, GLIDE);
    }

    #[test]
    fn attachment_metadata_survives_reload_and_missing_metadata_reloads_body() {
        let mut inbox = Inbox::live();
        let summary = lagom_core::store::MessageSummary { id: 1, has_attachments: true, ..Default::default() };
        let seen = HashSet::new();
        let now = chrono::Local::now();
        let id = inbox.intern(&summary, &seen, now);
        inbox.mail[id].body = vec!["body".into()];
        inbox.intern(&summary, &seen, now);
        assert!(inbox.mail[id].body.is_empty());
        inbox.mail[id].attachments = vec![lagom_core::attachment::Attachment { section: "2".into(), filename: "file.pdf".into(), ..Default::default() }];
        inbox.mail[id].body = vec!["body".into()];
        inbox.intern(&summary, &seen, now);
        assert_eq!(inbox.mail[id].body, ["body"]);
        assert_eq!(inbox.mail[id].attachments[0].filename, "file.pdf");
    }

    #[test]
    fn move_stays_in_bounds() {
        let mut inbox = Inbox::new(3, 0);
        inbox.prev();
        assert_eq!(inbox.selected, 0);
        inbox.next();
        inbox.next();
        inbox.next();
        assert_eq!(inbox.selected, 2);
        inbox.prev();
        assert_eq!(inbox.current(), Some(1));
    }

    #[test]
    fn done_selects_the_next_message() {
        let mut inbox = Inbox::new(3, 0);
        inbox.next();
        assert_eq!(inbox.act_at(inbox.selected, Move::Done), Some((1, 1)));
        assert_eq!(inbox.items, [0, 2]);
        assert_eq!(inbox.current(), Some(2));
        // At the end, the one above becomes selected.
        assert_eq!(inbox.act_at(inbox.selected, Move::Done), Some((2, 1)));
        assert_eq!(inbox.current(), Some(0));
        assert_eq!(inbox.later, 0);
    }

    #[test]
    fn later_counts_up() {
        let mut inbox = Inbox::new(2, 0);
        inbox.act_at(inbox.selected, Move::Later);
        assert_eq!(inbox.later, 1);
        assert_eq!(inbox.items, [1]);
    }

    #[test]
    fn later_counts_only_unread_mail() {
        let mut inbox = Inbox::new(3, 0);
        inbox.mail[1].unread = false;
        inbox.act_at(1, Move::Later);
        assert_eq!(inbox.later, 0);
        inbox.act_at(0, Move::Later);
        assert_eq!(inbox.later, 1);
        // Reading snoozed mail counts it down wherever it shows; marking it unread counts it up.
        let mut inbox = Inbox::new(1, 1);
        inbox.mail[1].snoozed_until = Some(i64::MAX);
        inbox.set_unread(1, false);
        assert_eq!(inbox.later, 0);
        inbox.set_unread(1, true);
        assert_eq!(inbox.later, 1);
    }

    #[test]
    fn later_count_leaves_out_mail_read_here_but_not_yet_in_the_store() {
        let mut inbox = Inbox::live();
        let snap = mail::Snapshot { later_unread: vec![5, 6], ..Default::default() };
        inbox.apply(snap, &HashSet::from([5, 9]), chrono::Local::now());
        assert_eq!(inbox.later, 1);
    }

    #[test]
    fn undo_reverses_in_order() {
        let mut inbox = Inbox::new(4, 2);
        inbox.next();
        inbox.act_at(inbox.selected, Move::Done); // removes 1
        inbox.act_at(inbox.selected, Move::Later); // removes 2
        inbox.next();
        assert_eq!(inbox.undo(), Some((Move::Later, 2, 1)));
        assert_eq!((inbox.later, inbox.current()), (2, Some(2)));
        assert_eq!(inbox.undo(), Some((Move::Done, 1, 1)));
        assert_eq!(inbox.items, [0, 1, 2, 3]);
        assert_eq!(inbox.current(), Some(1));
        assert_eq!(inbox.undo(), None);
    }

    #[test]
    fn act_at_keeps_the_selection_on_its_message() {
        let mut inbox = Inbox::new(4, 0);
        inbox.select(2);
        assert_eq!(inbox.act_at(0, Move::Done), Some((0, 0)));
        assert_eq!(inbox.current(), Some(2));
        assert_eq!(inbox.act_at(2, Move::Later), Some((3, 2)));
        assert_eq!(inbox.current(), Some(2));
        assert_eq!(inbox.act_at(5, Move::Done), None);
        assert_eq!(inbox.undo(), Some((Move::Later, 3, 2)));
        assert_eq!(inbox.items, [1, 2, 3]);
    }

    fn swipe(moves: &[(f32, f32)]) -> Swipe {
        let mut s = Swipe::start(7);
        for &(x, y) in moves {
            s.moved(x, y);
        }
        s
    }

    #[test]
    fn swipe_locks_direction_after_slop() {
        assert_eq!(swipe(&[(3., 1.)]), Swipe::Undecided { id: 7, dx: 3., dy: 1. });
        // Mostly horizontal: the row follows every pixel, vertical motion is ignored once locked.
        assert_eq!(swipe(&[(10., 2.), (6., 40.)]), Swipe::Row { id: 7, dx: 16. });
        // Mostly vertical: a list scroll, and later horizontal motion never turns it into a swipe.
        assert_eq!(swipe(&[(2., 9.), (200., 0.)]), Swipe::Scroll);
        assert_eq!(swipe(&[(-20., 0.)]).offset(7), Some(-20.));
        assert_eq!(swipe(&[(-20., 0.)]).offset(3), None);
    }

    #[test]
    fn swipe_threshold_decides_the_move() {
        assert_eq!(swipe(&[(THRESHOLD, 0.)]).end(), Some((7, THRESHOLD, Some(Move::Done))));
        assert_eq!(swipe(&[(-THRESHOLD - 1., 0.)]).end(), Some((7, -THRESHOLD - 1., Some(Move::Later))));
        // Short of it, or back towards the start: spring back.
        assert_eq!(swipe(&[(119., 0.)]).end(), Some((7, 119., None)));
        assert_eq!(swipe(&[(150., 0.), (-140., 0.)]).end(), Some((7, 10., None)));
        assert_eq!(swipe(&[(0., 30.)]).end(), None);
    }

    #[test]
    fn crossings_count_stages_but_not_the_end() {
        let row = |dx| Swipe::Row { id: 7, dx };
        assert_eq!(crossings(Swipe::start(7), row(THRESHOLD)), 1);
        assert_eq!(crossings(row(THRESHOLD), row(-THRESHOLD)), 2);
        assert_eq!(crossings(row(0.), row(-DELETE_THRESHOLD)), 2);
        assert_eq!(crossings(row(-DELETE_THRESHOLD), row(-DELETE_THRESHOLD - 50.)), 0);
        assert_eq!(crossings(row(-DELETE_THRESHOLD), Swipe::Idle), 0);
        assert_eq!(crossings(Swipe::start(7), Swipe::Scroll), 0);
    }

    #[test]
    fn long_left_swipe_deletes() {
        // Left has two stages: Later past 120 px, Delete past 60 % of the row.
        assert_eq!(swipe(&[(-DELETE_THRESHOLD + 1., 0.)]).end(), Some((7, -DELETE_THRESHOLD + 1., Some(Move::Later))));
        assert_eq!(swipe(&[(-DELETE_THRESHOLD, 0.)]).end(), Some((7, -DELETE_THRESHOLD, Some(Move::Delete))));
        // Back below the delete threshold is Later again; back near the start springs back.
        assert_eq!(swipe(&[(-300., 0.), (100., 0.)]).end(), Some((7, -200., Some(Move::Later))));
        assert_eq!(swipe(&[(-300., 0.), (250., 0.)]).end(), Some((7, -50., None)));
        // Right has no long stage.
        assert_eq!(reach(400.), Some(Move::Done));
        assert_eq!(reach(-0.), None);
    }

    #[test]
    fn delete_goes_to_trash_and_undo_restores() {
        let mut inbox = Inbox::new(3, 0);
        inbox.next();
        assert_eq!(inbox.act_at(inbox.selected, Move::Delete), Some((1, 1)));
        assert_eq!((inbox.items.as_slice(), inbox.trash.as_slice()), ([0, 2].as_slice(), [1].as_slice()));
        assert_eq!(inbox.current(), Some(2));
        assert_eq!(inbox.undo(), Some((Move::Delete, 1, 1)));
        assert_eq!(inbox.items, [0, 1, 2]);
        assert!(inbox.trash.is_empty());
        assert_eq!((inbox.current(), inbox.later), (Some(1), 0));
    }

    #[test]
    fn trash_can_restore_to_inbox_and_undo() {
        let mut inbox = Inbox::demo(3);
        inbox.act_at(1, Move::Delete).unwrap();
        inbox.open(inbox.find_kind(Kind::Trash));
        assert_eq!(inbox.list(), &[1]);
        assert_eq!(inbox.act_at(0, Move::Delete), None);
        assert_eq!(inbox.act_at(0, Move::Inbox), Some((1, 0)));
        assert!(inbox.list().is_empty());
        assert_eq!(inbox.items, [1, 0, 2]);
        assert_eq!(inbox.undo(), Some((Move::Inbox, 1, 0)));
        assert_eq!(inbox.list(), &[1]);
        assert_eq!(inbox.items, [0, 2]);
        inbox.open(None);
        assert_eq!(inbox.act_at(0, Move::Inbox), None);
    }

    #[test]
    fn mouse_click_versus_drag() {
        let drag = |moves: &[(f32, f32)]| {
            let mut s = Swipe::start(7);
            for &(x, y) in moves {
                s.moved_with(x, y, MOUSE_SLOP);
            }
            s
        };
        // A press that moves less than 6 px is a click: nothing to end, the row stays put.
        let mut click = drag(&[(2., 1.), (3., -2.)]);
        assert_eq!(click.offset(7), None);
        assert_eq!(click.end(), None);
        // 6 px, mostly horizontal: a swipe that follows the pointer, decided like the trackpad.
        assert_eq!(drag(&[(6., 2.)]), Swipe::Row { id: 7, dx: 6. });
        assert_eq!(drag(&[(-6., 0.), (-300., 0.)]).end(), Some((7, -306., Some(Move::Delete))));
        // Mostly vertical: nothing happens, even when it later goes sideways.
        assert_eq!(drag(&[(1., 6.), (200., 0.)]).end(), None);
        // The same 6 px is still inside the trackpad slop.
        assert!(matches!(swipe(&[(6., 0.)]), Swipe::Undecided { .. }));
    }

    #[test]
    fn swipe_ignores_motion_after_it_ends() {
        let mut s = swipe(&[(150., 0.)]);
        assert!(s.end().is_some());
        // Momentum events after Ended arrive as Moved; Idle drops them, so nothing acts twice.
        s.moved(300., 0.);
        assert_eq!(s, Swipe::Idle);
        assert_eq!(s.end(), None);
    }

    fn with_folders() -> Inbox {
        Inbox { later: 0, ..Inbox::demo(INBOX_LEN) }
    }

    #[test]
    fn move_to_folder_and_undo() {
        let mut inbox = with_folders();
        // Tickets (5) into Trains (2): it leaves the inbox, the next message is selected.
        inbox.select(5);
        assert_eq!(inbox.act_at(inbox.selected, Move::Folder(2)), Some((5, 5)));
        assert_eq!(inbox.current(), Some(6));
        assert_eq!(inbox.folders[2].items, [5, 12]);
        // Moving into the folder already open does nothing.
        inbox.open(Some(2));
        assert_eq!(inbox.act_at(0, Move::Folder(2)), None);
        // Undo from another list goes back to the inbox, at the same place.
        assert_eq!(inbox.undo(), Some((Move::Folder(2), 5, 5)));
        assert_eq!((inbox.open, inbox.current()), (None, Some(5)));
        assert_eq!(inbox.folders[2].items, [12]);
        assert_eq!(inbox.items, (0..INBOX_LEN).collect::<Vec<_>>());
    }

    #[test]
    fn act_inside_a_folder() {
        let mut inbox = with_folders();
        inbox.open(Some(0));
        assert_eq!(inbox.list(), &[7, 8, 9]);
        inbox.act_at(0, Move::Done);
        assert_eq!((inbox.list().len(), inbox.current()), (2, Some(8)));
        inbox.open(None);
        assert_eq!(inbox.undo(), Some((Move::Done, 7, 0)));
        assert_eq!((inbox.open, inbox.list().len()), (Some(0), 3));
    }

    #[test]
    fn folder_counts_are_unread_only() {
        let mut inbox = with_folders();
        let counts: Vec<_> = (0..inbox.folders.len()).map(|f| inbox.unread(f)).collect();
        assert_eq!(counts, [3, 0, 1, 0, 0, 0, 0, 1, 2, 2, 2, 0]);
        // A read message (Build bot) into Travel keeps Travel at zero; an unread one counts.
        inbox.act_at(2, Move::Folder(1));
        assert_eq!(inbox.unread(1), 0);
        inbox.act_at(0, Move::Folder(1));
        assert_eq!(inbox.unread(1), 1);
    }

    #[test]
    fn create_folder_from_the_palette() {
        let mut inbox = with_folders();
        let f = inbox.create_folder("Taxes");
        assert_eq!(folders::path(&inbox.folders, f), "Taxes");
        inbox.act_at(1, Move::Folder(f));
        assert_eq!(inbox.folders[f].items, [1]);
        assert_eq!(inbox.act_at(0, Move::Folder(99)), None);
    }

    #[test]
    fn failed_move_comes_back_and_keeps_the_selection() {
        let mut inbox = with_folders();
        // Archive 1, then 3 (ids), selection on 4 after both.
        inbox.act_at(1, Move::Done);
        inbox.act_at(2, Move::Folder(1));
        assert_eq!(inbox.items, [0, 2, 4, 5, 6]);
        inbox.select(2);
        // The server refuses the first move: 1 comes back at its place, 4 stays selected.
        assert_eq!(inbox.revert(1, None), Some((Move::Done, 1, 1)));
        assert_eq!((inbox.items.as_slice(), inbox.current()), ([0, 1, 2, 4, 5, 6].as_slice(), Some(4)));
        // The second fails while another list is open: no row now, but the counts go back.
        let before = inbox.unread(1);
        inbox.open(Some(0));
        assert_eq!(inbox.revert(3, None), None);
        assert_eq!(inbox.unread(1), before - 1);
        assert!(!inbox.folders[1].items.contains(&3));
        // Nothing left to revert or undo.
        assert_eq!(inbox.revert(3, None), None);
        assert_eq!(inbox.undo(), None);
    }

    #[test]
    fn undo_goes_back_to_the_folder_the_action_left() {
        use mail::Place::{Folder as F, New};
        let mut inbox = with_folders();
        inbox.mail[1].folder = F(10);
        // INBOX 10 to Projects 20, then from Projects to Archive 30, before any store read.
        inbox.left(1, Some(F(20)));
        inbox.left(1, Some(F(30)));
        assert_eq!(inbox.mail[1].folder, F(30));
        assert_eq!(inbox.back(1), F(20));
        assert_eq!(inbox.back(1), F(10));
        // Nothing left: it stays where it is.
        assert_eq!(inbox.back(1), F(10));
        // Later keeps the folder but still stacks, so undo stays in step.
        inbox.left(1, None);
        assert_eq!((inbox.mail[1].folder.clone(), inbox.back(1)), (F(10), F(10)));
        // Into a folder ⌘K is still creating, archived there: undo goes back to it by name.
        inbox.left(1, Some(New("Projects".into())));
        inbox.left(1, Some(F(30)));
        assert_eq!(inbox.back(1), New("Projects".into()));
    }

    #[test]
    fn no_move_into_the_list_it_is_in() {
        let mut inbox = with_folders();
        let done = inbox.folders.len();
        inbox.folders.push(Folder { kind: Kind::Done, ..Folder::new("Archive", None, &[0]) });
        inbox.folders.push(Folder { kind: Kind::Later, ..Folder::new("Later", None, &[1]) });
        inbox.open(Some(done));
        assert_eq!(inbox.act_at(0, Move::Done), None);
        assert!(inbox.act_at(0, Move::Delete).is_some());
        inbox.open(Some(done + 1));
        inbox.later = 1;
        assert_eq!(inbox.act_at(0, Move::Later), None);
        // Done on a message in Later takes it off Later.
        assert!(inbox.act_at(0, Move::Done).is_some());
        assert_eq!(inbox.later, 0);
    }

    #[test]
    fn store_reads_keep_ids_and_selection() {
        use lagom_core::store::{Folder as F, FolderRole, MessageSummary};
        let summary = |id: i64, subject: &str| MessageSummary { id, folder: 1, subject: subject.into(), seen: false, ..Default::default() };
        let snap = |rows: Vec<MessageSummary>| mail::Snapshot {
            inbox: rows,
            folders: vec![F { id: 1, account: "a".into(), name: "INBOX".into(), delimiter: None, role: FolderRole::Inbox, uidvalidity: None, uidnext: None, last_uid: 0, highest_modseq: None, unread: 0 }],
            ..Default::default()
        };
        let now = chrono::Local::now();
        let mut inbox = Inbox::live();
        inbox.apply(snap(vec![summary(10, "a"), summary(11, "b"), summary(12, "c")]), &HashSet::new(), now);
        assert_eq!(inbox.items.len(), 3);
        inbox.select(1);
        inbox.mail[1].body = vec!["loaded".into()];
        // New mail on top, 11 marked read here: same id for 11, body kept, still selected.
        inbox.apply(snap(vec![summary(13, "d"), summary(10, "a"), summary(11, "b")]), &[11].into(), now);
        assert_eq!(inbox.items, [3, 0, 1]);
        assert_eq!((inbox.current(), inbox.mail[1].unread, inbox.mail[1].body.len()), (Some(1), false, 1));
    }

    #[test]
    fn reaching_zero() {
        let mut inbox = Inbox::new(2, 0);
        inbox.act_at(inbox.selected, Move::Done);
        inbox.act_at(inbox.selected, Move::Later);
        assert!(inbox.items.is_empty());
        assert_eq!(inbox.current(), None);
        assert_eq!(inbox.act_at(inbox.selected, Move::Done), None);
        inbox.next();
        inbox.prev();
        assert_eq!(inbox.undo(), Some((Move::Later, 1, 0)));
        assert_eq!(inbox.current(), Some(1));
    }
}

/// Key dispatch through GPUI's test window: real bindings, contexts and focus, no key presses.
#[cfg(test)]
mod dispatch {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;

    pub(super) fn open(cx: &mut TestAppContext) -> (Entity<MainWindow>, &mut VisualTestContext) {
        cx.update(|cx| {
            bind_keys(cx);
            crate::text_input::bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::new(true, window, cx));
        view.update(cx, |v, cx| v.open_box(None, cx));
        (view, cx)
    }

    fn inbox_len(view: &Entity<MainWindow>, cx: &mut VisualTestContext) -> usize {
        view.read_with(cx, |v, _| v.inbox.list().len())
    }

    #[gpui::test]
    fn swipe_ticks_once_per_threshold_crossing(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let wheel = |touch_phase, x: f32| ScrollWheelEvent {
            delta: ScrollDelta::Pixels(gpui::point(px(x), px(0.))),
            touch_phase,
            ..Default::default()
        };
        let ticks = || TICKS.with(|t| t.get());
        view.update(cx, |v, cx| {
            v.under = Some(v.inbox.list()[0]);
            let start = ticks();
            v.on_scroll(&wheel(TouchPhase::Started, 0.), cx);
            // (row offset, ticks so far): past Done and held there, back, Later, Delete, back to
            // Later, back to neutral, Done again.
            let d = DELETE_THRESHOLD;
            let mut at = 0.;
            // Then one jump across Later and Delete and back: two ticks each way.
            for (to, want) in [(125., 1), (126., 1), (127., 1), (117., 2), (-125., 3), (-d, 4), (-d - 30., 4), (-d + 5., 5), (-100., 6), (130., 7), (-100., 8), (-d - 15., 10), (-100., 12)] {
                v.on_scroll(&wheel(TouchPhase::Moved, to - at), cx);
                at = to;
                assert_eq!(ticks() - start, want, "at {to}");
            }
            // Lifting the fingers acts without a tick of its own.
            v.on_scroll(&wheel(TouchPhase::Ended, 0.), cx);
            assert_eq!(ticks() - start, 12);
        });
    }

    #[gpui::test]
    fn cancelled_trackpad_swipe_springs_back_without_acting(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let wheel = |touch_phase, x: f32| ScrollWheelEvent {
            delta: ScrollDelta::Pixels(gpui::point(px(x), px(0.))),
            touch_phase,
            ..Default::default()
        };
        // The same gesture past the Done threshold: a cancel keeps the row, a lift moves it.
        for (end, acts) in [(TouchPhase::Cancelled, false), (TouchPhase::Ended, true)] {
            view.update(cx, |v, cx| {
                let (n, id) = (v.inbox.list().len(), v.inbox.list()[0]);
                v.under = Some(id);
                v.on_scroll(&wheel(TouchPhase::Started, 0.), cx);
                v.on_scroll(&wheel(TouchPhase::Moved, THRESHOLD + 30.), cx);
                assert_eq!(v.swipe.offset(id), Some(THRESHOLD + 30.));
                v.on_scroll(&wheel(end, 0.), cx);
                assert_eq!(v.swipe, Swipe::Idle, "{end:?}");
                assert_eq!(v.inbox.list().len() < n, acts, "{end:?}");
                if !acts {
                    assert!(v.ghosts.is_empty() && v.spring.is_some_and(|s| s.0 == id));
                }
            });
        }
    }

    #[gpui::test]
    fn mailto_opens_a_filled_new_message(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let link = lagom_core::compose::parse_mailto("mailto:a@example.test?cc=c@example.test&bcc=b@example.test&subject=Hi&body=Line%201%0D%0ALine%202").unwrap();
        view.update_in(cx, |v, window, cx| v.compose_mailto(link.clone(), window, cx));
        let compose = view.read_with(cx, |v, _| v.compose.clone()).expect("compose opens");
        let mail = compose.read_with(cx, |c, cx| c.outgoing(cx));
        assert_eq!((mail.to, mail.cc, mail.bcc), (vec!["a@example.test".into()], vec!["c@example.test".into()], vec!["b@example.test".into()]));
        assert_eq!(mail.subject, "Hi");
        assert!(mail.text.starts_with("Line 1\nLine 2"), "{:?}", mail.text);
        assert!(mail.in_reply_to.is_none());
        // A second link never replaces the open message.
        view.update_in(cx, |v, window, cx| v.compose_mailto(lagom_core::compose::Mailto::default(), window, cx));
        assert!(view.read_with(cx, |v, _| v.compose.as_ref() == Some(&compose)));
    }

    #[gpui::test]
    fn conversation_reading_and_setting_keep_thread_rows_virtual(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        view.update(cx, |v, cx| {
            for (id, mail) in v.inbox.mail.iter_mut().enumerate() {
                mail.thread_id = format!("thread-{}", id / 2);
                mail.date = -(id as i64);
                mail.unread = id == 1;
            }
            v.inbox.regroup();
            v.reading_thread = None;
            cx.notify();
        });
        frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.list().len(), 5_000);
            assert_eq!(v.reading_members, [1, 0]);
            assert!(v.expanded.contains_key(&1));
        });
        assert!(children(&view, cx) <= 15);
        view.update(cx, |v, cx| {
            v.toggle_message(0, true, cx);
            assert_eq!(v.expanded.len(), 2);
            v.toggle_message(1, true, cx);
            assert_eq!(v.expanded.len(), 1);
        });
        cx.simulate_keystrokes("j");
        frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.inbox.current()), Some(2));
        view.update(cx, |v, cx| v.act(Move::Delete, cx));
        assert_eq!(inbox_len(&view, cx), 4_999);
        view.update(cx, |v, cx| v.undo(cx));
        assert_eq!(inbox_len(&view, cx), 5_000);
        view.update(cx, |v, cx| {
            v.toggle_conversations(cx);
            assert_eq!(v.inbox.list().len(), 10_000);
            v.toggle_conversations(cx);
            assert_eq!(v.inbox.list().len(), 5_000);
            v.inbox.selected = 2500;
            v.scroll.set_offset(gpui::point(px(0.), px(-row_y(2500))));
            v.clear_motion();
        });
        frame(cx);
        assert!(children(&view, cx) <= 15);
    }

    #[gpui::test]
    fn today_does_not_undo_hidden_mail_without_a_toast(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update_in(cx, |v, window, cx| {
            v.act(Move::Done, cx);
            v.show_home(window, cx);
        });
        let count = inbox_len(&view, cx);
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(inbox_len(&view, cx), count);
    }

    #[gpui::test]
    fn inline_folder_name_enter_escape_and_validation(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let n = view.read_with(cx, |v, _| v.inbox.folders.len());
        view.update_in(cx, |v, window, cx| v.new_folder(window, cx));
        cx.simulate_input("Cancelled");
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(v.folder_name.is_none());
            assert_eq!(v.inbox.folders.len(), n);
        });
        view.update_in(cx, |v, window, cx| v.new_folder(window, cx));
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |v, _| v.folder_name.is_some() && v.inbox.folders.len() == n));
        cx.simulate_input("  Taxes  ");
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| {
            assert!(v.folder_name.is_none());
            assert_eq!(v.inbox.folders.len(), n + 1);
            assert_eq!(v.inbox.folders.last().unwrap().name, "Taxes");
            assert!(v.all_folders);
            assert!(v.toast.is_none());
        });
        view.update_in(cx, |v, window, cx| v.new_folder(window, cx));
        cx.simulate_input("taxes");
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |v, _| v.folder_name.is_some() && v.inbox.folders.len() == n + 1));
        cx.simulate_keystrokes("escape");
        cx.simulate_keystrokes("j");
        assert_eq!(view.read_with(cx, |v, _| v.inbox.selected), 1);
    }

    #[gpui::test]
    fn new_folder_stays_reachable_with_many_folders(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, _| {
            v.inbox = Inbox::new(0, 0);
            v.inbox.folders = (0..100).map(|i| Folder::new(&format!("Folder {i}"), None, &[])).collect();
        });
        cx.simulate_resize(gpui::size(px(1440.), px(700.)));
        frame(cx);
        let add = cx.debug_bounds("add-folder").unwrap().center();
        cx.simulate_click(add, Default::default());
        cx.simulate_input("New folder");
        cx.simulate_keystrokes("enter");
        frame(cx);
        let new = cx.debug_bounds("folder-100").unwrap();
        assert_eq!(new.size.height, px(SIDEBAR_ROW));
        assert!(new.top() >= px(0.) && new.bottom() <= px(700.), "new folder outside the window: {new:?}");
        cx.simulate_click(new.center(), Default::default());
        assert_eq!(view.read_with(cx, |v, _| v.inbox.open), Some(100));
        cx.simulate_event(ScrollWheelEvent {
            position: new.center(),
            delta: ScrollDelta::Lines(gpui::point(0., 1000.)),
            ..Default::default()
        });
        frame(cx);
        let first = cx.debug_bounds("folder-0").unwrap();
        assert_eq!(first.size.height, px(SIDEBAR_ROW));
        assert!(first.top() >= px(0.) && first.bottom() <= px(700.));
        cx.simulate_click(first.center(), Default::default());
        assert_eq!(view.read_with(cx, |v, _| v.inbox.open), Some(0));
        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("move Palette folder");
        cx.simulate_keystrokes("enter");
        frame(cx);
        let new = cx.debug_bounds("folder-101").unwrap();
        let settings = cx.debug_bounds("settings").unwrap();
        assert_eq!(new.size.height, px(SIDEBAR_ROW));
        let add = cx.debug_bounds("add-folder").unwrap();
        assert!(new.top() >= add.bottom() && new.bottom() <= settings.top());
        assert!(settings.bottom() <= px(700.));
        cx.simulate_click(new.center(), Default::default());
        assert_eq!(view.read_with(cx, |v, _| v.inbox.open), Some(101));
        cx.simulate_click(settings.center(), Default::default());
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(_))));
    }

    #[gpui::test]
    fn both_sidebar_buttons_open_the_folder_field(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, _| v.inbox = Inbox::new(0, 0));
        for button in ["add-folder", "new-folder"] {
            frame(cx);
            let at = cx.debug_bounds(button).unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.simulate_input("New folder");
            assert_eq!(view.read_with(cx, |v, cx| v.folder_name.as_ref().unwrap().read(cx).text().to_string()), "New folder");
            cx.simulate_keystrokes("escape");
            assert!(view.read_with(cx, |v, _| v.folder_name.is_none()));
        }
    }

    #[gpui::test]
    fn sidebar_counts_chevrons_and_add_folder_share_one_edge(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        frame(cx);
        let count = cx.debug_bounds("Inbox-count").unwrap().right();
        let parent = view.read_with(cx, |v, _| (0..v.inbox.folders.len()).find(|&f| folders::has_children(&v.inbox.folders, f) && v.inbox.folders[f].listed())).unwrap();
        assert_eq!(cx.debug_bounds(format!("folder-{parent}-chevron").leak()).unwrap().right() - px(4.), count);
        // Glyph ends: the 20 px add button keeps 2 px around its 16 px glyph; the chevron box overhangs by 4.
        assert_eq!(cx.debug_bounds("add-folder").unwrap().right() - px(2.), count);
        assert_eq!(cx.debug_bounds("disclosure-Sent").unwrap().right() - px(4.), count);
    }

    fn large_list(cx: &mut TestAppContext) -> (Entity<MainWindow>, &mut VisualTestContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, _| {
            v.inbox.mail = vec![Mail { from: "Sender".into(), subject: "Subject".into(), snippet: "Preview".into(), ..Mail::default() }; 10_000];
            v.inbox.items = (0..10_000).collect();
            v.inbox.regroup();
        });
        cx.simulate_resize(gpui::size(px(1440.), px(600.)));
        (view, cx)
    }

    fn frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    fn children(view: &Entity<MainWindow>, cx: &mut VisualTestContext) -> usize {
        view.read_with(cx, |v, _| (0..).take_while(|&i| v.scroll.bounds_for_item(i).is_some()).count())
    }

    #[gpui::test]
    fn ten_thousand_message_rows(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        let mut elapsed = Duration::ZERO;
        for sample in 0..11 {
            let start = Instant::now();
            frame(cx);
            if sample > 0 { elapsed += start.elapsed(); }
        }
        let count = children(&view, cx);
        eprintln!("10,000 messages: {} row elements, mean full frame {:?} (10 frames, debug, headless)", count - 3, elapsed / 10);
        assert!((5..=12).contains(&(count - 3)), "{count} children");
        for ix in [5000, 9999, 0] {
            view.update(cx, |v, cx| {
                v.scroll.set_offset(gpui::point(px(0.), px(-row_y(ix))));
                cx.notify();
            });
            frame(cx);
            assert!(children(&view, cx) <= 15);
            view.read_with(cx, |v, _| {
                let height = f32::from(v.scroll.bounds().size.height);
                let expected = row_y(10_000) + polish::GROUP_H + LIST_PAD - height;
                assert!((f32::from(v.scroll.max_offset().height) - expected).abs() < 1.);
            });
        }
    }

    fn selected_in_view(view: &Entity<MainWindow>, cx: &mut VisualTestContext) {
        view.read_with(cx, |v, _| {
            let layout = v.row_layout(Instant::now());
            let top = -f32::from(v.scroll.offset().y);
            let height = f32::from(v.scroll.bounds().size.height);
            let visible = layout.visible(top, height);
            assert!(visible.contains(&v.inbox.selected));
            let child = 2 + v.inbox.selected - visible.start + layout.headers.iter().filter(|&&i| i >= visible.start && i <= v.inbox.selected).count();
            let bounds = v.scroll.bounds_for_item(child).unwrap();
            let y = f32::from(bounds.top() - v.scroll.bounds().top()) - top;
            assert!(y >= -1. && y + ROW_H <= height + 1., "selected y {y}, height {height}");
        });
    }

    #[gpui::test]
    fn virtual_rows_keep_navigation_swipe_and_resize(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        view.update(cx, |v, cx| v.select(|inbox| inbox.select(5000), cx));
        frame(cx);
        selected_in_view(&view, cx);
        cx.simulate_keystrokes("down");
        frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.inbox.selected), 5001);
        selected_in_view(&view, cx);
        assert!(children(&view, cx) < 30, "glide copies stay in the viewport");
        cx.simulate_keystrokes("up");
        frame(cx);
        selected_in_view(&view, cx);

        let at = view.read_with(cx, |v, _| {
            let y = row_y(v.inbox.selected) + ROW_H / 2.;
            v.scroll.bounds().origin + v.scroll.offset() + gpui::point(px(50.), px(y))
        });
        cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at + gpui::point(px(60.), px(0.)), MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.swipe.offset(5000).is_some()));
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| matches!(v.swipe, Swipe::Idle)));

        let before = view.read_with(cx, |v, _| v.scroll.offset().y);
        cx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Lines(gpui::point(0., -30.)),
            ..Default::default()
        });
        frame(cx);
        assert!(view.read_with(cx, |v, _| v.scroll.offset().y) < before);
        assert!(children(&view, cx) < 30);

        view.update(cx, |v, cx| v.select(|inbox| inbox.select(9999), cx));
        frame(cx);
        selected_in_view(&view, cx);
        cx.simulate_resize(gpui::size(px(1440.), px(1000.)));
        frame(cx);
        selected_in_view(&view, cx);
        assert!(children(&view, cx) < 40);
        view.update(cx, |v, cx| {
            v.inbox.items.truncate(20);
            v.inbox.regroup();
            v.inbox.selected = 19;
            v.clear_motion();
            cx.notify();
        });
        frame(cx);
        selected_in_view(&view, cx);
        view.update(cx, |v, cx| {
            v.act(Move::Done, cx);
            v.ghosts[0].at = Instant::now() - SPRING;
        });
        frame(cx);
        view.update(cx, |v, cx| v.undo(cx));
        frame(cx);
        // A late frame must reveal the restored last row even if its motion has ended.
        view.update(cx, |v, _| {
            if let Some(row) = v.entering.first_mut() { row.at = Instant::now() - SPRING; }
        });
        frame(cx);
        selected_in_view(&view, cx);
        view.update(cx, |v, cx| v.open_box(Some(0), cx));
        frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.scroll.offset().y), px(0.));
    }

    fn add_rows(v: &mut MainWindow, n: usize) -> Vec<usize> {
        let ids: Vec<usize> = (0..n).map(|_| { v.inbox.mail.push(v.inbox.mail[0].clone()); v.inbox.mail.len() - 1 }).collect();
        v.inbox.items.splice(0..0, ids.iter().copied());
        v.inbox.regroup();
        ids
    }

    #[gpui::test]
    fn arriving_rows_grow_in_at_the_top_and_leaving_rows_fade(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        view.update(cx, |v, _| {
            let before = v.list_before();
            v.settle_list(before);
            assert!(v.entering.is_empty() && v.ghosts.is_empty(), "the first read of a list moves nothing");
            let before = v.list_before();
            let new = add_rows(v, 1)[0];
            v.settle_list(before);
            let g = v.entering.iter().find(|g| g.id == new).expect("the new row grows in");
            assert_eq!((g.ix, g.what), (0, ARRIVE));
            let at = g.at;
            let start = v.row_layout(at);
            assert!((start.y(1) - start.y(0)).abs() < 0.1, "rows below have not moved yet");
            let end = v.row_layout(at + SPRING);
            assert!((end.y(1) - end.y(0) - ROW_H).abs() < 0.1, "then the row has its full height");
            // A row removed by a sync (moved on another device) fades and closes where it was.
            let before = v.list_before();
            let gone = v.inbox.items.remove(3);
            v.inbox.regroup();
            v.settle_list(before);
            let g = v.ghosts.iter().find(|g| g.id == gone).expect("the removed row fades out");
            assert_eq!((g.ix, g.what), (3, ARRIVE));
            // Back before its exit ends: one row, no ghost beside it.
            let before = v.list_before();
            v.inbox.items.insert(3, gone);
            v.inbox.regroup();
            v.settle_list(before);
            assert!(!v.ghosts.iter().any(|g| g.id == gone));
            assert!(v.entering.iter().any(|g| g.id == gone));
            // A page of rows, or another list, appears at once.
            v.entering.clear();
            v.ghosts.clear();
            let before = v.list_before();
            add_rows(v, SETTLE_MAX + 1);
            v.settle_list(before);
            assert!(v.entering.is_empty());
            let before = v.list_before();
            v.inbox.unread_only = true;
            add_rows(v, 1);
            v.settle_list(before);
            assert!(v.entering.is_empty());
        });
        frame(cx);
    }

    #[gpui::test]
    fn arriving_rows_above_a_scrolled_list_keep_it_still(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        view.update(cx, |v, _| {
            v.last_read = Some(v.list_key());
            v.scroll.set_offset(gpui::point(px(0.), px(-row_y(5000))));
        });
        frame(cx);
        let (top, first) = view.update(cx, |v, _| {
            let top = -f32::from(v.scroll.offset().y);
            let before = v.list_before();
            let first = v.inbox.list()[before.anchor.unwrap().0];
            add_rows(v, 3);
            v.settle_list(before);
            assert!(v.entering.is_empty(), "rows above the screen do not animate");
            (top, first)
        });
        frame(cx);
        view.read_with(cx, |v, _| {
            let after = -f32::from(v.scroll.offset().y);
            assert!((after - top - 3. * ROW_H).abs() < 0.1, "offset {top} -> {after}");
            let ix = v.inbox.list().iter().position(|&id| id == first).unwrap();
            assert!(v.row_layout(Instant::now()).y(ix) - after <= ROW_H, "the same row is still first on screen");
        });
    }

    #[gpui::test]
    fn reduced_motion_moves_the_selection_at_once(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        crate::motion::force_reduced(Some(true));
        cx.simulate_keystrokes("j");
        assert!(view.read_with(cx, |v, _| v.glide.is_none()));
        frame(cx);
        crate::motion::force_reduced(None);
        cx.simulate_keystrokes("j");
        assert!(view.read_with(cx, |v, _| v.glide.is_some()));
    }

    #[gpui::test]
    fn virtual_undo_swipe_keeps_last_row_height(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        let at = Instant::now() + Duration::from_secs(60);
        view.update(cx, |v, cx| {
            v.inbox.selected = 9999;
            v.act(Move::Done, cx);
            v.undo(cx);
            v.entering[0].at = at;
            v.swipe = Swipe::Row { id: 9999, dx: 60. };
        });
        for released in [false, true] {
            view.update(cx, |v, cx| {
                if released {
                    v.release(false, cx);
                    v.spring.as_mut().unwrap().2 = at;
                }
                let layout = v.row_layout(at + Duration::from_millis(70));
                assert!((layout.bottom() - layout.y(9999) - ROW_H).abs() < 0.1,
                    "a swiped or springing row renders at full height after Undo");
            });
            frame(cx);
            selected_in_view(&view, cx);
            view.read_with(cx, |v, _| {
                let height = f32::from(v.scroll.bounds().size.height);
                let expected = row_y(10_000) + polish::GROUP_H + LIST_PAD - height;
                assert!((f32::from(v.scroll.max_offset().height) - expected).abs() < 1.);
            });
        }
    }

    #[gpui::test]
    fn virtual_spring_keeps_progress_when_remounted(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        frame(cx);
        let rest = cx.debug_bounds("row-0").unwrap().left();
        view.update(cx, |v, cx| {
            v.swipe = Swipe::Row { id: 0, dx: 60. };
            v.release(false, cx);
        });
        frame(cx);
        // Only a lower time bound matters: a delayed frame may have settled completely.
        std::thread::sleep(SPRING / 2);
        frame(cx);
        let before = cx.debug_bounds("row-0").unwrap().left() - rest;
        assert!(f32::from(before).abs() < 10.);
        view.update(cx, |v, _| v.scroll.set_offset(gpui::point(px(0.), px(-row_y(5000)))));
        frame(cx);
        view.read_with(cx, |v, _| {
            let visible = v.row_layout(Instant::now()).visible(-f32::from(v.scroll.offset().y), 600.);
            assert!(!visible.contains(&0));
        });
        assert!(children(&view, cx) <= 15);
        view.update(cx, |v, _| v.scroll.set_offset(Point::default()));
        frame(cx);
        let after = cx.debug_bounds("row-0").unwrap().left() - rest;
        assert!(f32::from(after).abs() < 10., "spring restarted at {after:?}, was {before:?}");
        view.update(cx, |v, cx| {
            v.swipe = Swipe::Row { id: 0, dx: 60. };
            v.release(false, cx);
            v.spring.as_mut().unwrap().2 = Instant::now() - SPRING;
            v.scroll.set_offset(gpui::point(px(0.), px(-row_y(5000))));
        });
        frame(cx);
        assert!(view.read_with(cx, |v, _| v.spring.is_none()), "spring finishes off screen");
        view.update(cx, |v, _| v.scroll.set_offset(Point::default()));
        frame(cx);
        assert_eq!(cx.debug_bounds("row-0").unwrap().left(), rest);
    }

    #[gpui::test]
    fn virtual_row_offsets_follow_motion_even_off_screen(cx: &mut TestAppContext) {
        let (view, cx) = large_list(cx);
        let now = Instant::now();
        view.update(cx, |v, cx| {
            v.act_at(0, Move::Done, 0., cx);
            v.ghosts[0].at = now;
            for step in [0., 0.25, 0.5, 1., 2.] {
                let at = now + SPRING.mul_f32(step);
                let height = ROW_H * row_scale(spring(step));
                let layout = v.row_layout(at);
                assert!((layout.y(5000) - row_y(5000) - polish::GROUP_H - height).abs() < 0.05);
                assert!((layout.bottom() - row_y(9999) - polish::GROUP_H - height).abs() < 0.1);
            }
            v.undo(cx);
            v.entering[0].at = now;
            v.act_at(1, Move::Done, 0., cx);
            v.ghosts[0].at = now;
            let layout = v.row_layout(now);
            assert!((layout.y(1) - LIST_PAD - polish::GROUP_H).abs() < 0.01);
            assert!((layout.y(2) - row_y(2) - polish::GROUP_H).abs() < 0.01);
            assert!(layout.visible(row_y(5000), 530.).len() <= 12);
            let settled = v.row_layout(now + SPRING);
            assert_eq!(settled.y(5000), row_y(5000) + polish::GROUP_H);
            assert_eq!(settled.bottom(), row_y(9999) + polish::GROUP_H);
            // A move above an entering row shifts its index; its id still locates it.
            v.clear_motion();
            v.act_at(1, Move::Done, 0., cx);
            v.undo(cx);
            v.entering[0].at = now;
            v.act_at(0, Move::Done, 0., cx);
            v.ghosts[0].at = now;
            assert_eq!(v.entering[0].ix, 1);
            assert!((v.row_layout(now).y(1) - row_y(1) - polish::GROUP_H).abs() < 0.01);
        });
        view.update(cx, |v, cx| {
            v.clear_motion();
            v.act_at(0, Move::Done, 0., cx);
            v.ghosts[0].at = Instant::now() + Duration::from_secs(60);
            v.inbox.selected = 5000;
            v.scroll.set_offset(gpui::point(px(0.), px(-row_y(5000))));
        });
        frame(cx);
        view.read_with(cx, |v, _| {
            let height = f32::from(v.scroll.bounds().size.height);
            let expected = row_y(v.inbox.list().len() + 1) + polish::GROUP_H + LIST_PAD - height;
            assert!((f32::from(v.scroll.max_offset().height) - expected).abs() < 1.);
        });
        assert!(children(&view, cx) <= 15);
        view.update(cx, |v, cx| {
            v.undo(cx);
            v.entering[0].at = Instant::now() + Duration::from_secs(60);
            v.inbox.selected = 5000;
            v.scroll.set_offset(Point::default());
        });
        frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.scroll.bounds_for_item(3).unwrap().size.height, px(0.));
            let height = f32::from(v.scroll.bounds().size.height);
            let expected = row_y(v.inbox.list().len() - 1) + polish::GROUP_H + LIST_PAD - height;
            assert!((f32::from(v.scroll.max_offset().height) - expected).abs() < 1.);
        });
    }

    #[gpui::test]
    fn drag_a_row_onto_a_folder_moves_it_and_undo_brings_it_back(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| { v.panes = Panes::new(1440.); cx.notify(); });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        frame(cx);
        // A click without movement selects and picks nothing up.
        let row = cx.debug_bounds("row-1").unwrap().center();
        cx.simulate_click(row, Default::default());
        assert!(view.read_with(cx, |v, cx| v.inbox.current() == Some(1) && v.folder_drag.is_none() && !cx.has_active_drag()));
        let row = cx.debug_bounds("row-3").unwrap().center();
        let folder = cx.debug_bounds("folder-2").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Left, Default::default());
        // Down past the slop: the row is picked up and selected, and no swipe starts.
        cx.simulate_mouse_move(row + gpui::point(px(0.), px(10.)), MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.folder_drag == Some(3) && v.inbox.current() == Some(3) && v.swipe.offset(3).is_none()));
        frame(cx);
        cx.simulate_mouse_move(folder, MouseButton::Left, Default::default());
        assert!(cx.update(|_, cx| cx.has_active_drag()));
        frame(cx);
        cx.simulate_mouse_up(folder, MouseButton::Left, Default::default());
        view.read_with(cx, |v, cx| {
            assert!(!cx.has_active_drag() && v.folder_drag.is_none() && v.drag.is_none());
            assert!(v.inbox.folders[2].items.contains(&3));
            assert!(!v.inbox.list().contains(&3));
            assert_eq!(v.inbox.open, None, "the drop moves the message without opening the folder");
        });
        cx.simulate_keystrokes("secondary-z");
        view.read_with(cx, |v, _| {
            assert!(!v.inbox.folders[2].items.contains(&3));
            assert!(v.inbox.list().contains(&3));
        });
        // The keys move the selection mid-drag: the drop moves nothing.
        let row = cx.debug_bounds("row-3").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(row + gpui::point(px(0.), px(10.)), MouseButton::Left, Default::default());
        frame(cx);
        cx.simulate_mouse_move(folder, MouseButton::Left, Default::default());
        cx.simulate_keystrokes("down");
        frame(cx);
        cx.simulate_mouse_up(folder, MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.inbox.folders[2].items == [12] && v.folder_drag.is_none()));
    }

    #[gpui::test]
    fn a_sideways_swipe_carried_onto_the_sidebar_becomes_a_folder_drag(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| { v.panes = Panes::new(1440.); cx.notify(); });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        frame(cx);
        let row = cx.debug_bounds("row-3").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(row - gpui::point(px(40.), px(0.)), MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.swipe.offset(3).is_some() && v.folder_drag.is_none()));
        let folder = cx.debug_bounds("folder-2").unwrap();
        // Just onto the sidebar, past its divider (which takes the pointer for itself).
        let edge = gpui::point(px(view.read_with(cx, |v, _| v.sidebar_w) - 12.), row.y);
        cx.simulate_mouse_move(edge, MouseButton::Left, Default::default());
        // The row springs back instead of acting, and the message rides to the folder.
        assert!(view.read_with(cx, |v, _| v.swipe.offset(3).is_none() && v.folder_drag == Some(3) && v.spring.is_some_and(|s| s.0 == 3)));
        frame(cx);
        cx.simulate_mouse_move(folder.center(), MouseButton::Left, Default::default());
        frame(cx);
        cx.simulate_mouse_up(folder.center(), MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.inbox.folders[2].items.contains(&3) && !v.inbox.list().contains(&3)));
    }

    #[gpui::test]
    fn dividers_resize_reset_collapse_and_leave_swipes_idle(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| { v.panes = Panes::new(1440.); cx.notify(); });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        let at = |x| gpui::point(px(x), px(200.));
        let widths = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| (v.sidebar_w, v.list_w));
        cx.simulate_mouse_down(at(220.), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(300.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).0, 300.);
        cx.simulate_mouse_up(at(300.), MouseButton::Left, Default::default());
        let list_edge = widths(cx).0 + 1. + widths(cx).1;
        cx.simulate_mouse_down(at(list_edge), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(list_edge + 80.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).1, 500.);
        cx.simulate_mouse_up(at(list_edge + 80.), MouseButton::Left, Default::default());
        assert!(view.read_with(cx, |v, _| v.resize.is_none() && v.drag.is_none() && v.swipe == Swipe::Idle));
        let list_edge = widths(cx).0 + 1. + widths(cx).1;
        cx.simulate_event(MouseDownEvent { position: at(list_edge), click_count: 2, ..Default::default() });
        assert_eq!(widths(cx).1, default_list(1440., 300.));
        cx.simulate_event(MouseDownEvent { position: at(300.), click_count: 2, ..Default::default() });
        assert_eq!(widths(cx).0, 220.);
        cx.simulate_mouse_down(at(220.), MouseButton::Left, Default::default());
        // Narrow, the sidebar snaps to the rail; narrower than half the rail, it hides.
        cx.simulate_mouse_move(at(100.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).0, RAIL_W);
        cx.simulate_mouse_move(at(20.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).0, 0.);
        cx.simulate_mouse_up(at(20.), MouseButton::Left, Default::default());
        cx.simulate_keystrokes("alt-secondary-s");
        assert_eq!(widths(cx).0, 220.);
        // The divider waits for the slide to end.
        view.update(cx, |v, cx| { v.sidebar_slide = None; cx.notify(); });
        cx.simulate_mouse_down(at(220.), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(100.), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(100.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).0, RAIL_W);
        // The rail's own edge drags it back to full.
        cx.simulate_mouse_down(at(RAIL_W), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(250.), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(250.), MouseButton::Left, Default::default());
        assert_eq!(widths(cx).0, 250.);
        cx.simulate_keystrokes("alt-secondary-s");
        // The sidebar keeps its width while it slides out.
        assert_eq!(widths(cx).0, if crate::motion::reduced() { 0. } else { 250. });
        view.update(cx, |v, cx| { v.sidebar_slide = None; cx.notify(); });
        assert_eq!(widths(cx).0, 0.);
        assert!(view.read_with(cx, |v, _| v.preferences_path.is_none()));
    }

    #[gpui::test]
    fn sidebar_collapse_restores_width_from_drag_start(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| { v.panes.sidebar = 300.; cx.notify(); });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        let at = |x| gpui::point(px(x), px(200.));
        cx.simulate_mouse_down(at(300.), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(140.), MouseButton::Left, Default::default());
        assert_eq!(view.read_with(cx, |v, _| v.sidebar_w), 180.);
        cx.simulate_mouse_move(at(119.), MouseButton::Left, Default::default());
        assert_eq!(view.read_with(cx, |v, _| v.sidebar_w), RAIL_W);
        cx.simulate_mouse_move(at(20.), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(20.), MouseButton::Left, Default::default());
        cx.simulate_keystrokes("alt-secondary-s");
        assert_eq!(view.read_with(cx, |v, _| v.sidebar_w), 300.);
    }

    #[gpui::test]
    fn divider_clicks_preserve_preferences_in_a_narrow_window(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let path = std::env::temp_dir().join(format!("lagom-divider-click-{}.json", std::process::id()));
        let panes = Panes { sidebar: 320., list: 560., sidebar_hidden: false, sidebar_rail: false, group_conversations: true, notifications: true, today_mail: true, start_page: StartPage::Mail, appearance: Default::default(), window: None };
        // Valid JSON with trailing whitespace also detects an unnecessary save.
        let bytes = format!("{}\n", serde_json::to_string(&panes).unwrap());
        std::fs::write(&path, &bytes).unwrap();
        view.update(cx, |v, cx| {
            v.panes = panes;
            v.preferences_path = Some(path.clone());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(970.), px(900.)));
        cx.run_until_parked();
        let (sidebar, list) = panes.fit(970.);
        for x in [sidebar, sidebar + 1. + list] {
            let at = gpui::point(px(x), px(200.));
            cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
            cx.simulate_mouse_move(at, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
            // The resize above records the window frame; the dividers must leave the rest alone.
            assert_eq!(view.read_with(cx, |v, _| Panes { window: None, ..v.panes }), panes);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn search_icon_sits_in_the_title_bar_row_and_opens_the_palette(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        frame(cx);
        let search = cx.debug_bounds("search").unwrap();
        // The traffic lights' row is y 11..39 (centre 25); Search ends at the sidebar's right padding.
        let sidebar = view.read_with(cx, |v, _| v.sidebar_w);
        let row = if cfg!(target_os = "macos") { 25. } else { 26. };
        assert_eq!((f32::from(search.center().y), f32::from(search.right())), (row, sidebar - 10.));
        cx.simulate_click(search.center(), Default::default());
        assert_eq!(view.read_with(cx, |v, cx| v.palette.as_ref().map(|p| p.read(cx).query(cx))).as_deref(), Some(""));
    }

    #[gpui::test]
    fn search_click_shortcut_and_menu_open_the_palette_on_every_page(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let pages: [fn() -> Page; 4] = [|| Page::Calendar, || Page::Drafts, || Page::Settings(None), || Page::Home];
        for page in pages {
            for how in 0..3 {
                view.update_in(cx, |v, window, cx| { v.palette = None; v.page = page(); window.focus(&v.focus); cx.notify(); });
                frame(cx);
                match how {
                    0 => { let at = cx.debug_bounds("search").unwrap().center(); cx.simulate_click(at, Default::default()) }
                    1 => cx.simulate_keystrokes("secondary-k"),
                    // The menu's Command Palette dispatches the action.
                    _ => cx.dispatch_action(OpenPalette),
                }
                assert!(view.read_with(cx, |v, _| v.palette.is_some()), "{how} opens the palette");
            }
        }
    }

    #[gpui::test]
    fn palette_takes_letters_backspace_and_undo(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let n = inbox_len(&view, cx);
        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("elrj");
        cx.simulate_keystrokes("backspace left right");
        let palette = view.read_with(cx, |v, _| v.palette.clone()).expect("palette open");
        assert_eq!(palette.read_with(cx, |p, cx| p.query(cx)), "elr");
        // None of e, l, r, j, ⌫, ←, → reached the inbox.
        assert_eq!(inbox_len(&view, cx), n);
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(palette.read_with(cx, |p, cx| p.query(cx)), "");
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.palette.is_none()));
        // Without a field, the same keys act on the inbox again.
        cx.simulate_keystrokes("e");
        assert_eq!(inbox_len(&view, cx), n - 1);
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(inbox_len(&view, cx), n);
    }

    #[gpui::test]
    fn palette_opens_over_compose_and_returns_to_the_body(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("r");
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).body_text(cx));
        cx.simulate_input("**Hi**");
        cx.simulate_keystrokes("secondary-k");
        let palette = view.read_with(cx, |v, _| v.palette.clone()).expect("palette over compose");
        cx.simulate_input("insert");
        assert_eq!(palette.read_with(cx, |p, cx| p.query(cx)), "insert");
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.palette.is_none()));
        cx.simulate_input(" there");
        let compose = view.read_with(cx, |v, _| v.compose.clone()).unwrap();
        assert_eq!(compose.read_with(cx, |c, cx| c.body_text(cx)), format!("**Hi** there{quote}"));
    }

    #[gpui::test]
    fn close_window_dismisses_the_innermost_overlay(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("r secondary-k secondary-w");
        assert!(view.read_with(cx, |v, _| v.palette.is_none() && v.compose.is_some()));
        cx.simulate_keystrokes("secondary-w secondary-, secondary-w");
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Mail)));
        view.update(cx, |v, cx| { v.set_page(Page::Settings(Some("fixture".into())), cx); cx.notify(); });
        cx.simulate_keystrokes("secondary-w");
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None))));
        cx.update(|window, cx| window.dispatch_action(Box::new(CloseWindow), cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Mail)));
        view.update_in(cx, |v, window, cx| v.new_folder(window, cx));
        cx.simulate_input("Unfinished folder");
        cx.simulate_keystrokes("secondary-w");
        assert!(view.read_with(cx, |v, _| v.folder_name.is_none()));
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn close_window_keeps_main_alive_and_reopen_reuses_it(cx: &mut TestAppContext) {
        cx.on_reopen(|cx| crate::reopen_main_window(true, cx));
        let (view, cx) = open(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("secondary-w");
        assert!(!cx.cx.quit_requested());
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
        cx.cx.simulate_reopen(false);
        let reopened = cx.cx.update(|cx| cx.active_window().unwrap().downcast::<MainWindow>().unwrap());
        assert_eq!(reopened.root(cx).unwrap(), view);
    }

    #[gpui::test]
    fn dock_reopen_with_a_visible_popout_activates_the_same_main(cx: &mut TestAppContext) {
        cx.on_reopen(|cx| crate::reopen_main_window(true, cx));
        let (view, cx) = open(cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("secondary-o");
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("secondary-w");
        assert!(!cx.cx.quit_requested());
        popout.update(cx, |_, window, _| window.activate_window()).unwrap();
        assert!(cx.cx.update(|cx| cx.active_window()) == Some(popout.into()));
        for visible in [true, true, false] {
            cx.cx.simulate_reopen(visible);
            assert!(cx.cx.update(|cx| cx.active_window()) == Some(cx.window_handle()));
            assert_eq!(cx.cx.update(|cx| cx.windows().len()), 2);
            assert_eq!(cx.window_handle().downcast::<MainWindow>().unwrap().root(cx).unwrap(), view);
            popout.update(cx, |_, window, _| window.activate_window()).unwrap();
        }
    }

    #[gpui::test]
    fn application_quit_request_is_observable(cx: &mut TestAppContext) {
        assert!(!cx.quit_requested());
        cx.update(|cx| cx.quit());
        assert!(cx.quit_requested());
    }

    #[gpui::test]
    fn close_window_removes_only_the_active_popout(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("secondary-o j secondary-o");
        let handles = view.read_with(cx, |v, _| v.popouts.iter().map(|p| p.1).collect::<Vec<_>>());
        assert_eq!(handles.len(), 2);
        let mut popup = VisualTestContext::from_window(handles[1].into(), cx);
        popup.update(|window, _| window.activate_window());
        popup.simulate_keystrokes("secondary-w");
        popup.run_until_parked();
        assert!(handles[1].read_with(&popup, |_, _| ()).is_err());
        assert!(handles[0].read_with(&popup, |_, _| ()).is_ok());
        assert_eq!(popup.cx.update(|cx| cx.windows().len()), 2);
    }

    #[gpui::test]
    fn compose_close_keeps_the_draft_and_send_ends_the_button_row(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("c");
        cx.simulate_input("someone@example.com");
        cx.run_until_parked();
        // Close at the top left, Discard at the bottom left, Send at the bottom right.
        let (close, discard, send) = (cx.debug_bounds("compose-close").unwrap(), cx.debug_bounds("Discard draft").unwrap(), cx.debug_bounds("Send").unwrap());
        assert!(close.top() < discard.top() && close.left() <= discard.left(), "close {close:?} discard {discard:?}");
        assert!(send.left() > discard.right() && (send.top() - discard.top()).abs() <= px(1.), "send {send:?} discard {discard:?}");
        cx.simulate_click(close.center(), Default::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.drafts.len() == 1), "Close keeps the draft");
    }

    #[gpui::test]
    fn compose_keeps_the_draft_on_escape(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let n = inbox_len(&view, cx);
        let body = |view: &Entity<MainWindow>, cx: &mut VisualTestContext| {
            let c = view.read_with(cx, |v, _| v.compose.clone()).expect("compose open");
            c.read_with(cx, |c, cx| c.body_text(cx))
        };
        cx.simulate_keystrokes("r");
        let quote = body(&view, cx);
        cx.simulate_input("Hi there");
        assert_eq!(body(&view, cx), format!("Hi there{quote}"));
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(body(&view, cx), quote);
        cx.simulate_input("Hello");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("Team");
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.drafts.len() == 1));
        cx.simulate_keystrokes("r");
        assert_eq!(body(&view, cx), format!("Hello\nTeam{quote}"));
        // ⌘⌫ in the body discards the draft, not a message.
        cx.simulate_keystrokes("cmd-backspace");
        assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.drafts.is_empty()));
        assert_eq!(inbox_len(&view, cx), n);
        cx.simulate_keystrokes("r");
        assert_eq!(body(&view, cx), quote);
        // A closed reply to one message never answers another: R on the next message starts its own.
        let subject = |view: &Entity<MainWindow>, cx: &mut VisualTestContext| {
            let c = view.read_with(cx, |v, _| v.compose.clone()).expect("compose open");
            c.read_with(cx, |c, cx| c.outgoing(cx).subject)
        };
        let first = subject(&view, cx);
        cx.simulate_input("Draft");
        cx.simulate_keystrokes("escape down r");
        assert_ne!(subject(&view, cx), first);
        assert!(!body(&view, cx).starts_with("Draft"));
        cx.simulate_keystrokes("escape up r");
        assert_eq!(subject(&view, cx), first);
        assert!(body(&view, cx).starts_with("Draft"));
    }

    #[gpui::test]
    fn inline_and_popout_replies_use_the_submit_shortcut(cx: &mut TestAppContext) {
        for popout in [false, true] {
            let (view, cx) = open(cx);
            if popout {
                cx.simulate_keystrokes("secondary-o");
                let window = view.read_with(cx, |v, _| v.popouts[0].1);
                cx.update_window(window.into(), |_, window, cx| {
                    window.draw(cx).clear();
                    window.dispatch_action(Box::new(Reply), cx);
                }).unwrap();
            } else {
                frame(cx);
                let at = cx.debug_bounds("reply-box").unwrap().center();
                cx.simulate_click(at, Default::default());
            }
            cx.run_until_parked();
            assert!(view.read_with(cx, |v, _| v.compose.is_some()));
            cx.simulate_input("Reply body");
            cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
            assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.sending.len() == 1));
        }
    }

    #[gpui::test]
    fn quit_does_not_wait_for_a_send_in_its_undo_window(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("c");
        cx.simulate_input("recipient@example.com");
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
        let sheet = view.read_with(cx, |v, _| v.sending[0].clone());
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        assert!(sheet.read_with(cx, |c, _| c.undoable()));
    }

    #[gpui::test]
    fn quit_with_a_draft_never_asks_to_discard(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("r");
        cx.simulate_input("Not done yet");
        cx.simulate_keystrokes("escape");
        assert_eq!(view.read_with(cx, |v, _| v.drafts.len()), 1);
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        assert!(view.read_with(cx, |v, _| v.toast.is_none()));
        cx.simulate_keystrokes("r");
        assert!(view.read_with(cx, |v, _| v.compose.is_some() && v.drafts.is_empty()));
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        assert!(view.read_with(cx, |v, _| v.toast.is_none()));
    }

    #[test]
    fn a_failed_send_explains_outbox_retry() {
        assert_eq!(live::sent_note(Delivery::Sent, None), "Sent");
        assert!(live::sent_note(Delivery::Maybe, None).contains("outbox"));
        assert!(live::sent_note(Delivery::NotSent, Some("refused".into())).contains("refused"));
    }

    #[gpui::test]
    fn inbox_keys_work_while_a_send_can_be_undone(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let n = inbox_len(&view, cx);
        cx.simulate_keystrokes("c");
        cx.simulate_input("ana@example.com");
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
        assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.sending.len() == 1));
        // The inbox has the keys during the Undo window.
        cx.simulate_keystrokes("e");
        assert_eq!(inbox_len(&view, cx), n - 1);
        // ⌘Z undoes the send first: the sheet comes back.
        cx.simulate_keystrokes("secondary-z");
        assert!(view.read_with(cx, |v, _| v.compose.is_some() && v.sending.is_empty()));
        assert_eq!(inbox_len(&view, cx), n - 1);
    }

    #[gpui::test]
    fn c_writes_from_the_empty_inbox(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        for _ in 0..inbox_len(&view, cx) {
            cx.simulate_keystrokes("e");
        }
        assert_eq!(inbox_len(&view, cx), 0);
        cx.simulate_keystrokes("c");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    }

    /// The middle of list row `ix`, below the window margin and the list header.
    fn row_at(view: &Entity<MainWindow>, ix: usize, cx: &mut VisualTestContext) -> gpui::Point<Pixels> {
        frame(cx);
        let id = view.read_with(cx, |v, _| v.inbox.list()[ix]);
        cx.debug_bounds(format!("row-{id}").leak()).unwrap().center()
    }

    fn windows(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| cx.windows().len())
    }

    #[gpui::test]
    fn double_click_opens_a_message_window_once(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.run_until_parked();
        // A single click selects and opens nothing.
        let at = row_at(&view, 2, cx);
        cx.simulate_click(at, Default::default());
        assert_eq!((view.read_with(cx, |v, _| v.inbox.selected), windows(cx)), (2, 1));
        // The second press of a double-click opens the message, and starts no swipe.
        let at = row_at(&view, 3, cx);
        cx.simulate_click(at, Default::default());
        cx.simulate_event(MouseDownEvent { position: at, button: MouseButton::Left, click_count: 2, ..Default::default() });
        cx.simulate_event(MouseUpEvent { position: at, button: MouseButton::Left, click_count: 2, ..Default::default() });
        cx.run_until_parked();
        assert_eq!(windows(cx), 2);
        assert!(view.read_with(cx, |v, _| v.inbox.selected == 3 && v.swipe == Swipe::Idle && v.drag.is_none()));
        assert_eq!(view.read_with(cx, |v, _| v.popouts.iter().map(|p| p.0).collect::<Vec<_>>()), [3]);
        // The same message again comes to the front instead; ⌘O opens the selection too.
        cx.simulate_event(MouseDownEvent { position: at, button: MouseButton::Left, click_count: 2, ..Default::default() });
        cx.run_until_parked();
        assert_eq!(windows(cx), 2);
        view.update_in(cx, |v, window, _| window.focus(&v.focus));
        cx.simulate_keystrokes("j secondary-o");
        cx.run_until_parked();
        assert_eq!(windows(cx), 3);
    }

    fn assert_reading_toolbar(cx: &mut VisualTestContext) {
        frame(cx);
        let buttons = ["Reply", "Later", "More", "Done"].map(|label| cx.debug_bounds(label).unwrap());
        for pair in buttons.windows(2) {
            assert!(pair[0].right() <= pair[1].left(), "reading actions stay in order");
        }
        assert_eq!(buttons[0].top(), buttons[1].top());
        for removed in ["reply-all", "Forward", "Move", "Mark read", "Mark unread", "Delete"] {
            assert!(cx.debug_bounds(removed).is_none(), "{removed} belongs in More");
        }
    }

    /// Opens the toolbar's More and checks its five actions, in the order every platform uses.
    fn open_more(cx: &mut VisualTestContext) {
        let at = cx.debug_bounds("More").unwrap().center();
        cx.simulate_click(at, Default::default());
        frame(cx);
        let items = ["Reply all", "Forward", "Move", "Delete", "Mark unread"].map(|label| cx.debug_bounds(format!("menu-{label}").leak()).unwrap());
        for pair in items.windows(2) { assert!(pair[0].bottom() <= pair[1].top(), "More keeps its order"); }
    }

    #[gpui::test]
    fn a_narrow_list_moves_its_filter_to_a_second_row_and_keeps_title_and_count(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        // Beside the window controls at the smallest window, and beside the full sidebar on a wide one.
        for (screen, width, two_rows) in [("sidebar-hidden", 720., true), ("inbox", 1440., false)] {
            let (_, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, screen, window, cx));
            cx.simulate_resize(gpui::size(px(width), px(900.)));
            cx.run_until_parked();
            for _ in 0..2 { cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); }); }
            let (title, filter, list) = (cx.debug_bounds("page-title").unwrap(), cx.debug_bounds("list-filter").unwrap(), cx.debug_bounds("list-pane").unwrap());
            assert!(title.size.width >= px(70.), "{screen}: the title and its count keep room, {title:?}");
            assert!(filter.right() <= list.right() && cx.debug_bounds("New message").unwrap().right() <= list.right(), "{screen}: the controls stay in the list");
            assert_eq!(filter.top() >= title.bottom(), two_rows, "{screen}: a second row only when one is too narrow");
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_list_header_rows_hold_still_while_the_window_buttons_fade_in_beside_the_rail(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.update(|window, _| window.activate_window());
        cx.dispatch_action(ToggleRail);
        // 836 pt leaves a list whose one-row room sits between the indent with and without the window buttons.
        cx.simulate_resize(gpui::size(px(836.), px(900.)));
        let mut seen = Vec::new();
        for y in [400., 26., 400.] {
            cx.simulate_mouse_move(gpui::point(px(400.), px(y)), None, Default::default());
            for _ in 0..30 { cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); }); }
            seen.push((view.read_with(cx, |v, _| v.header_lead), cx.debug_bounds("list-filter").unwrap().top()));
        }
        assert!(seen[1].0 > seen[0].0, "the window buttons push the header aside: {seen:?}");
        assert!(seen.iter().all(|s| s.1 == seen[0].1), "the filter keeps its row: {seen:?}");
    }

    #[gpui::test]
    fn reading_edge_fades_only_while_scrolled(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "fade", window, cx));
        cx.simulate_resize(gpui::size(px(1120.), px(600.)));
        cx.run_until_parked();
        let (scroll, bg) = view.read_with(cx, |v, _| (v.web.scroll.clone(), v.theme.raised));
        // The first frame, in a taller window, can cut the demo's scroll short.
        scroll.set_offset(gpui::point(px(0.), px(-255.)));
        frame(cx);
        let card = cx.debug_bounds("message-card").unwrap();
        let viewport = scroll.bounds();
        let quad = fade_quad(card, viewport, bg).unwrap();
        assert_eq!(quad.bounds.top(), viewport.top());
        assert_eq!(quad.bounds.left(), card.left());
        assert_eq!(quad.bounds.right(), card.right());
        assert_eq!(quad.bounds.size.height, px(12.));
        let mut header = viewport;
        header.origin.y -= px(1.);
        assert_eq!(fade_quad(header, viewport, bg).unwrap().bounds.size.height, px(1.));
        scroll.set_offset(Point::default());
        frame(cx);
        assert!(fade_quad(cx.debug_bounds("message-card").unwrap(), scroll.bounds(), bg).is_none());
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn window_buttons_beside_the_rail_stay_hidden_once_the_pointer_has_left(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.update(|window, _| window.activate_window());
        cx.dispatch_action(ToggleRail);
        let shown = |cx: &mut gpui::VisualTestContext| { for _ in 0..3 { cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); }); } view.read_with(cx, |v, _| v.lights_shown) };
        let to = |cx: &mut gpui::VisualTestContext, y: f32| cx.simulate_mouse_move(gpui::point(px(400.), px(y)), None, Default::default());
        to(cx, 20.);
        assert!(shown(cx), "the top strip shows them");
        // A drag that left across the top keeps reporting positions above the window.
        to(cx, -10.);
        assert!(!shown(cx), "above the window is not the top strip");
        to(cx, 20.);
        cx.simulate_event(gpui::MouseExitEvent { position: gpui::point(px(400.), px(20.)), pressed_button: None, modifiers: Default::default() });
        assert!(!shown(cx), "leaving hides them");
        // GPUI keeps the last position inside the window; back in front they must not return.
        cx.deactivate_window();
        let _ = shown(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(!shown(cx), "a pointer that left does not show them on return");
        // Back in beside the rail, then leaving with the full sidebar and switching to the rail from the keyboard.
        to(cx, 20.);
        assert!(shown(cx));
        cx.dispatch_action(ToggleRail);
        let _ = shown(cx);
        cx.simulate_event(gpui::MouseExitEvent { position: gpui::point(px(400.), px(20.)), pressed_button: None, modifiers: Default::default() });
        cx.dispatch_action(ToggleRail);
        assert!(!shown(cx), "a pointer that left under the full sidebar does not show them beside the rail");
    }

    #[gpui::test]
    fn review_reading_toolbar_order_and_reply_all(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        assert_reading_toolbar(cx);
        let popout = cx.debug_bounds("pop-out").unwrap();
        assert!(cx.debug_bounds("More").unwrap().right() <= popout.left());
        // The list's "N left" says how many; the toolbar repeats no count.
        assert!(cx.debug_bounds("message-counter").is_none());
        assert!(popout.right() <= cx.debug_bounds("Done").unwrap().left());
        view.update(cx, |v, _| v.inbox.mail[0].cc = "copy@example.com".into());
        view.update(cx, |v, _| v.inbox.mail[0].unread = false);
        open_more(cx);
        let at = cx.debug_bounds("menu-Reply all").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, cx| {
            assert_eq!(v.compose.as_ref().unwrap().read(cx).outgoing(cx).cc, ["copy@example.com"]);
            assert!(v.message_menu.is_none(), "a chosen action closes More");
        });
    }

    #[gpui::test]
    fn review_popout_toolbar_order_and_reply_all_target(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, _| v.inbox.mail[0].cc = "copy@example.com".into());
        cx.simulate_keystrokes("secondary-o");
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        view.update(cx, |v, cx| v.select(Inbox::next, cx));
        let mut popcx = VisualTestContext::from_window(popout.into(), &cx.cx);
        assert_reading_toolbar(&mut popcx);
        view.update(cx, |v, _| v.inbox.mail[0].unread = false);
        open_more(&mut popcx);
        let at = popcx.debug_bounds("menu-Reply all").unwrap().center();
        popcx.simulate_click(at, Default::default());
        view.read_with(cx, |v, cx| {
            let mail = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
            assert_eq!(mail.subject, mail::reply_subject(&v.inbox.mail[0].subject));
            assert_eq!(mail.cc, ["copy@example.com"]);
        });
    }

    #[gpui::test]
    fn review_reading_move_and_read_actions_keep_keyboard_access(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("m");
        view.read_with(cx, |v, cx| assert_eq!(v.palette.as_ref().unwrap().read(cx).query(cx), "move "));
        cx.simulate_keystrokes("escape secondary-k");
        cx.simulate_input("move ");
        view.read_with(cx, |v, cx| assert_eq!(v.palette.as_ref().unwrap().read(cx).query(cx), "move "));
        cx.simulate_keystrokes("escape");
        let before = view.read_with(cx, |v, _| v.inbox.selection_unread());
        cx.simulate_keystrokes("shift-u");
        assert_eq!(view.read_with(cx, |v, _| v.inbox.selection_unread()), !before);
    }

    #[gpui::test]
    fn toolbar_more_moves_marks_and_deletes_the_selection(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| { let id = v.inbox.current().unwrap(); v.inbox.mail[id].unread = false; cx.notify(); });
        open_more(cx);
        let at = cx.debug_bounds("menu-Move").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, cx| assert_eq!(v.palette.as_ref().unwrap().read(cx).query(cx), "move "));
        cx.simulate_keystrokes("escape");
        open_more(cx);
        let at = cx.debug_bounds("menu-Mark unread").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(view.read_with(cx, |v, _| v.inbox.selection_unread() && v.message_menu.is_none()));
        let first = view.read_with(cx, |v, _| v.inbox.current());
        let at = cx.debug_bounds("More").unwrap().center();
        cx.simulate_click(at, Default::default());
        frame(cx);
        let at = cx.debug_bounds("menu-Delete").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(view.read_with(cx, |v, _| v.inbox.trash.contains(&first.unwrap())), "Delete moves the message to Trash");
        view.update(cx, |v, cx| { v.message_menu = Some(polish::TOOLBAR_MENU); cx.notify(); });
        cx.simulate_keystrokes("j");
        assert!(view.read_with(cx, |v, _| v.message_menu.is_none()), "More closes when another message is selected");
    }

    #[gpui::test]
    fn toolbar_more_closes_when_a_refresh_replaces_its_message(cx: &mut TestAppContext) {
        use lagom_core::store::{Folder as F, FolderRole, MessageSummary};
        let (view, cx) = open(cx);
        let summary = |id: i64| MessageSummary { id, folder: 1, subject: format!("m{id}"), seen: false, ..Default::default() };
        let snap = |ids: &[i64]| mail::Snapshot {
            inbox: ids.iter().map(|&id| summary(id)).collect(),
            folders: vec![F { id: 1, account: "a".into(), name: "INBOX".into(), delimiter: None, role: FolderRole::Inbox, uidvalidity: None, uidnext: None, last_uid: 0, highest_modseq: None, unread: 0 }],
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.inbox = Inbox::live();
            v.inbox.apply(snap(&[10, 11, 12]), &HashSet::new(), chrono::Local::now());
            v.inbox.select(0);
            cx.notify();
        });
        frame(cx);
        let at = cx.debug_bounds("More").unwrap().center();
        cx.simulate_click(at, Default::default());
        frame(cx);
        assert!(cx.debug_bounds("menu-Delete").is_some());
        // Sync removes 10; 11 takes its row and the selection.
        view.update(cx, |v, cx| { v.inbox.apply(snap(&[11, 12]), &HashSet::new(), chrono::Local::now()); cx.notify(); });
        // A click that lands before the next frame must not delete 11.
        view.update_in(cx, |v, window, cx| v.toolbar_action(polish::MessageAction::Delete, window, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(11));
            assert!(v.inbox.trash.is_empty() && v.inbox.items.len() == 2, "Delete on a stale More does nothing");
        });
        // Opened again on 11, then a refresh: the frame closes it.
        frame(cx);
        let at = cx.debug_bounds("More").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(view.read_with(cx, |v, _| v.message_menu == Some(polish::TOOLBAR_MENU)));
        view.update(cx, |v, cx| { v.inbox.apply(snap(&[12]), &HashSet::new(), chrono::Local::now()); cx.notify(); });
        frame(cx);
        assert!(view.read_with(cx, |v, _| v.message_menu.is_none()), "More closes when its message leaves");
    }

    #[gpui::test]
    fn review_demo_signatures_are_multiline_and_survive_settings(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("secondary-,");
        frame(cx);
        assert!(cx.debug_bounds("account-personal").is_some() && cx.debug_bounds("account-work").is_some());
        for id in ["personal", "work"] {
            // Each account's signature is on its own page.
            view.update_in(cx, |v, window, cx| v.open_account_settings(id.into(), window, cx));
            frame(cx);
            assert!(cx.debug_bounds(format!("signature-{id}").leak()).is_some());
            view.update_in(cx, |v, window, cx| window.focus(&v.signatures[id].read(cx).focus_handle(cx)));
            cx.simulate_input(id);
            cx.simulate_keystrokes("enter");
            cx.simulate_input("Team");
        }
        view.update_in(cx, |v, window, cx| {
            window.focus(&v.focus);
            v.page = Page::Mail;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-,");
        frame(cx);
        view.update_in(cx, |v, window, cx| {
            assert!(v.live.is_none());
            assert_eq!(v.signatures["personal"].read(cx).text(), "personal\nTeam");
            assert_eq!(v.signatures["work"].read(cx).text(), "work\nTeam");
            v.page = Page::Mail;
            v.inbox.mail[0].account = "work".into();
            for (target, kind, signature) in [(None, ComposeKind::Reply, "personal"), (Some(0), ComposeKind::Reply, "work"), (Some(0), ComposeKind::ReplyAll, "work"), (Some(0), ComposeKind::Forward, "work")] {
                v.compose_kind(target, kind, window, cx);
                let mail = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
                assert!(mail.text.contains(&format!("-- \n{signature}\nTeam")));
                assert_eq!(mail.text.matches("-- \n").count(), 1);
                v.compose = None;
            }
        });
    }

    #[gpui::test]
    fn shortcut_key_opens_settings_at_the_keyboard_shortcuts(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("secondary-/");
        frame(cx);
        frame(cx);
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None))));
        let list = cx.debug_bounds("keyboard-shortcuts").expect("shortcut list");
        let height = cx.update(|window, _| window.viewport_size().height);
        // Scrolled to the end: the list's bottom is inside the window, not below it.
        assert!(list.bottom() <= height, "{list:?} in {height:?}");
    }

    #[gpui::test]
    fn review_settings_hides_empty_default_task_list_block(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| {
            v.today.lists.clear();
            v.today.default = None;
            cx.notify();
        });
        cx.simulate_keystrokes("secondary-,");
        frame(cx);
        assert!(cx.debug_bounds("default-task-lists").is_none());
        view.update(cx, |v, cx| {
            v.today.lists.push(lagom_core::tasks::TaskList { id: 1, account: None, remote_id: None, name: "Tasks".into(), position: 0, google_default: false });
            v.today.lists.push(lagom_core::tasks::TaskList { id: 2, account: None, remote_id: None, name: "Other tasks".into(), position: 1, google_default: false });
            v.today.default = Some(1);
            cx.notify();
        });
        frame(cx);
        assert!(cx.debug_bounds("default-task-lists").is_some());
        for (id, path) in [(1, "complete-task"), (2, "open-task")] {
            let button = cx.debug_bounds(format!("default-task-list-{id}").leak()).unwrap();
            let icon = cx.debug_bounds(format!("icon-icons/{path}.svg").leak()).unwrap();
            assert_eq!(icon.size, gpui::size(px(16.), px(16.)));
            assert!(button.contains(&icon.center()));
        }
        let at = cx.debug_bounds("default-task-list-2").unwrap().center();
        cx.simulate_click(at, Default::default());
        frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.today.default), Some(2));
        let selected = cx.debug_bounds("default-task-list-2").unwrap();
        assert!(selected.contains(&cx.debug_bounds("icon-icons/complete-task.svg").unwrap().center()));
    }

    #[gpui::test]
    fn forward_toolbar_palette_and_popout_share_the_compose_path(cx: &mut TestAppContext) {
        for route in ["toolbar", "palette", "popout"] {
            let (view, cx) = open(cx);
            let subject = view.read_with(cx, |v, _| v.inbox.mail[0].subject.clone());
            match route {
                "toolbar" => {
                    cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
                    let at = cx.debug_bounds("More").unwrap().center();
                    cx.simulate_click(at, Default::default());
                    cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
                    let at = cx.debug_bounds("menu-Forward").unwrap().center();
                    cx.simulate_click(at, Default::default());
                }
                "palette" => {
                    cx.simulate_keystrokes("secondary-k");
                    cx.simulate_input("Forward");
                    cx.simulate_keystrokes("enter");
                }
                _ => {
                    cx.simulate_keystrokes("secondary-o");
                    let popout = view.read_with(cx, |v, _| v.popouts[0].1);
                    view.update(cx, |v, cx| v.select(Inbox::next, cx));
                    cx.update_window(popout.into(), |_, window, cx| {
                        window.draw(cx).clear();
                        window.dispatch_action(Box::new(Forward), cx);
                    }).unwrap();
                    cx.run_until_parked();
                }
            }
            view.read_with(cx, |v, cx| {
                let mail = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
                assert_eq!(mail.subject, format!("Fwd: {subject}"), "{route}");
                assert!(mail.to.is_empty());
                assert!(mail.text.contains("> Forwarded message"));
            });
        }
    }

    #[gpui::test]
    fn done_in_a_message_window_moves_it_and_closes_the_window(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let n = inbox_len(&view, cx);
        cx.simulate_keystrokes("j secondary-o");
        cx.run_until_parked();
        let (id, popout) = view.read_with(cx, |v, _| v.popouts[0]);
        assert_eq!((id, windows(cx)), (1, 2));
        // Another message selected and another list on screen: Done still moves message 1.
        cx.simulate_keystrokes("j");
        view.update(cx, |v, cx| v.open_box(Some(0), cx));
        popout.update(cx, |p, _, cx| p.act(Move::Done, cx)).unwrap();
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        assert!(view.read_with(cx, |v, _| v.inbox.open.is_none() && !v.inbox.items.contains(&1) && v.popouts.is_empty()));
        assert_eq!(inbox_len(&view, cx), n - 1);
        // Undo in the main window puts it back; the window stays closed.
        view.update(cx, |v, cx| v.undo(cx));
        assert_eq!((inbox_len(&view, cx), windows(cx)), (n, 1));
    }

    #[gpui::test]
    fn a_message_window_move_closes_the_palette_and_quit_keeps_drafts(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("r");
        cx.simulate_input("Not done yet");
        cx.simulate_keystrokes("escape secondary-o");
        cx.run_until_parked();
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        // The palette would act on the selection, which the move changes: it closes.
        view.update_in(cx, |v, window, cx| v.open_palette("move tr", window, cx));
        popout.update(cx, |p, _, cx| p.act(Move::Delete, cx)).unwrap();
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.palette.is_none()));
        // A message window also leaves saved drafts alone on quit.
        #[cfg(target_os = "macos")]
        {
            cx.simulate_keystrokes("secondary-o");
            cx.run_until_parked();
            let popout = view.read_with(cx, |v, _| v.popouts[0].1);
            let focus = popout.update(cx, |p, _, _| p.focus.clone()).unwrap();
            cx.update_window(popout.into(), |_, window, cx| {
                assert!(focus.is_focused(window), "the message window has the keys");
                // Actions reach the elements of the last frame; test windows only draw on request.
                window.draw(cx).clear();
                window.dispatch_action(Box::new(crate::menus::Quit), cx);
            }).unwrap();
            cx.run_until_parked();
            assert!(view.read_with(cx, |v, _| v.toast.as_ref().is_none_or(|t| !t.0.contains("Quit again"))));
            assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        }
    }

    #[gpui::test]
    fn tab_cycles_compose_fields(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("r");
        let c = view.read_with(cx, |v, _| v.compose.clone()).unwrap();
        // Body is last, so Tab wraps to To; Shift-Tab goes back.
        cx.simulate_keystrokes("tab");
        assert_eq!(cx.update(|window, cx| c.read(cx).focused_field(window, cx)), Some(0));
        cx.simulate_keystrokes("tab");
        assert_eq!(cx.update(|window, cx| c.read(cx).focused_field(window, cx)), Some(2));
        cx.simulate_keystrokes("shift-tab shift-tab");
        assert_eq!(cx.update(|window, cx| c.read(cx).focused_field(window, cx)), Some(3));
        cx.simulate_keystrokes("cmd-shift-c");
        assert_eq!(cx.update(|window, cx| c.read(cx).focused_field(window, cx)), Some(1));
    }
}

/// A value eased toward its target over `SLIDE`; with reduced motion it jumps.
#[derive(Default)]
struct Fade { shown: f32, from: f32, to: f32, at: Option<std::time::Instant> }

impl Fade {
    fn step(&mut self, to: f32, window: &mut Window) -> f32 {
        if to != self.to {
            (self.from, self.to, self.at) = (self.shown, to, (!crate::motion::reduced()).then(std::time::Instant::now));
        }
        self.shown = match self.at {
            Some(at) if at.elapsed() < SLIDE => {
                window.request_animation_frame();
                self.from + (self.to - self.from) * ease_out_quint()(at.elapsed().as_secs_f32() / SLIDE.as_secs_f32())
            }
            _ => { self.at = None; self.to }
        };
        self.shown
    }
}

/// The floating sidebar's and rail's corner radius (macOS).
const PANEL_RADIUS: f32 = 12.;
/// The floating sidebar's gap to the window edge (macOS).
const SIDEBAR_INSET: f32 = 8.;

/// AppKit reports the new appearance to every window while `setAppearance` still runs. Inside a GPUI update
/// those reports are dropped (the app is borrowed), so the windows would keep the old one: set it on the next
/// turn of the main loop.
#[cfg(target_os = "macos")]
fn apply_appearance_later(cx: &mut Context<MainWindow>) {
    cx.spawn(async move |_, _| crate::icon::apply_appearance()).detach();
}

/// The title-bar row is y 11..39; the zone ends a little below it.
const LIGHTS_ZONE: Pixels = px(44.);

fn in_lights_zone(at: Point<Pixels>, window: &Window) -> bool {
    gpui::Bounds::new(gpui::Point::default(), window.viewport_size()).contains(&at) && at.y < LIGHTS_ZONE
}

/// With the sidebar hidden, the window buttons show while the pointer is in the title-bar row
/// and fade out when it leaves.
fn traffic_lights_on_hover(cx: &mut Context<MainWindow>) -> impl IntoElement {
    let show = |shown: bool| move |this: &mut MainWindow, window: &mut Window, cx: &mut Context<MainWindow>| {
        if this.lights_shown != shown {
            this.lights_shown = shown;
            window.set_traffic_lights_visible(shown);
            cx.notify();
        }
    };
    let on_move = cx.listener(move |this, e: &MouseMoveEvent, window, cx| {
        // A drag that left the window keeps sending moves, with positions outside it.
        this.pointer_out = !gpui::Bounds::new(gpui::Point::default(), window.viewport_size()).contains(&e.position);
        if this.lights_on_hover { show(in_lights_zone(e.position, window))(this, window, cx) }
    });
    let on_exit = cx.listener(move |this, _: &gpui::MouseExitEvent, window, cx| { this.pointer_out = true; if this.lights_on_hover { show(false)(this, window, cx) } });
    gpui::canvas(|_, _, _| (), move |_, _, window, _| {
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| if phase.bubble() { on_move(e, window, cx) });
        window.on_mouse_event(move |e: &gpui::MouseExitEvent, _, window, cx| on_exit(e, window, cx));
    }).absolute().size(px(0.))
}
