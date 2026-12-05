use super::*;

impl MainWindow {
    pub(super) fn reload_draft_rows(&mut self, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        let path = live.store.path().to_owned();
        let read = cx.background_executor().spawn(async move { Store::open(path)?.draft_summaries() });
        self.draft_read = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                this.draft_read = None;
                match result {
                    Ok(rows) => this.draft_rows = rows,
                    Err(error) => this.notify(format!("Could not read drafts: {error}"), cx),
                }
                cx.notify();
            }).ok();
        }));
    }

    pub(super) fn show_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() || self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) { return; }
        self.release(false, cx);
        self.clear_motion();
        self.set_page(Page::Drafts, cx);
        self.reload_draft_rows(cx);
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn open_draft(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() || self.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) { return; }
        self.draft_open = None;
        if let Some(index) = self.drafts.iter().position(|c| c.read(cx).draft_id() == id) {
            let compose = self.drafts.remove(index);
            compose.update(cx, |compose, cx| compose.reopen(window, cx));
            self.compose = Some(compose);
            cx.notify();
            return;
        }
        let Some(live) = &self.live else { return };
        let store = live.store.clone();
        let path = store.path().to_owned();
        let id = id.to_owned();
        let read = cx.background_executor().spawn(async move { Store::open(path)?.take_draft(&id) });
        self.draft_open = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                this.draft_open = None;
                if this.palette.is_some() || this.compose.as_ref().is_some_and(|c| c.read(cx).is_modal()) { return; }
                let Some(live) = &this.live else { return };
                if !Rc::ptr_eq(&live.store, &store) { return; }
                let draft = match result {
                    Ok(draft) => draft,
                    Err(error) => { this.notify(format!("Could not open draft: {error}"), cx); return; }
                };
                let Some(account) = live.accounts.iter().find(|a| a.id == draft.account).cloned() else { return };
                let compose = cx.new(|cx| Compose::restore(draft, account, store, window, cx));
                this.watch_compose(&compose, window, cx);
                compose.update(cx, |compose, cx| compose.reopen(window, cx));
                this.compose = Some(compose);
                cx.notify();
            }).ok();
        }));
    }

    pub(super) fn drafts_view(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        div().flex_1().min_w(px(0.)).flex().flex_col()
            .child(page_header(self.header_lead, page_title("Drafts"), None))
            .child(div().id("draft-list").debug_selector(|| "draft-list".into()).flex_1().min_h(px(0.)).overflow_y_scroll()
                .px(px(PAGE_GUTTER)).pb(px(20.)).flex().flex_col().gap(px(8.))
                .when(self.draft_rows.is_empty(), |d| d.child(empty_state(t, "icons/edit-draft.svg", "No drafts.", Some("Mail you close before you send it waits here."))))
                .children(self.draft_rows.iter().rev().map(|draft| {
                    let id = draft.id.clone();
                    let account = self.live.as_ref().and_then(|live| live.accounts.iter().find(|a| a.id == draft.account))
                        .map(|a| a.email.clone()).unwrap_or_default();
                    pressable(div().id(SharedString::from(format!("draft-{}", draft.id))), t, false)
                        .debug_selector(|| "draft-row".into()).p(px(12.)).rounded(px(radius::CONTROL)).border_1().border_color(t.line)
                        .flex().flex_col().gap(px(4.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).one_line().child(if draft.subject.is_empty() { "(no subject)".into() } else { draft.subject.clone() }))
                        .child(div().text_color(t.ink2).one_line().child(format!("{account} · To: {}", draft.to)))
                        .child(div().text_color(t.ink2).one_line().child(lagom_core::mime::clean_snippet(&draft.snippet)))
                        .when_some(draft.agent.as_ref(), |d,agent| d.child(div().text_color(t.ink2).child(format!("Created by {agent}"))))
                        .child(button(t, "Edit draft", None).on_click(cx.listener(move |this, _, window, cx| this.open_draft(&id, window, cx))))
                })))
    }
}
