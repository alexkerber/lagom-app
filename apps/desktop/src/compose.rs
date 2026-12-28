//! Compose, Concept B structure (Compose on the Claude design canvas) in Concept D tokens.
//! A reply sheet over the main window. To, Cc (on demand), Subject and Body are `TextInput`s.
//! Edits are saved locally; Send atomically moves the draft to the outbox.

mod addresses;

use std::{io::Read, rc::Rc, path::{Path, PathBuf}, time::Duration};

use gpui::{
    div, ease_out_quint, prelude::*, px, relative, Animation, AnimationExt, Context, Div, Entity,
    ExternalPaths, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, PathPromptOptions, Rgba, Subscription, Task, Window,
};

use crate::main_window::{button, icon_button, mono, pressable, sheet_layer, sheet_title, SHEET_TOP, html::{Web, WebHost}};
use crate::motion::spring;
use crate::mail::recipients;
use crate::text_input::{TextInput, TextInputEvent};
use lagom_core::{smtp::Outgoing, outbox::Draft, store::Store, account::Account};
use crate::theme::{font, radius, size, Theme, DEFAULT_ACCENT, READING_LEADING};

/// Sample reply for `LAGOM_SCREEN=compose-text`.
const BODY: &str = "Thursday works. I will read the minutes before the meeting. Probably on the train.\n\nAlex";
/// Sample Markdown for `LAGOM_SCREEN=compose-md` and `compose-md-bar`.
const MARKDOWN_BODY: &str = "# Notes for Thursday\n\nThanks for the minutes. A few **quick** points before we meet:\n\n- Read the _draft_ from last week\n- Check `budget.xlsx` on the shared drive\n- See [the plan](https://example.com/plan) for dates\n\n1. Agenda\n2. Budget\n\nAlex";
/// How long the "Sent" and "Deleted" toasts offer Undo.
pub(crate) const UNDO_WINDOW: Duration = Duration::from_secs(5);
/// docs/motion.md: 120–200 ms, ease-out.
const SLIDE: Duration = crate::theme::motion::COMPOSE;
/// The word count waits for a pause in typing, so a keystroke never walks the whole body.
const COUNT_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    /// Sheet slides up and out, toast offers Undo.
    Sent,
    /// Undo: sheet slides back in.
    Restored,
    Gone,
}

pub struct Compose {
    store: Option<(Rc<Store>, Account)>,
    /// An HTML original, kept out of the body and sent after it.
    quoted: Option<lagom_core::compose::Quoted>,
    /// The quote as the reading pane shows mail: its HTML for the web view, or `rich` on Linux.
    quote_mail: Option<crate::mail::Mail>,
    /// The quote is expanded under the editor: always when it is set, until Hide.
    quote_open: bool,
    /// The From account's HTML signature, as its text block (`signature_text`) and as Compose
    /// previews it. `None` for a Markdown signature.
    signature: Option<(String, crate::mail::Mail)>,
    /// What the signature's images take of the size budget the quote shares with them at send.
    signature_budget: usize,
    /// The body still holds that block unedited, so the HTML goes out in its place.
    signature_intact: bool,
    /// The signature is expanded under the editor in place of the quote.
    signature_open: bool,
    /// Counts `set_signature` calls, so a changed signature loads again even at the same length.
    signature_gen: usize,
    /// The budget `quote_mail` was built with; `None` until the next `check_signature` builds it.
    quote_budget: Option<usize>,
    /// Counts quote previews that differ, so the web view loads a new one at any length.
    quote_gen: usize,
    /// The quote's own web view, as in a message window; made the first time the quote or the
    /// signature opens. It shows one of them at a time.
    web: Web,
    web_used: bool,
    attachments: Vec<lagom_core::smtp::OutgoingAttachment>,
    forward_source: Option<i64>,
    _save_delay: Option<Task<()>>,
    _save: Option<Task<()>>,
    save_again: bool,
    theme: Theme,
    phase: Phase,
    focus: FocusHandle,
    addresses: addresses::Addresses,
    _contacts: Option<Task<()>>,
    to: Entity<TextInput>,
    cc: Entity<TextInput>,
    bcc: Entity<TextInput>,
    show_bcc: bool,
    subject: Entity<TextInput>,
    body: Entity<TextInput>,
    show_cc: bool,
    words: usize,
    /// Esc closed the sheet: the main window keeps this draft and reopens it.
    keep: bool,
    opened: Outgoing,
    saved_before_open: bool,
    /// The field that had focus when Esc closed the sheet.
    refocus: Option<FocusHandle>,
    /// "Account · address" in the From row.
    from: String,
    /// One per sheet, kept across resends, so clients can spot a duplicate. It does not stop one.
    message_id: String,
    /// In-Reply-To and References, for a reply.
    reply: Option<(Option<String>, Vec<String>)>,
    /// Why Send did nothing, shown in the footer.
    problem: Option<&'static str>,
    /// After Send, the sheet has finished leaving and no longer renders.
    slid_out: bool,
    import_error: Option<&'static str>,
    _error: Option<Task<()>>,
    _count: Option<Task<()>>,
    _dismiss: Option<Task<()>>,
    _appearance: Subscription,
    _fields: Vec<Subscription>,
}

/// What the main window hears from the sheet besides `DismissEvent`.
pub enum ComposeEvent {
    /// Send was pressed: the sheet is no longer a modal, the Undo window runs.
    Sending,
    DraftsChanged(String),
    LoadForward(String, i64),
    /// Undo in the window: the sheet is a modal again.
    Restored,
    /// The Undo window ended: send this now.
    Send(String),
}

impl gpui::EventEmitter<ComposeEvent> for Compose {}

impl Compose {
    /// `reply`: In-Reply-To and References. `None` is a new message.
    pub fn new(from: &str, to: &str, subject: &str, reply: Option<(Option<String>, Vec<String>)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.theme = Theme::for_appearance(window.appearance(), DEFAULT_ACCENT);
            cx.notify();
        });
        let tokens = recipients(to);
        let to = cx.new(|cx| TextInput::new(window, cx).bordered().placeholder("Recipients"));
        let cc = cx.new(|cx| TextInput::new(window, cx).bordered().placeholder("Recipients"));
        let bcc = cx.new(|cx| TextInput::new(window, cx).bordered().placeholder("Recipients"));
        let subject = cx.new(|cx| TextInput::new(window, cx).placeholder("Subject").with_text(subject));
        let body = cx.new(|cx| TextInput::new(window, cx).markdown().placeholder("Write your message"));
        let fields = [&to, &cc, &bcc, &subject, &body].map(|f| cx.subscribe_in(f, window, Self::on_field)).into();
        // A reply starts in the body, a new message in To.
        let first = if reply.is_some() { &body } else { &to };
        window.focus(&first.focus_handle(cx));
        let mut this = Self {
            store: None,
            quoted: None,
            quote_mail: None,
            quote_open: false,
            signature: None,
            signature_intact: false,
            signature_open: false,
            signature_gen: 0,
            signature_budget: 0,
            quote_budget: None,
            quote_gen: 0,
            web: Web::default(),
            web_used: false,
            attachments: Vec::new(),
            forward_source: None,
            _save_delay: None,
            _save: None,
            save_again: false,
            from: from.into(),
            message_id: lagom_core::smtp::message_id(from),
            reply,
            problem: None,
            slid_out: false,
            theme: Theme::for_appearance(window.appearance(), DEFAULT_ACCENT),
            phase: Phase::Open,
            focus: cx.focus_handle(),
            addresses: addresses::Addresses { tokens: [tokens, Vec::new()], ..Default::default() },
            _contacts: None,
            to,
            cc,
            bcc,
            show_bcc: false,
            subject,
            body,
            show_cc: false,
            words: 0,
            keep: false,
            opened: Outgoing::default(),
            saved_before_open: false,
            refocus: None,
            import_error: None,
            _error: None,
            _count: None,
            _dismiss: None,
            _appearance: appearance,
            _fields: fields,
        };
        this.opened = this.outgoing(cx);
        this
    }

    /// `bcc` comes only from mailto links; the field opens so a link never adds a hidden recipient unseen.
    pub fn initialize(&mut self, cc: &str, bcc: &str, body: &str, forward_source: Option<i64>, cx: &mut Context<Self>) {
        self.cc.update(cx, |input, cx| input.set_text(cc, cx));
        self.bcc.update(cx, |input, cx| input.set_text(bcc, cx));
        self.show_bcc = !bcc.is_empty();
        self.body.update(cx, |input, cx| { input.set_text(body, cx); input.select(0..0, cx); });
        self.show_cc = !cc.is_empty();
        self.forward_source = forward_source;
        self.count(cx);
        self.opened = self.outgoing(cx);
    }

    /// Before `initialize`, so an untouched sheet still counts as unedited.
    pub fn set_quote(&mut self, quoted: Option<lagom_core::compose::Quoted>, cx: &mut Context<Self>) {
        self.quote_open = quoted.is_some();
        self.quoted = quoted;
        self.quote_budget = None;
        self.check_signature(cx);
        cx.notify();
    }

    /// The quote as it goes out: beside an intact HTML signature, without the images that their
    /// shared size budget leaves out at send. Built again only when that budget changes.
    fn show_quote(&mut self) {
        let used = if self.signature_intact { self.signature_budget } else { 0 };
        if self.quote_budget == Some(used) { return; }
        self.quote_budget = Some(used);
        let Some(q) = &self.quoted else { self.quote_mail = None; return };
        let html = lagom_core::compose::quote_preview(&q.html, used);
        if self.quote_mail.as_ref().and_then(|m| m.html.as_ref()).is_some_and(|shown| shown.as_str() == html) { return; }
        self.quote_gen += 1;
        self.quote_mail = Some(crate::mail::Mail {
            rich: cfg!(target_os = "linux").then(|| std::sync::Arc::new(crate::rich::Rich::new(&html))),
            html: Some(html.into()),
            ..Default::default()
        });
    }

    pub fn toggle_quote(&mut self, cx: &mut Context<Self>) {
        self.quote_open = !self.quote_open;
        self.signature_open &= !self.quote_open;
        self.web.restart();
        cx.notify();
    }

    /// Before `initialize`, as `set_quote`. `html`: the From account's HTML signature source.
    pub fn set_signature(&mut self, html: Option<&str>) {
        self.signature_gen += 1;
        self.signature_budget = html.map_or(0, lagom_core::compose::signature_budget);
        self.signature = html.map(|html| {
            let preview = lagom_core::html::signature_preview(html);
            (lagom_core::compose::signature_text(html), crate::mail::Mail {
                rich: cfg!(target_os = "linux").then(|| std::sync::Arc::new(crate::rich::Rich::new(&preview))),
                html: Some(preview.into()),
                // The sender's own images, which go out as they are.
                remote: true,
                ..Default::default()
            })
        }).filter(|(shown, _)| !shown.is_empty());
    }

    pub fn toggle_signature(&mut self, cx: &mut Context<Self>) {
        self.signature_open = !self.signature_open;
        self.quote_open &= !self.signature_open;
        self.web.restart();
        cx.notify();
    }

    /// The account's signature as the store holds it now: Send reads it from there too.
    fn load_signature(&mut self) {
        let Some((store, account)) = &self.store else { return };
        let html = store.signature_html(&account.id).unwrap_or(false).then(|| store.signature(&account.id).ok()).flatten();
        self.set_signature(html.as_deref());
    }

    /// Whether the body still holds the signature block unedited, as Send decides it.
    fn check_signature(&mut self, cx: &gpui::App) {
        let body = self.body.read(cx).text();
        self.signature_intact = self.signature.as_ref().is_some_and(|(shown, _)| lagom_core::compose::signature_block(body, shown).is_some());
        self.signature_open &= self.signature_intact;
        self.show_quote();
    }

    pub fn load_forward(&self, cx: &mut Context<Self>) {
        if let Some(id) = self.forward_source { cx.emit(ComposeEvent::LoadForward(self.message_id.clone(), id)); }
    }

    pub fn forwarded(&mut self, draft: &str, result: &Result<Vec<lagom_core::smtp::OutgoingAttachment>, String>, cx: &mut Context<Self>) {
        if self.message_id != draft || self.forward_source.is_none() { return; }
        match result {
            Ok(parts) => {
                let untouched = self.outgoing(cx) == self.opened;
                self.attachments = parts.clone();
                self.forward_source = None;
                self.problem = None;
                if untouched { self.opened = self.outgoing(cx); }
                self.autosave(cx);
            }
            Err(_) => self.problem = Some("Could not load attachments. Press Send to retry."),
        }
        cx.notify();
    }

    pub fn persist(&mut self, store: Rc<Store>, account: Account, cx: &mut Context<Self>) {
        self.store = Some((store, account));
        self.load_contacts(cx);
        self.save(cx);
    }

    pub fn restore(draft: Draft, account: Account, store: Rc<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // shortcut: legacy drafts only retain joined text; remove this fallback when their format is retired.
        let tokens = draft.recipient_tokens.unwrap_or_else(|| [recipients(&draft.to), recipients(&draft.cc)]);
        let mut this = Self::new(&account.email, "", &draft.subject, draft.reply, window, cx);
        this.message_id = draft.id;
        this.attachments = draft.attachments;
        this.forward_source = draft.forward_source;
        this.addresses.tokens = tokens;
        this.body.update(cx, |input, cx| input.set_text(&draft.text, cx));
        this.show_cc = !draft.cc.is_empty();
        this.show_bcc = !draft.bcc.is_empty();
        this.bcc.update(cx, |input, cx| input.set_text(&draft.bcc, cx));
        this.set_quote(draft.quoted, cx);
        this.keep = true;
        this.phase = Phase::Gone;
        this.store = Some((store, account));
        this.load_signature();
        this.count(cx);
        this
    }

    fn draft(&self, account: &Account, cx: &gpui::App) -> Draft {
        let tokens = [self.address_tokens(0, cx), self.address_tokens(1, cx)];
        Draft {
            id: self.message_id.clone(), account: account.id.clone(),
            to: tokens[0].join(", "), cc: tokens[1].join(", "), bcc: self.bcc.read(cx).text().into(),
            recipient_tokens: Some(tokens),
            subject: self.subject.read(cx).text().into(), text: self.body.read(cx).text().into(),
            reply: self.reply.clone(),
            attachments: self.attachments.clone(),
            forward_source: self.forward_source,
            quoted: self.quoted.clone(),
        }
    }

    fn save_later(&mut self, cx: &mut Context<Self>) {
        self._save_delay = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COUNT_DELAY).await;
            this.update(cx, |this, cx| this.autosave(cx)).ok();
        }));
    }

    fn autosave(&mut self, cx: &mut Context<Self>) {
        if !(self.is_modal() || self.keep) { return; }
        if self._save.is_some() {
            self.save_again = true;
            return;
        }
        let Some((store, account)) = &self.store else { return };
        let draft = self.draft(account, cx);
        let path = store.path().to_owned();
        let revision = store.draft_revision(&self.message_id);
        let save = cx.background_executor().spawn(async move {
            Store::open(path)?.autosave_draft(&draft, &revision?)
        });
        self._save = Some(cx.spawn(async move |this, cx| {
            let result = save.await;
            this.update(cx, |this, cx| {
                this._save = None;
                let message = "Could not save draft. Check local storage and try again.";
                if result.is_err() && (this.is_modal() || this.keep) {
                    this.problem = Some(message);
                    cx.notify();
                } else if result.is_ok() && this.problem == Some(message) {
                    this.problem = None;
                    cx.notify();
                }
                if std::mem::take(&mut this.save_again) { this.autosave(cx); }
            }).ok();
        }));
    }

    pub(crate) fn draft_id(&self) -> &str { &self.message_id }

    /// The Message-ID this draft answers; `None` for a new message or a forward.
    pub(crate) fn in_reply_to(&self) -> Option<&str> { self.reply.as_ref().and_then(|(id, _)| id.as_deref()) }

    pub(crate) fn sync_draft(&self, cx: &mut Context<Self>) {
        if let Some((store, account)) = &self.store {
            if store.flush_draft(&self.message_id).is_ok() { cx.emit(ComposeEvent::DraftsChanged(account.id.clone())); }
        }
    }

    pub(crate) fn account_id(&self) -> Option<&str> {
        self.store.as_ref().map(|(_, account)| account.id.as_str())
    }

    // shortcut: explicit Send/close/quit still flush synchronously; use ordered worker commands if these actions stall.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self._save_delay = None;
        self.save_again = false;
        let Some((store, account)) = &self.store else { return true };
        match store.save_draft(&self.draft(account, cx)) {
            Ok(()) => {
                if self.problem == Some("Could not save draft. Check local storage and try again.") {
                    self.problem = None;
                    cx.notify();
                }
                true
            },
            Err(_) => {
                self.problem = Some("Could not save draft. Check local storage and try again.");
                cx.notify();
                false
            }
        }
    }

    pub(crate) fn focus_body(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.body.focus_handle(cx));
    }

    pub(crate) fn insert_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_modal() { return; }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true, directories: false, multiple: false, prompt: Some("Insert file".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            match paths.await {
                Ok(Ok(Some(paths))) => { this.update_in(cx, |this, window, cx| this.import_paths(&paths, window, cx)).ok(); }
                Ok(Ok(None)) => {}
                _ => { this.update(cx, |this, cx| this.file_error("Could not open the file picker", cx)).ok(); }
            }
        }).detach();
    }

    fn file_error(&mut self, message: &'static str, cx: &mut Context<Self>) {
        self.import_error = Some(message);
        self._error = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_WINDOW).await;
            this.update(cx, |this, cx| { this.import_error = None; cx.notify(); }).ok();
        }));
        cx.notify();
    }

    fn import_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_modal() { return; }
        let [path] = paths else { return self.file_error("Insert one Markdown or text file at a time", cx); };
        let path = path.clone();
        let read_path = path.clone();
        let read = cx.background_executor().spawn(async move { read_file(&read_path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_modal() { return; }
                match result {
                    Ok(text) => {
                        this.insert_file_text(&path, &text, cx);
                        this.focus_body(window, cx);
                    }
                    Err(error) => this.file_error(error, cx),
                }
            }).ok();
        }).detach();
    }

    fn insert_file_text(&mut self, path: &Path, text: &str, cx: &mut Context<Self>) {
        let mut body = text;
        if markdown_path(path) && self.body.read(cx).text().is_empty() && self.subject.read(cx).text().is_empty() {
            let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
            if let Some(heading) = first.trim_end_matches('\r').strip_prefix("# ").filter(|h| !h.trim().is_empty()) {
                self.subject.update(cx, |subject, cx| subject.insert(heading.trim(), false, cx));
                body = rest;
            }
        }
        self.body.update(cx, |input, cx| input.insert(body, false, cx));
        self.import_error = None;
        cx.notify();
    }

    /// `LAGOM_SCREEN=compose-text`: a written reply with a word selected.
    pub fn sample(&mut self, cx: &mut Context<Self>) {
        self.body.update(cx, |body, cx| {
            body.set_text(BODY, cx);
            let at = BODY.find("minutes").unwrap_or(0);
            body.select(at..at + "minutes".len(), cx);
        });
        self.count(cx);
    }

    /// `LAGOM_SCREEN=compose-md`: a Markdown reply, caret at the end. `select`: a word selected,
    /// so the format bar shows.
    pub fn sample_markdown(&mut self, select: bool, cx: &mut Context<Self>) {
        self.body.update(cx, |body, cx| {
            body.set_text(MARKDOWN_BODY, cx);
            if select {
                let at = MARKDOWN_BODY.find("quick").unwrap_or(0);
                body.select(at..at + "quick".len(), cx);
                body.pin_bar();
            }
        });
        self.count(cx);
    }

    /// `LAGOM_SCREEN=compose-cc`: Cc shown and focused, for its focus ring.
    pub fn add_cc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A sent sheet is off screen: focus there would take ⌘Z away from Undo send.
        if matches!(self.phase, Phase::Sent | Phase::Gone) {
            return;
        }
        self.show_cc = true;
        window.focus(&self.cc.focus_handle(cx));
        cx.notify();
    }

    /// Reopen a retained draft as it was, focus where it was.
    pub fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_contacts(cx);
        self.load_signature();
        self.check_signature(cx);
        self.saved_before_open = true;
        self.opened = self.outgoing(cx);
        self.keep = false;
        self.load_forward(cx);
        self.set(Phase::Open, cx);
        let focus = self.refocus.take().unwrap_or_else(|| self.body.focus_handle(cx));
        window.focus(&focus);
    }

    pub fn keeps_draft(&self) -> bool {
        self.keep
    }

    fn on_field(&mut self, field: &Entity<TextInput>, e: &TextInputEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(e, TextInputEvent::Changed) {
            if *field == self.to { self.address_changed(0, cx); }
            if *field == self.cc { self.address_changed(1, cx); }
            self.save_later(cx);
        }
        match e {
            TextInputEvent::Escape => self.close(window, cx),
            // Enter in To, Cc or Subject moves on, as Tab does.
            TextInputEvent::Enter => window.focus_next(),
            TextInputEvent::Changed if *field == self.body => {
                self.check_signature(cx);
                self._count = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(COUNT_DELAY).await;
                    this.update(cx, |this, cx| this.count(cx)).ok();
                }));
            }
            TextInputEvent::Changed => {}
        }
    }

    fn count(&mut self, cx: &mut Context<Self>) {
        self.check_signature(cx);
        self.words = self.body.read(cx).text().lines()
            .take_while(|line| *line != "-- ")
            .filter(|line| !line.trim_start().starts_with('>'))
            .map(|line| line.split_whitespace().count()).sum();
        cx.notify();
    }

    pub(crate) fn outgoing(&self, cx: &gpui::App) -> Outgoing {
        let text = |f: &Entity<TextInput>| f.read(cx).text().to_string();
        let (in_reply_to, references) = self.reply.clone().unwrap_or_default();
        Outgoing {
            to: self.address_tokens(0, cx),
            cc: self.address_tokens(1, cx),
            bcc: recipients(self.bcc.read(cx).text()),
            subject: text(&self.subject),
            text: text(&self.body),
            in_reply_to,
            references,
            message_id: Some(self.message_id.clone()),
            attachments: self.attachments.clone(),
            quoted: self.quoted.clone(),
            ..Default::default()
        }
    }

    /// Nothing leaves before the Undo window ends: the timer sends, Undo drops the timer.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == Phase::Sent || self.phase == Phase::Gone {
            return;
        }
        self.commit_address(0, cx);
        self.commit_address(1, cx);
        if self.forward_source.is_some() {
            self.problem = Some("Loading attachments. Send when they are ready.");
            self.load_forward(cx);
            cx.notify();
            return;
        }
        let mail = self.outgoing(cx);
        if mail.to.is_empty() && mail.cc.is_empty() && mail.bcc.is_empty() {
            self.problem = Some("Add a recipient");
            window.focus(&self.to.focus_handle(cx));
            cx.notify();
            return;
        }
        if mail.to.iter().chain(&mail.cc).chain(&mail.bcc).any(|a| !lagom_core::contacts::valid_recipient(a)) {
            self.problem = Some("A recipient is not an email address");
            window.focus(&self.to.focus_handle(cx));
            cx.notify();
            return;
        }
        if !self.save(cx) { return; }
        if let Some((store, account)) = &self.store {
            let ready = chrono::Local::now().timestamp_millis() + UNDO_WINDOW.as_millis() as i64;
            if store.enqueue(account, &mail, ready).is_err() {
                self.problem = Some("Could not save the message for sending.");
                cx.notify();
                return;
            }
        }
        self.sync_draft(cx);
        self.problem = None;
        self.phase = Phase::Sent;
        self.keep = false;
        // Off the fading fields. The main window takes focus on `Sending`, so inbox keys work
        // during the Undo window and its ⌘Z undoes this send first.
        window.focus(&self.focus);
        // Replacing the task cancels an older timer.
        self.slid_out = false;
        self._dismiss = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLIDE).await;
            this.update(cx, |this, cx| {
                this.slid_out = true;
                cx.notify();
            })
            .ok();
            cx.background_executor().timer(UNDO_WINDOW - SLIDE).await;
            this.update(cx, |this, cx| {
                cx.emit(ComposeEvent::Send(this.message_id.clone()));
                this.set(Phase::Gone, cx);
            })
            .ok();
        }));
        cx.emit(ComposeEvent::Sending);
        cx.notify();
    }

    pub fn undoable(&self) -> bool {
        self.phase == Phase::Sent
    }

    /// Undo send. False once the window has passed.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.phase != Phase::Sent {
            return false;
        }
        if let Some((store, _)) = &self.store {
            match store.undo_send(&self.message_id) {
                Ok(true) => {},
                Ok(false) => return false,
                Err(_) => {
                    self.problem = Some("Could not undo send. Check local storage.");
                    cx.notify();
                    return false;
                }
            }
        }
        self._dismiss = None;
        self.set(Phase::Restored, cx);
        cx.emit(ComposeEvent::Restored);
        window.focus(&self.body.focus_handle(cx));
        true
    }

    /// The sheet blocks the inbox. After Send it only shows the Undo toast.
    pub fn is_modal(&self) -> bool {
        matches!(self.phase, Phase::Open | Phase::Restored)
    }

    /// The faded sheet keeps its hitboxes while Sent, so Discard must not act then.
    fn discard(&mut self, cx: &mut Context<Self>) {
        self._save_delay = None;
        self.save_again = false;
        if self.phase != Phase::Sent {
            if let Some((store, _)) = &self.store {
                if store.delete_draft(&self.message_id).is_err() {
                    self.problem = Some("Could not delete draft. Check local storage.");
                    cx.notify();
                    return;
                }
            }
            self.sync_draft(cx);
            self.keep = false;
            self.set(Phase::Gone, cx);
        }
    }

    /// Esc: the sheet goes, the draft stays.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == Phase::Sent {
            return;
        }
        if !self.save(cx) { return; }
        self.sync_draft(cx);
        self.refocus = self.focused_field(window, cx).map(|i| self.fields()[i].focus_handle(cx));
        self.keep = true;
        self.set(Phase::Gone, cx);
    }

    pub(crate) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_modal() { return false; }
        if self.outgoing(cx) != self.opened {
            self.close(window, cx);
            return self.phase == Phase::Gone;
        }
        if self.saved_before_open {
            // A pending autosave may still need to replace an edit that was undone before closing.
            self.keep = true;
            self.set(Phase::Gone, cx);
        } else {
            // persist seeds autosave's revision; an untouched new sheet must not leave that draft behind.
            self.discard(cx);
        }
        false
    }

    fn fields(&self) -> [&Entity<TextInput>; 5] {
        [&self.to, &self.cc, &self.subject, &self.body, &self.bcc]
    }

    /// 0 To, 1 Cc, 2 Subject, 3 Body, 4 Bcc.
    pub(crate) fn focused_field(&self, window: &Window, cx: &gpui::App) -> Option<usize> {
        self.fields().iter().position(|f| f.focus_handle(cx).is_focused(window))
    }

    #[cfg(test)]
    pub(crate) fn quote_open(&self) -> bool {
        self.quote_open
    }

    #[cfg(test)]
    pub(crate) fn body_text(&self, cx: &gpui::App) -> String {
        self.body.read(cx).text().to_string()
    }

    fn set(&mut self, phase: Phase, cx: &mut Context<Self>) {
        self.phase = phase;
        // A sheet that is not up may not draw again: its native web view must not stay on screen.
        if !self.is_modal() { self.web.hide(); }
        // A reopened draft or an undone send shows its quote again, though it was hidden.
        else { self.quote_open = self.quoted.is_some(); self.signature_open &= !self.quote_open; }
        if phase == Phase::Gone {
            cx.emit(gpui::DismissEvent);
        }
        cx.notify();
    }

    /// The quiet "··· Hide quoted message" row under the editor: hides or shows the quote in place,
    /// and beside it "··· HTML signature" while the body holds the signature block unedited.
    /// Tab reaches them after the body; Enter or Space presses them.
    fn preview_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let toggle = |id: &'static str, label: &'static str| crate::settings::stop(t, pressable(div().id(id), t, false))
            .debug_selector(move || id.into())
            .flex().items_center().gap(px(8.)).h(px(28.)).px(px(8.)).rounded(px(radius::CONTROL))
            .cursor_pointer()
            .child(mono("···", t.ink2))
            .child(div().text_size(px(size::SMALL)).text_color(t.ink2).child(label));
        div().flex().flex_shrink_0().items_center().gap(px(4.)).h(px(36.)).px(px(20.))
            .when(self.quoted.is_some(), |d| d.child(toggle("quote-toggle", if self.quote_open { "Hide quoted message" } else { "Quoted message" })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_quote(cx)))))
            .when(self.signature_intact, |d| d.child(toggle("signature-toggle", if self.signature_open { "Hide HTML signature" } else { "HTML signature" })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_signature(cx)))))
    }

    /// What the frame under the editor shows: the quote (0) or the signature (1), with the text
    /// that stands in where no HTML view runs.
    fn preview(&self) -> Option<(usize, &crate::mail::Mail, &str)> {
        if self.quote_open { return self.quote_mail.as_ref().zip(self.quoted.as_ref()).map(|(m, q)| (2 * self.quote_gen, m, q.text.as_str())); }
        self.signature.as_ref().filter(|_| self.signature_open).map(|(shown, m)| (2 * self.signature_gen + 1, m, shown.as_str()))
    }

    /// The quote or the signature, read-only, drawn as the reading pane draws mail: the web view
    /// (macOS, Windows), GPUI's safe subset (Linux), or the text where neither runs.
    fn preview_frame(&self) -> Option<gpui::AnyElement> {
        let (t, (which, m, text)) = (&self.theme, self.preview()?);
        let web = crate::main_window::html::supported() && !self.web.failed;
        // A signature is a few lines: its frame fits the measured document, within bounds.
        let height = if which % 2 == 0 { 280. } else if web { self.web.height().unwrap_or(120.).clamp(40., 240.) + 2. } else { 120. };
        let frame = div().h(px(height)).flex_shrink_0().mx(px(24.)).mb(px(12.)).rounded(px(radius::CONTROL))
            .border_1().border_color(t.line).overflow_hidden()
            .debug_selector(move || if which % 2 == 0 { "quote-preview".into() } else { "signature-preview".into() });
        Some(if web {
            frame.child(self.web.surface(px(0.), px(0.))).into_any_element()
        } else {
            let body = div().id("quote-text").size_full().overflow_y_scroll().p(px(12.)).flex().flex_col().gap(px(8.))
                .text_size(px(size::SNIPPET)).text_color(t.ink2);
            frame.child(match &m.rich {
                Some(rich) => body.children(rich.view(m, t)),
                None => body.children(text.lines().map(|line| div().child(line.to_owned()))),
            }).into_any_element()
        })
    }

    /// Before a frame: the open quote or signature in its web view; a closed one hides it.
    fn web_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.preview().filter(|_| self.is_modal()).map(|(which, m, _)| (which, m.clone()));
        // No web view until a quote first opens: kept drafts each hold a sheet.
        if want.is_none() && !self.web_used { return; }
        self.web_used = true;
        let theme = self.theme;
        // A signature keeps its own colours: its preview shows how it looks to others.
        self.web.quote = want.as_ref().is_some_and(|(which, _)| which % 2 == 0);
        self.web.frame(want.as_ref().map(|(which, m)| (*which, m)), &theme, false, window, cx);
    }

    /// Submit and draft commands bubble up from the focused field.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let (cmd, shift) = (k.modifiers.platform, k.modifiers.shift);
        match k.key.as_str() {
            "escape" => self.close(window, cx),
            "enter" if crate::shortcuts::submit().matches(k) => self.send(window, cx),
            "backspace" if cmd => self.discard(cx),
            "c" if cmd && shift => self.add_cc(window, cx),
            // The fields bind Tab themselves; this moves on from the quote's toggle.
            "tab" if shift => window.focus_prev(),
            "tab" => window.focus_next(),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn sheet(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let field = |label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .min_h(px(48.))
                .border_b_1()
                .border_color(t.line)
                .child(mono(label, t.ink2).w(px(64.)).flex_shrink_0())
        };
        let grow = |input: &Entity<TextInput>| div().flex_1().min_w(px(0.)).child(input.clone());

        div()
            .id("compose-sheet")
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.import_paths(paths.paths(), window, cx)))
            .w(px(800.))
            // Inside a short window, with a margin below. In pixels: a relative max height leaves the body without a definite height.
            .h(px((if self.quote_open { 760_f32 } else if self.signature_open { 640. } else { 560. }).min(f32::from(window.viewport_size().height) - SHEET_TOP - 16.)))
            .flex()
            .flex_col()
            .bg(t.raised)
            .border_1()
            .border_color(t.line)
            .rounded(px(radius::PANEL))
            .overflow_hidden()
            // The fading sheet keeps its hitboxes: a click must not refocus a field and take ⌘Z.
            .when(self.phase == Phase::Sent, |d| d.capture_any_mouse_down(|_, _, cx| cx.stop_propagation()))
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(8.))
                    .pr(px(16.))
                    .border_b_1()
                    .border_color(t.line)
                    // Close keeps a changed draft: the Close Window path, which drops an untouched new sheet.
                    .child(
                        icon_button(t, "compose-close", "icons/close.svg", crate::shortcuts::tip("Close", "secondary-w"))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::main_window::CloseWindow), cx)),
                    )
                    .child(sheet_title(if self.reply.is_some() { "Reply" } else { "New message" })),
            )
            // The fields, body and quote scroll between the fixed header and footer, so a short window clips neither.
            // The quote's web view hands a wheel at its document's edge to this handle.
            .child(div().id("compose-scroll").flex_1().min_h(px(0.)).flex().flex_col().overflow_y_scroll().track_scroll(&self.web.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .px(px(24.))
                    .child(field("From").child(self.from.clone()))
                    .child(field("To").child(self.address_field(0, window, cx)).when(!self.show_cc, |d| {
                        d.child(
                            icon_button(t, "add-cc", "icons/cc.svg", "Add Cc")
                                .on_click(cx.listener(|this, _, window, cx| this.add_cc(window, cx))),
                        )
                    }))
                    .when(self.show_cc, |d| d.child(field("Cc").child(self.address_field(1, window, cx))))
                    .when(self.show_bcc, |d| d.child(field("Bcc").child(grow(&self.bcc))))
                    .child(field("Subject").child(grow(&self.subject).font_weight(FontWeight::SEMIBOLD))),
            )
            .when(self.forward_source.is_some() || !self.attachments.is_empty(), |d| d.child(
                div().flex_shrink_0().px(px(16.)).py(px(6.)).text_size(px(size::SMALL)).child(
                    if self.forward_source.is_some() { "Loading attachments…".to_string() }
                    else { self.attachments.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>().join(", ") }
                )))
            .child(
                div()
                    .flex_1()
                    // Four lines stay open to write in; past that the sheet scrolls.
                    .min_h(px(120.))
                    .px(px(24.))
                    .py(px(20.))
                    .text_size(px(size::BODY))
                    .line_height(relative(READING_LEADING))
                    // The margin around the text is part of the field.
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                        this.focus_body(window, cx);
                        window.prevent_default();
                    }))
                    .child(self.body.clone()),
            )
            .when(self.quoted.is_some() || self.signature_intact, |d| d.child(self.preview_row(cx)))
            .children(self.preview_frame()))
            .child(
                div()
                    .h(px(64.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(24.))
                    .border_t_1()
                    .border_color(t.line)
                    // Discard deletes at once, so it sits at the far left: away from Close and from Send.
                    .child(
                        button(t, "Discard draft", None).ml(px(-12.))
                            .text_color(t.danger)
                            .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(match self.problem {
                        Some(p) => div().text_size(px(size::SNIPPET)).text_color(t.danger).child(p),
                        None => mono(
                            match self.words {
                                1 => "1 word".to_string(),
                                n => format!("{n} words"),
                            },
                            t.ink2,
                        ),
                    }))
                    // shortcut: Attach and Send later are left out until the core supports them.
                    .child(
                        button(t, "Send", Some(t.accent))
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }

}

/// Where toasts stack: bottom-centre of the element it is placed in, `bottom` px up.
pub(crate) fn toast_layer(bottom: f32) -> Div {
    div().absolute().bottom(px(bottom)).left_0().right_0().flex().flex_col().items_center().gap(px(8.))
}

/// A toast: a label and, optionally, an Undo button. Put it in a `toast_layer`.
pub(crate) fn toast(t: &Theme, label: impl Into<gpui::SharedString>, undo: Option<gpui::AnyElement>) -> impl IntoElement {
    let label = label.into();
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .h(px(40.))
        .max_w_full()
        .pl(px(14.))
        .pr(px(if undo.is_some() { 6. } else { 14. }))
        .bg(t.raised)
        .border_1()
        .border_color(t.line)
        .rounded(px(radius::PANEL))
        .shadow_lg()
        .font_weight(FontWeight::MEDIUM)
        .child(div().flex_1().min_w(px(0.)).line_clamp(1).text_ellipsis().child(label))
        .children(undo)
        .with_animation("toast-in", Animation::new(crate::theme::motion::TOAST), |d, v| {
            d.opacity(ease_out_quint()(v)).relative().top(px(crate::motion::travel(8.) * (1. - spring(v))))
        })
}

impl gpui::EventEmitter<gpui::DismissEvent> for Compose {}

impl WebHost for Compose {
    fn web(&mut self) -> &mut Web { &mut self.web }
    fn keys(&self) -> FocusHandle { self.focus.clone() }
    // The quote is not a message to act on: mail keys in its web view do nothing.
    fn new_task(&mut self, _: &mut Context<Self>) {}
    fn mail_action(&mut self, _: crate::command_palette::Run, _: &mut Window, _: &mut Context<Self>) {}
    fn hints(&mut self, _: bool, _: bool, _: bool, _: &mut Context<Self>) {}
    // The quote and the signature scroll inside short boxes: the sheet stays where it is.
    fn moved(&mut self, _: f32, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for Compose {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.phase == Phase::Gone {
            return div();
        }
        // Read each frame: a draft kept away, reopened or restored by Undo follows a change made in Settings meanwhile.
        self.theme = Theme::for_appearance(window.appearance(), DEFAULT_ACCENT);
        self.web_frame(window, cx);
        let t = self.theme;
        // A light veil, as AppKit sheets barely dim the window behind them.
        let scrim = Rgba { a: 0.12, ..gpui::rgb(0x000000) };
        let layer = sheet_layer().bg(scrim)
            // A click beside the fields closes the suggestions and leaves the caret where it is.
            .when(self.is_modal(), |d| d.on_any_mouse_down(cx.listener(|this, _, window, cx| {
                if window.default_prevented() { return; }
                window.prevent_default();
                this.addresses.matches.clear();
                cx.notify();
            })))
            .child(self.sheet(window, cx));
        // The top edge is pinned, so the layer itself rises.
        let out = |d: Div, v: f32| d.opacity(1. - v).top(px(-crate::motion::travel(80.) * v));
        let layer = match self.phase {
            // Leaving: ease-out, as a spring would bounce a sheet that is on its way off screen.
            Phase::Sent => layer.with_animation("compose-out", Animation::new(SLIDE).with_easing(ease_out_quint()), out).into_any_element(),
            // Arriving (open, or back after Undo): rises 12 px into place on a spring and fades in.
            Phase::Open | Phase::Restored => layer
                .with_animation(if self.phase == Phase::Open { "compose-open" } else { "compose-in" }, Animation::new(SLIDE), |d, v| {
                    d.opacity(ease_out_quint()(v)).mt(px(crate::motion::travel(12.) * (1. - spring(v))))
                })
                .into_any_element(),
            Phase::Gone => layer.into_any_element(),
        };
        // Once the sheet has slid out, its invisible hitboxes must not catch inbox clicks.
        let layer = (!(self.phase == Phase::Sent && self.slid_out)).then_some(layer);

        div()
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            // The main window's own listener does not see a click on the sheet above it.
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.web.unfocus()))
            .on_key_down(cx.listener(Self::on_key))
            // A focused field takes ⌘Z first. After Send the inbox has focus and routes ⌘Z here.
            .on_action(cx.listener(|this, _: &crate::main_window::Undo, window, cx| {
                this.undo(window, cx);
            }))
            // Block clicks to the inbox while the sheet is up; after Send the inbox is usable again.
            .when(self.phase != Phase::Sent, |d| d.occlude())
            .text_color(t.ink)
            .font_family(font::ui())
            .text_size(px(size::BASE))
            .children(layer)
            // The "Sending" toast after Send is the main window's, placed over the reading pane.
            .when_some(self.import_error.filter(|_| self.is_modal()), |d, message| d.child(toast_layer(24.).child(toast(&t, message, None))))
    }
}

fn markdown_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn read_file(path: &Path) -> Result<String, &'static str> {
    if !markdown_path(path) && !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("txt")) {
        return Err("Choose a .md, .markdown or .txt file");
    }
    const LIMIT: u64 = 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|_| "Could not open the file")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) { return Err("Choose a regular text file"); }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|_| "Could not read the file")?;
    if bytes.len() as u64 > LIMIT { return Err("The file is larger than 1 MB"); }
    String::from_utf8(bytes).map_err(|_| "Choose a text file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<Compose>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::text_input::bind_keys(cx);
            cx.bind_keys([gpui::KeyBinding::new("secondary-z", crate::main_window::Undo, Some("TextInput"))]);
        });
        cx.add_window_view(|window, cx| Compose::new("a@example.com", "b@example.com", "", Some((None, vec![])), window, cx))
    }

    /// A key window, so the body has focus as it would on screen: the format bar needs it.
    fn open_active(cx: &mut TestAppContext) -> (Entity<Compose>, &mut VisualTestContext) {
        let (view, cx) = open(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn a_short_window_keeps_send_and_discard_on_screen(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let body = (0..60).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
        view.update(cx, |v, cx| {
            v.initialize("cc@example.com", "bcc@example.com", &body, None, cx);
            v.set_quote(Some(lagom_core::compose::Quoted { text: "Quoted".into(), html: "<p>Quoted</p>".into() }), cx);
        });
        cx.simulate_resize(gpui::size(px(1024.), px(crate::main_window::MIN_WINDOW.1)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        for button in ["Send", "Discard draft"] {
            let at = cx.debug_bounds(button).unwrap_or_else(|| panic!("{button} not shown"));
            assert!(at.top() >= px(0.) && at.bottom() <= px(crate::main_window::MIN_WINDOW.1), "{button} outside the window: {at:?}");
        }
    }

    #[gpui::test]
    fn a_click_beside_the_text_keeps_the_caret(cx: &mut TestAppContext) {
        let (view, cx) = open_active(cx);
        view.update(cx, |v, cx| v.set_quote(Some(lagom_core::compose::Quoted { text: "Quoted".into(), html: "<p>Quoted</p>".into() }), cx));
        cx.run_until_parked();
        let toggle = cx.debug_bounds("quote-toggle").unwrap();
        let footer = cx.debug_bounds("Discard draft").unwrap();
        for at in [gpui::point(toggle.right() + px(200.), toggle.top() - px(10.)), gpui::point(footer.right() + px(200.), footer.center().y)] {
            cx.simulate_click(at, gpui::Modifiers::default());
            let field = view.update_in(cx, |v, window, cx| v.focused_field(window, cx));
            assert_eq!(field, Some(3), "the body keeps the keys after a click at {at:?}");
        }
    }

    #[gpui::test]
    fn word_counter_excludes_quotes_and_signature(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        for (text, count) in [
            ("Thanks for this\n\n> On yesterday, sender wrote:\n> many quoted words\n>\n> more", 3),
            ("Thanks again\n\n-- \nTeam signature\n\n> Original message", 2),
            ("> Original\nMy inline reply\n  > Nested quote\nMore text", 5),
            ("> -- \n> Quoted signature\nStill my reply\r\n-- \r\nMy signature", 3),
            ("A -- separator is prose", 5),
            ("", 0),
        ] {
            view.update(cx, |v, cx| v.initialize("", "", text, None, cx));
            assert_eq!(view.read_with(cx, |v, _| v.words), count, "{text:?}");
        }
    }

    #[gpui::test]
    fn html_signature_previews_while_its_block_is_unedited(cx: &mut TestAppContext) {
        let (view, cx) = open_active(cx);
        let html = "<table><tr><td><b>Alex</b></td><td><a href=“https://example.com”>example.com</a></td></tr></table>";
        view.update(cx, |v, cx| {
            v.set_signature(Some(html));
            v.initialize("", "", &format!("\n\n-- \n{}", lagom_core::compose::signature_text(html)), None, cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.signature_intact && !v.signature_open), "closed until asked for");
        assert!(cx.debug_bounds("signature-toggle").is_some() && cx.debug_bounds("quote-toggle").is_none());
        view.update(cx, |v, cx| v.toggle_signature(cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let (which, m, _) = v.preview().unwrap();
            assert!(which % 2 == 1 && m.remote && m.html.as_deref().unwrap().contains("<a href=\"https://example.com\">"));
        });
        // An edited block goes out as written: no preview of HTML that is not sent.
        view.update(cx, |v, cx| v.initialize("", "", &format!("\n\n-- \n{}.", lagom_core::compose::signature_text(html)), None, cx));
        assert!(view.read_with(cx, |v, _| !v.signature_intact && !v.signature_open && v.preview().is_none()));
        // A Markdown signature has nothing to preview.
        view.update(cx, |v, cx| { v.set_signature(None); v.initialize("", "", &format!("\n\n-- \n{}", lagom_core::compose::signature_text(html)), None, cx); });
        assert!(view.read_with(cx, |v, _| !v.signature_intact));
    }

    #[gpui::test]
    fn quote_preview_drops_the_images_send_drops(cx: &mut TestAppContext) {
        use base64::Engine;
        let (view, cx) = open(cx);
        let image = |mb: usize, fill: u8| { let mut data = vec![fill; mb << 20]; data[..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
            format!("<img src=\"data:image/png;base64,{}\">", base64::engine::general_purpose::STANDARD.encode(data)) };
        let signature = format!("{}<b>Alex</b>", image(2, 1));
        let quoted = lagom_core::compose::Quoted { text: "> Ready".into(), html: format!("<p>Ready</p>{}", image(6, 2)) };
        let shows_image = |view: &Entity<Compose>, cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.quote_mail.as_ref().unwrap().html.as_deref().unwrap().contains("data:image"));
        view.update(cx, |v, cx| {
            v.set_quote(Some(quoted), cx);
            v.set_signature(Some(&signature));
            v.initialize("", "", "\n\n-- \nAlex", None, cx);
        });
        assert!(!shows_image(&view, cx), "beside the signature's image the quote's goes, as at send");
        // An edited block sends no signature images: the quote keeps its own.
        view.update(cx, |v, cx| v.initialize("", "", "\n\n-- \nAlex K", None, cx));
        assert!(shows_image(&view, cx));
    }

    #[gpui::test]
    fn word_delete_keeps_the_draft_and_submit_sends(cx: &mut TestAppContext) {
        let (view, cx) = open_active(cx);
        cx.simulate_input("keep remove");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "alt-backspace" } else { "ctrl-backspace" });
        assert!(view.read_with(cx, |v, _| v.is_modal()));
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "keep ");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "ctrl-enter" } else { "cmd-enter" });
        assert!(view.read_with(cx, |v, _| v.is_modal() && !v.undoable()));
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
        assert!(view.read_with(cx, |v, _| v.undoable()));
    }

    #[gpui::test]
    fn bold_and_italic_wrap_toggle_and_undo(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_input("Hej Åsa");
        cx.simulate_keystrokes("secondary-a secondary-b");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "**Hej Åsa**");
        cx.simulate_keystrokes("secondary-b");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "Hej Åsa");
        cx.simulate_keystrokes("secondary-i");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "_Hej Åsa_");
        cx.simulate_keystrokes("secondary-i right secondary-b");
        cx.simulate_input("fet");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "Hej Åsa**fet**");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "Hej Åsa****");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "Hej Åsa");
    }

    /// Clicks a format bar button, after one more frame so the bar is laid out over the selection.
    fn click_bar(cx: &mut VisualTestContext, button: &'static str) {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let at = cx.debug_bounds(button).unwrap_or_else(|| panic!("{button} not shown")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
    }

    #[gpui::test]
    fn format_bar_does_what_the_shortcuts_do(cx: &mut TestAppContext) {
        for (button, keys) in [
            ("format-bold", "secondary-b"),
            ("format-italic", "secondary-i"),
            ("format-bullets", "secondary-shift-8"),
            ("format-numbers", "secondary-shift-7"),
        ] {
            let (view, cx) = open_active(cx);
            cx.simulate_input("Hej Åsa\nrad två");
            cx.simulate_keystrokes(&format!("secondary-a {keys}"));
            let by_key = view.read_with(cx, |v, cx| v.body_text(cx));
            let (view, cx) = open_active(cx);
            cx.simulate_input("Hej Åsa\nrad två");
            cx.simulate_keystrokes("secondary-a");
            click_bar(cx, button);
            assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), by_key, "{button}");
        }
    }

    #[gpui::test]
    fn format_bar_toggles_bold_off_and_links_the_selection(cx: &mut TestAppContext) {
        let (view, cx) = open_active(cx);
        cx.simulate_input("Hej Åsa");
        cx.simulate_keystrokes("secondary-a");
        click_bar(cx, "format-bold");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "**Hej Åsa**");
        // The selection stays on the text, so a second click removes the markers.
        click_bar(cx, "format-bold");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "Hej Åsa");
        click_bar(cx, "format-link");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "[Hej Åsa](https://)");
        // The URL is selected: a paste or typing replaces it.
        cx.simulate_input("https://example.com");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "[Hej Åsa](https://example.com)");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "[Hej Åsa](https://)");
    }

    #[gpui::test]
    fn escape_closes_the_format_bar_before_the_sheet(cx: &mut TestAppContext) {
        let (view, cx) = open_active(cx);
        cx.simulate_input("Hej");
        cx.simulate_keystrokes("secondary-a");
        click_bar(cx, "format-italic");
        // The first Esc closes only the bar; the sheet stays open.
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |v, _| v.keeps_draft()));
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.keeps_draft()));
    }

    #[gpui::test]
    fn enter_continues_and_ends_lists(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        for (source, after) in [("- ett", "- ett\n- "), ("* ett", "* ett\n* "), ("9. nio", "9. nio\n10. "), ("  - nästlad", "  - nästlad\n  - ")] {
            view.update(cx, |v, cx| v.body.update(cx, |body, cx| body.set_text(source, cx)));
            cx.simulate_keystrokes("enter");
            assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), after);
            cx.simulate_keystrokes("enter");
            assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), format!("{source}\n"));
        }
    }

    #[gpui::test]
    fn list_shortcuts_toggle_selected_lines(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_input("ett\ntvå");
        cx.simulate_keystrokes("secondary-a secondary-shift-8");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "- ett\n- två");
        cx.simulate_keystrokes("secondary-shift-7");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "1. ett\n2. två");
        cx.simulate_keystrokes("secondary-shift-7");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "ett\ntvå");
    }

    #[gpui::test]
    fn markdown_heading_fills_only_an_empty_subject_and_body(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| v.insert_file_text(Path::new("brev.md"), "# Hälsningar\r\n\r\n**Hej**", cx));
        assert_eq!(view.read_with(cx, |v, cx| v.outgoing(cx).subject), "Hälsningar");
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "\n**Hej**");
        for (subject, body, path) in [("Befintligt", "", "brev.md"), ("", "text", "brev.md"), ("", "", "brev.txt")] {
            view.update(cx, |v, cx| {
                v.subject.update(cx, |input, cx| input.set_text(subject, cx));
                v.body.update(cx, |input, cx| input.set_text(body, cx));
                v.insert_file_text(Path::new(path), "# Rubrik\ntext", cx);
            });
            assert_eq!(view.read_with(cx, |v, cx| v.outgoing(cx).subject), subject);
            assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), format!("{body}# Rubrik\ntext"));
        }
        view.update(cx, |v, cx| {
            v.body.update(cx, |input, cx| { input.set_text("före efter", cx); input.select(6..6, cx); });
            v.insert_file_text(Path::new("brev.markdown"), "mitten ", cx);
        });
        assert_eq!(view.read_with(cx, |v, cx| v.body_text(cx)), "före mitten efter");
    }

    #[test]
    fn file_import_checks_extension_size_and_utf8() {
        let dir = std::env::temp_dir().join(format!("lagom-markdown-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mail.MD");
        std::fs::write(&path, "# Hälsningar").unwrap();
        assert_eq!(read_file(&path).unwrap(), "# Hälsningar");
        assert!(read_file(&dir.join("missing.txt")).is_err());
        assert!(read_file(&dir.join("image.png")).is_err());
        std::fs::write(&path, [0xff]).unwrap();
        assert_eq!(read_file(&path).unwrap_err(), "Choose a text file");
        std::fs::write(&path, vec![b'a'; 1024 * 1024]).unwrap();
        assert_eq!(read_file(&path).unwrap().len(), 1024 * 1024);
        std::fs::write(&path, vec![b'a'; 1024 * 1024 + 1]).unwrap();
        assert!(read_file(&path).unwrap_err().contains("1 MB"));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
