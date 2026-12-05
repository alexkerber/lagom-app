use super::*;

impl Page {
    pub(super) fn restore(page: StartPage) -> Self {
        match page {
            StartPage::Home => Self::Home,
            StartPage::Mail => Self::Mail,
            StartPage::Calendar => Self::Calendar,
            StartPage::Todo => Self::Todo,
        }
    }
}

impl MainWindow {
    pub(super) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        #[cfg(unix)]
        {
            self.agents.issued = None;
            self.agents.remote = None;
        }
        self.draft_open = None;
        // A half-typed new password stays only on its own account's page.
        if !matches!(&page, Page::Settings(Some(id)) if self.new_password.as_ref().is_some_and(|p| &p.id == id)) { self.new_password = None; }
        self.page = page;
        // A pending jump to one message would bring Mail back.
        if let Some(live) = self.live.as_mut().filter(|_| !matches!(self.page, Page::Mail)) { live.cancel_jump(); }
        if self.demo { return; }
        let saved = match self.page {
            Page::Home => StartPage::Home,
            Page::Calendar => StartPage::Calendar,
            Page::Todo => StartPage::Todo,
            Page::Mail | Page::Drafts | Page::Settings(_) | Page::AddAccount(_) => StartPage::Mail,
        };
        if self.panes.start_page != saved {
            self.panes.start_page = saved;
            self.save_panes(cx);
        }
    }

    pub(super) fn show_section(&mut self, section: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() || self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) { return; }
        self.reset_task_focus();
        match section {
            0 => self.show_home(window, cx),
            1 => self.open_box(None, cx),
            2 | 3 => {
                self.release(false, cx);
                self.clear_motion();
                if section == 2 && !matches!(self.page, Page::Calendar) { self.week.scroll_to_now = true; }
                self.set_page(if section == 2 { Page::Calendar } else { Page::Todo }, cx);
                self.reload_tasks(cx);
            }
            _ => return,
        }
        self.sidebar_scroll.scroll_to_item(0);
        window.focus(&self.focus);
        cx.notify();
    }

    /// An account-wide count: read on the background executor, the old count shows meanwhile.
    pub(super) fn reload_unread(&mut self, cx: &mut Context<Self>) {
        let Some(live) = &self.live else {
            let unread: Vec<usize> = self.inbox.items.iter().copied().filter(|&id| self.inbox.mail[id].unread).collect();
            self.today.unread = unread.len();
            self.today.mail = unread.into_iter().take(TODAY_MAIL).map(|id| self.inbox.mail[id].clone()).collect();
            return;
        };
        let pending: Vec<i64> = self.pending_moves().into_iter().collect();
        let path = live.store.path().to_owned();
        let read = move || {
            let (store, now) = (Store::open(path)?, chrono::Local::now().timestamp());
            // A message on its way out of the Inbox is not counted, so it is not listed either.
            let mail = store.unread_mail(now, (TODAY_MAIL + pending.len()) as u32)?.into_iter().filter(|m| !pending.contains(&m.id)).take(TODAY_MAIL).collect();
            Ok((store.unread_inbox_count(now, &pending)?, mail))
        };
        #[cfg(test)]
        if INLINE_READS.get() { return self.unread_done(read(), cx); }
        let read = cx.background_executor().spawn(async move { read() });
        self.unread_read = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| { this.unread_read = None; this.unread_done(result, cx); }).ok();
        }));
    }

    fn unread_done(&mut self, result: lagom_core::Result<(usize, Vec<lagom_core::store::MessageSummary>)>, cx: &mut Context<Self>) {
        match result {
            Ok((count, mail)) => {
                self.today.unread = count;
                self.today.mail = mail.iter().map(|m| Mail::from_summary(m, chrono::Local::now())).collect();
                #[cfg(not(test))]
                {
                    crate::badge::set(count);
                    // Without this, macOS asks only at the first new-mail notice, so a badge at start stays hidden.
                    #[cfg(target_os = "macos")]
                    if count > 0 { cx.global_mut::<crate::notifications::State>().service.request(); }
                }
            }
            Err(e) => self.notify(format!("Could not read unread count: {e}"), cx),
        }
        cx.notify();
    }

    /// The top of Today: the date, a greeting, when to look at mail next and the way into the Inbox.
    /// The unread count is ink and opens the Inbox; the rest of the sentence is ink2.
    fn today_top(&self, now: chrono::DateTime<chrono::Local>, cx: &mut Context<Self>) -> Div {
        use chrono::Timelike;
        let t = self.theme;
        let greeting = match now.hour() { 0..=11 => "Good morning.", 12..=17 => "Good afternoon.", _ => "Good evening." };
        let unread = match self.today.unread { 0 => "Nothing unread".to_owned(), n => format!("{n} unread") };
        let next = match next_check(&now, self.today.events.iter().map(|e| &e.event)) {
            Some(at) => format!("Check your mail at {}.", at.format("%H:%M")),
            None => "That's it for today.".to_owned(),
        };
        let open = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // The count covers every account, so the Inbox shows every account too.
            this.inbox.account_filter = None;
            this.open_box(None, cx);
            window.focus(&this.focus);
        };
        // 32 to the sections below, so the block reads as the page's top and not as a section of its own.
        div().mb(px(32.)).flex().flex_col().items_start()
            .child(label(&t, now.format(TODAY_DATE).to_string()))
            .child(div().mt(px(16.)).font_family(font::DISPLAY).font_weight(FontWeight::EXTRA_BOLD).text_size(px(size::HERO))
                .tracking(crate::theme::face::DISPLAY_TRACKING).line_height(relative(1.05)).child(greeting))
            // Word gaps are margins: a phrase and its punctuation wrap together.
            .child(div().mt(px(12.)).flex().flex_wrap().font_family(font::DISPLAY).font_weight(FontWeight::MEDIUM).text_size(px(size::DISPLAY))
                .line_height(relative(1.25)).text_color(t.ink2)
                .child(div().flex().mr(px(8.))
                    .child(div().id("home-unread").debug_selector(|| "home-unread".into()).text_color(t.ink).cursor_pointer().hover(|s| s.opacity(0.7))
                        .child(unread).on_click(cx.listener(move |this, _, window, cx| open(this, window, cx))))
                    .child(div().text_color(t.ink).child(".")))
                .child(next))
            // One size up from a toolbar button: the page's only call to action.
            .child(button(&t, "Open Inbox", Some(t.accent)).mt(px(28.)).h(px(36.)).px(px(16.)).text_size(px(size::BODY)).on_click(cx.listener(move |this, _, window, cx| open(this, window, cx))))
    }

    pub(super) fn home_view(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let stacked = window.viewport_size().width < px(900.);
        let now = chrono::Local::now();
        let events = self.today.events.len();
        // An empty schedule is said by its count; the list shows only events or the calendar consent row.
        let has_calendar = (self.demo && self.live.is_none()) || self.today.calendar_accounts.iter().any(|(_, allowed)| *allowed);
        let schedule = events > 0 || !has_calendar;
        div().flex_1().min_w(px(0.)).flex().flex_col()
            .child(page_header(self.header_lead, page_title("Today"), None).children(self.new_task_button(false, cx)))
            .child(div().id("today-groups").debug_selector(|| "today-groups".into()).flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.today.scroll)
                .child(// A block, not a flex column: inside a column, taffy sized task titles to their shortest sibling and cut them.
                    div().w_full().px(px(PAGE_GUTTER)).pt(px(16.)).pb(px(48.))
                    .child(self.today_top(now, cx))
                    .child(div().flex().gap(px(48.)).when(stacked || !schedule, |d| d.flex_col())
                        .when(schedule, |d| d.child(div().min_w(px(0.)).when(!stacked, |d| d.flex_1()).child(self.agenda_view(cx))))
                        .child(div().min_w(px(0.)).when(!stacked && schedule, |d| d.flex_1()).child(self.home_tasks(cx))))
                    .when(self.panes.today_mail, |d| d.child(self.home_mail(cx)))))
            .child(self.task_hint(window))
    }
}

/// Today's Mail section lists this many unread messages, as on iOS and Android.
const TODAY_MAIL: usize = 3;
/// Today's date line: "Thursday, 19 November", as iOS writes it.
const TODAY_DATE: &str = crate::mail::DAY_DATE;
/// The times Today suggests for looking at mail: a few fixed checks instead of a constant watch.
const CHECK_TIMES: [(u32, u32); 3] = [(9, 0), (13, 0), (16, 0)];

/// The next check time today, in `now`'s zone, that is later than `now` and not inside a timed event; `None` after the last one.
fn next_check<'a, Tz: chrono::TimeZone>(now: &chrono::DateTime<Tz>, events: impl IntoIterator<Item = &'a lagom_core::calendar::Event>) -> Option<chrono::NaiveTime> {
    let zone = now.timezone();
    let local = |ts: i64| chrono::DateTime::from_timestamp(ts, 0).map(|d| d.with_timezone(&zone).naive_local());
    // An all-day event spans every time, so only timed events block one.
    let busy: Vec<_> = events.into_iter().filter(|e| !e.all_day).filter_map(|e| Some((local(e.start_utc)?, local(e.end_utc)?))).collect();
    let now = now.naive_local();
    CHECK_TIMES.into_iter().filter_map(|(h, m)| chrono::NaiveTime::from_hms_opt(h, m, 0)).find(|&time| {
        let at = now.date().and_time(time);
        at > now && !busy.iter().any(|&(start, end)| start <= at && at < end)
    })
}

impl MainWindow {
    /// Today's short look at unread mail, as on iOS and Android: a dot, the sender and the subject; a row opens it.
    fn home_mail(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        div().debug_selector(|| "home-mail".into()).mt(px(48.)).min_w(px(0.)).flex().flex_col().gap(px(4.))
            .child(heading(&t, "Mail").mb(px(8.)))
            .when(self.today.mail.is_empty(), |d| d.child(div().text_color(t.ink2).py(px(4.)).child("No unread mail in Inbox")))
            .children(self.today.mail.iter().enumerate().map(|(ix, mail)| {
                let (from, subject, mail) = (mail.from.clone(), mail.subject.clone(), mail.clone());
                pressable(div().id(("home-mail", ix)), &t, false).debug_selector(move || format!("home-mail-{ix}"))
                    // The hover plate reaches past the gutter; the dot sits on it.
                    .flex().items_center().gap(px(10.)).min_h(px(36.)).px(px(8.)).mx(px(-8.)).rounded(px(radius::KEY))
                    .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(t.accent))
                    .child(div().flex_shrink_0().max_w(px(240.)).one_line().font_weight(FontWeight::SEMIBOLD).text_color(t.ink).child(from))
                    .child(div().flex_1().min_w(px(0.)).one_line().text_color(t.ink2).child(subject))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // A notification's path: it waits for pending moves, then opens the message in its Inbox.
                        if let Some(id) = mail.store {
                            this.open_notification(crate::notifications::Target { account: mail.account.clone(), message: Some(id) }, window, cx);
                        } else {
                            // Today lists every account; another account's filter would hide the row.
                            if this.inbox.account_filter.as_ref().is_some_and(|a| *a != mail.account) { this.inbox.account_filter = None; }
                            this.open_box(None, cx);
                            // Demo mail has no store id. Select by list row, which can be a thread or a filtered row.
                            let wanted = this.inbox.items.iter().copied().find(|&id| this.inbox.mail[id].address == mail.address && this.inbox.mail[id].subject == mail.subject);
                            let found = wanted.and_then(|wanted| this.inbox.list().iter().position(|&row| this.inbox.members(row).contains(&wanted)));
                            if let Some(ix) = found {
                                this.select(|inbox| inbox.select(ix), cx);
                            }
                        }
                        window.focus(&this.focus);
                    }))
            }))
    }
}

/// A section title on Today: small Geist Mono capitals, like the site's labels.
pub(super) fn heading(t: &Theme, text: &'static str) -> Div { label(t, text.to_owned()) }

pub(super) fn label(t: &Theme, text: String) -> Div {
    div().font_family(font::MONO).font_weight(FontWeight::MEDIUM).text_size(px(12.)).text_color(t.ink2).child(text.to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn tracking_tightens_each_glyph(cx: &mut TestAppContext) {
        // −40/1000 em at 48 px pulls each of "ab"'s two glyphs in by 1.92 px (vendored GPUI patch).
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let style = window.text_style();
            let width = |text: &str, tracking| window.text_system()
                .layout_line(text, px(48.), &[gpui::TextRun { tracking, ..style.to_run(text.len()) }], None).width;
            assert!((width("ab", 0) - width("ab", -40) - px(3.84)).abs() < px(0.01));
            // An accent belongs to its letter: "é" written as e and a combining mark is one step, not two.
            assert!((width("e\u{301}b", 0) - width("e\u{301}b", -40) - px(3.84)).abs() < px(0.01));
        });
    }

    #[test]
    fn first_start_and_legacy_preferences_open_mail() {
        let path = std::env::temp_dir().join(format!("lagom-first-start-{}.json", std::process::id()));
        assert!(!path.exists());
        assert!(matches!(Page::restore(Panes::load(&path, 1440.).unwrap().start_page), Page::Mail));
        let panes: Panes = serde_json::from_str(r#"{"sidebar":220,"list":420,"sidebar_hidden":false}"#).unwrap();
        assert!(matches!(Page::restore(panes.start_page), Page::Mail));
    }

    #[test]
    fn saved_settings_and_unknown_pages_open_mail() {
        for page in ["Settings", "AddAccount", "Unknown"] {
            let json = format!(r#"{{"sidebar":220,"list":420,"sidebar_hidden":false,"start_page":"{page}"}}"#);
            let panes: Panes = serde_json::from_str(&json).unwrap();
            assert!(matches!(Page::restore(panes.start_page), Page::Mail));
        }
    }

    #[gpui::test]
    fn review_navigation_defers_preference_io(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("lagom-deferred-page-{}.json", std::process::id()));
        let original = Panes::new(1440.);
        original.save(&path).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update_in(cx, |v, window, cx| {
            v.demo = false;
            v.preferences_path = Some(path.clone());
            for section in [2, 3, 0] { v.show_section(section, window, cx); }
            assert!(matches!(v.page, Page::Home));
            assert_eq!(Panes::load(&path, 1440.).unwrap(), original, "navigation must return before file I/O");
        });
        cx.run_until_parked();
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Home);
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn review_blocked_preference_writes_keep_navigation_responsive_and_ordered(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("lagom-ordered-page-{}.json", std::process::id()));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update(cx, |v, cx| {
            v.demo = false;
            v.preferences_path = Some(path.clone());
            v.save_panes(cx);
        });
        cx.run_until_parked();
        let original = Panes::load(&path, 1440.).unwrap();
        let (resume, wait) = tokio::sync::oneshot::channel();
        view.update(cx, |_, cx| {
            let tail = cx.background_executor().spawn(async move { wait.await.unwrap(); });
            cx.global_mut::<panes::Writes>().tail = Some(tail);
        });
        for section in [2, 3, 2] {
            view.update_in(cx, |v, window, cx| {
                v.show_section(section, window, cx);
                assert!(matches!((&v.page, section), (Page::Calendar, 2) | (Page::Todo, 3)));
            });
            cx.run_until_parked();
            assert_eq!(Panes::load(&path, 1440.).unwrap(), original);
        }
        view.update(cx, |v, cx| {
            v.toggle_notifications(cx);
            assert_eq!(panes::Writes::load(&path, 1440., cx).unwrap(), v.panes);
        });
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        resume.send(()).unwrap();
        cx.run_until_parked();
        let saved = Panes::load(&path, 1440.).unwrap();
        assert_eq!(saved.start_page, StartPage::Calendar);
        assert!(!saved.notifications);
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn review_quit_flushes_queued_preferences(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("lagom-quit-page-{}.json", std::process::id()));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update(cx, |v, cx| {
            v.demo = false;
            v.preferences_path = Some(path.clone());
            v.set_page(Page::Calendar, cx);
            v.set_page(Page::Todo, cx);
        });
        cx.cx.update(|cx| cx.shutdown());
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Todo);
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn review_preference_errors_are_reported_and_later_writes_continue(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("lagom-page-error-{}.json", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("window.json");
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update(cx, |v, cx| {
            v.demo = false;
            v.preferences_path = Some(dir.clone());
            v.set_page(Page::Calendar, cx);
            v.preferences_path = Some(path.clone());
            v.set_page(Page::Todo, cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.toast.as_ref().unwrap().0 == "Could not save the window layout."));
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Todo);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[gpui::test]
    fn navigation_saves_before_close_and_settings_falls_back_to_mail(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("lagom-navigation-page-{}.json", std::process::id()));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update(cx, |v, _| {
            v.demo = false;
            v.preferences_path = Some(path.clone());
            v.panes.group_conversations = false;
        });
        for (section, page) in [(2, StartPage::Calendar), (3, StartPage::Todo), (0, StartPage::Home), (1, StartPage::Mail), (2, StartPage::Calendar)] {
            view.update_in(cx, |v, window, cx| v.show_section(section, window, cx));
            cx.run_until_parked();
            let saved = Panes::load(&path, 1440.).unwrap();
            assert_eq!(saved.start_page, page);
            assert!(!saved.group_conversations);
        }
        view.update_in(cx, |v, window, cx| v.open_settings(window, cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(_))));
        assert!(matches!(Page::restore(Panes::load(&path, 1440.).unwrap().start_page), Page::Mail));
        view.update_in(cx, |v, window, cx| {
            v.resize = Some(Resize { divider: Divider::Sidebar, start_x: px(220.), start_width: 220., start_panes: v.panes, moved: false });
            v.show_section(2, window, cx);
            v.resize_to(px(240.), window, cx);
            v.finish_resize(cx);
        });
        cx.run_until_parked();
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Calendar);
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn demo_starts_on_mail_and_never_saves_page_changes(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("lagom-demo-page-{}.json", std::process::id()));
        let mut panes = Panes::new(1440.);
        panes.start_page = StartPage::Calendar;
        panes.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "", window, cx));
        view.update(cx, |v, _| {
            assert!(matches!(v.page, Page::Mail));
            assert!(v.preferences_path.is_none());
            v.preferences_path = Some(path.clone());
        });
        for section in [0, 2, 3, 1] {
            view.update_in(cx, |v, window, cx| v.show_section(section, window, cx));
        }
        view.update_in(cx, |v, window, cx| v.open_settings(window, cx));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(&path).unwrap();
        view.update_in(cx, |v, window, cx| v.show_section(2, window, cx));
        assert!(!path.exists());
    }

    #[test]
    fn review_task_creation_uses_a_plain_plus() {
        use gpui::AssetSource;
        assert_eq!(action_icon("New task"), Some("icons/plus.svg"));
        let bytes = crate::Assets.load("icons/plus.svg").unwrap().unwrap();
        let svg = std::str::from_utf8(&bytes).unwrap();
        assert!(svg.contains("viewBox=\"0 0 16 16\""));
        assert!(svg.contains("stroke-width=\"1.5\""));
        assert!(!svg.contains("<circle"));
    }

    #[test]
    fn review_icon_buttons_give_the_svg_its_own_visible_color() {
        for theme in [Theme::light(DEFAULT_ACCENT), Theme::dark(DEFAULT_ACCENT)] {
            for path in ["icons/mail.svg", "icons/plus.svg", "icons/more.svg"] {
                let mut glyph = action_glyph(&theme, path, None);
                assert_eq!(glyph.style().text.as_ref().and_then(|text| text.color), Some(theme.ink2.into()), "{path}");
            }
        }
    }

    #[test]
    fn review_section_icons_are_embedded_and_distinct() {
        use gpui::AssetSource;
        let icons: HashSet<_> = SECTIONS.iter().map(|(_, path)| {
            let bytes = crate::Assets.load(path).unwrap().expect("sidebar icon must be embedded");
            let svg = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(svg.contains("viewBox=\"0 0 16 16\""));
            assert!(svg.contains("stroke-width=\"1.5\""));
            svg
        }).collect();
        assert_eq!(icons.len(), 4);
    }

    #[test]
    fn action_icons_are_embedded_at_house_stroke_and_have_distinct_meanings() {
        use gpui::AssetSource;
        let actions = ["Reply", "Forward", "Later", "Done", "New event", "New task", "New list", "Rename", "Delete", "Move", "Join", "Undo", "Sign in", "Add account", "Load remote images", "Load more", "Mark read", "Mark unread"];
        let mut icons = HashSet::new();
        for label in actions {
            let path = action_icon(label).expect("action icon");
            let bytes = crate::Assets.load(path).unwrap().expect("embedded icon");
            let svg = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(svg.contains("viewBox=\"0 0 16 16\""));
            assert!(svg.contains("stroke-width=\"1.5\""));
            assert!(icons.insert(svg), "distinct meaning: {label}");
        }
    }

    #[gpui::test]
    fn today_columns_stack_below_900_and_events_open_calendar(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        for dark in [false, true] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut v = MainWindow::with_screen(true, "home", window, cx);
                v.theme = if dark { Theme::dark(DEFAULT_ACCENT) } else { Theme::light(DEFAULT_ACCENT) }; v
            });
            for width in [1100., 900., 899., 720.] {
                cx.simulate_resize(gpui::size(px(width), px(900.)));
                cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
                let schedule = cx.debug_bounds("today-agenda").unwrap();
                let tasks = cx.debug_bounds("home-tasks").unwrap();
                if width < 900. { assert!(schedule.bottom() <= tasks.top()); }
                else { assert!(schedule.right() <= tasks.left()); assert_eq!(schedule.top(), tasks.top()); }
                assert!(schedule.size.width > px(180.) && tasks.size.width > px(180.));
                assert!(cx.debug_bounds("home-unread").is_some());
                assert!(cx.debug_bounds("unread-mail-0").is_none());
                assert!(cx.debug_bounds("nav-Inbox").is_none());
                assert!(cx.debug_bounds("today-now").is_some());
            }
            let at = cx.debug_bounds("agenda-event-1").unwrap().center();
            cx.simulate_click(at, Default::default());
            assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Calendar) && v.week.detail.is_some()));
        }
    }

    #[gpui::test]
    fn today_mail_lists_newest_unread_below_the_columns_and_opens_it(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "home", window, cx));
        cx.run_until_parked();
        let first = view.update(cx, |v, _| {
            assert!(!v.today.mail.is_empty() && v.today.mail.len() <= TODAY_MAIL);
            assert!(v.today.mail.iter().all(|m| m.unread));
            // The Inbox filtered to the other account must not keep the row out of reach.
            let other = mail::demo_accounts().into_iter().find(|a| a.id != v.today.mail[0].account).unwrap().id;
            v.inbox.account_filter = Some(other);
            v.today.mail[0].subject.clone()
        });
        let mail = cx.debug_bounds("home-mail").unwrap();
        assert!(cx.debug_bounds("home-tasks").unwrap().bottom() <= mail.top());
        assert!(cx.debug_bounds("today-agenda").unwrap().bottom() <= mail.top());
        let at = cx.debug_bounds("home-mail-0").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, _| {
            assert!(matches!(v.page, Page::Mail) && v.inbox.open.is_none());
            assert_eq!(v.inbox.current().map(|id| v.inbox.mail[id].subject.clone()), Some(first));
        });
    }

    #[test]
    fn next_check_skips_past_and_busy_times() {
        use chrono::TimeZone;
        // A zone east of UTC, so a mix-up between UTC and local time moves every event by two hours.
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let at = |d, h, m| zone.with_ymd_and_hms(2026, 11, d, h, m, 0).unwrap();
        let event = |start: chrono::DateTime<chrono::FixedOffset>, end: chrono::DateTime<chrono::FixedOffset>, all_day| lagom_core::calendar::Event {
            remote_id: String::new(), title: String::new(), start: String::new(), end: String::new(),
            start_utc: start.timestamp(), end_utc: end.timestamp(), all_day, location: None, join_url: None, html_link: None, guests: vec![],
        };
        let time = |h| chrono::NaiveTime::from_hms_opt(h, 0, 0);
        // No events: the next time later than now.
        assert_eq!(next_check(&at(19, 7, 30), []), time(9));
        assert_eq!(next_check(&at(19, 9, 0), []), time(13));
        assert_eq!(next_check(&at(19, 14, 0), []), time(16));
        // 13:00 falls inside a meeting; a meeting that ends at 16:00 leaves 16:00 free.
        assert_eq!(next_check(&at(19, 10, 0), &[event(at(19, 12, 30), at(19, 13, 30), false)]), time(16));
        assert_eq!(next_check(&at(19, 10, 0), &[event(at(19, 12, 30), at(19, 13, 30), false), event(at(19, 15, 0), at(19, 16, 0), false)]), time(16));
        assert_eq!(next_check(&at(19, 14, 0), &[event(at(19, 16, 0), at(19, 17, 0), false)]), None);
        // An all-day event blocks nothing; a meeting from last night blocks 09:00.
        assert_eq!(next_check(&at(19, 8, 0), &[event(at(19, 0, 0), at(20, 0, 0), true), event(at(18, 23, 0), at(19, 9, 30), false)]), time(13));
        // After the last time.
        assert_eq!(next_check(&at(19, 16, 0), []), None);
        assert_eq!(next_check(&at(19, 23, 0), []), None);
    }

    #[gpui::test]
    fn today_top_opens_inbox_and_the_setting_hides_unread_mail(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "home", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-mail").is_some());
        // Today counts every account, so a filter left from the Inbox must not hide part of the count.
        view.update(cx, |v, _| v.inbox.account_filter = Some(mail::demo_accounts()[0].id.clone()));
        let at = cx.debug_bounds("Open Inbox").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Mail) && v.inbox.open.is_none() && v.inbox.account_filter.is_none()));
        // A fresh window: a test window keeps the last drawn bounds of a removed element.
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut v = MainWindow::with_screen(true, "home", window, cx);
            v.toggle_today_mail(cx);
            v
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| !v.panes.today_mail));
        assert!(cx.debug_bounds("home-mail").is_none());
        assert!(cx.debug_bounds("home-unread").is_some() && cx.debug_bounds("Open Inbox").is_some());
    }

    #[test]
    fn today_date_line_has_the_ios_comma() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap();
        assert_eq!(day.format(TODAY_DATE).to_string(), "Thursday, 19 November");
    }

    #[gpui::test]
    fn sidebar_mail_group_is_conditional_and_top_rows_stay_put(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "home", window, cx));
        cx.run_until_parked();
        let top = cx.debug_bounds("section-0").unwrap();
        assert!(cx.debug_bounds("mail-sidebar").is_none());
        for section in [1, 2, 3, 0] {
            view.update_in(cx, |v, window, cx| v.show_section(section, window, cx));
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            view.update(cx, |v, cx| { v.sidebar_fade = Some(Instant::now() - MOTION); cx.notify(); });
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            assert_eq!(cx.debug_bounds("section-0").unwrap(), top);
            assert_eq!(view.read_with(cx, |v, _| v.sidebar_mail), section == 1);
            assert!(view.read_with(cx, |v, _| v.sidebar_fade.is_none()));
        }
    }

    #[gpui::test]
    fn sidebar_slides_out_and_back_at_full_width(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.run_until_parked();
        let full = cx.debug_bounds("sidebar").unwrap();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        for hide in [true, false] {
            view.update(cx, |v, cx| { v.panes.sidebar_hidden = hide; cx.notify(); });
            // The test window can report the previous frame's bounds, so draw twice.
            // Restart the slide before each draw so a slow machine still measures mid-slide.
            for _ in 0..2 {
                view.update(cx, |v, cx| { v.sidebar_slide = Some((Instant::now() - SLIDE / 4, if hide { f32::from(full.size.width) } else { 0. }, true)); cx.notify(); });
                draw(cx);
            }
            // Mid-slide: same width, moved left, so no row reflows.
            let mid = cx.debug_bounds("sidebar").unwrap();
            assert_eq!(mid.size.width, full.size.width);
            assert!(mid.origin.x < full.origin.x);
            view.update(cx, |v, cx| { v.sidebar_slide = Some((Instant::now() - SLIDE, 0., true)); cx.notify(); });
            cx.run_until_parked();
            // A test window keeps the last drawn bounds of a removed element, so check the state.
            assert_eq!(view.read_with(cx, |v, _| v.sidebar_w > 0.), !hide);
            assert!(view.read_with(cx, |v, _| v.sidebar_slide.is_none()));
        }
        assert_eq!(cx.debug_bounds("sidebar").unwrap(), full);
    }

    #[gpui::test]
    fn review_mailboxes_have_spacing_without_a_duplicate_heading(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        cx.run_until_parked();
        let todo = cx.debug_bounds("section-3").unwrap();
        let inbox = cx.debug_bounds("nav-Inbox").unwrap();
        let gap = inbox.top() - todo.bottom();
        assert!(gap >= px(12.) && gap <= px(20.), "mailboxes need a small gap, not a heading: {gap:?}");
    }

    #[gpui::test]
    fn review_demo_home_has_events_without_consent_or_task_controls(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "home", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("Show your Google Calendar").is_none());
        assert!(cx.debug_bounds("new-list").is_none());
        assert!(cx.debug_bounds("task-hint").is_none());
        assert!(cx.debug_bounds("agenda-event-0").is_some());
        view.read_with(cx, |v, _| {
            assert!(v.live.is_none());
            assert!(v.preferences_path.is_none());
            assert_eq!(v.today.events.len(), 4);
            let day = chrono::Local::now().date_naive();
            for entry in &v.today.events {
                let event = &entry.event;
                assert_eq!(chrono::DateTime::from_timestamp(event.start_utc, 0).unwrap().with_timezone(&chrono::Local).date_naive(), day);
                assert!(event.end_utc > event.start_utc);
                assert!(event.html_link.is_none());
                assert!(event.join_url.as_ref().is_none_or(|url| url == "https://meet.example.test/demo"));
            }
        });
    }

    #[gpui::test]
    fn review_launch_screens_match_the_smoke_list(cx: &mut TestAppContext) {
        let smoke = include_str!("../../../../scripts/smoke.sh");
        let screens = smoke.lines().find_map(|line| line.strip_prefix("screens='")).unwrap().trim_end_matches('\'');
        for screen in ["home", "inbox", "calendar", "todo"] {
            assert!(screens.split_whitespace().any(|s| s == screen));
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut view = MainWindow::with_screen(true, screen, window, cx);
                view.mailbox_expanded = [true; 3];
                view
            });
            cx.run_until_parked();
            view.read_with(cx, |v, _| {
                assert!(v.live.is_none() && v.preferences_path.is_none());
                assert!(matches!((&v.page, screen), (Page::Home, "home") | (Page::Mail, "inbox") | (Page::Calendar, "calendar") | (Page::Todo, "todo")));
            });
            assert_eq!(cx.debug_bounds("new-list").is_some(), screen == "todo");
            assert!(cx.debug_bounds("task-hint").is_none());
            assert!(cx.debug_bounds("Show your Google Calendar").is_none());
            assert_eq!(cx.debug_bounds("mail-sidebar").is_some(), screen == "inbox");
            assert_eq!(cx.debug_bounds("nav-Inbox").is_some(), screen == "inbox");
            for mailbox in ["Inbox", "Sent", "Done"] {
                for account in 0..2 {
                    assert_eq!(cx.debug_bounds(format!("{mailbox}-account-{account}").leak()).is_some(), screen == "inbox");
                }
            }
            assert!(cx.debug_bounds("mail-unread-badge").is_some());
        }
    }

    #[gpui::test]
    fn home_start_sidebar_order_icons_shortcuts_and_mail_opens_inbox(cx: &mut TestAppContext) {
        cx.update(|cx| bind_keys(cx));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "home", window, cx));
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Home)));
        assert_eq!(SECTIONS.map(|s| s.0), ["Today", "Mail", "Calendar", "To-do"]);
        let paths: HashSet<_> = SECTIONS.iter().map(|s| s.1).chain(["icons/inbox.svg", "icons/later.svg", "icons/sent.svg", "icons/done.svg", "icons/trash.svg"]).collect();
        assert_eq!(paths.len(), 9);
        cx.run_until_parked();
        assert!(cx.debug_bounds("sidebar-brand").is_none() && cx.debug_bounds("account-switcher").is_none());
        let rows: Vec<_> = (0..4).map(|i| cx.debug_bounds(format!("section-{i}").leak()).unwrap()).collect();
        assert!(rows.windows(2).all(|r| r[0].bottom() <= r[1].top()));
        for (key, section) in [("secondary-4", 3), ("secondary-3", 2), ("secondary-1", 0)] {
            cx.simulate_keystrokes(key);
            assert!(view.read_with(cx, |v, _| matches!((&v.page, section), (Page::Home, 0) | (Page::Calendar, 2) | (Page::Todo, 3))));
        }
        view.update(cx, |v, cx| v.open_kind(Kind::Done, cx));
        cx.simulate_keystrokes("secondary-2");
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Mail) && v.inbox.open.is_none()));
        cx.simulate_keystrokes("secondary-1");
        cx.run_until_parked();
        let at = cx.debug_bounds("home-unread").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Mail) && v.inbox.open.is_none()));
        assert_eq!(mail::demo_accounts().iter().map(|a| a.display_name.as_str()).collect::<Vec<_>>(), ["Personal", "Work"]);
    }
}
