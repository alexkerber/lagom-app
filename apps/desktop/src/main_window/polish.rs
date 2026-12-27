use super::*;

pub(super) const GROUP_H: f32 = 26.;
const HINT_DELAY: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(super) struct Hints {
    pub(super) over: bool,
    modifiers: gpui::Modifiers,
    pub(super) visible: bool,
    pub(super) timer: Option<Task<()>>,
}

impl MainWindow {
    pub(super) fn accounts(&self) -> Vec<Account> {
        self.live.as_ref().map_or_else(mail::demo_accounts, |live| live.accounts.clone())
    }

    pub(super) fn open_mailbox(&mut self, kind: Option<Kind>, account: Option<usize>, cx: &mut Context<Self>) {
        if let Some(ix) = account {
            self.switch_account(ix, cx);
            self.inbox.account_filter = self.accounts().get(ix).map(|a| a.id.clone());
        } else {
            self.inbox.account_filter = None;
        }
        let folder = kind.map(|kind| self.inbox.find_kind(kind).unwrap_or_else(|| {
            let name = if kind == Kind::Done { "Done" } else { "Sent" };
            self.inbox.folders.push(Folder { kind, ..Folder::new(name, None, &[]) });
            self.inbox.folders.len() - 1
        }));
        self.open_box(folder, cx);
    }

    pub(super) fn mailbox_row(&self, slot: usize, cx: &mut Context<Self>) -> Div {
        let (label, path, kind) = [("Inbox", "icons/inbox.svg", None), ("Done", "icons/done.svg", Some(Kind::Done)),
            ("Sent", "icons/sent.svg", Some(Kind::Sent))][slot];
        let t = &self.theme;
        let accounts = self.accounts();
        let multiple = accounts.len() > 1;
        let active = matches!(self.page, Page::Mail) && self.inbox.open_kind() == kind;
        let expanded = self.mailbox_expanded[slot];
        // Every sidebar number counts unread mail; the list header says how much is left.
        let count = if slot == 0 { accounts.iter().map(|a| self.mailbox_unread(&a.id, 0)).sum() } else { 0 };
        let selected = active && self.inbox.account_filter.is_none();
        let row = mailbox_style(div().id(SharedString::from(format!("nav-{label}"))), t, selected)
            .debug_selector(move || format!("nav-{label}"))
            .flex().items_center().gap(px(8.)).h(px(SIDEBAR_ROW)).px(px(10.)).rounded(px(radius::CONTROL))
            .child(icon(path, if selected { t.accent } else { t.ink2 }, 16.))
            .child(div().flex_1().debug_selector(move || format!("nav-{label}-{}", if selected { "accent" } else { "idle" })).child(label))
            .when(count > 0, |d| d.child(roll(mono(count.to_string(), t.ink2).debug_selector(move || format!("{label}-count")), format!("{label}-{count}"))))
            .when(multiple && slot != 0, |d| d.child(pressable(div().id(("disclosure", slot)), t, false)
                .debug_selector(move || format!("disclosure-{label}"))
                .group("mailbox-disclosure").w(px(16.)).h(px(24.))
                // The chevron glyph is centred in 16 px; -4 puts its centre on a one-digit count's.
                .mr(px(-4.)).flex().items_center().justify_center()
                .child(icon(if expanded { "icons/chevron.svg" } else { "icons/chevron-right.svg" }, t.ink2, 16.)
                    .group_hover("mailbox-disclosure", { let ink = t.ink; move |s| s.text_color(ink) }))
                .tooltip({ let theme = *t; move |_, cx| cx.new(|_| Tip(theme, format!("{} {label} accounts", if expanded { "Hide" } else { "Show" }).into())).into() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.mailbox_expanded[slot] = !this.mailbox_expanded[slot];
                    cx.notify();
                }))))
            .on_click(cx.listener(move |this, _, _, cx| this.open_mailbox(kind, None, cx)));
        div().flex().flex_col().child(row)
            .when(multiple && expanded, |d| d.children(accounts.iter().enumerate().map(|(ix, account)| {
                let selected = active && self.inbox.account_filter.as_deref() == Some(&account.id);
                let unread = if slot == 0 { self.mailbox_unread(&account.id, slot) } else { 0 };
                mailbox_style(div().id((SharedString::from(format!("{label}-account")), ix)), t, selected)
                    .debug_selector(move || format!("{label}-account-{ix}"))
                    .h(px(SIDEBAR_ROW)).pl(px(34.)).pr(px(10.)).flex().items_center().gap(px(8.))
                    .rounded(px(radius::CONTROL))
                    .child(div().size(px(7.)).rounded_full().bg(if selected { t.accent } else { self.account_accent(ix) }).flex_shrink_0())
                    .child(div().flex_1().min_w(px(0.)).one_line()
                        .debug_selector(move || format!("{label}-account-{ix}-{}", if selected { "accent" } else { "idle" }))
                        .child(account.short_label(&accounts)))
                    .when(unread > 0, |d| d.child(roll(mono(unread.to_string(), t.ink2).debug_selector(move || format!("{label}-account-{ix}-count")), format!("{label}-{ix}-{unread}"))))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_mailbox(kind, Some(ix), cx)))
            })))
    }

    fn mailbox_unread(&self, account: &str, slot: usize) -> usize {
        if let Some(counts) = self.inbox.account_unread.get(account) { return counts[slot]; }
        let list = if slot == 0 { Some(&self.inbox.items) } else {
            self.inbox.find_kind(if slot == 1 { Kind::Done } else { Kind::Sent }).map(|f| &self.inbox.folders[f].items)
        };
        list.into_iter().flatten().filter(|&&id| self.inbox.mail[id].account == account && self.inbox.mail[id].unread).count()
    }

    pub(super) fn update_hints(&mut self, over: bool, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        let held = over && (modifiers.secondary() || modifiers.shift) && matches!(self.page, Page::Mail)
            && self.palette.is_none() && self.compose.is_none();
        let changed = self.hints.over != over || self.hints.modifiers != modifiers;
        self.hints.over = over;
        self.hints.modifiers = modifiers;
        if !held {
            self.hints.timer = None;
            self.hints.visible = false;
        } else if changed || self.hints.timer.is_none() {
            self.hints.visible = false;
            self.hints.timer = Some(cx.spawn(async |this, cx| {
                cx.background_executor().timer(HINT_DELAY).await;
                this.update(cx, |this, cx| { this.hints.visible = true; cx.notify(); }).ok();
            }));
        }
        cx.notify();
    }

    pub(super) fn hint_chip(&self) -> Div {
        let keys = match (self.hints.modifiers.secondary(), self.hints.modifiers.shift) {
            (true, true) => format!("{} Shift", crate::shortcuts::secondary()), (true, false) => crate::shortcuts::secondary().into(), _ => "Shift".into(),
        };
        div().absolute().bottom(px(12.)).left_0().right_0().flex().justify_center()
            .child(div().px(px(8.)).py(px(4.)).rounded_full()
                .bg(self.theme.raised).border_1().border_color(self.theme.line)
                .text_size(px(size::SMALL)).text_color(self.theme.ink2).debug_selector(|| "modifier-hint".into())
                .child(format!("{keys} · {} selected", self.inbox.selected_members().len())))
    }

    pub(super) fn message_action(&mut self, id: usize, action: MessageAction, window: &mut Window, cx: &mut Context<Self>) {
        self.message_menu = None;
        match action {
            MessageAction::Menu => self.message_menu = Some(id),
            MessageAction::Close => {},
            MessageAction::ReplyAll => self.compose_kind(Some(id), ComposeKind::ReplyAll, window, cx),
            MessageAction::Forward => self.compose_kind(Some(id), ComposeKind::Forward, window, cx),
            MessageAction::Unread => self.act_on(id, Move::Read(false), window, cx),
            MessageAction::Delete => self.act_on(id, Move::Delete, window, cx),
            MessageAction::Copy => cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.inbox.mail[id].address.clone())),
            MessageAction::Move => {
                if let Some(store) = self.inbox.mail[id].store { return self.move_message(store, window, cx); }
                else if let Some(ix) = self.inbox.list().iter().position(|&rep| self.inbox.members(rep).contains(&id)) { self.inbox.select(ix); }
                self.open_palette("move ", window, cx);
            }
        }
        cx.notify();
    }

    /// The toolbar's More acts on the selection, as the keys do.
    pub(super) fn toolbar_action(&mut self, action: MessageAction, window: &mut Window, cx: &mut Context<Self>) {
        // A sync can replace the message More opened on; its actions must not reach the new one.
        let stale = self.inbox.single() != self.more_on;
        self.message_menu = None;
        match action {
            MessageAction::Menu => (self.message_menu, self.more_on) = (Some(TOOLBAR_MENU), self.inbox.single()),
            MessageAction::Close | MessageAction::Copy => {},
            _ if stale => {},
            MessageAction::ReplyAll => self.compose_selected(ComposeKind::ReplyAll, window, cx),
            MessageAction::Forward => self.compose_selected(ComposeKind::Forward, window, cx),
            MessageAction::Move => self.open_palette("move ", window, cx),
            MessageAction::Delete => self.act(Move::Delete, cx),
            MessageAction::Unread => self.toggle_read(cx),
        }
        cx.notify();
    }

    pub(super) fn reading_menu(&self, id: usize, cx: &mut Context<Self>) -> Div {
        reading_menu(&self.theme, id, self.message_menu == Some(id), cx.listener(move |this, action: &MessageAction, window, cx| {
            this.message_action(id, *action, window, cx);
        }))
    }
}

pub(super) fn mailbox_style(row: Stateful<Div>, t: &Theme, selected: bool) -> Stateful<Div> {
    let accent = t.accent;
    let press = t.press;
    let hover = Rgba { a: press.a / 2., ..press };
    pressable(row, t, selected).text_color(t.ink)
        .when(selected, |d| d.text_color(accent).font_weight(FontWeight::MEDIUM)
            .hover(move |s| s.bg(hover).text_color(accent)).active(move |s| s.bg(press)))
}

/// The modifiers a web view reports: `command` is the platform's secondary key (⌘ or Ctrl).
pub(super) fn web_modifiers(command: bool, shift: bool) -> gpui::Modifiers {
    gpui::Modifiers { shift, ..if command { gpui::Modifiers::secondary_key() } else { gpui::Modifiers::default() } }
}

#[derive(Clone, Copy)]
pub(super) enum MessageAction { Menu, Close, ReplyAll, Forward, Unread, Move, Copy, Delete }

/// `message_menu` holds this instead of a message index while the reading toolbar's More menu is open.
pub(super) const TOOLBAR_MENU: usize = usize::MAX;

/// The card's menu for one message, in a thread or alone.
pub(super) fn reading_menu(t: &Theme, id: usize, open: bool,
    action: impl Fn(&MessageAction, &mut Window, &mut App) + 'static) -> Div {
    let trigger = icon_button(t, "message-menu", "icons/more.svg", "Message actions").debug_selector(move || format!("message-menu-{id}"));
    menu(t, trigger, open, false, &[("Reply all", Some("shift-r"), MessageAction::ReplyAll), ("Forward", Some("f"), MessageAction::Forward),
        // Shift+U toggles the selection; this item always marks this one message unread.
        ("Mark unread", None, MessageAction::Unread), ("Move", Some("m"), MessageAction::Move),
        ("Copy address", None, MessageAction::Copy)], action)
}

/// The reading toolbar's More: the actions beside Reply, Later and Done, in the same order as iOS and Android.
/// `many`: several messages are selected, so the actions that write to one message drop out.
pub(super) fn toolbar_menu(t: &Theme, open: bool, trash: bool, unread: bool, many: bool,
    action: impl Fn(&MessageAction, &mut Window, &mut App) + 'static) -> Div {
    menu(t, icon_button(t, "More", "icons/more.svg", "More"), open, true, &toolbar_items(trash, unread, many), action)
}

fn toolbar_items(trash: bool, unread: bool, many: bool) -> Vec<(&'static str, Option<&'static str>, MessageAction)> {
    let read = (if unread { "Mark read" } else { "Mark unread" }, Some("shift-u"), MessageAction::Unread);
    [("Reply all", Some("shift-r"), MessageAction::ReplyAll), ("Forward", Some("f"), MessageAction::Forward),
        ("Move", Some("m"), MessageAction::Move), ("Delete", Some("backspace"), MessageAction::Delete), read]
        .into_iter().filter(|item| !(trash && item.0 == "Delete") && !(many && matches!(item.0, "Reply all" | "Forward"))).collect()
}

fn menu(t: &Theme, trigger: Stateful<Div>, open: bool, left: bool, items: &[(&'static str, Option<&'static str>, MessageAction)],
    action: impl Fn(&MessageAction, &mut Window, &mut App) + 'static) -> Div {
    let theme = *t;
    let action = Rc::new(action);
    let toggle = action.clone();
    div().relative().flex_shrink_0()
        .child(trigger.on_click(move |_, window, cx| toggle(&if open { MessageAction::Close } else { MessageAction::Menu }, window, cx)))
        .when(open, |d| d.child(gpui::deferred(div().absolute().when(left, |d| d.left_0()).when(!left, |d| d.right_0()).top(px(32.)).w(px(180.)).p(px(4.))
            .bg(t.raised).border_1().border_color(t.line).rounded(px(radius::CONTROL)).flex().flex_col()
            .occlude()
            .children(items.iter().map(|&(label, chord, run)| {
                    let action = action.clone();
                    pressable(div().id(label).group(label), t, false).debug_selector(move || format!("menu-{label}"))
                        .h(px(28.)).px(px(8.)).flex().items_center().gap(px(8.)).rounded(px(radius::KEY))
                        .child(icon(action_icon(label).unwrap(), t.ink2, 16.).group_hover(label, |s| s.text_color(theme.ink)))
                        .child(label).tooltip(move |_, cx| cx.new(|_| Tip(theme, chord.map_or(label.into(), |c| crate::shortcuts::tip(label, c)))).into())
                        .on_click(move |_, window, cx| action(&run, window, cx))
                }))).priority(1)))
}

pub(super) fn sync_icon(state: &crate::sync::SyncState) -> &'static str {
    match state.status(None).icon {
        "cloud-synced" => "icons/cloud-synced.svg",
        "cloud-failed" => "icons/cloud-failed.svg",
        _ => "icons/cloud-syncing.svg",
    }
}

pub(crate) fn action_icon(label: &str) -> Option<&'static str> {
    Some(match label {
        "Day" => "icons/calendar-day.svg", "Week" => "icons/calendar-week.svg", "Month" => "icons/calendar-month.svg",
        "Save event" | "Saving…" => "icons/save-event.svg",
        "Reply" => "icons/reply.svg", "Reply all" => "icons/reply-all.svg", "Forward" => "icons/forward.svg",
        "Later" => "icons/later.svg", "Done" => "icons/done.svg", "Move to Inbox" => "icons/restore.svg",
        "Move" => "icons/move.svg", "Mark unread" => "icons/unread.svg", "Mark read" => "icons/read.svg",
        "Copy address" => "icons/copy.svg", "Load remote images" => "icons/image.svg", "Load more" => "icons/load-more.svg",
        "Delete" => "icons/trash.svg", "Empty Trash" | "Delete all" => "icons/empty-trash.svg", "Cancel" => "icons/close.svg",
        "Undo" => "icons/undo.svg", "Send again" => "icons/retry-send.svg", "Edit draft" => "icons/edit-draft.svg",
        "New task" => "icons/plus.svg", "New list" | "Add list" => "icons/new-list.svg",
        "Rename" => "icons/rename.svg", "Delete list" => "icons/delete-list.svg", "Open mail" => "icons/linked-mail.svg",
        "New event" => "icons/new-event.svg", "Today" => "icons/calendar.svg", "Join" | "Join meeting" => "icons/camera.svg",
        "Open in Google Calendar" => "icons/external.svg", "Close" => "icons/close.svg",
        "Add account" => "icons/account-add.svg", "Remove" => "icons/account-remove.svg", "Keep" | "Cancel sign-in" => "icons/close.svg",
        "Show your Google Calendar" | "Allow Google Tasks access" => "icons/access.svg",
        "Send" => "icons/send.svg", "New message" => "icons/compose.svg", "Insert file…" => "icons/insert-file.svg",
        "Sync now" => "icons/cloud-syncing.svg", "Settings" => "icons/settings.svg", "Sign in" => "icons/connect.svg",
        "Signing in" => "icons/cloud-syncing.svg",
        "TLS" | "STARTTLS" => "icons/access.svg", "None" => "icons/close.svg",
        _ => return None,
    })
}

pub(super) fn shortcut_button(t: &Theme, label: &'static str, fill: Option<Rgba>, hints: bool) -> Stateful<Div> {
    let shortcut = match label { "Reply" => Some(0), "Forward" => Some(0), "Later" => Some(0), "Done" => Some(3),
        // Move to Inbox has no letter of its own: M opens the move palette.
        "Move" => Some(0), "Mark unread" => Some(5), _ => None };
    button_label(t, label, fill, if hints { shortcut } else { None })
}

impl Inbox {
    pub(super) fn adjust_account_unread(&mut self, id: usize, kind: Option<Kind>, up: bool) {
        let slot = match kind { None => 0, Some(Kind::Done) => 1, Some(Kind::Sent) => 2, _ => return };
        if let Some(counts) = self.account_unread.get_mut(&self.mail[id].account) {
            counts[slot] = if up { counts[slot] + 1 } else { counts[slot].saturating_sub(1) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn mail_action_icons_are_embedded_distinct_and_use_house_strokes() {
        use gpui::AssetSource;
        let mut paths = HashSet::new();
        let mut drawings = HashSet::new();
        for label in ["Reply", "Reply all", "Forward", "Later", "Done", "Move to Inbox", "Move", "Mark unread", "Mark read",
            "Copy address", "Load remote images", "Load more", "Delete", "Empty Trash", "Undo", "Send again", "Edit draft",
            "New task", "Add list", "Rename", "Delete list", "Open mail", "Today", "Join", "Open in Google Calendar", "Close",
            "Add account", "Remove", "Show your Google Calendar", "Send", "New message", "Insert file…", "Sync now", "Settings", "Sign in"] {
            let path = action_icon(label).unwrap();
            assert!(paths.insert(path), "{label} must have its own meaning");
            let bytes = crate::Assets.load(path).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            assert!(svg.contains("viewBox=\"0 0 16 16\"") && svg.contains("stroke-width=\"1.5\""));
            assert!(drawings.insert(svg.to_string()), "{label} must have its own drawing");
        }
        assert_eq!(action_icon("Cancel"), action_icon("Close"));
        for path in ["icons/more.svg", "icons/attachment.svg"] {
            assert!(crate::Assets.load(path).unwrap().is_some());
        }
    }

    #[test]
    fn toolbar_more_keeps_one_order_and_drops_delete_in_trash() {
        let labels = |trash, unread, many| toolbar_items(trash, unread, many).into_iter().map(|item| item.0).collect::<Vec<_>>();
        assert_eq!(labels(false, false, false), ["Reply all", "Forward", "Move", "Delete", "Mark unread"]);
        assert_eq!(labels(true, true, false), ["Reply all", "Forward", "Move", "Mark read"]);
        assert_eq!(labels(false, true, true), ["Move", "Delete", "Mark read"]);
    }

    #[test]
    fn stroke_icons_set_their_own_ink_in_both_themes() {
        for t in [Theme::light(DEFAULT_ACCENT), Theme::dark(DEFAULT_ACCENT)] {
            let mut glyph = icon("icons/linked-mail.svg", t.ink2, 16.);
            assert_eq!(glyph.style().text.as_ref().unwrap().color, Some(t.ink2.into()));
        }
    }

    #[test]
    fn sync_states_have_distinct_icons_without_relying_on_color() {
        use crate::sync::SyncState;
        assert_eq!(sync_icon(&SyncState::Synced(1)), "icons/cloud-synced.svg");
        assert_eq!(sync_icon(&SyncState::Failed("fixture".into())), "icons/cloud-failed.svg");
        assert_eq!(sync_icon(&SyncState::ReauthRequired), "icons/cloud-failed.svg");
        assert_eq!(sync_icon(&SyncState::Syncing), "icons/cloud-syncing.svg");
        assert_eq!(sync_icon(&SyncState::SigningIn), "icons/cloud-syncing.svg");
    }

    #[gpui::test]
    fn review_task_and_palette_actions_show_sixteen_pixel_icons(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
        cx.run_until_parked();
        for path in ["plus", "more", "settings"] {
            let bounds = cx.debug_bounds(format!("icon-icons/{path}.svg").leak()).unwrap();
            assert_eq!(bounds.size, gpui::size(px(16.), px(16.)), "{path}");
        }
        view.update_in(cx, |v, window, cx| v.open_palette("New task", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("icon-icons/plus.svg").is_some());
    }

    #[gpui::test]
    fn review_sender_address_is_visible_in_main_popout_and_expanded_message(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        view.update(cx, |v, cx| {
            v.inbox.mail[0].from = "Bank".into();
            v.inbox.mail[0].address = "attacker@example.test".into();
            cx.notify();
        });
        cx.run_until_parked();
        let address = cx.debug_bounds("sender-address-attacker@example.test").expect("show the actual sender below the display name");
        assert!(address.size.width > px(0.) && address.size.height > px(0.));
        cx.simulate_keystrokes("secondary-o");
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        let mut popup = gpui::VisualTestContext::from_window(popout.into(), cx);
        popup.simulate_resize(gpui::size(px(420.), px(800.)));
        popup.run_until_parked();
        let address = popup.debug_bounds("sender-address-attacker@example.test").unwrap();
        assert!(address.left() >= px(0.) && address.right() <= px(420.));
        let short = address.size.height;
        // A long lookalike address wraps inside the pane, so its real domain stays visible.
        let long = "service@paypal.com.account-security-notice-verify-identity-now-or-lose-access.attacker.example";
        view.update(cx, |v, cx| { v.inbox.mail[0].address = long.into(); cx.notify(); });
        popup.run_until_parked();
        let address = popup.debug_bounds(format!("sender-address-{long}").leak()).unwrap();
        assert!(address.right() <= px(420.) && address.size.height > short, "{address:?}");
        view.update(cx, |v, cx| { v.inbox.mail[0].address = "attacker@example.test".into(); cx.notify(); });
        view.update(cx, |v, cx| {
            v.inbox.mail[0].thread_id = "fixture-thread".into();
            v.inbox.mail[1].thread_id = "fixture-thread".into();
            v.inbox.mail[1].from = "Bank".into();
            v.inbox.mail[1].address = "other@example.test".into();
            v.inbox.regroup();
            v.reading_thread = None;
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            if !v.expanded.contains_key(&1) { v.toggle_message(1, true, cx); }
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("sender-address-other@example.test").is_some(), "expanded messages retain their own address");
    }

    #[gpui::test]
    fn mail_icons_fit_a_narrow_popout_and_move_shortcut_targets_its_message(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.simulate_keystrokes("secondary-o j");
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        let mut popup = gpui::VisualTestContext::from_window(popout.into(), cx);
        popup.simulate_resize(gpui::size(px(420.), px(800.)));
        popup.run_until_parked();
        for label in ["Reply", "Later", "More", "Done"] {
            let bounds = popup.debug_bounds(label).unwrap();
            assert!(bounds.left() >= px(0.) && bounds.right() <= px(420.), "{label} must fit the toolbar");
        }
        for path in ["reply", "later", "done", "more"] {
            let bounds = popup.debug_bounds(format!("icon-icons/{path}.svg").leak()).unwrap();
            assert_eq!(bounds.size, gpui::size(px(16.), px(16.)));
        }
        popup.simulate_keystrokes("m");
        view.read_with(cx, |v, cx| {
            assert_eq!(v.inbox.current(), Some(0));
            assert_eq!(v.palette.as_ref().unwrap().read(cx).query(cx), "move ");
        });
    }

    #[gpui::test]
    fn unified_launch_uses_two_demo_accounts_without_a_hint(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "unified", window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.live.is_none() && v.preferences_path.is_none());
            assert_eq!(v.mailbox_expanded, [true, false, false]);
            assert_eq!(v.accounts().iter().map(|a| a.label()).collect::<Vec<_>>(), ["Personal", "Work"]);
            assert!(!v.hints.visible && v.hints.timer.is_none());
        });
        for label in ["Inbox-account-1", "message-card"] {
            assert!(cx.debug_bounds(label).is_some());
        }
    }

    #[test]
    fn section_rows_share_the_selected_fill() {
        for t in [Theme::light(DEFAULT_ACCENT), Theme::dark(DEFAULT_ACCENT)] {
            for active in [false, true] {
                let mut mail = sidebar_nav(&t, "icons/mail.svg", "Mail", None, active, true, true);
                assert_eq!(mail.style().background.is_some(), active);
                for label in ["Today", "Calendar", "To-do"] {
                    let mut row = sidebar_nav(&t, "icons/later.svg", label, None, active, true, true);
                    assert_eq!(row.style().background.is_some(), active);
                }
            }
        }
    }

    #[test]
    fn mailbox_selection_is_accented_without_a_fill() {
        for t in [Theme::light(DEFAULT_ACCENT), Theme::dark(DEFAULT_ACCENT)] {
            for selected in [false, true] {
                let mut row = mailbox_style(div().id("mailbox"), &t, selected);
                assert!(row.style().background.is_none());
                let text = row.style().text.as_ref().unwrap();
                assert_eq!(text.color, Some(if selected { t.accent } else { t.ink }.into()));
                assert_eq!(text.font_weight, selected.then_some(FontWeight::MEDIUM));
                for label in ["Later", "Trash"] {
                    let mut row = sidebar_nav(&t, "icons/later.svg", label, None, selected, true, false);
                    assert!(row.style().background.is_none());
                    assert_eq!(row.style().text.as_ref().unwrap().color, text.color);
                }
            }
        }
    }

    #[gpui::test]
    fn mail_keeps_its_section_selection_across_mailboxes(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        view.update(cx, |v, _| v.inbox.folders.push(Folder { kind: Kind::Later, ..Folder::new("Later", None, &[0]) }));
        for (label, kind) in [("Inbox", None), ("Done", Some(Kind::Done)), ("Sent", Some(Kind::Sent))] {
            for account in [None, Some(0), Some(1)] {
                view.update(cx, |v, cx| { v.mailbox_expanded = [true; 3]; v.open_mailbox(kind, account, cx); });
                cx.run_until_parked();
                assert!(cx.debug_bounds("nav-Mail-filled").is_some());
                let selected = account.map_or_else(|| format!("nav-{label}-accent"), |ix| format!("{label}-account-{ix}-accent"));
                assert!(cx.debug_bounds(selected.leak()).is_some());
            }
        }
        for kind in [Kind::Later, Kind::Trash] {
            view.update(cx, |v, cx| v.open_kind(kind, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("nav-Mail-filled").is_some());
            assert!(cx.debug_bounds(if kind == Kind::Later { "nav-Later-accent" } else { "nav-Trash-accent" }).is_some());
        }
        view.update(cx, |v, cx| {
            v.mailbox_expanded = [true, false, false];
            v.open_box(Some(0), cx);
        });
        cx.run_until_parked();
        let folder = view.read_with(cx, |v, _| v.inbox.open.unwrap());
        assert!(cx.debug_bounds("nav-Mail-filled").is_some());
        assert!(cx.debug_bounds(format!("folder-{folder}-accent").leak()).is_some());
    }

    #[gpui::test]
    fn review_sent_done_hide_counts_and_remember_disclosures(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        view.update(cx, |v, cx| {
            for account in v.accounts() { v.inbox.account_unread.insert(account.id, [3, 4, 5]); }
            cx.notify();
        });
        cx.run_until_parked();
        for label in ["Done", "Sent"] {
            assert!(cx.debug_bounds(format!("{label}-account-0").leak()).is_none());
            assert!(cx.debug_bounds(format!("{label}-count").leak()).is_none());
            let at = cx.debug_bounds(format!("disclosure-{label}").leak()).unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds(format!("{label}-account-0").leak()).is_some());
            assert!(cx.debug_bounds(format!("{label}-account-0-count").leak()).is_none());
        }
        for section in [0, 2, 3, 1] {
            view.update_in(cx, |v, window, cx| v.show_section(section, window, cx));
        }
        view.read_with(cx, |v, _| assert_eq!(v.mailbox_expanded, [true; 3]));
        cx.run_until_parked();
        for label in ["Done", "Sent"] {
            let at = cx.debug_bounds(format!("disclosure-{label}").leak()).unwrap().center();
            cx.simulate_click(at, Default::default());
        }
        view.update_in(cx, |v, window, cx| { v.show_section(0, window, cx); v.show_section(1, window, cx); });
        view.read_with(cx, |v, _| assert_eq!(v.mailbox_expanded, [true, false, false]));
    }

    #[gpui::test]
    fn review_reply_field_spans_the_reading_pane_and_opens_compose(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        for t in [Theme::light(DEFAULT_ACCENT), Theme::dark(DEFAULT_ACCENT)] {
            view.update(cx, |v, cx| { v.theme = t; v.inbox.mail[0].from = "Sender".into(); cx.notify(); });
            cx.run_until_parked();
            let card = cx.debug_bounds("message-card").unwrap();
            let reply = cx.debug_bounds("reply-box").unwrap();
            assert_eq!(reply.left(), card.left());
            assert_eq!(reply.size.width, card.size.width);
            // The same gutter to the list, the window's right edge and its bottom, at any width.
            for width in [1000., 1440., 2200.] {
                cx.simulate_resize(gpui::size(px(width), px(900.)));
                cx.run_until_parked();
                let (list, reply) = (cx.debug_bounds("list-pane").unwrap(), cx.debug_bounds("reply-box").unwrap());
                assert_eq!([reply.left() - list.right(), px(width) - reply.right(), px(900.) - reply.bottom()], [px(24.); 3], "{width}");
                // The last line of the text keeps its distance to what follows the body.
                let (text, body) = (cx.debug_bounds("message-paragraph").unwrap(), cx.debug_bounds("message-body").unwrap());
                assert!(text.right() <= body.right() && text.bottom() <= body.bottom(), "{width}: {text:?} in {body:?}");
                assert!(body.size.width <= px(672.), "{width}: {body:?}");
            }
            let label = cx.debug_bounds("Reply to Sender").expect("reply placeholder");
            assert!(label.left() > reply.left() + px(16.) && label.right() <= reply.right());
        }
        let at = cx.debug_bounds("reply-box").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, cx| {
            let outgoing = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
            assert_eq!(outgoing.to, vec![v.inbox.mail[0].address.clone()]);
            assert_eq!(outgoing.subject, mail::reply_subject(&v.inbox.mail[0].subject));
        });
    }

    #[gpui::test]
    fn unified_demo_filters_accounts_and_disclosures_keep_selection(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("Inbox-account-0").is_some());
        assert!(cx.debug_bounds("Done-account-0").is_none());
        assert!(cx.debug_bounds("Sent-account-0").is_none());
        for (label, kind) in [("Inbox", None), ("Done", Some(Kind::Done)), ("Sent", Some(Kind::Sent))] {
            if kind.is_some() {
                let at = cx.debug_bounds(format!("disclosure-{label}").leak()).unwrap().center();
                let before = view.read_with(cx, |v, _| v.inbox.current());
                cx.simulate_click(at, Default::default());
                assert_eq!(view.read_with(cx, |v, _| v.inbox.current()), before);
                cx.run_until_parked();
            }
            for ix in 0..2 {
                let at = cx.debug_bounds(format!("{label}-account-{ix}").leak()).unwrap().center();
                cx.simulate_click(at, Default::default());
                view.read_with(cx, |v, _| {
                    assert_eq!(v.inbox.open_kind(), kind);
                    assert!(!v.inbox.list().is_empty());
                    assert!(v.inbox.list().iter().all(|&id| v.inbox.mail[id].account == v.accounts()[ix].id));
                });
            }
            let at = cx.debug_bounds(format!("nav-{label}").leak()).unwrap().center();
            cx.simulate_click(at, Default::default());
            view.read_with(cx, |v, _| {
                assert!(v.inbox.account_filter.is_none());
                assert_eq!(v.inbox.list().iter().map(|&id| &v.inbox.mail[id].account).collect::<HashSet<_>>().len(), 2);
            });
        }
    }

    #[gpui::test]
    fn modifier_hint_waits_and_release_cancels_it(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(cx.debug_bounds("modifier-hint").is_none());
        for modifiers in [gpui::Modifiers::secondary_key(),
            gpui::Modifiers { shift: true, ..Default::default() }, gpui::Modifiers { shift: true, ..gpui::Modifiers::secondary_key() }] {
            view.update(cx, |v, cx| v.update_hints(true, modifiers, cx));
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(399));
            cx.run_until_parked();
            assert!(!view.read_with(cx, |v, _| v.hints.visible));
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            let hint = cx.debug_bounds("modifier-hint").unwrap();
            let header = cx.debug_bounds("page-header").unwrap();
            let pane = cx.debug_bounds("list-pane").unwrap();
            assert!(hint.top() >= header.bottom(), "hint must not cover the list header");
            assert!((hint.center().x - pane.center().x).abs() <= px(1.));
            assert!(hint.bottom() <= pane.bottom() && hint.bottom() >= pane.bottom() - px(20.));
            cx.simulate_modifiers_change(Default::default());
            assert!(!view.read_with(cx, |v, _| v.hints.visible));
            cx.run_until_parked();
            // GPUI retains debug bounds after an element disappears; assert the rendering gate and cancelled timer.
            assert!(view.read_with(cx, |v, _| !v.hints.visible && v.hints.timer.is_none()));
        }
        view.update(cx, |v, cx| v.update_hints(true, gpui::Modifiers { shift: true, ..Default::default() }, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| v.update_hints(false, Default::default(), cx));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| !v.hints.visible && v.hints.timer.is_none()));
    }

    #[gpui::test]
    fn modifier_hint_floats_without_moving_rows_after_resize(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.update(|window, _| window.activate_window());
        for (width, height) in [MIN_WINDOW, (1440., 900.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            for sidebar_hidden in [false, true] {
                view.update(cx, |v, cx| { v.panes.sidebar_hidden = sidebar_hidden; v.hints.visible = false; cx.notify(); });
                cx.run_until_parked();
                let header = cx.debug_bounds("page-header").unwrap();
                let row = cx.debug_bounds("row-0").unwrap();
                view.update(cx, |v, cx| { v.hints.visible = true; cx.notify(); });
                cx.run_until_parked();
                let hint = cx.debug_bounds("modifier-hint").unwrap();
                let pane = cx.debug_bounds("list-pane").unwrap();
                assert_eq!(cx.debug_bounds("page-header").unwrap(), header);
                assert_eq!(cx.debug_bounds("row-0").unwrap(), row);
                assert!(hint.top() >= header.bottom());
                assert!(hint.left() >= pane.left() && hint.right() <= pane.right());
                assert!((hint.center().x - pane.center().x).abs() <= px(1.));
                assert!(hint.bottom() <= pane.bottom() && hint.bottom() >= pane.bottom() - px(20.));
            }
        }
    }

    #[gpui::test]
    fn reading_card_menu_and_keyboard_skip_date_headers(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        cx.run_until_parked();
        let card = cx.debug_bounds("message-card").unwrap();
        assert!(cx.debug_bounds("reading-subject").unwrap().bottom() <= card.top());
        assert!(cx.debug_bounds("date-group-0").is_some());
        assert!(cx.debug_bounds("account-bar-0").is_some());
        cx.simulate_keystrokes("j j j");
        assert_eq!(view.read_with(cx, |v, _| v.inbox.current()), Some(3));
        cx.run_until_parked();
        let at = cx.debug_bounds("message-menu-3").unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
        for label in ["Reply all", "Forward", "Mark unread", "Move", "Copy address"] {
            assert!(cx.debug_bounds(format!("menu-{label}").leak()).is_some());
        }
        let at = cx.debug_bounds("menu-Copy address").unwrap().center();
        cx.simulate_click(at, Default::default());
        let address = view.read_with(cx, |v, _| v.inbox.mail[3].address.clone());
        cx.update(|_, cx| assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), address));
        assert!(view.read_with(cx, |v, _| v.message_menu.is_none()));
        view.update(cx, |v, cx| { v.inbox.mail[3].unread = false; cx.notify(); });
        view.update_in(cx, |v, window, cx| v.message_action(3, MessageAction::Unread, window, cx));
        assert!(view.read_with(cx, |v, _| v.inbox.mail[3].unread));
        assert!(include_str!("../../../../scripts/smoke.sh").contains("inbox unified"));
    }

    #[gpui::test]
    fn day_headings_name_each_day_and_keyboard_lands_on_mail(cx: &mut TestAppContext) {
        let (view, cx) = super::super::dispatch::open(cx);
        let today = chrono::Local::now().date_naive();
        let older = today - chrono::Days::new(10);
        let noon = |day: chrono::NaiveDate, ix: usize| day.and_hms_opt(12, 0, 0).unwrap().and_local_timezone(chrono::Local).unwrap().timestamp() - ix as i64;
        view.update(cx, |v, cx| {
            for id in 0..v.inbox.mail.len() {
                v.inbox.mail[id].date = noon([today, today, today - chrono::Days::new(1), today - chrono::Days::new(1)].get(id).copied().unwrap_or(older), id);
            }
            v.inbox.regroup();
            cx.notify();
        });
        cx.run_until_parked();
        // Regrouping reads the clock again; a run that crosses midnight checks nothing.
        if chrono::Local::now().date_naive() != today { return; }
        let headers = view.read_with(cx, |v, _| v.inbox.date_headers.clone());
        assert_eq!(headers, [(0, "Today".into()), (2, "Yesterday".into()), (4, mail::date_group(noon(older, 0), today))]);
        assert!(!headers[2].1.contains("Earlier") && headers[2].1.contains(&older.format("%-d %B").to_string()));
        for (ix, _) in &headers {
            let heading = cx.debug_bounds(format!("date-group-{ix}").leak()).unwrap();
            assert!(heading.bottom() <= cx.debug_bounds(format!("row-{ix}").leak()).unwrap().top());
        }
        // Down and up step over the headings: each key moves one mail row and the row index stays the mail's.
        cx.simulate_keystrokes("j j j j");
        assert_eq!(view.read_with(cx, |v, _| (v.inbox.selected, v.inbox.current())), (4, Some(4)));
        cx.simulate_keystrokes("k k");
        assert_eq!(view.read_with(cx, |v, _| (v.inbox.selected, v.inbox.current())), (2, Some(2)));
    }

    #[test]
    fn date_header_layout_includes_headers_without_selectable_rows() {
        let layout = RowLayout { len: 4, headers: vec![0, 2], changes: vec![] };
        assert_eq!(layout.y(0), LIST_PAD + GROUP_H);
        assert_eq!(layout.y(2), row_y(2) + 2. * GROUP_H);
        assert_eq!(layout.bottom(), row_y(4) + 2. * GROUP_H);
        assert!(layout.visible(layout.y(2), ROW_H).contains(&2));
    }
}
