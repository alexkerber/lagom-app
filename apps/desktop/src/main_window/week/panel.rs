use super::*;
use crate::sync::DeleteResult;
use lagom_core::contacts::{Contact, Contacts, split_recipients, valid_recipient};

impl MainWindow {
    pub(in super::super) fn calendar_guests(&self, cx: &App) -> Vec<String> {
        let mut guests = self.week.guests.clone();
        if let Some(input) = &self.week.guest_input { guests.extend(split_recipients(input.read(cx).text())); }
        guests
    }

    pub(super) fn prepare_calendar_guests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.week.guest_input.is_none() {
            let input = cx.new(|cx| TextInput::new(window, cx).bordered().placeholder("Name or email"));
            cx.subscribe_in(&input, window, |this, _, event: &TextInputEvent, _, cx| {
                match event {
                    TextInputEvent::Changed => {
                        this.week.suggestions = this.week.contacts.suggest(this.week.guest_input.as_ref().unwrap().read(cx).text());
                        this.week.suggestion = 0;
                        this.week.guest_error = None;
                    }
                    TextInputEvent::Enter => this.add_calendar_guest(false, cx),
                    TextInputEvent::Escape => this.week.suggestions.clear(),
                }
                cx.notify();
            }).detach();
            self.week.guest_input = Some(input);
        }
        let account = self.live.as_ref().and_then(|l| l.account()).map(|a| a.id.clone())
            .or_else(|| self.demo.then(|| "demo".to_owned()));
        if self.week.contact_account == account { return; }
        self.week.contact_account = account.clone();
        self.week.contacts = Contacts::default();
        self.week.suggestions.clear();
        self.week.suggestion = 0;
        self.week.contact_load = None;
        if self.demo {
            self.week.contacts = Contacts::new(vec![Contact { name: "Planning team".into(), address: "planning@example.com".into(), score: 1., written: true }]);
        } else if let (Some(live), Some(account)) = (&self.live, account) {
            let path = live.store.path().to_owned();
            let load = cx.background_executor().spawn(async move { Store::open(path)?.contacts(&account, chrono::Utc::now().timestamp()) });
            self.week.contact_load = Some(cx.spawn(async move |this, cx| {
                let result = load.await;
                this.update(cx, |this, cx| {
                    match result {
                        Ok(contacts) => {
                            this.week.contacts = contacts;
                            this.week.suggestion = 0;
                            this.week.suggestions = this.week.contacts.suggest(this.week.guest_input.as_ref().unwrap().read(cx).text());
                        }
                        Err(_) => this.week.guest_error = Some("Could not load contacts. Enter an email address.".into()),
                    }
                    cx.notify();
                }).ok();
            }));
        }
    }

    fn add_calendar_guest(&mut self, tab: bool, cx: &mut Context<Self>) {
        let Some(input) = self.week.guest_input.clone() else { return };
        let guests = match crate::mail::selected_contact(&self.week.suggestions, self.week.suggestion, tab) {
            Some(contact) => vec![contact.recipient()],
            None => split_recipients(input.read(cx).text()),
        };
        if guests.iter().any(|g| !valid_recipient(g)) {
            self.week.guest_error = Some("Enter a valid email address".into());
        } else {
            for guest in guests { if !self.week.guests.contains(&guest) { self.week.guests.push(guest); } }
            input.update(cx, |input, cx| input.set_text("", cx));
            self.week.suggestions.clear();
            self.week.guest_error = None;
        }
        cx.notify();
    }

    pub(super) fn event_accent(&self, entry: &AgendaEvent) -> Rgba {
        self.account_accent(self.live.as_ref().and_then(|l| l.accounts.iter().position(|a| a.id == entry.account)).unwrap_or(0))
    }

    pub(super) fn event_selected(&self, entry: &AgendaEvent) -> bool {
        self.week.detail.as_ref().is_some_and(|d| same_event(d, entry))
    }

    /// Opens an event in the side panel. Delete is offered where New event could write.
    pub(in super::super) fn show_event(&mut self, entry: AgendaEvent) {
        self.week.deletions.retain(|d| !matches!(d.phase, DeletePhase::Confirm { .. }));
        self.week.delete_offered = self.can_delete_event(&entry);
        self.week.detail = Some(entry);
    }

    pub(super) fn can_delete_event(&self, entry: &AgendaEvent) -> bool {
        self.demo || self.live.as_ref().is_some_and(|live| {
            live.accounts.iter().any(|a| a.id == entry.account && a.auth == lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google))
                && live.store.account_scopes(&entry.account).is_ok_and(|scopes| lagom_core::oauth::calendar_writable(&scopes))
                && live.store.calendars(&entry.account).is_ok_and(|all| all.iter().any(|c| c.remote_id == entry.calendar_id && c.writable))
        })
    }

    fn delete_event(&mut self, confirm: Option<u64>, cx: &mut Context<Self>) {
        let Some(entry) = &self.week.detail else { return };
        let op = self.live.as_ref().map_or(0, |live| live.event_op());
        let pending = self.week.deletions.iter_mut().find(|d| same_event(&d.entry, entry));
        let etag = match (confirm, pending) {
            (Some(expected), Some(d)) if expected == d.op => {
                let DeletePhase::Confirm { etag, .. } = &d.phase else { return };
                let etag = etag.clone();
                d.op = op;
                d.phase = DeletePhase::Deleting;
                Some(etag)
            }
            (None, None) if self.week.delete_offered => {
                self.week.deletions.push(PendingDelete { op, entry: entry.clone(), phase: DeletePhase::Reading });
                None
            }
            _ => return,
        };
        if self.demo {
            if etag.is_some() {
                self.week.demo_deleted.insert(entry.event.remote_id.clone());
                self.event_deleted(op, DeleteResult::Deleted, cx);
                self.reload_week(cx);
                self.reload_agenda(cx);
            } else {
                self.event_deleted(op, DeleteResult::Confirm { event: Box::new(entry.event.clone()), etag: String::new() }, cx);
            }
            return;
        }
        let cmd = Cmd::DeleteEvent { op, account: entry.account.clone(), calendar: entry.calendar_id.clone(), id: entry.event.remote_id.clone(), etag };
        if !self.live.as_ref().is_some_and(|live| live.bridge.send(cmd)) {
            self.week.deletions.retain(|d| d.op != op);
            self.worker_gone(cx);
        }
        cx.notify();
    }

    pub(in super::super) fn event_deleted(&mut self, op: u64, result: DeleteResult, cx: &mut Context<Self>) {
        let Some(index) = self.week.deletions.iter().position(|d| d.op == op) else { return };
        let mut pending = self.week.deletions.remove(index);
        let selected = self.event_selected(&pending.entry);
        match result {
            DeleteResult::Confirm { event, etag } => {
                let changed = matches!(pending.phase, DeletePhase::Deleting);
                if selected {
                    pending.entry.event = *event;
                    pending.phase = DeletePhase::Confirm { etag, changed };
                    self.week.deletions.push(pending);
                } else if changed {
                    self.notify("The event changed and was not deleted", cx);
                }
            }
            DeleteResult::Failed(reason) if reason == crate::sync::DELETE_UNCONFIRMED => self.notify(reason, cx),
            DeleteResult::Failed(reason) => self.notify(format!("Could not delete event: {reason}"), cx),
            DeleteResult::Deleted | DeleteResult::Gone => {
                if selected { self.week.detail = None; }
                self.notify(if matches!(result, DeleteResult::Gone) { "Event is no longer on Google Calendar" } else { "Event deleted" }, cx);
            }
        }
        cx.notify();
    }

    pub(in super::super) fn delete_worker_gone(&mut self) -> bool {
        let unconfirmed = self.week.deletions.iter().any(|d| matches!(d.phase, DeletePhase::Deleting));
        self.week.deletions.clear();
        unconfirmed
    }

    fn close_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.week.detail = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn event_account_email(&self, entry: &AgendaEvent) -> Option<String> {
        match &self.live {
            Some(live) => live.accounts.iter().find(|a| a.id == entry.account).map(|a| a.email.clone()),
            None => mail::demo_accounts().first().map(|a| a.email.clone()),
        }
    }

    /// Every guest of the event except the address of the account it belongs to.
    fn guest_recipients(&self, entry: &AgendaEvent) -> Vec<String> {
        lagom_core::calendar::guest_recipients(&entry.event.guests, self.event_account_email(entry).as_deref())
    }

    fn delete_question(&self, entry: &AgendaEvent) -> &'static str {
        if self.demo { return "Delete this demo event?"; }
        if entry.event.guests.is_empty() { return "Delete this event from Google Calendar?"; }
        let own = self.event_account_email(entry);
        if entry.event.guests.iter().any(|g| g.organizer && !g.email.eq_ignore_ascii_case(&entry.calendar_id)
            && own.as_ref().is_some_and(|email| !g.email.eq_ignore_ascii_case(email))) {
            return "Remove this event from your calendar? The organizer keeps it.";
        }
        "Delete this event from Google Calendar? lagom will ask Google to notify guests."
    }

    pub(in super::super) fn displayed_event(&self) -> Option<&AgendaEvent> {
        let entry = self.week.detail.as_ref()?;
        Some(self.week.deletions.iter().find(|d| same_event(&d.entry, entry)).map_or(entry, |d| &d.entry))
    }

    /// A new message to the open event's guests, from the event's account.
    pub(in super::super) fn email_guests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.displayed_event().cloned() else { return };
        let to = self.guest_recipients(&entry);
        if to.is_empty() { return; }
        let link = lagom_core::compose::Mailto { to, subject: entry.event.title.clone(), ..Default::default() };
        self.compose_from(&entry.account, link, window, cx);
    }

    /// An open event in the side panel, Spark-style: only the fields the event has.
    fn event_panel(&self, entry: &AgendaEvent, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let pending = self.week.deletions.iter().find(|d| same_event(&d.entry, entry));
        let event = &entry.event;
        let section = || div().pt(px(12.)).border_t_1().border_color(t.line).flex().flex_col().gap(px(8.));
        let when = event_when(event, &chrono::Local, chrono::Local::now().date_naive(), *super::super::tasks::DATE_LOCALE);
        div().id("calendar-panel").debug_selector(|| "event-detail".into()).w(px(224.)).flex_shrink_0().min_h(px(0.))
            .overflow_y_scroll().pl(px(16.)).border_l_1().border_color(t.line).flex().flex_col().gap(px(12.))
            .child(div().flex().items_center().gap(px(6.))
                .child(icon_button(&t, "Close", "icons/close.svg", "Close event · Esc").on_click(cx.listener(|this, _, window, cx| this.close_event(window, cx))))
                .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(self.event_accent(entry)))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().text_color(t.ink2).text_size(px(size::SMALL))
                    .child(calendar_title(gpui::StyledText::new(entry.calendar.clone()))))
                .children(event.html_link.clone().filter(|s| lagom_core::google::safe_calendar_url(s)).map(|url|
                    icon_button(&t, "Open in Google Calendar", "icons/external.svg", "Open in Google Calendar").on_click(move |_, _, cx| cx.open_url(&url)))))
            .child(div().debug_selector(|| "event-title".into()).font_family(font::DISPLAY).font_weight(FontWeight::BOLD).text_size(px(size::TITLE)).child(event.title.clone()))
            .child(mono(when, t.ink2).debug_selector(|| "event-when".into()))
            .children(event.location.clone().map(|location| section().debug_selector(|| "event-location".into()).child(location)))
            .children(event.join_url.clone().and_then(|url| Some((lagom_core::google::join_host(&url)?, url))).map(|(host, url)|
                section().child(div().flex().items_center().gap(px(8.))
                    .child(button(&t, "Join", Some(t.accent)).on_click(move |_, _, cx| cx.open_url(&url)))
                    .child(mono(host, t.ink2)))))
            .when(!event.guests.is_empty(), |d| d.child(section().debug_selector(|| "event-guests".into())
                .child(div().flex().items_center().gap(px(6.)).child(icon("icons/guests.svg", t.ink2, 16.)).child("Guests"))
                .children(event.guests.iter().enumerate().map(|(index, guest)| div().debug_selector(move || format!("event-guest-{index}")).flex().flex_col()
                    .child(div().flex().flex_col().child(calendar_title(gpui::StyledText::new(guest.name.clone().unwrap_or_else(|| guest.email.clone())))))
                    .child(mono(guest_line(guest), t.ink2))))
                // A little more room above: the action is for the whole list, not the last guest.
                .when(!self.guest_recipients(entry).is_empty(), |d| d.child(div().flex().pt(px(4.))
                    .child(button(&t, "Email guests", None).border_1().border_color(t.line).on_click(cx.listener(|this, _, window, cx| this.email_guests(window, cx))))))))
            .when(self.week.delete_offered || pending.is_some(), |d| d.child(section().debug_selector(|| "event-delete".into()).child(match pending {
                Some(PendingDelete { phase: DeletePhase::Reading, .. }) => div().child(mono("Loading event…", t.ink2)),
                Some(PendingDelete { phase: DeletePhase::Deleting, .. }) => div().debug_selector(|| "event-deleting".into()).child(mono("Deleting…", t.ink2)),
                Some(PendingDelete { op, phase: DeletePhase::Confirm { changed, .. }, .. }) => {
                    let op = *op;
                    let warning = "The event changed. Review it before deleting.";
                    let question = self.delete_question(entry);
                    div().flex().flex_col().gap(px(8.))
                        .when(*changed, |d| d.child(div().debug_selector(move || warning.into()).child(warning)))
                        .child(div().debug_selector(move || question.into()).text_color(t.ink2).child(question))
                        .child(div().flex().gap(px(8.))
                            .child(button(&t, "Cancel", None).on_click(cx.listener(move |this, _, _, cx| { this.week.deletions.retain(|d| d.op != op); cx.notify(); })))
                            .child(button(&t, "Delete", Some(t.danger)).on_click(cx.listener(move |this, _, _, cx| this.delete_event(Some(op), cx)))))
                }
                None => div().flex().child(button(&t, "Delete event", None).text_color(t.danger).border_1().border_color(t.line)
                    .on_click(cx.listener(|this, _, _, cx| this.delete_event(None, cx)))),
            })))
    }

    pub(super) fn calendar_panel(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        if let Some(entry) = self.displayed_event() { return self.event_panel(entry, cx); }
        let t = self.theme;
        let today = chrono::Local::now().date_naive();
        let month = self.week.mini_month;
        let first = monday(month);
        let selected = monday(self.week.anchor);
        let mut mini = div().flex().flex_col().gap(px(4.))
            .child(div().flex().items_center()
                .child(icon_button(&t, "mini-previous", "icons/previous.svg", "Previous month").on_click(cx.listener(|this, _, _, cx| {
                    this.week.mini_month = shift_month(this.week.mini_month, -1); cx.notify();
                })))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                    .child(calendar_title(gpui::StyledText::new(month.format("%B %Y").to_string())).text_center().font_weight(FontWeight::MEDIUM)))
                .child(icon_button(&t, "mini-next", "icons/next.svg", "Next month").on_click(cx.listener(|this, _, _, cx| {
                    this.week.mini_month = shift_month(this.week.mini_month, 1); cx.notify();
                }))))
            .child(div().flex().children(["M", "T", "W", "T", "F", "S", "S"].map(|name| mono(name, t.ink2).flex_1().text_center())));
        for row in 0..6 {
            let day = first + chrono::Duration::days(row * 7);
            mini = mini.child(div().flex().rounded(px(radius::CONTROL))
                .when(day == selected, |d| d.bg(t.sel))
                .children((0..7).map(|col| {
                    let date = day + chrono::Duration::days(col);
                    pressable(div().id(("mini-date", (row * 7 + col) as usize)), &t, day == selected)
                        .debug_selector(move || format!("mini-date-{date}"))
                        .flex_1().h(px(28.)).flex().items_center().justify_center().rounded_full()
                        .text_color(if date.month() == month.month() { t.ink } else { t.ink2 })
                        .when(date == today, |d| d.bg(Theme::light(DEFAULT_ACCENT).accent).text_color(gpui::rgb(0xFFFFFF)))
                        .child(date.day().to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.calendar_date(date, View::Week, cx); window.focus(&this.focus);
                        }))
                })));
        }
        let input = self.week.guest_input.as_ref().unwrap();
        let focused = input.focus_handle(cx).is_focused(window);
        div().id("calendar-panel").debug_selector(|| "calendar-panel".into()).w(px(224.)).flex_shrink_0().min_h(px(0.))
            .overflow_y_scroll().pl(px(16.)).border_l_1().border_color(t.line).flex().flex_col().gap(px(16.))
            .child(mini)
            .child(div().flex().items_center().gap(px(6.)).child(icon("icons/guests.svg", t.ink2, 16.)).child("Meet with"))
            .child(div().debug_selector(|| "meet-with".into())
                .capture_action(cx.listener(|this, _: &crate::text_input::Paste, _, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        this.week.guest_input.clone().unwrap().update(cx, |input, cx| input.insert(&text.replace(['\r', '\n'], ","), false, cx));
                        this.week.suggestions.clear();
                        this.add_calendar_guest(false, cx);
                        cx.stop_propagation();
                    } else { cx.propagate(); }
                }))
                .capture_action(cx.listener(|this, _: &crate::text_input::FocusNext, window, cx| {
                    this.add_calendar_guest(true, cx); window.focus_next(); cx.stop_propagation();
                }))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    let n = this.week.suggestions.len();
                    if n == 0 || event.keystroke.modifiers != gpui::Modifiers::none() { return; }
                    match event.keystroke.key.as_str() {
                        "down" => this.week.suggestion = (this.week.suggestion + 1) % n,
                        "up" => this.week.suggestion = (this.week.suggestion + n - 1) % n,
                        _ => return,
                    }
                    cx.stop_propagation(); cx.notify();
                }))
                .child(input.clone()))
            .when(focused, |d| d.children(self.week.suggestions.iter().enumerate().map(|(index, contact)|
                pressable(div().id(("meet-suggestion", index)), &t, index == self.week.suggestion)
                    .debug_selector(move || format!("meet-suggestion-{index}"))
                    .p(px(6.)).rounded(px(radius::CONTROL)).when(index == self.week.suggestion, |d| d.bg(t.sel))
                    .child(contact.recipient())
                    .on_mouse_down(MouseButton::Left, |_, window, cx| { window.prevent_default(); cx.stop_propagation(); })
                    .on_click(cx.listener(move |this, _, _, cx| { this.week.suggestion = index; this.add_calendar_guest(false, cx); })))))
            .children(self.week.guests.iter().enumerate().map(|(index, guest)| div().flex().items_center().gap(px(4.))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().flex().flex_col().child(calendar_title(gpui::StyledText::new(guest.clone()))))
                .child(icon_button(&t, "remove-guest", "icons/remove-guest.svg", "Remove guest").id(("remove-guest", index))
                    .on_click(cx.listener(move |this, _, _, cx| { this.week.guests.remove(index); cx.notify(); })))))
            .when_some(self.week.guest_error.clone(), |d, error| d.child(mono(error, t.danger)))
            // shortcut: guest availability is unavailable; add busy overlays when provider free/busy is implemented.
            .child(mono("Guests for your next event. Availability is not shown.", t.ink2))
    }

    pub(super) fn calendar_event_line(&self, entry: &AgendaEvent, day: usize, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let selected = self.event_selected(entry);
        let entry = entry.clone();
        pressable(div().id(("week-event", day * 100_000 + ix)), &t, selected)
            .debug_selector(move || format!("week-event-{day}-{ix}"))
            .w_full().flex().items_center().gap(px(5.)).min_h(px(22.)).min_w(px(0.)).px(px(4.)).rounded(px(radius::KEY))
            .when(selected, |d| d.bg(t.sel))
            .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(self.event_accent(&entry)))
            .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                .child(calendar_title(gpui::StyledText::new(entry.event.title.clone())).text_size(px(size::SMALL))))
            .on_click(cx.listener(move |this, _, window, cx| { cx.stop_propagation(); this.show_event(entry.clone()); window.focus(&this.focus); cx.notify(); }))
    }

    pub(super) fn calendar_month(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let today = chrono::Local::now().date_naive();
        let mut month = div().debug_selector(|| "calendar-month".into()).flex().flex_col().flex_1().min_h(px(0.))
            .child(div().flex().children(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(|day| mono(day, t.ink2).flex_1().p(px(6.)))));
        for row in 0..6 {
            month = month.child(div().flex().flex_1().min_h(px(0.)).children((0..7).map(|col| {
                let index = row * 7 + col;
                let date = self.week.start + chrono::Duration::days(index as i64);
                let events = &self.week.days[index];
                pressable(div().id(("month-cell", index)), &t, false)
                    .debug_selector(move || format!("month-cell-{index}"))
                    .flex_1().min_w(px(0.)).overflow_hidden().border_1().border_color(t.line).p(px(4.)).flex().flex_col()
                    .when(col >= 5, |d| d.bg(t.subtle))
                    .on_click(cx.listener(move |this, _, window, cx| { this.calendar_date(date, View::Day, cx); window.focus(&this.focus); }))
                    .child(div().size(px(24.)).flex_shrink_0().flex().items_center().justify_center().rounded_full()
                        .text_color(if date.month() == self.week.anchor.month() { t.ink } else { t.ink2 })
                        .when(date == today, |d| d.bg(Theme::light(DEFAULT_ACCENT).accent).text_color(gpui::rgb(0xFFFFFF)))
                        .child(date.day().to_string()))
                    .children(events.iter().take(3).enumerate().map(|(ix, e)| self.calendar_event_line(e, index, ix, cx).flex_shrink_0()))
                    .when(events.len() > 3, |d| d.child(mono(format!("+{} more", events.len() - 3), t.ink2).debug_selector(move || format!("month-more-{index}"))))
            })));
        }
        if self.week.days.iter().enumerate().any(|(i, _)| !synced_day(self.week.start + chrono::Duration::days(i as i64), &self.week.windows)) {
            month = month.child(mono("Some dates are outside the synced calendar window", t.ink2));
        }
        month
    }
}

/// "Organizer · Accepted": the reply as Google reports it, in words.
pub(super) fn guest_line(guest: &lagom_core::calendar::Guest) -> String {
    if guest.organizer && guest.reply.is_empty() { return "Organizer".into(); }
    let reply = match guest.reply.as_str() { "accepted" => "Accepted", "declined" => "Declined", "tentative" => "Maybe", _ => "No reply" };
    if guest.organizer { format!("Organizer · {reply}") } else { reply.into() }
}
