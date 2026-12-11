//! The compact sidebar: one icon per section, the mailboxes in a popover, AI Agents and Settings at the foot.
//! One sidebar button beside the window controls goes between full and rail, and brings a hidden sidebar back.

use super::*;

/// The rail starts below this row, which holds the window controls and the sidebar button.
/// macOS: twice the traffic lights' centre (y 25), so they sit mid-row as in a toolbar.
pub(super) const TITLE_ROW: f32 = if cfg!(target_os = "macos") { 50. } else { 44. };
const BUTTON: f32 = 36.;
const POPOVER_W: f32 = 248.;
/// The sidebar button's top left. macOS: 8 px after the traffic lights, which span x 18..78, on their centre line.
const TOGGLE_X: f32 = if cfg!(target_os = "macos") { 86. } else { 12. };
const TOGGLE_Y: f32 = if cfg!(target_os = "macos") { 11. } else { 12. };
/// The capsule behind the window buttons ends here (they span x 18..78).
pub(super) const LIGHTS_END: f32 = 88.;
/// An icon button's side (`icon_button`).
const ICON: f32 = 28.;

/// Where the window controls end in the top row: the sidebar button, and with no sidebar Search and New message
/// after it, plus a gap. A page header beside the rail or with no sidebar starts here.
pub(super) fn controls_end(hidden: bool) -> f32 {
    TOGGLE_X + ICON + if hidden { 2. * ICON } else { 0. } + 16.
}

impl MainWindow {
    /// Full, rail or hidden. The sidebar slides from the width it shows now, so a change mid-slide turns smoothly.
    pub(super) fn set_sidebar(&mut self, hidden: bool, rail: bool, cx: &mut Context<Self>) {
        self.finish_resize(cx);
        if (hidden, rail) == (self.panes.sidebar_hidden, self.panes.sidebar_rail) { return; }
        // A slide to or from hidden stays a slide when reversed mid-way, so its content keeps sliding.
        let hiding = hidden || self.panes.sidebar_hidden || self.sidebar_slide.is_some_and(|s| s.2);
        self.panes.sidebar_hidden = hidden;
        self.panes.sidebar_rail = rail;
        self.sidebar_slide = (!crate::motion::reduced()).then(|| (Instant::now(), self.sidebar_shown_w, hiding));
        self.save_panes(cx);
        cx.notify();
    }

    /// The sidebar button: in the title-bar row after the traffic lights (macOS) or at the top left, in every state.
    pub(super) fn sidebar_button(&self) -> Stateful<Div> {
        let mac = cfg!(target_os = "macos");
        let hidden = self.panes.sidebar_hidden;
        let tip = match (hidden, self.panes.sidebar_rail) {
            (true, _) => crate::shortcuts::tip("Show sidebar", "alt-secondary-s"),
            (false, false) => crate::shortcuts::tip("Compact sidebar", "shift-alt-secondary-s"),
            (false, true) => crate::shortcuts::tip("Full sidebar", "shift-alt-secondary-s"),
        };
        // Occlude: a search button sliding or fading past must not take its click.
        icon_button(&self.theme, "sidebar-toggle", "icons/sidebar.svg", tip)
            .absolute()
            .occlude()
            .left(px(TOGGLE_X))
            .top(px(TOGGLE_Y))
            .on_click(move |_, window, cx| if hidden { window.dispatch_action(Box::new(ToggleSidebar), cx) } else { window.dispatch_action(Box::new(ToggleRail), cx) })
    }

    /// Behind the window buttons while the pointer reveals them over the top of the rail.
    pub(super) fn controls_capsule(&self) -> Div {
        let t = &self.theme;
        div().absolute().left(px(8.)).top(px(TOGGLE_Y - 4.)).h(px(ICON + 8.)).w(px(LIGHTS_END - 8.))
            .rounded_full().bg(t.raised).border_1().border_color(t.line)
    }

    /// With no sidebar: Search and New message right after the sidebar button, as the full sidebar's title row has them.
    pub(super) fn hidden_row(&self, cx: &mut Context<Self>) -> Div {
        div().absolute().occlude().left(px(TOGGLE_X + ICON)).top(px(TOGGLE_Y)).flex()
            .child(icon_button(&self.theme, "search", "icons/search.svg", crate::shortcuts::tip("Search", "secondary-k"))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)))
            .child(new_message_button(&self.theme, cx))
    }

    pub(super) fn rail(&self, viewport_h: f32, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        let (in_agents, in_settings) = self.footer_active();
        let unread = self.mail_unread();
        let on_mail = matches!(self.page, Page::Mail | Page::Drafts);
        let button = |id: &'static str, path: &'static str, tip: SharedString, active: bool| rail_button(t, id, path, tip, active, self.window_active);
        div()
            .debug_selector(|| "rail".into())
            .w(px(RAIL_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .pt(px(10.))
            .pb(px(10.))
            // Running to the top, the rail keeps the title row clear for the window buttons and holds the sidebar button
            // just below their capsule (y 7..43).
            .when(cfg!(target_os = "macos"), |d| d.pt(px(TITLE_ROW - 2.))
                .child(button("sidebar-toggle", "icons/sidebar.svg", crate::shortcuts::tip("Full sidebar", "shift-alt-secondary-s"), false)
                    .debug_selector(|| "rail-sidebar-toggle".into())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleRail), cx)))
                .child(div().h(px(8.)).flex_shrink_0()))
            .child(button("rail-search", "icons/search.svg", crate::shortcuts::tip("Search", "secondary-k"), false)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)))
            .child(button("rail-new-message", "icons/new-message.svg", "New message".into(), false)
                .on_click(cx.listener(|this, _, window, cx| this.new_message(window, cx))))
            .child(div().h(px(8.)).flex_shrink_0())
            .children(SECTIONS.iter().enumerate().map(|(ix, &(_, path))| {
                let active = matches!((&self.page, ix), (Page::Home, 0) | (Page::Mail | Page::Drafts, 1) | (Page::Calendar, 2) | (Page::Todo, 3));
                button(["rail-today", "rail-mail", "rail-calendar", "rail-todo"][ix], path, section_tip(ix), active)
                    .when(ix == 1 && unread > 0, |d| d.child(dot(t).debug_selector(|| "rail-mail-badge".into())))
                    .on_click(cx.listener(move |this, _, window, cx| this.show_section(ix, window, cx)))
            }))
            // The full sidebar's mailboxes, folders and accounts, one click away on the Mail pages.
            .when(on_mail, |d| d.child(div().mt(px(8.)).relative().flex_shrink_0()
                .child(button("rail-mailboxes", "icons/inbox.svg", "Mailboxes, folders and accounts".into(), false)
                    .when(self.mailbox_popover, |d| d.bg(t.sel))
                    .on_click(cx.listener(|this, _, _, cx| { this.mailbox_popover = !this.mailbox_popover; cx.notify(); })))
                .when(self.mailbox_popover, |d| d.child(gpui::deferred(
                    gpui::anchored().position_mode(gpui::AnchoredPositionMode::Local).position(gpui::point(px((RAIL_W + BUTTON) / 2. + 6.), px(-6.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(self.mailbox_popover_view(viewport_h, cx))).priority(1)))))
            .child(div().flex_1())
            .when(self.agents.sidebar, |d| d.child(button("rail-agents", "icons/connect.svg", "AI Agents".into(), in_agents)
                .when(self.agents.active() > 0, |d| d.child(dot(t)))
                .on_click(cx.listener(|this, _, window, cx| this.open_agents(window, cx)))))
            .child(button("rail-settings", "icons/settings.svg", crate::shortcuts::tip("Settings", "secondary-,"), in_settings)
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))))
    }

    fn mailbox_popover_view(&self, viewport_h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.theme;
        div().id("mailbox-popover").debug_selector(|| "mailbox-popover".into())
            .w(px(POPOVER_W)).max_h(px((viewport_h - 16.).max(120.))).overflow_y_scroll()
            .p(px(6.)).bg(t.raised).border_1().border_color(t.line).rounded(px(radius::CONTROL))
            .occlude()
            // A row that opens a mailbox, folder or account closes the popover; disclosures stop the click first.
            .on_click(cx.listener(|this, _, _, cx| { this.mailbox_popover = false; cx.notify(); }))
            .child(self.mail_nav(cx))
    }
}

/// A square icon button. Active, it matches the full sidebar's selected row: the grey selection under the selection icon colour.
fn rail_button(t: &Theme, id: &'static str, path: &'static str, tip: SharedString, active: bool, window_active: bool) -> Stateful<Div> {
    let theme = *t;
    let (fill, ink) = match (active, window_active) {
        (true, true) => (Some(t.sel), t.sel_icon),
        (true, false) => (Some(t.sel), t.ink2),
        (false, _) => (None, t.ink2),
    };
    pressable(div().id(id).group(id), t, active)
        .debug_selector(move || format!("{id}-{}", if active { "filled" } else { "idle" }))
        .relative()
        .size(px(BUTTON))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::CONTROL))
        .when_some(fill, |d, fill| d.bg(fill))
        .child(icon(path, ink, 18.).when(!active, |icon| icon.group_hover(id, { let ink = theme.ink; move |s| s.text_color(ink) })))
        .tooltip(move |_, cx| cx.new(|_| Tip(theme, tip.clone())).into())
}

/// An unread dot in the button's corner, clear of the icon: a count pill crossed into the next button. The list header has the count.
fn dot(t: &Theme) -> Div {
    div().absolute().top(px(4.)).right(px(4.)).size(px(6.)).rounded_full().bg(t.accent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn settle(view: &Entity<MainWindow>, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| { if let Some((_, from, hiding)) = v.sidebar_slide { v.sidebar_slide = Some((Instant::now() - SLIDE, from, hiding)); } cx.notify(); });
        cx.run_until_parked();
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
    }

    fn show(view: &Entity<MainWindow>, page: Page, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| { v.page = page; cx.notify(); });
        settle(view, cx);
    }

    #[gpui::test]
    fn mail_actions_share_the_title_line(cx: &mut TestAppContext) {
        let (_view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        // The list's filter and the message toolbar sit on the title's first line.
        let title = cx.debug_bounds("page-title").unwrap();
        let line = title.top() + px(15.);
        for s in ["list-filter", "pop-out", "message-counter"] {
            let y = cx.debug_bounds(s).unwrap().center().y;
            assert!((y - line).abs() <= px(1.5), "{s} at {y:?}, title line at {line:?}");
        }
    }

    #[gpui::test]
    fn every_page_has_one_header_with_its_create_action_and_a_hint_bar(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        settle(&view, cx);
        let pages: [(&str, fn() -> Page, Option<&str>); 6] = [("today", || Page::Home, Some("New task")), ("mail", || Page::Mail, Some("New message")),
            ("calendar", || Page::Calendar, Some("New event")), ("to-do", || Page::Todo, Some("New task")),
            ("settings", || Page::Settings(None), None), ("drafts", || Page::Drafts, None)];
        let mut first: Option<(gpui::Bounds<Pixels>, gpui::Bounds<Pixels>)> = None;
        for (name, page, create) in pages {
            show(&view, page(), cx);
            let header = cx.debug_bounds("page-header").unwrap();
            let title = cx.debug_bounds("page-title").unwrap();
            assert_eq!(header.size.height, px(HEADER_H), "{name}");
            assert_eq!(title.left() - header.left(), px(PAGE_GUTTER), "{name}");
            // Same top and left edge on every page.
            let (h, t) = *first.get_or_insert((header, title));
            assert_eq!((header.top(), title.left()), (h.top(), t.left()), "{name}");
            // The page's create action ends its header.
            if let Some(create) = create {
                let action = cx.debug_bounds(create).unwrap();
                assert_eq!(action.right(), header.right() - px(PAGE_GUTTER), "{name}");
                assert!(action.top() >= header.top() && action.bottom() <= header.bottom(), "{name}");
            }
            // Keyboard pages end in a hint bar on the gutter.
            if matches!(page(), Page::Home | Page::Mail | Page::Calendar | Page::Todo) {
                let hint = cx.debug_bounds("hint-bar").unwrap();
                assert_eq!(hint.left(), header.left(), "{name}");
            }
        }
        // New message is on screen on every page, beside Search; it opens a new message.
        show(&view, Page::Home, cx);
        let new = cx.debug_bounds("new-message").unwrap();
        assert_eq!(new.left(), cx.debug_bounds("search").unwrap().right());
        cx.simulate_click(new.center(), Default::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    }

    #[gpui::test]
    fn page_header_keeps_its_row_in_every_sidebar_mode(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        settle(&view, cx);
        let pages: [(&str, fn() -> Page); 3] = [("mail", || Page::Mail), ("calendar", || Page::Calendar), ("to-do", || Page::Todo)];
        for (page, open) in pages {
            show(&view, open(), cx);
            let mut row = None;
            for (hidden, rail) in [(false, false), (false, true), (true, true), (true, false)] {
                view.update(cx, |v, cx| { v.panes.sidebar_hidden = hidden; v.panes.sidebar_rail = rail; cx.notify(); });
                settle(&view, cx);
                let header = cx.debug_bounds("page-header").unwrap();
                let title = cx.debug_bounds("page-title").unwrap();
                // One line at one height and one top in every mode.
                let (top, height) = *row.get_or_insert((header.top(), header.size.height));
                assert_eq!((header.top(), header.size.height), (top, height), "{page} hidden {hidden} rail {rail}");
                // macOS: beside the rail the sidebar button is the rail's first button, and the title starts at the rail.
                if cfg!(target_os = "macos") && rail && !hidden {
                    let toggle = cx.debug_bounds("rail-sidebar-toggle").unwrap();
                    assert!(toggle.right() <= px(RAIL_W), "{page} {toggle:?}");
                    assert_eq!(title.left(), px(RAIL_W + PAGE_GUTTER), "{page}");
                    continue;
                }
                // The title starts after the window controls on the same row.
                let toggle = cx.debug_bounds("sidebar-toggle").unwrap();
                assert!(toggle.center().y > header.top() - px(8.) && toggle.center().y < header.bottom());
                assert!(title.left() >= toggle.right(), "{page} hidden {hidden} rail {rail}");
                if hidden {
                    // Search stays on screen with no sidebar, beside the sidebar button.
                    let search = cx.debug_bounds("search").unwrap();
                    assert_eq!((search.left(), search.top()), (toggle.right(), toggle.top()));
                    assert!(title.left() >= cx.debug_bounds("new-message").unwrap().right());
                }
            }
        }
    }

    #[gpui::test]
    fn rail_cycles_with_both_toggles_and_keeps_the_list_width(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.run_until_parked();
        let full = view.read_with(cx, |v, _| (v.sidebar_w, v.list_w));
        cx.dispatch_action(ToggleRail);
        // Between full and rail the sidebar cross-fades in place, narrowing from the full width.
        view.update(cx, |v, cx| { v.sidebar_slide = Some((Instant::now() - SLIDE / 4, full.0, false)); cx.notify(); });
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let mid = view.read_with(cx, |v, _| v.sidebar_shown_w);
        assert!(mid > RAIL_W && mid < full.0, "{mid}");
        settle(&view, cx);
        view.read_with(cx, |v, _| {
            assert!(v.panes.sidebar_rail && !v.panes.sidebar_hidden);
            assert_eq!((v.sidebar_w, v.sidebar_shown_w, v.list_w), (RAIL_W, RAIL_W, full.1));
        });
        assert_eq!(cx.debug_bounds("rail").unwrap().size.width, px(RAIL_W));
        assert!(cx.debug_bounds("rail-mail-badge").is_some());
        assert!(cx.debug_bounds("rail-mail-filled").is_some() && cx.debug_bounds("rail-today-idle").is_some());
        // The show-or-hide toggle hides the rail and brings it back as the rail.
        for hidden in [true, false] {
            cx.dispatch_action(ToggleSidebar);
            settle(&view, cx);
            view.read_with(cx, |v, _| assert_eq!((v.panes.sidebar_hidden, v.panes.sidebar_rail, v.sidebar_shown_w), (hidden, true, if hidden { 0. } else { RAIL_W })));
        }
        // A hide reversed mid-slide keeps sliding the rail; it does not turn into a cross-fade.
        cx.dispatch_action(ToggleSidebar);
        view.update(cx, |v, cx| { v.sidebar_slide = Some((Instant::now() - SLIDE / 4, RAIL_W, true)); cx.notify(); });
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        cx.dispatch_action(ToggleSidebar);
        assert!(view.read_with(cx, |v, _| v.sidebar_slide.is_some_and(|s| s.2)));
        settle(&view, cx);
        // Hidden, the rail toggle shows the rail.
        cx.dispatch_action(ToggleSidebar);
        cx.dispatch_action(ToggleRail);
        settle(&view, cx);
        view.read_with(cx, |v, _| assert_eq!((v.panes.sidebar_hidden, v.panes.sidebar_rail), (false, true)));
        // The sidebar button goes rail to full, full to rail, and hidden back to what it was. macOS: beside the
        // rail it is the rail's first button; elsewhere it stays in one place.
        // Debug bounds outlive their element, so pick the button the mode shows.
        let beside_rail = |cx: &mut VisualTestContext| cfg!(target_os = "macos") && view.read_with(cx, |v, _| v.panes.sidebar_rail && !v.panes.sidebar_hidden);
        let fixed = cx.debug_bounds("sidebar-toggle").unwrap();
        let click = |cx: &mut VisualTestContext| {
            let at = if beside_rail(cx) { cx.debug_bounds("rail-sidebar-toggle").unwrap() } else { fixed }.center();
            cx.simulate_click(at, Default::default());
            settle(&view, cx);
        };
        click(cx);
        view.read_with(cx, |v, _| assert_eq!((v.panes.full_sidebar(), v.sidebar_w, v.list_w), (true, full.0, full.1)));
        click(cx);
        assert!(view.read_with(cx, |v, _| v.panes.sidebar_rail));
        cx.dispatch_action(ToggleSidebar);
        settle(&view, cx);
        click(cx);
        view.read_with(cx, |v, _| assert_eq!((v.panes.sidebar_hidden, v.panes.sidebar_rail), (false, true)));
    }

    #[gpui::test]
    fn rail_popover_keeps_every_mailbox_folder_and_account_in_reach(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "rail", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("nav-Inbox").is_none());
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).center();
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
        };
        click(cx, "rail-mailboxes-idle");
        assert!(cx.debug_bounds("mailbox-popover").unwrap().left() >= px(RAIL_W));
        for id in ["nav-Inbox", "nav-Later", "nav-Sent", "nav-Done", "nav-Drafts", "nav-Trash", "folder-0", "add-folder"] {
            assert!(cx.debug_bounds(id).is_some(), "{id}");
        }
        // A disclosure keeps it open; a mailbox opens and closes it.
        click(cx, "disclosure-Done");
        assert!(view.read_with(cx, |v, _| v.mailbox_popover && v.mailbox_expanded[1]));
        click(cx, "nav-Trash");
        view.read_with(cx, |v, _| assert!(!v.mailbox_popover && v.inbox.open_kind() == Some(Kind::Trash)));
        // A click outside closes it and does nothing else; Esc closes it too.
        click(cx, "rail-mailboxes-idle");
        let outside = cx.debug_bounds("rail-today-idle").unwrap().center();
        cx.simulate_click(outside, Default::default());
        view.read_with(cx, |v, _| assert!(!v.mailbox_popover && matches!(v.page, Page::Mail)));
        click(cx, "rail-mailboxes-idle");
        // While it is open, mail keys do not reach the message behind it.
        let (rows, tasks, toast) = view.read_with(cx, |v, _| (v.inbox.list().len(), v.today.tasks.len(), v.toast.as_ref().map(|t| t.0.clone())));
        cx.dispatch_action(DeleteMessage);
        cx.dispatch_action(NewTask);
        assert_eq!(view.read_with(cx, |v, _| (v.inbox.list().len(), v.today.tasks.len(), v.toast.as_ref().map(|t| t.0.clone()))), (rows, tasks, toast));
        // The palette opens on top and closes the popover.
        cx.dispatch_action(OpenPalette);
        assert!(!view.read_with(cx, |v, _| v.mailbox_popover));
        cx.dispatch_action(Cancel);
        click(cx, "rail-mailboxes-idle");
        cx.dispatch_action(Cancel);
        assert!(!view.read_with(cx, |v, _| v.mailbox_popover));
    }
}
