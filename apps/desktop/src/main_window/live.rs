//! The window's side of real mail: store reads, worker events, optimistic moves and their undo.
//! The UI reads mail and commits compose edits locally; it never waits on the network.

use super::*;
use zeroize::Zeroizing;

/// What an in-flight worker command needs when it finishes.
enum Op {
    /// Store identity survives account switches while the command is in flight.
    Move(i64),
    Read { account: String, store: i64 },
    /// Undo of a move: on failure only a message.
    Undo(i64),
    EmptyTrash(String),
    CreateFolder { account: String, name: String },
}

/// A jump's next step once its message is selected: the move palette, or a popout's move.
/// It needs the window, which a read's completion does not have, so it runs deferred.
pub(super) struct Then(gpui::WindowHandle<MainWindow>, Box<Step>);

type Step = dyn FnOnce(&mut MainWindow, &mut Window, &mut Context<MainWindow>);

impl Then {
    pub(super) fn new(window: &Window, f: impl FnOnce(&mut MainWindow, &mut Window, &mut Context<MainWindow>) + 'static) -> Option<Self> {
        Some(Self(window.window_handle().downcast()?, Box::new(f)))
    }
}

pub struct Live {
    pub(super) bridge: Bridge,
    pub(super) store: Rc<Store>,
    pub(super) accounts: Vec<Account>,
    pub(super) current: usize,
    sync: HashMap<String, SyncState>,
    /// A sync that started after a finished one: when, and that finish, shown until `CALM` passes.
    quiet: HashMap<String, (std::time::Instant, i64)>,
    ops: HashMap<u64, Op>,
    next_op: Rc<std::cell::Cell<u64>>,
    pending: Rc<std::cell::RefCell<HashMap<u64, Option<String>>>>,
    /// The current list still needs a successful store read.
    stale: bool,
    /// Rows per list read. Grows when the selection nears the end.
    limit: u32,
    more: bool,
    /// The ⌘K hit on screen: loaded even past `limit`, until another list opens.
    pub(super) pin: Option<i64>,
    /// The ⌘K hit to select once the next store read runs (it waits while moves are in flight).
    want: Option<(i64, Option<Then>)>,
    /// A jump that waits for a read of its account from generation `.0` on: the folder lookup
    /// needs that account's folders, read after the message was found.
    jump: Option<(u64, i64, Option<Then>)>,
    notification_target: Option<crate::notifications::Target>,
    task_target: Option<i64>,
    move_target: Option<i64>,
    /// Store ids marked read here, until the server confirms.
    seen: HashSet<i64>,
    pub(super) failed: Vec<lagom_core::outbox::Pending>,
    /// Wakes the window when the next message on Later is due.
    due: Option<(i64, Task<()>)>,
    /// Generation of the newest list read request, and of the snapshot on screen.
    reads: u64,
    shown: u64,
    /// The list read in flight, at most one.
    read: Option<Task<()>>,
}

/// What a list read asks for. A result for another key belongs to a list no longer on screen.
#[derive(Clone, PartialEq)]
struct ReadKey {
    account: String,
    filter: Option<String>,
    view: mail::View,
    limit: u32,
    group: bool,
    pin: Option<i64>,
}

impl ReadKey {
    fn list(&self) -> (String, Option<String>, mail::View) {
        (self.account.clone(), self.filter.clone(), self.view)
    }
}

/// The body of a message whose text is still being read.
pub(super) const LOADING: &str = "Loading message…";

/// Rows per page of a list.
const PAGE: u32 = 200;

fn now() -> i64 {
    chrono::Local::now().timestamp()
}

/// The toast after the worker tried to send.
pub(super) fn sent_note(delivery: Delivery, error: Option<String>) -> String {
    match (delivery, error) {
        (Delivery::Sent, None) => "Sent".into(),
        (Delivery::Sent, Some(e)) => format!("Sent. {e}. lagom tries to save the Sent copy again later."),
        (Delivery::Maybe, _) => "Delivery uncertain. Kept in outbox; choose Send again or Edit draft.".into(),
        (Delivery::NotSent, e) => format!("Kept in outbox: {}. See send status for retry or editing.", e.unwrap_or_default()),
    }
}

// Closing a window must not recover or replace an in-flight mail worker.
struct Mail {
    store: Rc<Store>,
    bridge: Bridge,
    next_op: Rc<std::cell::Cell<u64>>,
    // Destructive actions must wait for commands issued by a window that has since closed.
    // Keep the Empty Trash account so its guard and cleanup survive reopening too.
    pending: Rc<std::cell::RefCell<HashMap<u64, Option<String>>>>,
    _events: Task<()>,
}

impl gpui::Global for Mail {}

impl Mail {
    fn start(store: Store, cx: &mut App) {
        let (ready, session) = tokio::sync::oneshot::channel();
        let (bridge, mut events) = crate::sync::start(store.path().to_owned(), ready);
        let task = cx.spawn(async move |cx| {
            let mut session = session.await.ok().flatten();
            cx.update(|cx| {
                let server = {
                    let mail = cx.global::<Self>();
                    crate::agent::Server::start(mail.store.path(), mail.bridge.clone())
                };
                #[cfg(windows)]
                {
                    let mut status = server.bind_failed.clone();
                    cx.spawn(async move |cx| {
                        while status.changed().await.is_ok() {
                            let failed = *status.borrow_and_update();
                            if cx.update(|cx| {
                                cx.set_global(crate::settings::agents::PipeBindFailed(failed));
                                cx.refresh_windows();
                            }).is_err() { break; }
                        }
                    }).detach();
                }
                let mut server = Some(server);
                cx.on_app_quit(move |_| {
                    server.take();
                    session.take();
                    async {}
                }).detach();
            }).ok();
            while let Some(event) = events.recv().await {
                let mut batch = vec![event];
                while let Ok(more) = events.try_recv() { batch.push(more); }
                if cx.update(|cx| Self::dispatch(batch, cx)).is_err() { return; }
            }
            cx.update(|cx| {
                if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<MainWindow>()) {
                    handle.update(cx, |this, _, cx| this.worker_gone(cx)).ok();
                }
            }).ok();
        });
        cx.set_global(Self { store: Rc::new(store), bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: task });
    }

    fn dispatch(events: Vec<Event>, cx: &mut App) {
        // The review demo is no live window: agent requests wait and finished ops clear, as with none.
        let live = cx.windows().into_iter().find_map(|w| w.downcast::<MainWindow>()).filter(|h| h.read(cx).is_ok_and(|v| v.live.is_some()));
        if let Some(handle) = live {
            handle.update(cx, |this, window, cx| this.on_events(events, window, cx)).ok();
        } else {
            let messages = events.into_iter().filter_map(|event| match event {
                Event::AgentConfirm(sheet) => {
                    let mut waiting = std::mem::take(cx.default_global::<crate::agent::confirm::Waiting>());
                    let added = waiting.push(sheet, cx.default_global::<crate::agent::confirm::Denials>());
                    cx.set_global(waiting);
                    if added {
                        cx.global_mut::<crate::notifications::State>().service.agent_waiting();
                    }
                    None
                }
                Event::NewMail(messages) => Some(messages),
                Event::Op { op, .. } => {
                    cx.global::<Self>().pending.borrow_mut().remove(&op);
                    None
                }
                _ => None,
            }).flatten().collect();
            notify_without_window(messages, cx);
        }
    }
}

/// The store-review demo's flag, next to the store: the demo opens again at each launch until it is removed.
pub(crate) fn review_marker(cx: &App) -> Option<std::path::PathBuf> {
    cx.try_global::<Mail>().map_or_else(Store::default_path, |m| Ok(m.store.path().to_path_buf())).ok().map(|p| p.with_file_name("review-demo"))
}

/// The store-review demo is on: its flag exists and the store has no account. An account added outside the
/// demo (lagom-cli, or a sign-in that finished during it) wins, and the flag goes.
/// A store it cannot read opens live mail, which shows the error, and keeps the flag for the next try.
pub(crate) fn review_demo_on(cx: &App) -> bool {
    let Some(flag) = review_marker(cx).filter(|p| p.exists()) else { return false };
    // Read-only before the store is open: `Store::open` migrates and cleans up credentials.
    let has_accounts = match cx.try_global::<Mail>() {
        Some(mail) => mail.store.accounts().map(|a| !a.is_empty()).ok(),
        None => Store::default_path().and_then(|path| Store::has_accounts(&path)).ok(),
    };
    match has_accounts {
        Some(false) => true,
        Some(true) => { std::fs::remove_file(&flag).ok(); false }
        None => false,
    }
}

pub(crate) fn notify_without_window(messages: Vec<lagom_core::store::MessageSummary>, cx: &mut App) {
    if messages.is_empty() { return; }
    let Some(mail) = cx.try_global::<Mail>() else { return };
    let store = mail.store.clone();
    match panes::Writes::load(&store.path().with_file_name("window.json"), 1440., cx) {
        Ok(panes) if panes.notifications => show_mail(&store, messages, cx),
        Ok(_) => {},
        Err(error) => eprintln!("Could not read notification preferences: {error}"),
    }
}

fn show_mail(store: &Store, messages: Vec<lagom_core::store::MessageSummary>, cx: &mut App) {
    // Permission prompts and queued events can outlive a read, snooze or move.
    let mut ids = HashSet::new();
    let messages = messages.into_iter().filter_map(|m| {
        if !ids.insert(m.id) { return None; }
        let current = store.message_summary(m.id).ok()?;
        let folder = store.folder(current.folder).ok()?;
        (!current.seen && current.snoozed_until.is_none() && folder.role == lagom_core::store::FolderRole::Inbox)
            .then_some(current)
    }).collect();
    cx.global_mut::<crate::notifications::State>().service.show(messages);
}

impl Live {
    pub fn start(cx: &mut Context<MainWindow>) -> lagom_core::Result<Self> {
        if !cx.has_global::<Mail>() {
            Mail::start(Store::open_default()?, cx);
        }
        let mail = cx.global::<Mail>();
        let store = mail.store.clone();
        Ok(Self {
            bridge: mail.bridge.clone(),
            accounts: store.accounts()?,
            failed: store.failed_outbox()?,
            store,
            current: 0,
            sync: HashMap::new(),
            quiet: HashMap::new(),
            ops: HashMap::new(),
            next_op: mail.next_op.clone(),
            pending: mail.pending.clone(),
            stale: false,
            limit: PAGE,
            more: false,
            pin: None,
            want: None,
            jump: None,
            notification_target: None,
            task_target: None,
            move_target: None,
            seen: HashSet::new(),
            due: None,
            reads: 0,
            shown: 0,
            read: None,
        })
    }

    pub fn account(&self) -> Option<&Account> {
        self.accounts.get(self.current)
    }

    /// Full-text search for ⌘K in the current account: (store id, "Sender · Subject").
    pub fn search(&self) -> Option<crate::command_palette::Search> {
        use lagom_core::store::{FolderRole, MessageSummary};
        let (store, account) = (self.store.clone(), self.account()?.id.clone());
        Some(Rc::new(move |q: &str| {
            let Some(q) = mail::fts_query(q) else { return Vec::new() };
            let folders = store.folder_metadata(&account).unwrap_or_default();
            // The same mail can be in several folders. It shows once: in the inbox first, in Trash or Junk last.
            let rank = |folder| match folders.iter().find(|f| f.id == folder).map(|f| f.role) {
                Some(FolderRole::Inbox) => 0,
                Some(FolderRole::Trash | FolderRole::Junk) => 2,
                _ => 1,
            };
            let mut found: Vec<MessageSummary> = Vec::new();
            // shortcut: copies past the first 100 hits are not compared; group in the store if that shows.
            for m in store.search(&account, &q, now(), 100, 0).unwrap_or_default() {
                // Each comparison is a query: at most four per hit, so many mails under one reused ID stay fast.
                let copy = found.iter_mut().filter(|f| !m.message_id.is_empty() && f.message_id == m.message_id && f.date == m.date)
                    .take(4).find(|f| store.same_stored_message(f.id, m.id).unwrap_or(false));
                match copy {
                    Some(copy) => if rank(m.folder) < rank(copy.folder) { *copy = m },
                    None => found.push(m),
                }
            }
            found.into_iter().take(20)
                .map(|m| (m.id, format!("{} · {}", if m.from_name.is_empty() { &m.from_address } else { &m.from_name }, m.subject)))
                .collect()
        }))
    }

    /// The sync state to draw: a sync shorter than `motion::CALM` keeps the last finished one up,
    /// so a quick sync never flashes "syncing…".
    fn shown_sync(&self, account: &str) -> Option<SyncState> {
        match (self.sync.get(account), self.quiet.get(account)) {
            (Some(SyncState::Syncing), Some(&(since, at))) if since.elapsed() < crate::motion::CALM => Some(SyncState::Synced(at)),
            (state, _) => state.cloned(),
        }
    }

    /// Drops a pending jump to one message and its follow-up.
    pub(super) fn cancel_jump(&mut self) {
        (self.want, self.jump) = (None, None);
    }

    pub(super) fn event_op(&self) -> u64 {
        let id = self.next_op.get() + 1;
        self.next_op.set(id);
        id
    }

    fn op(&mut self, op: Op) -> u64 {
        let id = self.next_op.get() + 1;
        self.next_op.set(id);
        let account = match &op { Op::EmptyTrash(account) => Some(account.clone()), _ => None };
        self.pending.borrow_mut().insert(id, account);
        self.ops.insert(id, op);
        // A read started before this optimistic change must not land, even after it completes.
        // The bump makes its completion read again, also when the op ends without a reload.
        self.shown = self.reads;
        self.reads += 1;
        id
    }
}

impl MainWindow {
    /// The selection's account when it is not the open one. A move to a folder then uses that
    /// account's folders; the list on screen and its undo history stay.
    pub(super) fn move_account(&self) -> Result<Option<String>, String> {
        let members = self.inbox.selected_members();
        let mut accounts = members.iter().map(|&id| &self.inbox.mail[id].account);
        let Some(account) = accounts.next() else { return Ok(None) };
        // shortcut: custom-folder moves use one account at a time, add per-account destinations for mixed selections.
        if accounts.any(|a| a != account) { return Err("Select messages from one account to move to a folder".into()); }
        Ok(self.live.as_ref().and_then(Live::account).filter(|open| open.id != *account).map(|_| account.clone()))
    }

    /// Another account's folders as move targets. They join `inbox.folders` marked gone, so moves
    /// and undo can index them and the sidebar never lists them.
    pub(super) fn other_targets(&mut self, account: &str) -> Result<Vec<(usize, String)>, String> {
        let Some(live) = &self.live else { return Ok(Vec::new()) };
        let mut other = Vec::new();
        folders::merge(&mut other, &live.store.folder_metadata(account).map_err(|e| format!("Could not read folders: {e}"))?);
        let known = &mut self.inbox.folders;
        Ok(folders::tree(&other, true).into_iter().map(|(f, _)| {
            let folder = &other[f];
            let at = known.iter().position(|k| k.store == folder.store).unwrap_or_else(|| {
                known.push(Folder { full: folder.full.clone(), store: folder.store, gone: true, ..Folder::new(&folder.name, None, &[]) });
                known.len() - 1
            });
            (at, folders::path(&other, f))
        }).collect())
    }

    /// `other`: the account the folder goes to, when it is not the open one.
    pub(super) fn validate_folder_name(&self, name: &str, other: Option<&str>) -> Result<(), String> {
        let local = self.inbox.folders.iter().filter(|f| other.is_none() && !f.gone).map(|f| f.full.as_str());
        if let Some(live) = &self.live {
            let open = live.account().ok_or("Add an account before creating folders")?;
            let server = live.store.folders(other.unwrap_or(&open.id), now()).map_err(|e| e.to_string())?;
            if server.is_empty() {
                return Err("Sync folders before creating a folder".into());
            }
            folders::validate_name(name, server.iter().filter_map(|f| f.delimiter.as_deref()), server.iter().map(|f| f.name.as_str()).chain(local))
        } else {
            folders::validate_name(name, std::iter::once("/"), local)
        }.map_err(str::to_string)
    }

    pub(super) fn create_folder(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.validate_folder_name(name, None)?;
        self.toast = None;
        self.inbox.create_folder(name);
        self.all_folders = true;
        self.folder_scroll.scroll_to_bottom();
        self.sidebar_scroll.scroll_to_item(1);
        if let Some(live) = &mut self.live {
            let account = live.account().unwrap().id.clone();
            let op = live.op(Op::CreateFolder { account: account.clone(), name: name.into() });
            if !live.bridge.send(Cmd::CreateFolder { op, account, name: name.into() }) {
                self.worker_gone(cx);
            }
        }
        cx.notify();
        Ok(())
    }

    fn folder_failed(&mut self, account: &str, name: &str) {
        if self.live.as_ref().and_then(Live::account).is_some_and(|a| a.id == account) {
            self.inbox.remove_pending_folder(name);
        }
    }

    /// Reads the store for the account and list on screen, on the background executor; the old
    /// list stays on screen until the read lands. Waits while moves are in flight, so a read
    /// never shows a moved row back before the server has it.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_draft_rows(cx);
        self.reload_tasks(cx);
        let list = self.read_key().map(|k| k.list());
        let Some(live) = &mut self.live else { return };
        live.stale = true;
        let Ok(accounts) = live.store.accounts() else {
            // No read starts, so loading ends here.
            self.inbox.landed = list;
            self.confirm_empty_trash = false;
            return;
        };
        live.accounts = accounts;
        if self.inbox.account_filter.as_ref().is_some_and(|id| !live.accounts.iter().any(|a| &a.id == id)) {
            self.inbox.account_filter = None;
        }
        if matches!(&self.page, Page::Settings(Some(id)) if id != crate::settings::agents::AGENTS && !live.accounts.iter().any(|a| &a.id == id)) {
            self.page = Page::Settings(None);
            self.confirm_remove_account = false;
            self.new_password = None;
        }
        live.failed = live.store.failed_outbox().unwrap_or_default();
        self.drafts.retain(|c| c.read(cx).account_id().is_none_or(|id| live.accounts.iter().any(|a| a.id == id)));
        self.sending.retain(|c| c.read(cx).account_id().is_none_or(|id| live.accounts.iter().any(|a| a.id == id)));
        if self.compose.as_ref().is_some_and(|c| c.read(cx).account_id().is_some_and(|id| !live.accounts.iter().any(|a| a.id == id))) {
            self.compose = None;
        }
        if !live.ops.is_empty() {
            self.confirm_empty_trash = false;
            return;
        }
        live.current = live.current.min(live.accounts.len().saturating_sub(1));
        if live.account().is_none() {
            live.more = false;
            live.read = None;
            self.inbox = Inbox::live();
            self.reading_thread = None;
            self.close_popouts(None, cx);
            return;
        }
        live.reads += 1;
        // One background read at a time: its completion starts the next, so results land in
        // request order.
        if live.read.is_none() { self.start_read(cx); }
    }

    /// What a list read for the screen as it is now asks for.
    fn read_key(&self) -> Option<ReadKey> {
        let live = self.live.as_ref()?;
        let view = match self.inbox.open.map(|f| (&self.inbox.folders[f].kind, self.inbox.folders[f].store)) {
            None => mail::View::Inbox,
            Some((Kind::Later, _)) => mail::View::Later,
            Some((Kind::Done, _)) => mail::View::Role(lagom_core::store::FolderRole::Archive),
            Some((Kind::Sent, _)) => mail::View::Role(lagom_core::store::FolderRole::Sent),
            Some((Kind::Trash, None)) => mail::View::Trash,
            Some((_, Some(id))) => mail::View::Folder(id),
            // A folder ⌘K just created: nothing on the server yet.
            Some((_, None)) => mail::View::Inbox,
        };
        Some(ReadKey { account: live.account()?.id.clone(), filter: self.inbox.account_filter.clone(), view,
            limit: live.limit, group: self.panes.group_conversations, pin: live.pin })
    }

    fn selected_stores(&self) -> Vec<i64> {
        self.inbox.selected_members().into_iter().filter_map(|id| self.inbox.mail[id].store).collect()
    }

    fn start_read(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.read_key() else { return };
        let mut pins = self.selected_stores();
        pins.extend(key.pin);
        let Some(live) = &mut self.live else { return };
        live.stale = true;
        let (generation, path, accounts, request, asked) = (live.reads, live.store.path().to_owned(), live.accounts.clone(), key.clone(), pins.clone());
        let at = now();
        let read = move || mail::load_accounts(&Store::open(path)?, &accounts, &request.account, request.filter.as_deref(), request.view, request.limit, at, pins, request.group);
        #[cfg(test)]
        if INLINE_READS.get() { return self.read_done(generation, key, asked, read(), cx); }
        let read = cx.background_executor().spawn(async move { read() });
        live.read = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if let Some(live) = &mut this.live { live.read = None; }
                this.read_done(generation, key, asked, result, cx);
            }).ok();
        }));
    }

    /// Applies a finished read unless it is stale: another list is on screen now, a newer read
    /// or a move came after it, or it drops a row selected while it ran. Reads again when newer
    /// requests arrived meanwhile; an unchanged list still takes this result, so steady sync
    /// never starves it.
    fn read_done(&mut self, generation: u64, key: ReadKey, asked: Vec<i64>, result: lagom_core::Result<mail::Snapshot>, cx: &mut Context<Self>) {
        let current = self.read_key();
        let before = self.list_before();
        let selected = self.selected_stores();
        let Some(live) = &mut self.live else { return };
        // The move's completion reloads: `stale` stays set.
        if !live.ops.is_empty() { return; }
        let lost = result.as_ref().is_ok_and(|snap| selected.iter().any(|id| !asked.contains(id)
            && !snap.inbox.iter().chain(&snap.open).any(|m| m.id == *id)));
        // Read again with that row pinned.
        if lost { live.reads += 1; }
        if lost || generation <= live.shown || current.as_ref() != Some(&key) {
            if live.reads > live.shown && live.read.is_none() { self.start_read(cx); }
            return;
        }
        live.shown = generation;
        // A failed read ends loading too: the list stays as it was, with the error.
        self.inbox.landed = Some(key.list());
        let again = generation != live.reads;
        match result {
            Ok(snap) => {
                live.stale = false;
                live.more = snap.more;
                self.reading_dirty = true;
                self.inbox.group = key.group;
                let due = snap.next_due;
                self.inbox.apply(snap, &live.seen, chrono::Local::now());
                let (want, jump) = (live.want.take(), live.jump.take_if(|(from, ..)| generation >= *from));
                self.wake_at(due, cx);
                // The snapshot can change the key itself (Trash learns its folder, a deleted folder
                // falls back to Inbox); the list on screen is the one this read filled.
                self.inbox.landed = self.read_key().map(|k| k.list());
                self.settle_list(before);
                if let Some((store, then)) = want {
                    if let (true, Some(Then(window, then))) = (self.select_found(store, cx), then) {
                        cx.defer(move |cx| { window.update(cx, |this, window, cx| then(this, window, cx)).ok(); });
                    }
                }
                if let Some((_, store, then)) = jump { self.open_found(store, then, cx); }
            }
            Err(e) => {
                // A pending jump and its follow-up end here, so later jumps are not refused.
                live.cancel_jump();
                self.confirm_empty_trash = false;
                self.notify(format!("Could not read mail: {e}"), cx);
            }
        }
        if again && self.live.as_ref().is_some_and(|l| l.read.is_none()) { self.start_read(cx); }
        cx.notify();
    }

    /// One timer for the next message on Later, not a polling loop.
    fn wake_at(&mut self, due: Option<i64>, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        let Some(at) = due else {
            live.due = None;
            return;
        };
        if live.due.as_ref().is_some_and(|d| d.0 == at) {
            return;
        }
        let wait = Duration::from_secs((at - now()).max(0) as u64 + 1);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if let Some(live) = &mut this.live {
                    live.due = None;
                }
                this.reload(cx);
            })
            .ok();
        });
        live.due = Some((at, task));
    }

    fn on_events(&mut self, events: Vec<Event>, window: &mut Window, cx: &mut Context<Self>) {
        let mut read = false;
        // A sync started: draw "syncing…" once it has run for CALM, unless it finished by then.
        let mut calm = false;
        let mut new_mail = Vec::new();
        for event in events {
            match event {
                Event::AgentConfirm(sheet) => {
                    if self.agent_sheets.push(sheet, cx.default_global::<crate::agent::confirm::Denials>()) {
                        if !window.is_window_active() && cx.try_global::<crate::notifications::State>().is_some() {
                            cx.global_mut::<crate::notifications::State>().service.agent_waiting();
                        }
                        self.watch_agent_sheets(window,cx);
                    }
                }
                Event::AgentQueued(id) => {
                    self.agent_sends.push(id.clone());
                    cx.spawn(async move |this,cx| {
                        cx.background_executor().timer(crate::compose::UNDO_WINDOW).await;
                        this.update(cx,|this,cx| {this.agent_sends.retain(|v|v!=&id);cx.notify();}).ok();
                    }).detach();
                }
                Event::OpenUrl(url) => cx.open_url(&url),
                Event::ForwardAttachments { draft, result } => {
                    for compose in self.compose.iter().chain(&self.drafts) {
                        compose.update(cx, |c, cx| c.forwarded(&draft, &result, cx));
                    }
                }
                Event::MessageFile(result) => match result {
                    Ok(path) => cx.open_with_system(&path),
                    Err(error) => self.notify(format!("Could not open this message: {error}"), cx),
                },
                Event::Downloaded(result) => match result {
                    Ok(path) => cx.reveal_path(&path),
                    Err(error) => self.notify(format!("Could not download attachment: {error}"), cx),
                },
                Event::SignInCancelled => {
                    if let Page::AddAccount(add) = &self.page { add.update(cx, |add, cx| add.cancelled(cx)); }
                }
                Event::Discovered { email, discovery } => {
                    if let Page::AddAccount(add) = &self.page { add.update(cx, |add, cx| add.discovered(&email, discovery, window, cx)); }
                }
                Event::ReauthRequired(account) => {
                    if let Some(live) = &mut self.live {
                        live.sync.insert(account, SyncState::ReauthRequired);
                    }
                }
                Event::Reauthenticated { account, result } => {
                    if let Some(live) = &mut self.live {
                        if !live.accounts.iter().any(|a| a.id == account) { continue; }
                        live.sync.insert(account, if result.is_ok() { SyncState::Syncing } else { SyncState::ReauthRequired });
                    }
                    match result {
                        Ok(()) => read = true,
                        Err(error) => self.notify(format!("Could not sign in: {error}"), cx),
                    }
                }
                Event::SignInStopped { account, error } => {
                    if let Some(live) = &mut self.live {
                        // The worker syncs the account again; Syncing lets its result through.
                        if live.sync.get(&account) == Some(&SyncState::SigningIn) { live.sync.insert(account, SyncState::Syncing); }
                    }
                    if let Some(error) = error { self.notify(format!("Could not sign in: {error}"), cx); }
                }
                Event::PasswordChanged { account, attempt, result } => {
                    let Some(form) = self.new_password.as_mut().filter(|p| p.id == account && p.checking && p.attempt == attempt) else {
                        if result.is_ok() { self.notify("Password changed", cx); }
                        continue;
                    };
                    match result {
                        Ok(()) => {
                            self.new_password = None;
                            window.focus(&self.focus);
                            self.notify("Password changed", cx);
                        }
                        Err(e) => { form.checking = false; form.error = Some(e); }
                    }
                }
                Event::EventCreated { op, error } => {
                    self.event_created(op, error, window, cx);
                    read = true;
                }
                Event::EventDeleted { op, result } => {
                    self.event_deleted(op, result, cx);
                }
                Event::TasksSync(account, state) => {
                    self.today.task_sync.insert(account, state);
                    read = true;
                }
                Event::CalendarSync(account, state) => {
                    self.today.calendar_sync.insert(account, state);
                    read = true;
                }
                Event::Inline { id: store, error } => {
                    // Without an HTML part the worker fetched the whole body, not only inline images.
                    let mut body_fetch = false;
                    if let Some(mail) = self.inbox.mail.iter_mut().find(|m| m.store == Some(store)) {
                        mail.inline_pending = false;
                        mail.inline_retry_after = error.as_ref().map(|_| std::time::Instant::now() + std::time::Duration::from_secs(60));
                        body_fetch = mail.html.is_none();
                    }
                    if let Some(error) = error {
                        self.notify(if body_fetch { format!("Could not download this message: {error}") } else { format!("Could not load inline images: {error}") }, cx);
                    } else if let Some(id) = self.inbox.mail.iter().position(|m| m.store == Some(store)) {
                        if body_fetch {
                            self.inbox.mail[id].text = None;
                            // The list snippet changed with the body.
                            read = true;
                        }
                        self.inbox.mail[id].body.clear();
                        self.open_message(id, false, cx);
                        if let Some(body) = self.expanded.get(&id) {
                            body.update(cx, |body, cx| body.refresh(&self.inbox.mail[id], cx));
                        }
                    }
                    // A reply waiting for these images opens now; after an error, without them.
                    if self.inline_wait.as_ref().is_some_and(|(id, _)| *id == store) {
                        let _ = self.inline_wait.take().map(|(_, done)| done.send(()));
                    }
                }
                Event::Changed => read = true,
                Event::NewMail(messages) => new_mail.extend(messages),
                Event::Seen(id) => {
                    if let Some(live) = &mut self.live {
                        live.seen.remove(&id);
                    }
                }
                Event::Sync(account, state) => {
                    if let Some(live) = &mut self.live {
                        if state == SyncState::SigningIn || !matches!(live.sync.get(&account), Some(SyncState::ReauthRequired | SyncState::SigningIn)) {
                            match (&state, live.sync.get(&account)) {
                                (SyncState::Syncing, Some(SyncState::Synced(at))) => {
                                    live.quiet.insert(account.clone(), (std::time::Instant::now(), *at));
                                    calm = true;
                                }
                                (SyncState::Syncing, Some(SyncState::Syncing)) => {}
                                _ => { live.quiet.remove(&account); }
                            }
                            live.sync.insert(account, state);
                        }
                    }
                }
                Event::Op { op, error } => {
                    read = true;
                    let Some(live) = &mut self.live else { continue };
                    let empty = live.pending.borrow_mut().remove(&op).flatten();
                    let Some(done) = live.ops.remove(&op).or_else(|| empty.map(Op::EmptyTrash)) else { continue };
                    match (done, error) {
                        (Op::EmptyTrash(account), None) => {
                            if self.live.as_ref().and_then(|l| l.account()).is_some_and(|a| a.id == account) {
                                self.inbox.history.clear();
                                self.inbox.batches.clear();
                                self.close_popouts(None, cx);
                                self.clear_motion();
                            }
                            self.notify("Trash emptied", cx);
                        }
                        (Op::EmptyTrash(_), Some(e)) => self.notify(format!("Could not empty Trash: {e}"), cx),
                        (Op::Undo(store), None) => {
                            if let Some(&id) = self.inbox.by_store.get(&store) {
                                let mail = &mut self.inbox.mail[id];
                                if let (Some(old), mail::Place::Folder(folder)) = (mail.store, &mail.folder) {
                                    if matches!(live.store.message_summary(old), Err(lagom_core::Error::NotFound)) {
                                        if let Ok(Some(new)) = live.store.find_message(*folder, &mail.message_id) {
                                            // MOVE replaces store rows; keep the UI id used by selection and history.
                                            self.inbox.by_store.remove(&old);
                                            self.inbox.by_store.insert(new, id);
                                            mail.store = Some(new);
                                        }
                                    }
                                }
                            }
                        }
                        (_, None) => {}
                        (Op::CreateFolder { account, name }, Some(e)) => {
                            self.folder_failed(&account, &name);
                            self.notify(format!("Could not create folder: {e}"), cx);
                        }
                        (Op::Read { account, store }, Some(e)) => {
                            if let Some(id) = self.inbox.by_store.get(&store).copied().filter(|&id| self.inbox.mail[id].account == account) {
                                self.inbox.revert(id, Some(op));
                            }
                            self.notify(format!("Could not change read status: {e}"), cx);
                        }
                        (Op::Move(store), Some(e)) => {
                            if let Some(&id) = self.inbox.by_store.get(&store) {
                                self.inbox.back(id);
                                if let Some((what, id, ix)) = self.inbox.revert(id, Some(op)) {
                                    self.come_back(what, id, ix, false, cx);
                                }
                            }
                            self.notify(format!("Not moved: {e}"), cx);
                        }
                        (_, Some(e)) => self.notify(format!("Could not undo: {e}"), cx),
                    }
                }
                Event::Added(result) | Event::SignedIn(result) => match result {
                    Ok(id) => {
                        self.set_page(Page::Mail, cx);
                        if let Some(live) = &mut self.live {
                            live.accounts = live.store.accounts().unwrap_or_default();
                            live.sync.remove(&id);
                            live.current = live.accounts.iter().position(|a| a.id == id).unwrap_or(0);
                        }
                        self.inbox = Inbox::live();
                        self.reading_thread = None;
                        self.close_popouts(None, cx);
                        self.clear_motion();
                        window.focus(&self.focus);
                        read = true;
                    }
                    Err(e) => {
                        if let Page::AddAccount(add) = &self.page {
                            add.update(cx, |add, cx| add.failed(e, cx));
                        }
                    }
                },
                Event::Sent { delivery, error } => {
                    read = true;
                    self.notify(sent_note(delivery, error), cx);
                }
                Event::Unsubscribed { id, error } => {
                    if self.unsubscribe.is_some_and(|(store, _)| store == id) {
                        self.unsubscribe = error.is_none().then_some((id, Unsub::Done));
                    }
                    if let Some(error) = error { self.notify(format!("Could not unsubscribe: {error}"), cx); }
                }
            }
        }
        if read || self.live.as_ref().is_some_and(|l| l.stale) {
            self.reload(cx);
        }
        // The store has no account left, the last one removed in Settings: back to Welcome, as on iOS and Android.
        // A failed removal keeps the account in the store, and Settings stays.
        if matches!(self.page, Page::Settings(_)) && self.live.as_ref().is_some_and(|l| l.accounts.is_empty()) {
            self.add_account(window, cx);
        }
        if let Some(target) = self.live.as_mut().filter(|l| l.ops.is_empty()).and_then(|l| l.notification_target.take()) {
            self.open_notification(target, window, cx);
        }
        if let Some(id) = self.live.as_mut().filter(|l| l.ops.is_empty()).and_then(|l| l.task_target.take()) {
            self.open_task_mail(id, cx);
        }
        if let Some(store) = self.live.as_mut().filter(|l| l.ops.is_empty()).and_then(|l| l.move_target.take()) {
            self.move_message(store, window, cx);
        }
        self.notify_mail(new_mail, window, cx);
        if calm {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::motion::CALM).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }).detach();
        }
        cx.notify();
    }

    pub(super) fn pending_moves(&self) -> HashSet<i64> {
        self.live.iter().flat_map(|live| live.ops.values()).filter_map(|op| match op {
            Op::Move(store) => Some(*store),
            _ => None,
        }).collect()
    }

    fn notify_mail(&mut self, messages: Vec<lagom_core::store::MessageSummary>, window: &Window, cx: &mut Context<Self>) {
        if !self.panes.notifications || window.is_window_active() { return; }
        let pending = self.pending_moves();
        let Some(live) = &mut self.live else { return };
        let messages = messages.into_iter().filter(|m| !live.seen.contains(&m.id) && !pending.contains(&m.id)).collect();
        show_mail(&live.store, messages, cx);
    }

    pub(crate) fn on_notification(&mut self, event: crate::notifications::Event, window: &mut Window, cx: &mut Context<Self>) {
        use crate::notifications::Event;
        match event {
            Event::Authorized(allowed) => {
                let pending = cx.global_mut::<crate::notifications::State>().service.authorized(allowed);
                self.notify_mail(pending, window, cx);
            }
            Event::Failed(error) => self.notify(error, cx),
            Event::Clicked(target) => self.open_notification(target, window, cx),
        }
    }

    pub(super) fn open_task_mail(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.demo && self.live.is_none() {
            let target = self.today.tasks.iter().find(|task| task.id == id).and_then(|task|
                self.inbox.mail.iter().position(|mail| task.mail_account.as_ref() == Some(&mail.account)
                    && task.mail_message_id.as_ref() == Some(&mail.message_id)));
            if let Some(target) = target {
                self.open_box(None, cx);
                if let Some(index) = self.inbox.items.iter().position(|&id| id == target) {
                    self.select(|inbox| inbox.select(index), cx);
                }
            }
            return;
        }
        let Some(live) = &mut self.live else { return };
        if !live.ops.is_empty() {
            live.task_target = Some(id);
            return;
        }
        let result = live.store.task_mail(id).and_then(|id| id.map(|id| live.store.message_summary(id)).transpose());
        match result {
            Ok(Some(mail)) => {
                let Some(account) = live.accounts.iter().position(|a| a.id == mail.account) else {
                    self.notify("The linked account is no longer available", cx);
                    return;
                };
                self.switch_account(account, cx);
                self.open_found(mail.id, None, cx);
            }
            Ok(None) => self.notify("The linked mail is no longer available locally", cx),
            Err(e) => self.notify(format!("Could not open linked mail: {e}"), cx),
        }
    }

    pub(super) fn open_notification(&mut self, target: crate::notifications::Target, window: &mut Window, cx: &mut Context<Self>) {
        cx.activate(true);
        window.activate_window();
        if target.account == crate::settings::agents::AGENTS && target.message.is_none() {
            if self.agent_sheets.sheets.is_empty(){self.open_agents(window,cx);} else {self.agent_deny.focus(window);}
            return;
        }
        let Some(live) = &mut self.live else { return };
        if !live.ops.is_empty() {
            live.notification_target = Some(target);
            return;
        }
        let Some(account) = live.accounts.iter().position(|a| a.id == target.account) else { return };
        if let Some(id) = target.message {
            match live.store.message_summary(id) {
                Ok(message) if message.account == target.account => {}
                Ok(_) | Err(lagom_core::Error::NotFound) => {
                    self.notify("That message is no longer available locally", cx);
                    return;
                }
                Err(e) => { self.notify(format!("Could not open message: {e}"), cx); return; }
            }
        }
        live.current = account;
        live.limit = PAGE;
        live.pin = None;
        live.cancel_jump();
        self.set_page(Page::Mail, cx);
        self.palette = None;
        // Preserve an unfinished compose sheet as a draft while revealing the clicked mail.
        if let Some(compose) = self.compose.take() {
            self.drafts.push(compose);
        }
        self.close_popouts(None, cx);
        self.inbox = Inbox::live();
        self.reading_thread = None;
        self.release(false, cx);
        self.clear_motion();
        self.reload(cx);
        if let Some(id) = target.message { self.open_found(id, None, cx); }
        window.focus(&self.focus);
        cx.notify();
    }

    /// Pending sends remain in the outbox when the worker stops.
    pub(super) fn worker_gone(&mut self, cx: &mut Context<Self>) {
        self.event_worker_gone();
        let deletion_unconfirmed = self.delete_worker_gone();
        let Some(live) = &mut self.live else { return };
        // No worker publishes a finish any more; a sync left "Syncing" or waiting would keep loading rows up.
        for account in &live.accounts {
            let state = live.sync.entry(account.id.clone()).or_insert(SyncState::Syncing);
            if matches!(state, SyncState::Syncing | SyncState::SigningIn) { *state = SyncState::Failed("Mail stopped working".into()); }
        }
        live.pending.borrow_mut().clear();
        live.move_target = None;
        let rollback = live.store.with_short_lock_wait(Store::recover_moves);
        let mut ops: Vec<_> = live.ops.drain().collect();
        ops.sort_by_key(|(op, _)| std::cmp::Reverse(*op));
        live.stale = true;
        for (op, action) in ops {
            match action {
                Op::Move(store) => {
                    if let Some(&id) = self.inbox.by_store.get(&store) {
                        self.inbox.back(id);
                        if let Some((what, id, ix)) = self.inbox.revert(id, Some(op)) {
                            self.come_back(what, id, ix, false, cx);
                        }
                    }
                }
                Op::Read { account, store } => {
                    if let Some(id) = self.inbox.by_store.get(&store).copied().filter(|&id| self.inbox.mail[id].account == account) {
                        self.inbox.revert(id, Some(op));
                    }
                }
                Op::Undo(_) | Op::EmptyTrash(_) => {}
                Op::CreateFolder { account, name } => self.folder_failed(&account, &name),
            }
        }
        let mut error = "Mail stopped working. Restart lagom; pending sends are saved in the outbox.".to_string();
        if deletion_unconfirmed { error.push(' '); error.push_str(crate::sync::DELETE_UNCONFIRMED); }
        if let Err(rollback) = rollback { error.push_str(" The list may be wrong until lagom restarts."); eprintln!("lagom: {rollback:?}"); }
        // A list still loading may wait on a read deferred behind the drained moves: run it now.
        if self.list_loading() { self.reload(cx); }
        self.notify(error, cx);
    }

    /// The worker half of an optimistic move.
    pub(super) fn server(&mut self, what: Move, id: usize, when: LaterWhen,
        destinations: &mut HashMap<String, Vec<lagom_core::store::Folder>>, cx: &mut Context<Self>) -> bool {
        let Some(store) = self.inbox.mail[id].store else { return true };
        let Some(live) = &mut self.live else { return true };
        if let Move::Read(seen) = what {
            live.seen.remove(&store);
            let op = live.op(Op::Read { account: self.inbox.mail[id].account.clone(), store });
            if let Some(history) = self.inbox.history.iter_mut().rev().find(|h| h.1 == id) { history.4 = Some(op); }
            let sent = live.bridge.send(Cmd::Op { op, id: store, act: Act::Read(seen) });
            if !sent { self.worker_gone(cx); }
            return sent;
        }
        let account = &self.inbox.mail[id].account;
        if !destinations.contains_key(account) {
            match live.store.folder_metadata(account) {
                Ok(folders) => { destinations.insert(account.clone(), folders); }
                Err(e) => {
                    self.inbox.revert(id, None);
                    self.notify(format!("Could not read destination: {e}"), cx);
                    return false;
                }
            }
        }
        let folders = &destinations[account];
        let store_of = |role| folders.iter().find(|f| f.role == role).map(|f| mail::Place::Folder(f.id));
        let (act, target) = match what {
            Move::Read(_) => unreachable!("handled above"),
            Move::Inbox => {
                (Act::Inbox, store_of(lagom_core::store::FolderRole::Inbox))
            }
            Move::Done => (Act::Archive, store_of(lagom_core::store::FolderRole::Archive)),
            Move::Delete => (Act::Trash, store_of(lagom_core::store::FolderRole::Trash)),
            Move::Later => (Act::Snooze(Some(when.at(chrono::Local::now()).timestamp())), None),
            Move::Folder(f) => match self.inbox.folders[f].store {
                Some(folder) if folders.iter().any(|f| f.id == folder) => (Act::Move(folder), Some(mail::Place::Folder(folder))),
                Some(_) => {
                    self.inbox.revert(id, None);
                    self.notify("Choose a folder in the message's account", cx);
                    return false;
                }
                None => {
                    let name = self.inbox.folders[f].full.clone();
                    (Act::NewFolder(name.clone()), Some(mail::Place::New(name)))
                }
            },
        };
        self.inbox.left(id, target);
        self.inbox.mail[id].snoozed_until = match act { Act::Snooze(until) => until, _ => None };
        let op = live.op(Op::Move(store));
        if let Some(history) = self.inbox.history.iter_mut().rev().find(|h| h.1 == id) { history.4 = Some(op); }
        let sent = live.bridge.send(Cmd::Op { op, id: store, act });
        if !sent { self.worker_gone(cx); }
        sent
    }

    /// Undo on the server: the message goes back to the folder it was in, or off Later.
    pub(super) fn unserver(&mut self, what: Move, id: usize, cx: &mut Context<Self>) {
        let Some(store) = self.inbox.mail[id].store else { return };
        if self.live.is_none() {
            return;
        }
        if matches!(what, Move::Read(_)) {
            let seen = !self.inbox.mail[id].unread;
            let live = self.live.as_mut().unwrap();
            live.seen.remove(&store);
            let op = live.op(Op::Read { account: self.inbox.mail[id].account.clone(), store });
            if !live.bridge.send(Cmd::Op { op, id: store, act: Act::Read(seen) }) { self.worker_gone(cx); }
            return;
        }
        let back = self.inbox.back(id);
        let act = match what {
            Move::Read(_) => unreachable!("handled above"),
            Move::Later => Act::Snooze(self.inbox.mail[id].snoozed_until),
            Move::Inbox | Move::Done | Move::Delete | Move::Folder(_) => match back {
                mail::Place::Folder(id) => Act::Move(id),
                // The worker finds it by name: the create ran before this undo.
                mail::Place::New(name) => Act::NewFolder(name),
            },
        };
        let Some(live) = &mut self.live else { return };
        let op = live.op(Op::Undo(store));
        if !live.bridge.send(Cmd::Op { op, id: store, act }) {
            self.worker_gone(cx);
            return;
        }
        if what != Move::Later {
            if let Some(until) = self.inbox.mail[id].snoozed_until {
                let op = live.op(Op::Undo(store));
                if !live.bridge.send(Cmd::Op { op, id: store, act: Act::Snooze(Some(until)) }) { self.worker_gone(cx); }
            }
        }
    }

    pub(super) fn toggle_read_on(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let seen = self.inbox.members(id).iter().any(|&id| self.inbox.mail[id].unread);
        self.act_on(id, Move::Read(seen), window, cx);
    }

    pub(super) fn download(&mut self, command: Cmd, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        if !live.bridge.send(command) {
            self.worker_gone(cx);
        }
    }

    /// The confirm step's yes. A web page opens in the browser; the worker runs the rest.
    pub(super) fn confirm_unsubscribe(&mut self, store: i64, cx: &mut Context<Self>) {
        let Some(choice) = self.inbox.mail.iter().find(|m| m.store == Some(store)).and_then(|m| m.unsubscribe.clone()) else { return };
        if let lagom_core::unsubscribe::Unsubscribe::Link(url) = choice {
            cx.open_url(url.as_str());
            self.unsubscribe = None;
        } else if self.live.as_ref().is_some_and(|live| live.bridge.send(Cmd::Unsubscribe(store))) {
            self.unsubscribe = Some((store, Unsub::Working));
        } else if self.live.is_some() {
            self.worker_gone(cx);
        }
        cx.notify();
    }

    /// Before a frame: the selected message's body comes from the store once, and a message
    /// shown for READ_PAUSE counts as read. One indexed row read, only when the selection changed.
    pub(super) fn open_current(&mut self, mark_read: bool, cx: &mut Context<Self>) {
        let Some(id) = self.inbox.single() else {
            self.reading_thread = None;
            self.reading_members.clear();
            self.expanded.clear();
            self.drop_read_pause();
            return;
        };
        let mark_read = if mark_read { self.read_paused(id, cx) } else { self.drop_read_pause(); false };
        let changed = self.reading_thread != Some(id);
        if changed || self.reading_dirty {
            let was_single = self.reading_members.len() <= 1;
            if changed { self.expanded.clear(); }
            self.reading_dirty = false;
            self.reading_members = self.inbox.members(id);
            if self.inbox.group {
                if let Some(live) = &self.live {
                    let m = &self.inbox.mail[id];
                    match m.store.ok_or(lagom_core::Error::NotFound).and_then(|id| live.store.conversation(id)) {
                        Ok(rows) => {
                            self.reading_members = rows.iter().map(|m| self.inbox.intern(m, &live.seen, chrono::Local::now())).collect();
                        }
                        Err(e) => self.notify(format!("Could not read conversation: {e}"), cx),
                    }
                }
            }
            self.reading_members.sort_by_key(|&id| (self.inbox.mail[id].date, self.inbox.mail[id].store.unwrap_or(id as i64)));
            self.reading_thread = Some(id);
            self.expanded.retain(|id, _| self.reading_members.contains(id));
            if (changed || was_single) && self.inbox.group && self.reading_members.len() > 1 {
                let pin = self.live.as_ref().and_then(|live| live.pin);
                let newest = self.reading_members.iter().find(|&&id| pin.is_some() && self.inbox.mail[id].store == pin)
                    .or_else(|| self.reading_members.iter().rev().find(|&&id| self.inbox.mail[id].unread))
                    .or_else(|| self.reading_members.last()).copied();
                if let Some(id) = newest {
                    self.toggle_message(id, mark_read, cx);
                    if let Some(ix) = self.reading_members.iter().position(|&member| member == id) { self.reading_scroll.scroll_to_top_of_item(ix); }
                }
            }
        }
        if !self.inbox.group || self.reading_members.len() <= 1 {
            self.open_message(id, mark_read, cx);
        } else if mark_read {
            let expanded: Vec<_> = self.expanded.keys().copied().collect();
            for id in expanded { self.open_message(id, true, cx); }
        }
    }

    /// Whether `id` has shown for the read pause without a break; another message starts it over.
    fn read_paused(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(store) = self.inbox.mail[id].store else { return false };
        if self.read_pause.is_zero() { return true; }
        if self.read_wait.as_ref().is_none_or(|(shown, _)| *shown != store) {
            self.read_ready = None;
            let pause = self.read_pause;
            self.read_wait = Some((store, cx.spawn(async move |this, cx| {
                cx.background_executor().timer(pause).await;
                this.update(cx, |this, cx| { this.read_ready = Some(store); cx.notify(); }).ok();
            })));
        }
        self.read_ready == Some(store)
    }

    /// No message shows, or the window is not in front: the pause starts over next time.
    pub(super) fn drop_read_pause(&mut self) {
        (self.read_ready, self.read_wait) = (None, None);
    }

    pub(super) fn open_message(&mut self, id: usize, mark_read: bool, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        let Some(store) = self.inbox.mail[id].store else { return };
        if self.inbox.mail[id].body.is_empty() {
            self.inbox.mail[id].body = match live.store.message(store).and_then(|m| Ok((m, live.store.attachments(store)?, live.store.inline_parts(store)?))) {
                Ok((m, parts, inline)) => {
                    self.inbox.mail[id].oversized = m.body_html.is_none() && m.body_text == lagom_core::mime::BODY_UNAVAILABLE
                        && live.store.inline_loaded(store).unwrap_or(false);
                    self.inbox.mail[id].inline = std::sync::Arc::new(inline);
                    self.inbox.mail[id].attachments = parts;
                    self.inbox.mail[id].unsubscribe = live.store.unsubscribe(store).ok().flatten();
                    self.inbox.mail[id].html = m.body_html.map(Into::into);
                    if self.inbox.mail[id].text.is_none() {
                        let (send, text) = tokio::sync::watch::channel(None);
                        self.inbox.mail[id].text = Some(text.clone());
                        if let Some(html) = self.inbox.mail[id].html.clone() {
                            let source = live.store.clone();
                            let read = cx.background_executor().spawn(async move {
                                let text: std::sync::Arc<str> = lagom_core::mime::readable_text(&m.body_text, Some(&html)).into_owned().into();
                                let body = mail::paragraphs(&text);
                                let inline_referenced = !lagom_core::inline::referenced_ids(&html).is_empty();
                                // Linux has no web view: GPUI draws the HTML.
                                let rich = cfg!(target_os = "linux").then(|| std::sync::Arc::new(crate::rich::Rich::new(&html)));
                                (text, body, inline_referenced, rich)
                            });
                            cx.spawn(async move |this, cx| {
                                let (ready, body, inline_referenced, rich) = read.await;
                                this.update(cx, |this, cx| {
                                    if !this.live.as_ref().is_some_and(|live| Rc::ptr_eq(&live.store, &source)) { return; }
                                    let Some(mail) = this.inbox.mail.get_mut(id).filter(|m| m.store == Some(store)
                                        && m.text.as_ref().is_some_and(|current| current.same_channel(&text))) else { return };
                                    mail.body = body;
                                    mail.rich = rich;
                                    mail.inline_referenced = inline_referenced;
                                    send.send(Some(ready)).ok();
                                    if let Some(body) = this.expanded.get(&id) {
                                        body.update(cx, |body, cx| body.refresh(mail, cx));
                                    }
                                    this.open_message(id, false, cx);
                                    cx.notify();
                                }).ok();
                            }).detach();
                        } else {
                            send.send(Some(m.body_text.into())).ok();
                        }
                    }
                    let text = self.inbox.mail[id].text.as_ref().unwrap().borrow();
                    text.as_deref().map(mail::paragraphs).unwrap_or_else(|| vec![LOADING.into()])
                }
                Err(_) => vec!["This message is no longer saved in lagom.".into()],
            };
        }
        if !self.inbox.mail[id].inline_pending
            && self.inbox.mail[id].inline_retry_after.is_none_or(|after| std::time::Instant::now() >= after)
            && live.store.inline_loaded(store).is_ok_and(|loaded| !loaded)
            // No HTML part and not loaded: sync left the body out (over 4 MiB, or synced before HTML parts were kept).
            && (self.inbox.mail[id].inline_referenced || self.inbox.mail[id].html.is_none()) {
            self.inbox.mail[id].inline_pending = live.bridge.send(Cmd::Inline(store));
        }
        // Reading a filtered list must not consume the next unread row on every reload.
        if mark_read && !self.inbox.unread_only && !self.inbox.keep_unread.contains(&id) && self.inbox.mail[id].unread && matches!(self.page, Page::Mail) {
            self.inbox.set_unread(id, false);
            live.seen.insert(store);
            // A stopped worker shows up through the event channel; nothing waits on this.
            let _ = live.bridge.send(Cmd::MarkSeen(store));
            cx.notify();
        }
    }

    pub(super) fn has_more(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.more)
    }

    pub(super) fn load_more(&mut self, cx: &mut Context<Self>) {
        if !self.has_more() { return; }
        // Cleared until the bigger read lands, so key repeats do not grow the page again.
        if let Some(live) = &mut self.live { live.limit += PAGE; live.more = false; }
        self.reload(cx);
    }

    /// Reads the next page when the selection nears the end of what is loaded.
    pub(super) fn near_end(&mut self, cx: &mut Context<Self>) {
        if self.inbox.selected + 20 >= self.inbox.list().len() { self.load_more(cx); }
    }

    pub(super) fn emptying_trash(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.pending.borrow().values().any(Option::is_some))
    }

    pub(super) fn can_empty_trash(&self) -> bool {
        self.inbox.open_kind() == Some(Kind::Trash)
            && self.live.as_ref().is_none_or(|l| l.ops.is_empty() && l.pending.borrow().is_empty() && !l.stale)
    }

    pub(super) fn empty_trash(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_empty_trash || !self.can_empty_trash() {
            self.confirm_empty_trash = false;
            return;
        }
        self.confirm_empty_trash = false;
        if let Some(live) = &mut self.live {
            let Some(folder) = self.inbox.open.and_then(|f| self.inbox.folders[f].store) else {
                self.notify("No Trash folder on the server yet", cx);
                return;
            };
            let Some(account) = live.account().map(|a| a.id.clone()) else { return };
            let op = live.op(Op::EmptyTrash(account));
            if !live.bridge.send(Cmd::EmptyTrash { op, folder }) { self.worker_gone(cx); }
        } else {
            self.inbox.trash.clear();
            self.inbox.regroup();
            self.inbox.history.clear();
            self.inbox.batches.clear();
            self.inbox.selected = 0;
            self.close_popouts(None, cx);
            self.clear_motion();
            self.notify("Trash emptied", cx);
        }
        cx.notify();
    }

    pub(super) fn open_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if let Some(f) = self.inbox.find_kind(kind) {
            self.open_box(Some(f), cx);
        }
    }

    pub(super) fn switch_account(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() {
            if let Some(account) = mail::demo_accounts().get(ix) {
                self.inbox.account_filter = Some(account.id.clone());
                self.open_box(None, cx);
            }
            return;
        }
        let live = self.live.as_mut().unwrap();
        if ix >= live.accounts.len() { return; }
        let account = live.accounts[ix].id.clone();
        live.current = ix;
        self.folder_name = None;
        live.limit = PAGE;
        live.pin = None;
        // Another account replaces a pending jump; `open_found` sets its own after this.
        live.cancel_jump();
        // Folder indices belong to one account; history does too.
        self.inbox = Inbox::live();
        self.inbox.account_filter = Some(account);
        self.reading_thread = None;
        self.close_popouts(None, cx);
        self.clear_motion();
        self.set_page(Page::Mail, cx);
        self.reload(cx);
    }

    pub(super) fn sync_now(&mut self) {
        if let Some(live) = &self.live {
            let _ = live.bridge.send(Cmd::Sync(None));
        }
    }

    /// The list on screen has no landed read yet (startup, another account or folder), or an
    /// account's Inbox is still on its first sync, so its rows are unknown rather than none.
    pub(super) fn list_loading(&self) -> bool {
        self.demo_loading || self.read_key().is_some_and(|k| self.inbox.landed.as_ref() != Some(&k.list()))
            || self.first_inbox_sync()
    }

    /// The Inbox is open while the first sync of an account it shows runs, or waits for its turn (no state yet).
    /// Older stored mail keeps its Load more button instead.
    fn first_inbox_sync(&self) -> bool {
        let Some(live) = &self.live else { return false };
        self.inbox.open.is_none() && !self.has_more() && !live.bridge.stopped() && live.accounts.iter()
            .filter(|a| self.inbox.account_filter.as_ref().is_none_or(|id| *id == a.id))
            .any(|a| self.inbox.unsynced.contains(&a.id) && matches!(live.sync.get(&a.id), None | Some(SyncState::Syncing | SyncState::SigningIn)))
    }

    /// A sync or sign-in runs now. No state yet is not one: an account waiting for a new sign-in has none.
    pub(super) fn syncing(&self) -> bool {
        self.live.as_ref().and_then(|live| live.account().and_then(|a| live.shown_sync(&a.id)))
            .is_some_and(|s| matches!(s, SyncState::Syncing | SyncState::SigningIn))
    }

    pub(super) fn sync_icon(&self) -> &'static str {
        let Some(live) = &self.live else { return "icons/cloud-synced.svg" };
        live.account().and_then(|a| live.shown_sync(&a.id)).as_ref().map_or("icons/cloud-syncing.svg", polish::sync_icon)
    }

    /// "synced 10:12": the list footer has no room for the account name, the sidebar shows it.
    pub(super) fn sync_state(&self) -> Option<SharedString> {
        let live = self.live.as_ref()?;
        let account = live.account()?;
        Some(live.shown_sync(&account.id).unwrap_or(SyncState::Syncing).status(None).text.into())
    }

    /// Why the current account did not sync, if it did not.
    pub(super) fn sync_error(&self) -> Option<String> {
        let live = self.live.as_ref()?;
        match live.sync.get(&live.account()?.id)? {
            SyncState::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }

    pub(super) fn reauth_control(&self, ix: usize, slot: &'static str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let live = self.live.as_ref()?;
        let account = live.accounts.get(ix)?;
        let signing_in = match live.sync.get(&account.id)? {
            SyncState::ReauthRequired => false,
            SyncState::SigningIn => true,
            _ => return None,
        };
        let id = account.id.clone();
        let t = &self.theme;
        Some(icon_button(t, slot, if signing_in { "icons/cancel.svg" } else { "icons/access.svg" },
            if signing_in { "Cancel sign-in" } else { "Sign in again" }).id((slot, ix))
            .debug_selector(move || format!("{slot}-{ix}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.reauthenticate(&id, cx);
            })).into_any_element())
    }

    fn reauthenticate(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        let cmd = match live.sync.get(id) {
            Some(SyncState::ReauthRequired) => Cmd::Reauthenticate(id.into()),
            Some(SyncState::SigningIn) => Cmd::CancelSignIn,
            _ => return,
        };
        if !live.bridge.send(cmd) { self.worker_gone(cx); }
    }

    /// ⌘K search hit: open its list (Later when snoozed) and select it once the read lands, then
    /// run `then`. The old list stays on screen meanwhile. The hit is pinned into that list, so
    /// the selection never lands on another row that Delete or Reply would hit.
    pub(super) fn open_found(&mut self, store: i64, then: Option<Then>, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        // A newer jump would drop the pending one's Move or popout action without a word.
        if live.want.as_ref().is_some_and(|(_, then)| then.is_some()) || live.jump.as_ref().is_some_and(|(_, _, then)| then.is_some()) {
            return self.notify("Wait for the message to open", cx);
        }
        let Ok(m) = live.store.message(store) else { return self.notify("That message is gone", cx) };
        let from = live.reads;
        if live.account().is_none_or(|a| a.id != m.summary.account) {
            if let Some(ix) = live.accounts.iter().position(|a| a.id == m.summary.account) { self.switch_account(ix, cx); }
        }
        // The folder lookup below needs this account's folders on screen, from a read requested
        // after the message was found: that read's completion comes back here.
        if let Some(live) = self.live.as_mut().filter(|l| l.stale) {
            (live.jump, live.want) = (Some((from + 1, store, then)), None);
            // An account switch above already requested that read.
            let read = live.reads == from;
            // An earlier read can land first (a caller's reload): its row 0 is not the hit either.
            self.inbox.chosen = Some(HashSet::new());
            if read { self.reload(cx); }
            return;
        }
        self.inbox.account_filter = Some(m.summary.account.clone());
        let list = if m.summary.snoozed_until.is_some_and(|t| t > now()) {
            self.inbox.find_kind(Kind::Later)
        } else {
            // INBOX is not in `folders`: no match means the inbox.
            self.inbox.folders.iter().position(|f| f.store == Some(m.summary.folder) && !f.gone)
        };
        self.inbox.unread_only = false;
        self.open_box(list, cx);
        // Nothing is selected until the hit is: no key or render acts on (or reads) row 0.
        self.inbox.chosen = Some(HashSet::new());
        if let Some(live) = &mut self.live {
            (live.pin, live.want) = (Some(store), Some((store, then)));
        }
        self.reload(cx);
    }

    pub(super) fn move_message(&mut self, store: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        if !live.ops.is_empty() {
            live.move_target = Some(store);
            return;
        }
        if live.store.message_summary(store).is_err() {
            self.notify("That message is no longer available locally", cx);
            return;
        }
        let row = self.inbox.list().iter().position(|&rep| self.inbox.members(rep).iter().any(|&id| self.inbox.mail[id].store == Some(store)));
        // On screen already: no jump, so the list, its filter and Undo stay.
        if let Some(ix) = row.filter(|_| matches!(self.page, Page::Mail)) {
            self.select(|inbox| inbox.select(ix), cx);
            return self.open_palette("move ", window, cx);
        }
        self.open_found(store, Then::new(window, move |this, window, cx| {
            if this.inbox.single().is_some_and(|id| this.inbox.members(id).iter().any(|&id| this.inbox.mail[id].store == Some(store))) {
                this.open_palette("move ", window, cx);
            }
        }), cx);
    }

    fn select_found(&mut self, store: i64, cx: &mut Context<Self>) -> bool {
        match self.inbox.list().iter().position(|&id| self.inbox.members(id).iter().any(|&member| self.inbox.mail[member].store == Some(store))) {
            Some(ix) => { self.select(|inbox| inbox.select(ix), cx); true }
            None => { self.notify("That message is not in this list any more", cx); false }
        }
    }

    pub(super) fn send_mail(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        if !live.bridge.send(Cmd::Send(id)) { self.worker_gone(cx); }
    }

    pub(super) fn retry_failed(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        match live.store.retry_send(id, chrono::Local::now().timestamp_millis()) {
            Ok(true) => self.send_mail(id.into(), cx),
            Ok(false) => self.notify("This message is already being sent", cx),
            Err(e) => self.notify(format!("Could not retry: {e}"), cx),
        }
        self.reload(cx);
    }

    pub(super) fn edit_failed(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        match live.store.undo_send(id) {
            Ok(true) => {
                match live.store.drafts() {
                    Ok(drafts) => {
                        if let Some(draft) = drafts.into_iter().find(|draft| draft.id == id) {
                            if let Some(account) = live.accounts.iter().find(|a| a.id == draft.account).cloned() {
                                let store = live.store.clone();
                                let compose = cx.new(|cx| Compose::restore(draft, account, store, window, cx));
                                self.watch_compose(&compose, window, cx);
                                if let Some(other) = self.compose.take() { self.drafts.push(other); }
                                compose.update(cx, |c, cx| c.reopen(window, cx));
                                self.compose = Some(compose);
                            }
                        }
                    }
                    Err(e) => self.notify(format!("Draft restored, but could not open it: {e}"), cx),
                }
            }
            Ok(false) => self.notify("This message is already being sent", cx),
            Err(e) => self.notify(format!("Could not restore draft: {e}"), cx),
        }
        self.reload(cx);
    }

    pub(super) fn restore_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        let store = live.store.clone();
        let accounts = live.accounts.clone();
        match store.owned_drafts() {
            Ok(drafts) => for draft in drafts {
                if let Some(account) = accounts.iter().find(|a| a.id == draft.account) {
                    let compose = cx.new(|cx| Compose::restore(draft, account.clone(), store.clone(), window, cx));
                    self.watch_compose(&compose, window, cx);
                    self.drafts.push(compose);
                }
            },
            Err(e) => self.notify(format!("Could not restore drafts: {e}"), cx),
        }
        window.focus(&self.focus);
    }

    pub(super) fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return self.notify(if self.review { "Demo mode: remove a sample account in Settings to add your own" } else { "Demo mode: start without LAGOM_DEMO to add an account" }, cx);
        }
        let can_cancel = self.live.as_ref().is_some_and(|l| !l.accounts.is_empty());
        let existing = self.live.as_ref().map(|l| l.accounts.iter().map(|a| a.email.clone()).collect()).unwrap_or_default();
        let add = cx.new(|cx| AddAccount::new(can_cancel, existing, window, cx));
        cx.subscribe(&add, |this, add, Connect(account, password): &Connect, cx| {
            let sent = this.live.as_ref().is_some_and(|live| live.bridge.send(Cmd::AddAccount(account.clone(), password.clone())));
            if !sent {
                add.update(cx, |add, cx| add.failed("Mail stopped working. Restart lagom.".into(), cx));
            }
        })
        .detach();
        cx.subscribe(&add, |this, add, crate::accounts::Discover(email): &crate::accounts::Discover, cx| {
            let sent = this.live.as_ref().is_some_and(|live| live.bridge.send(Cmd::Discover(email.clone())));
            if !sent {
                add.update(cx, |add, cx| add.failed("Mail stopped working. Restart lagom.".into(), cx));
            }
        })
        .detach();
        cx.subscribe(&add, |this, add, e: &crate::accounts::SignIn, cx| {
            let cmd = match e {
                crate::accounts::SignIn::Start(provider) => Cmd::SignIn(*provider),
                crate::accounts::SignIn::Cancel => Cmd::CancelSignIn,
            };
            let sent = this.live.as_ref().is_some_and(|live| live.bridge.send(cmd));
            if !sent {
                // No worker means no cancel confirmation: leave Cancelling here so the error shows.
                add.update(cx, |add, cx| { add.cancelled(cx); add.failed("Mail stopped working. Restart lagom.".into(), cx) });
            }
        })
        .detach();
        cx.subscribe_in(&add, window, |this, _, _: &crate::accounts::Review, window, cx| this.review(true, window, cx)).detach();
        cx.subscribe_in(&add, window, |this, _, _: &gpui::DismissEvent, window, cx| {
            this.set_page(Page::Mail, cx);
            window.focus(&this.focus);
            cx.notify();
        })
        .detach();
        test_hook(&add, window, cx);
        self.set_page(Page::AddAccount(add), cx);
        cx.notify();
    }

    pub(super) fn prepare_signatures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let demo = mail::demo_accounts();
        let accounts = self.live.as_ref().map_or(&demo[..], |live| &live.accounts);
        // A removed account's field may hold the keys; hand them back to the window first.
        let gone = |id: &String| !accounts.iter().any(|a| &a.id == id);
        if self.signatures.iter().chain(&self.names).chain(&self.nicknames).any(|(id, i)| gone(id) && i.read(cx).focus_handle(cx).is_focused(window)) {
            window.focus(&self.focus);
        }
        self.signatures.retain(|id, _| !gone(id));
        self.signature_html.retain(|id| !gone(id));
        for account in accounts {
            if self.signatures.contains_key(&account.id) { continue; }
            let stored = |live: &Live| -> lagom_core::Result<_> { Ok((live.store.signature(&account.id)?, live.store.signature_html(&account.id)?)) };
            let (text, html) = match self.live.as_ref().map(stored) {
                Some(Ok(stored)) => stored,
                Some(Err(_)) => continue,
                None => (String::new(), self.signature_html.contains(&account.id)),
            };
            if html { self.signature_html.insert(account.id.clone()); } else { self.signature_html.remove(&account.id); }
            let input = cx.new(|cx| {
                let mut input = TextInput::new(window, cx).markdown().bordered().placeholder("Signature, added to new mail, replies and forwards").with_text(&text);
                if html { input.set_markdown(false, cx); }
                input
            });
            let id = account.id.clone();
            let focus = input.read(cx).focus_handle(cx);
            cx.on_blur(&focus, window, move |this, _, cx| {
                let Some(input) = this.signatures.get(&id) else { return };
                if let Some(live) = &this.live {
                    if let Err(e) = live.store.with_short_lock_wait(|store| store.set_signature(&id, input.read(cx).text())) {
                        this.notify(format!("Could not save signature: {e}"), cx);
                    }
                }
            }).detach();
            cx.subscribe_in(&input, window, Self::escape_to_settings).detach();
            self.signatures.insert(account.id.clone(), input);
        }
        self.nicknames.retain(|id, _| !gone(id));
        self.names.retain(|id, _| !gone(id));
        for account in accounts {
            if self.names.contains_key(&account.id) { continue; }
            let input = cx.new(|cx| TextInput::new(window, cx).bordered()
                .placeholder("For example Work").with_text(account.nickname().unwrap_or_default()));
            let id = account.id.clone();
            let focus = input.read(cx).focus_handle(cx);
            cx.on_blur(&focus, window, move |this, _, cx| { this.save_nickname(&id, cx); }).detach();
            cx.subscribe_in(&input, window, Self::escape_to_settings).detach();
            self.nicknames.insert(account.id.clone(), input);
            // A new account's name is its address; show the field empty until the person names it.
            let text = if account.display_name == account.email { "" } else { account.display_name.as_str() };
            let input = cx.new(|cx| TextInput::new(window, cx).bordered().placeholder("Your name").with_text(text));
            let id = account.id.clone();
            let focus = input.read(cx).focus_handle(cx);
            cx.on_blur(&focus, window, move |this, _, cx| { this.save_name(&id, cx); }).detach();
            cx.subscribe_in(&input, window, Self::escape_to_settings).detach();
            self.names.insert(account.id.clone(), input);
        }
    }

    /// Esc in an account page's field goes back to the list, like Esc outside it.
    fn escape_to_settings(&mut self, _: &Entity<TextInput>, e: &TextInputEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(e, TextInputEvent::Escape) && matches!(self.page, Page::Settings(Some(_))) { self.close_account_settings(window, cx); }
    }

    /// Saves "Nickname" on blur and at quit. False only when the write failed.
    /// Markdown or HTML for the account's signature, saved at once. Only a Markdown field styles its text.
    pub(crate) fn set_signature_html(&mut self, id: &str, html: bool, cx: &mut Context<Self>) {
        if self.signature_html.contains(id) == html { return; }
        if let Some(live) = &self.live {
            if let Err(e) = live.store.with_short_lock_wait(|store| store.set_signature_html(id, html)) {
                self.notify(format!("Could not save signature: {e}"), cx);
                return;
            }
        }
        if html { self.signature_html.insert(id.into()); } else { self.signature_html.remove(id); }
        if let Some(input) = self.signatures.get(id) { input.update(cx, |input, cx| input.set_markdown(!html, cx)); }
        cx.notify();
    }

    pub(crate) fn save_nickname(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(input) = self.nicknames.get(id) else { return true };
        let Some(live) = &mut self.live else { return true };
        let Some(account) = live.accounts.iter_mut().find(|a| a.id == id) else { return true };
        let mut changed = account.clone();
        changed.nickname = Some(input.read(cx).text().to_owned());
        if changed.nickname() == account.nickname() { return true; }
        match live.store.with_short_lock_wait(|store| store.set_account_nickname(&changed)) {
            Ok(()) => account.nickname = changed.nickname().map(str::to_owned),
            Err(e) => { self.notify(format!("Could not save nickname: {e}"), cx); return false; }
        }
        cx.notify();
        true
    }

    /// Saves "Your name" on blur and at quit. An empty name falls back to the address. False only when the write failed.
    pub(crate) fn save_name(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(input) = self.names.get(id) else { return true };
        let name = input.read(cx).text().trim().to_string();
        let Some(live) = &mut self.live else { return true };
        let Some(account) = live.accounts.iter_mut().find(|a| a.id == id) else { return true };
        let name = if name.is_empty() { account.email.clone() } else { name };
        if account.display_name == name { return true; }
        let mut changed = account.clone();
        changed.display_name = name;
        match live.store.with_short_lock_wait(|store| store.set_account_name(&changed)) {
            Ok(()) => *account = changed,
            Err(e) => { self.notify(format!("Could not save your name: {e}"), cx); return false; }
        }
        cx.notify();
        true
    }

    pub(crate) fn start_password_change(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new(window, cx).bordered().masked().placeholder("New password"));
        cx.subscribe_in(&input, window, |this, _, e: &TextInputEvent, window, cx| match e {
            TextInputEvent::Enter => this.save_password(window, cx),
            TextInputEvent::Escape => this.cancel_password_change(window, cx),
            // Typing during the check stops waiting for it: the field now holds a password nobody sent.
            TextInputEvent::Changed => if let Some(form) = &mut this.new_password { form.error = None; form.checking = false; },
        }).detach();
        window.focus(&input.read(cx).focus_handle(cx));
        self.new_password = Some(crate::settings::NewPassword { id, input, checking: false, attempt: 0, error: None });
        cx.notify();
    }

    pub(crate) fn cancel_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_password = None;
        window.focus(&self.focus);
        cx.notify();
    }

    /// The worker tries the password with both servers and saves it only when they accept it.
    pub(crate) fn save_password(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.new_password else { return };
        if form.checking { return; }
        let password = Zeroizing::new(form.input.read(cx).text().to_string());
        if password.is_empty() {
            form.error = Some("Type the new password first.".into());
            return cx.notify();
        }
        let Some(live) = &self.live else { return };
        static ATTEMPTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        form.attempt = ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !live.bridge.send(Cmd::ChangePassword(form.id.clone(), form.attempt, password)) {
            return self.worker_gone(cx);
        }
        form.checking = true;
        form.error = None;
        cx.notify();
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An account page's controls leave the screen; the window keeps the keys.
        window.focus(&self.focus);
        self.release(false, cx);
        self.confirm_empty_trash = false;
        #[cfg(target_os = "macos")]
        { self.default_mail = crate::default_mail::is_default(); }
        self.set_page(Page::Settings(None), cx);
        cx.notify();
    }

    /// Settings shows the row only on macOS.
    pub(crate) fn make_default_mail(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            if !crate::default_mail::make_default() { self.notify("Could not make lagom the default mail app", cx); }
            self.default_mail = crate::default_mail::is_default();
        }
        cx.notify();
    }

    /// Settings, scrolled to the keyboard shortcuts at its end.
    pub(crate) fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.settings_scroll.scroll_to_bottom();
    }

    /// `Some`: Remove on that account's page waits for a yes; `None`: Keep.
    pub(crate) fn confirm_remove(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // The pressed button leaves the screen; the window keeps the keys.
        window.focus(&self.focus);
        self.confirm_remove_account = id.is_some();
        if let Some(id) = id {
            // The demo has no store; a failed count still warns.
            self.remove_note = self.live.as_ref().map_or_else(|| Ok("Your mail stays with your provider.".into()), |live| live.store.removal_note(&id))
                .unwrap_or_else(|_| "Your mail stays with your provider. Removing the account also deletes its drafts and unsent messages in lagom.".into());
            self.set_page(Page::Settings(Some(id)), cx);
        }
        cx.notify();
    }

    pub(crate) fn open_account_settings(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_remove_account = false;
        self.prepare_signatures(window, cx);
        // The row that opened the page leaves the screen; the window keeps the keys.
        window.focus(&self.focus);
        self.set_page(Page::Settings(Some(id)), cx);
        cx.notify();
    }

    pub(crate) fn close_account_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_remove_account = false;
        self.set_page(Page::Settings(None), cx);
        window.focus(&self.focus);
        cx.notify();
    }

    /// Accounts whose browser sign-in runs now.
    pub(super) fn signing_in_accounts(&self) -> Vec<String> {
        self.live.as_ref().map(|l| l.sync.iter().filter(|(_, s)| matches!(s, SyncState::SigningIn)).map(|(id, _)| id.clone()).collect()).unwrap_or_default()
    }

    /// "Sign in again" on a Google or Microsoft account's page, or its cancel while the browser is open.
    pub(crate) fn sign_in_again(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return self.notify("Demo mode: nothing to sign in to", cx) };
        let cmd = if matches!(live.sync.get(id), Some(SyncState::SigningIn)) { Cmd::CancelSignIn } else { Cmd::Reauthenticate(id.into()) };
        if !live.bridge.send(cmd) { self.worker_gone(cx); }
    }

    /// Deletes the keychain secret and every local row of the account. The server keeps its mail.
    pub(crate) fn remove_account(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.confirm_remove_account = false;
        let Some(live) = &mut self.live else { return if self.review { self.review(false, window, cx) } };
        if !live.bridge.send(Cmd::RemoveAccount(id.clone())) {
            return self.worker_gone(cx);
        }
        live.accounts.retain(|a| a.id != id);
        live.current = 0;
        self.inbox = Inbox::live();
        self.reading_thread = None;
        self.close_popouts(None, cx);
        self.clear_motion();
        // Welcome follows once the worker confirms the last removal (`on_events`).
        self.set_page(Page::Settings(None), cx);
        cx.notify();
    }

    /// Starts or ends the store-review demo: the `LAGOM_DEMO=1` sample mail, with no server, password or
    /// store rows. Real accounts and the keychain stay as they are; only the flag file changes.
    fn review(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Only from an empty app: real accounts would keep syncing, notifying and badging under the sample mail.
        if on && self.live.as_ref().is_some_and(|l| !l.accounts.is_empty()) {
            return self.notify("The demo opens only when lagom has no accounts", cx);
        }
        let Some(path) = review_marker(cx) else { return self.notify("Could not find lagom's data folder", cx) };
        let done = if on { std::fs::write(&path, b"") } else {
            std::fs::remove_file(&path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
        };
        if let Err(e) = done { return self.notify(format!("Could not {} the demo: {e}", if on { "start" } else { "end" }), cx) }
        // Popouts belong to this view; the new one starts without them. Open agent requests wait for live mail.
        self.close_popouts(None, cx);
        if self.live.is_some() { *cx.default_global::<crate::agent::confirm::Waiting>() = std::mem::take(&mut self.agent_sheets); }
        window.replace_root(cx, |window, cx| MainWindow::new(on, window, cx));
    }

    pub(crate) fn settings_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_account(window, cx);
    }
}

/// `LAGOM_TEST_ACCOUNT=email|password|imap host:port|smtp host:port|tls,starttls or plain`
/// fills the form and presses Connect: the real add-account path, for end-to-end runs.
/// Only with `LAGOM_DATA_DIR`, so it never writes into the owner's store.
fn test_hook(add: &Entity<AddAccount>, window: &mut Window, cx: &mut Context<MainWindow>) {
    let (Ok(spec), Some(_)) = (std::env::var("LAGOM_TEST_ACCOUNT"), std::env::var_os("LAGOM_DATA_DIR")) else { return };
    let parts: Vec<&str> = spec.split('|').collect();
    let [email, password, imap, smtp, security] = parts[..] else { return };
    let security = match security {
        "plain" => lagom_core::account::Security::Plain,
        "starttls" => lagom_core::account::Security::StartTls,
        _ => lagom_core::account::Security::Tls,
    };
    let split = |s: &str| s.rsplit_once(':').map(|(h, p)| (h.to_string(), p.to_string())).unwrap_or_default();
    let ((imap_host, imap_port), (smtp_host, smtp_port)) = (split(imap), split(smtp));
    let servers = crate::accounts::Servers { imap_host, imap_port, imap_security: security, smtp_host, smtp_port, smtp_security: security };
    let connect = std::env::var("LAGOM_SCREEN").as_deref() != Ok("add-account-form");
    add.update(cx, |add, cx| {
        add.fill(email, password, &servers, window, cx);
        if connect {
            add.connect(window, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use lagom_core::account::{Security, ServerConfig};

    #[gpui::test]
    fn list_reads_run_off_the_ui_thread_and_never_go_back_in_time(cx: &mut TestAppContext) {
        INLINE_READS.set(false);
        let (view, cx, _rx) = window(cx);
        let rows = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.inbox.list().len());
        // A request during a read keeps the old list on screen and coalesces into one follow-up.
        view.update(cx, |v, cx| { v.inbox = Inbox::live(); incoming(v, 1); v.reload(cx); incoming(v, 2); v.reload(cx); });
        assert_eq!(rows(cx), 0);
        cx.run_until_parked();
        assert_eq!(rows(cx), 2);
        let (key, old, before_op) = view.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            assert!(live.read.is_none() && live.shown == live.reads);
            let key = v.read_key().unwrap();
            let old = || mail::load_accounts(&live.store, &live.accounts, &key.account, None, key.view, key.limit, now(), vec![], key.group);
            (key.clone(), old(), old())
        });
        view.update(cx, |v, cx| { incoming(v, 3); v.reload(cx); });
        cx.run_until_parked();
        assert_eq!(rows(cx), 3);
        assert_eq!(view.read_with(cx, |v, _| v.today.unread), 3);
        // A result from an older generation, for the same list, must not overwrite the newer one.
        view.update(cx, |v, cx| v.read_done(1, key.clone(), vec![], old, cx));
        assert_eq!(rows(cx), 3);
        // A read requested before an optimistic change never lands, even once the op is done
        // without a reload (a stopped worker); its completion reads again instead.
        view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            live.reads += 1;
            let generation = live.reads;
            let op = live.op(Op::Undo(0));
            live.ops.remove(&op);
            v.read_done(generation, key, vec![], before_op, cx);
            assert!(v.live.as_ref().unwrap().read.is_some());
        });
        assert_eq!(rows(cx), 3);
        cx.run_until_parked();
        assert_eq!(rows(cx), 3);
        view.read_with(cx, |v, _| assert_eq!(v.live.as_ref().unwrap().shown, v.live.as_ref().unwrap().reads));
        INLINE_READS.set(true);
    }

    #[gpui::test]
    fn loading_rows_stand_in_for_inbox_zero_during_a_first_inbox_sync(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            v.inbox = Inbox::live();
            let live = v.live.as_mut().unwrap();
            let id = live.account().unwrap().id.clone();
            live.sync.insert(id, SyncState::Syncing);
            v.reload(cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.list_loading()), "folders not listed yet");
        let folder = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let folder = live.store.save_folder(&live.account().unwrap().id, "INBOX", Some("/"), lagom_core::store::FolderRole::Inbox).unwrap();
            v.reload(cx);
            folder
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.list_loading()), "a first sync is not inbox zero");
        // Without a running sync nothing more arrives: the list is what it is.
        view.update(cx, |v, cx| v.worker_gone(cx));
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.list_loading()), "a stopped worker ends loading");
        view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            let id = live.account().unwrap().id.clone();
            live.sync.insert(id, SyncState::Syncing);
            Store::open(live.store.path()).unwrap().finish_sync(folder, &HashSet::new(), 0, Some(1), None).unwrap();
            v.reload(cx);
        });
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.list_loading()), "a synced empty inbox is inbox zero, even while syncing again");
    }

    #[gpui::test]
    fn loading_rows_wait_for_every_shown_account_s_first_sync(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, rx) = window(cx);
        let loading = |cx: &mut VisualTestContext| { cx.run_until_parked(); view.read_with(cx, |v, _| v.list_loading()) };
        // The first account is synced and empty. The second waits for its turn: no state yet.
        let (first, second, inbox) = view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            let first = live.accounts[0].clone();
            let second = Account::new("second@lagom.test".into(), first.imap.clone(), first.smtp.clone()).unwrap();
            live.store.save_account(&second).unwrap();
            let synced = live.store.folders(&first.id, now()).unwrap()[0].id;
            Store::open(live.store.path()).unwrap().finish_sync(synced, &HashSet::new(), 0, Some(1), None).unwrap();
            let inbox = live.store.save_folder(&second.id, "INBOX", Some("/"), FolderRole::Inbox).unwrap();
            live.sync.insert(first.id.clone(), SyncState::Synced(0));
            live.accounts.push(second.clone());
            v.inbox = Inbox::live();
            v.reload(cx);
            (first.id, second.id, inbox)
        });
        assert!(loading(cx), "the unified Inbox waits for the second account");
        view.update(cx, |v, cx| { v.inbox.account_filter = Some(first.clone()); v.reload(cx); });
        assert!(!loading(cx), "the first account alone is at inbox zero");
        view.update(cx, |v, cx| v.switch_account(1, cx));
        assert!(loading(cx), "the second account alone has not started");
        for (state, loads) in [(SyncState::Syncing, true), (SyncState::ReauthRequired, false), (SyncState::Failed("offline".into()), false)] {
            view.update(cx, |v, _| { v.live.as_mut().unwrap().sync.insert(second.clone(), state); });
            assert_eq!(loading(cx), loads);
        }
        // A worker that stops before the second account's turn ends loading.
        view.update(cx, |v, _| { v.live.as_mut().unwrap().sync.remove(&second); });
        assert!(loading(cx));
        view.update(cx, |v, cx| v.worker_gone(cx));
        assert!(!loading(cx), "a stopped worker never gets to it");
        // Its Inbox is synced and empty: inbox zero for both.
        view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            live.sync.insert(second.clone(), SyncState::Syncing);
            Store::open(live.store.path()).unwrap().finish_sync(inbox, &HashSet::new(), 0, Some(1), None).unwrap();
            v.inbox.account_filter = None;
            v.reload(cx);
        });
        assert!(!loading(cx));
        // An account the stopped worker never removed comes back without a state.
        view.update(cx, |v, _| { v.live.as_mut().unwrap().sync.remove(&second); v.inbox.unsynced.insert(second.clone()); });
        assert!(loading(cx));
        drop(rx);
        assert!(!loading(cx));
    }

    #[gpui::test]
    fn loading_rows_stand_in_for_inbox_zero_until_the_first_read_lands(cx: &mut TestAppContext) {
        INLINE_READS.set(false);
        let (view, cx, _rx) = window(cx);
        // GPUI keeps debug bounds from earlier frames, so only a first appearance is checked.
        let drawn = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            (cx.debug_bounds("list-loading").is_some(), cx.debug_bounds("empty-mailbox").is_some())
        };
        // Startup: the read runs in the background and nothing is known yet.
        view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            live.sync.insert(live.accounts[0].id.clone(), SyncState::Synced(0));
            v.inbox = Inbox::live();
            v.reload(cx);
        });
        assert!(view.read_with(cx, |v, _| v.list_loading()));
        assert_eq!(drawn(cx), (true, false), "loading, not inbox zero");
        // A read with no rows: now the inbox really is at zero.
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.list_loading()));
        assert!(drawn(cx).1);
        // A failed read ends loading too, with the error.
        view.update(cx, |v, cx| {
            let key = v.read_key().unwrap();
            let live = v.live.as_mut().unwrap();
            v.inbox.landed = None;
            live.reads += 1;
            let generation = live.reads;
            v.read_done(generation, key, vec![], Err(lagom_core::Error::Invalid("broken")), cx);
        });
        assert!(!view.read_with(cx, |v, _| v.list_loading()));
        assert!(view.read_with(cx, |v, _| v.toast.is_some()), "the read error shows");
        let loading = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.list_loading());
        // Choosing the account again drops its rows, so it loads again.
        view.update(cx, |v, cx| v.switch_account(0, cx));
        assert!(loading(cx));
        cx.run_until_parked();
        assert!(!loading(cx));
        // Trash opened before its folder is known: the read that finds it ends loading.
        view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            live.store.save_folder(&live.account().unwrap().id, "Trash", Some("/"), lagom_core::store::FolderRole::Trash).unwrap();
            v.inbox = Inbox::live();
            v.open_box(v.inbox.find_kind(Kind::Trash), cx);
        });
        assert!(loading(cx));
        cx.run_until_parked();
        assert!(!loading(cx));
        // A read waiting behind a move still runs when the worker stops.
        view.update(cx, |v, cx| {
            v.live.as_mut().unwrap().op(Op::Undo(0));
            v.inbox = Inbox::live();
            v.reload(cx);
            assert!(v.live.as_ref().unwrap().read.is_none());
            v.worker_gone(cx);
        });
        cx.run_until_parked();
        assert!(!loading(cx));
        INLINE_READS.set(true);
    }

    #[gpui::test]
    fn a_row_selected_during_a_read_stays_listed(cx: &mut TestAppContext) {
        INLINE_READS.set(false);
        let (view, cx, _rx) = window(cx);
        let picked = view.update(cx, |v, cx| {
            v.inbox = Inbox::live();
            v.panes.group_conversations = false;
            v.live.as_mut().unwrap().limit = 2;
            let picked = (1..=3).map(|uid| incoming(v, uid)).last().unwrap().id;
            v.reload(cx);
            picked
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.inbox.select(1);
            v.reload(cx);
            // Two newer messages push the page past the row selected next.
            incoming(v, 4);
            incoming(v, 5);
            v.inbox.select(0);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let selected = v.inbox.single().and_then(|id| v.inbox.mail[id].store);
            assert_eq!(selected, Some(picked));
        });
        INLINE_READS.set(true);
    }

    #[gpui::test]
    fn search_hit_in_a_folder_opens_while_a_read_is_in_flight(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        INLINE_READS.set(false);
        let (view, cx, _rx) = window(cx);
        let (folder, hit) = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = live.account().unwrap().id.clone();
            let folder = live.store.save_folder(&account, "Projects", Some("/"), FolderRole::Other).unwrap();
            // The hit is the oldest, past a two-row page: selecting it reads the next page.
            let hit = (1..=3).map(|uid| live.store.save_message(&Message { summary: MessageSummary {
                account: account.clone(), folder, uid, date: uid as i64, message_id: format!("{uid}@test"), ..Default::default() }, ..Default::default() }).unwrap()).collect::<Vec<_>>()[0];
            // A fresh window: no folders known yet, the first read still running.
            v.inbox = Inbox::live();
            v.live.as_mut().unwrap().limit = 2;
            v.panes.group_conversations = false;
            v.reload(cx);
            (folder, hit)
        });
        view.update_in(cx, |v, window, cx| v.move_message(hit, window, cx));
        // The jump does not read on the UI thread: the old list stays until the reads land.
        view.read_with(cx, |v, _| {
            assert!(v.inbox.open.is_none() && v.inbox.list().is_empty());
            assert!(v.palette.is_none());
        });
        cx.run_until_parked();
        // The completion opens the folder, selects the hit and then opens the move palette.
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.open.map(|f| v.inbox.folders[f].store), Some(Some(folder)));
            assert_eq!(v.inbox.single().and_then(|id| v.inbox.mail[id].store), Some(hit));
            assert!(v.palette.is_some(), "Move opens its palette once the hit is selected");
        });
        INLINE_READS.set(true);
    }

    #[gpui::test]
    fn a_jump_selects_nothing_until_its_read_lands_and_navigation_cancels_it(cx: &mut TestAppContext) {
        INLINE_READS.set(false);
        let (view, cx, _rx) = window(cx);
        let (hit, newest) = view.update(cx, |v, cx| {
            v.inbox = Inbox::live();
            v.panes.group_conversations = false;
            let hit = incoming(v, 1).id;
            let newest = incoming(v, 2).id;
            v.reload(cx);
            (hit, newest)
        });
        cx.run_until_parked();
        let selected = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.inbox.single().and_then(|id| v.inbox.mail[id].store));
        view.update(cx, |v, cx| v.open_found(hit, None, cx));
        // Row 0 is not the hit: until the read lands, no key or render may act on it.
        assert_eq!(selected(cx), None);
        cx.run_until_parked();
        assert_eq!(selected(cx), Some(hit));
        // Opening another list before the read lands drops the jump.
        view.update(cx, |v, cx| { v.open_found(hit, None, cx); v.open_box(None, cx); });
        cx.run_until_parked();
        assert_eq!(selected(cx), Some(newest));
        // So does another section: the jump waiting for a fresh read must not bring Mail back.
        view.update(cx, |v, cx| { v.reload(cx); v.open_found(hit, None, cx); v.set_page(Page::Todo, cx); });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Todo)));
        INLINE_READS.set(true);
    }

    /// UI-thread time of one reload at 100k messages, with the read inline (as before) and on the
    /// background executor. `cargo test -p lagom [--release] reload_ui_thread_100k -- --ignored --nocapture`
    #[gpui::test]
    #[ignore]
    fn reload_ui_thread_100k(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let path = view.update(cx, |v, _| {
            v.inbox = Inbox::live();
            incoming(v, 1);
            v.live.as_ref().unwrap().store.path().to_owned()
        });
        // 100k messages in one thread pair each, every third read.
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute("WITH RECURSIVE seq(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM seq WHERE n<100000)
            INSERT INTO messages(account,folder,uid,message_id,thread_key,from_name,from_address,to_addresses,cc,subject,date,snippet,seen,flagged,has_attachments,size,body_text,thread_id)
            SELECT account,folder,n,'','','x','x@test','','','Subject',n,'',n%3=0,0,0,0,'',printf('thread-%d',n/2) FROM messages,seq WHERE uid=1", []).unwrap();
        for inline in [true, false] {
            INLINE_READS.set(inline);
            let mut best = std::time::Duration::MAX;
            for _ in 0..5 {
                let start = std::time::Instant::now();
                view.update(cx, |v, cx| v.reload(cx));
                best = best.min(start.elapsed());
                cx.run_until_parked();
            }
            assert!(view.read_with(cx, |v, _| v.inbox.list().len()) >= 200);
            // scripts/perf.py reads this line; the key is in docs/performance-budgets.toml.
            println!("perf reload.ui_thread_{} {:.3}", if inline { "inline" } else { "background" }, best.as_secs_f64() * 1000.);
        }
        // A jump to one old message (⌘K hit, notification): the call, not the read it starts.
        INLINE_READS.set(false);
        let hit: i64 = db.query_row("SELECT id FROM messages WHERE uid = 50", [], |r| r.get(0)).unwrap();
        let mut best = std::time::Duration::MAX;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            view.update(cx, |v, cx| v.open_found(hit, None, cx));
            best = best.min(start.elapsed());
            cx.run_until_parked();
            assert!(view.read_with(cx, |v, _| v.inbox.single().is_some_and(|id| v.inbox.members(id).iter().any(|&m| v.inbox.mail[m].store == Some(hit)))));
        }
        println!("perf reload.ui_thread_jump {:.3}", best.as_secs_f64() * 1000.);
        INLINE_READS.set(true);
    }

    #[gpui::test]
    fn review_normal_startup_restores_saved_pages(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("lagom-startup-pages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let store = Rc::new(Store::open(dir.join("mail.sqlite3")).unwrap());
        // With an account: an empty store opens on Welcome instead.
        let config = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain, username: "me@lagom.test".into() };
        store.save_account(&Account::new("me@lagom.test".into(), config.clone(), config).unwrap()).unwrap();
        let (bridge, _rx) = Bridge::detached();
        cx.update(|cx| cx.set_global(Mail {
            store, bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: Task::ready(()),
        }));
        let path = dir.join("window.json");
        for page in [StartPage::Calendar, StartPage::Home, StartPage::Todo, StartPage::Mail] {
            let mut panes = Panes::new(1440.);
            panes.start_page = page;
            panes.save(&path).unwrap();
            let handle = cx.update(|cx| crate::open_main_window(false, cx).unwrap());
            handle.update(cx, |v, window, _| {
                assert!(!v.demo);
                assert_eq!(v.preferences_path.as_ref(), Some(&path));
                assert!(matches!((&v.page, page), (Page::Calendar, StartPage::Calendar) | (Page::Home, StartPage::Home) | (Page::Todo, StartPage::Todo) | (Page::Mail, StartPage::Mail)));
                window.remove_window();
            }).unwrap();
            cx.run_until_parked();
        }
        let handle = cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        handle.update(cx, |v, _, cx| v.save_panes(cx)).unwrap();
        cx.run_until_parked();
        let (resume, wait) = tokio::sync::oneshot::channel();
        cx.update(|cx| {
            let tail = cx.background_executor().spawn(async move { wait.await.unwrap(); });
            cx.global_mut::<panes::Writes>().tail = Some(tail);
        });
        handle.update(cx, |v, window, cx| {
            v.show_section(2, window, cx);
            window.remove_window();
        }).unwrap();
        cx.run_until_parked();
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Mail);
        let handle = cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        handle.update(cx, |v, window, cx| {
            assert!(matches!(v.page, Page::Calendar));
            v.show_section(3, window, cx);
            window.remove_window();
        }).unwrap();
        resume.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(Panes::load(&path, 1440.).unwrap().start_page, StartPage::Todo);
        cx.update(|cx| cx.remove_global::<Mail>());
        for entry in std::fs::read_dir(&dir).unwrap() { std::fs::remove_file(entry.unwrap().path()).unwrap(); }
        std::fs::remove_dir(dir).unwrap();
    }

    #[gpui::test]
    fn review_no_account_opens_welcome_at_launch_and_after_the_last_removal(cx: &mut TestAppContext) {
        let welcome = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            cx.debug_bounds("welcome-add").is_some()
        };
        // A normal launch on an empty store.
        let dir = std::env::temp_dir().join(format!("lagom-first-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Rc::new(Store::open(dir.join("mail.sqlite3")).unwrap());
        let (bridge, _rx) = Bridge::detached();
        cx.update(|cx| cx.set_global(Mail { store, bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: Task::ready(()) }));
        {
            let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(false, "", window, cx));
            assert!(view.read_with(cx, |v, _| matches!(v.page, Page::AddAccount(_))));
            assert!(welcome(cx));
            view.update_in(cx, |_, window, _| window.remove_window());
        }
        cx.update(|cx| cx.remove_global::<Mail>());
        std::fs::remove_dir_all(dir).unwrap();
        // Removing one of two accounts stays in Settings; removing the last opens Welcome.
        let (view, cx, _rx) = window(cx);
        let config = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain, username: "other@lagom.test".into() };
        let other = Account::new("other@lagom.test".into(), config.clone(), config).unwrap();
        let ids = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            live.store.save_account(&other).unwrap();
            v.reload(cx);
            v.live.as_ref().unwrap().accounts.iter().map(|a| a.id.clone()).collect::<Vec<_>>()
        });
        assert_eq!(ids.len(), 2);
        view.update_in(cx, |v, window, cx| v.remove_account(ids[0].clone(), window, cx));
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None))));
        // The worker is detached here: the store plays its part. A failed removal keeps the account and Settings.
        view.update_in(cx, |v, window, cx| {
            v.live.as_ref().unwrap().store.delete_account(&ids[0]).unwrap();
            v.remove_account(ids[1].clone(), window, cx);
            v.on_events(vec![Event::Changed], window, cx);
        });
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None)) && v.live.as_ref().unwrap().accounts.len() == 1));
        view.update_in(cx, |v, window, cx| {
            v.live.as_ref().unwrap().store.delete_account(&ids[1]).unwrap();
            v.on_events(vec![Event::Changed], window, cx);
        });
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::AddAccount(_))));
        assert!(welcome(cx));
    }

    #[gpui::test]
    fn review_address_opens_the_demo_across_launches_until_its_account_is_removed(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("lagom-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Rc::new(Store::open(dir.join("mail.sqlite3")).unwrap());
        let (bridge, mut rx) = Bridge::detached();
        cx.update(|cx| cx.set_global(Mail { store: store.clone(), bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: Task::ready(()) }));
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(false, "", window, cx));
        let add = view.read_with(cx, |v, _| match &v.page { Page::AddAccount(add) => add.clone(), _ => panic!("first run opens Add account") });
        let servers = crate::accounts::Servers::for_provider(crate::accounts::Provider::Other);
        add.update_in(cx, |add, window, cx| { add.fill("Review@lagommail.app", "any", &servers, window, cx); add.connect(window, cx); });
        let root = |cx: &mut VisualTestContext| cx.update(|window, _| window.root::<MainWindow>().flatten().unwrap());
        let demo = root(cx);
        let marker = store.path().with_file_name("review-demo");
        // The flag makes the next launch open the demo (`main`); nothing reached the worker or the store.
        assert_eq!(cx.update(|_, cx| review_marker(cx)), Some(marker.clone()));
        assert!(marker.is_file() && demo.read_with(cx, |v, _| v.demo && v.review && v.live.is_none()));
        assert!(rx.try_recv().is_err() && store.accounts().unwrap().is_empty());
        assert!(cx.update(|_, cx| review_demo_on(cx)));
        // An account that lands in the store outside the demo ends it at the next window, and the flag goes.
        let config = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain, username: "me@lagom.test".into() };
        let real = Account::new("me@lagom.test".into(), config.clone(), config).unwrap();
        store.save_account(&real).unwrap();
        assert!(!cx.update(|_, cx| review_demo_on(cx)) && !marker.exists());
        store.delete_account(&real.id).unwrap();
        std::fs::write(&marker, b"").unwrap();
        // A live op that ends during the demo still leaves the shared list, so Empty Trash works again after it.
        cx.update(|_, cx| {
            cx.global::<Mail>().pending.borrow_mut().insert(7, Some("me".into()));
            Mail::dispatch(vec![Event::Op { op: 7, error: None }], cx);
            assert!(cx.global::<Mail>().pending.borrow().is_empty());
        });
        demo.update_in(cx, |v, window, cx| v.remove_account("personal".into(), window, cx));
        assert!(!marker.exists());
        assert!(root(cx).read_with(cx, |v, _| !v.demo && !v.review && v.live.is_some() && matches!(v.page, Page::AddAccount(_))));
        assert!(rx.try_recv().is_err());
        // With a real account the demo stays shut: that account would keep syncing and notifying under it.
        let live = root(cx);
        live.update_in(cx, |v, window, cx| { v.live.as_mut().unwrap().accounts = crate::mail::demo_accounts(); v.review(true, window, cx); });
        assert!(!marker.exists() && root(cx).read_with(cx, |v, _| !v.demo && v.live.is_some()));
        cx.update(|window, _| window.remove_window());
        cx.cx.update(|cx| cx.remove_global::<Mail>());
        let _ = std::fs::remove_dir_all(dir); // Windows can still hold the SQLite file open.
    }

    /// A demo window with a live side whose worker is `rx`: kept alive it never answers,
    /// dropped it has stopped.
    fn window(cx: &mut TestAppContext) -> (Entity<MainWindow>, &mut VisualTestContext, tokio::sync::mpsc::UnboundedReceiver<Cmd>) {
        cx.update(|cx| {
            bind_keys(cx);
            crate::text_input::bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| MainWindow::with_screen(true, "inbox", window, cx));
        let (bridge, rx) = crate::sync::Bridge::detached();
        let dir = std::env::temp_dir().join(format!("lagom-live-{}-{:?}-{:?}", std::process::id(), std::thread::current().id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain, username: "me@lagom.test".into() };
        let account = Account::new("me@lagom.test".into(), config.clone(), config).unwrap();
        let store = Rc::new(Store::open(dir.join("t.sqlite3")).unwrap());
        store.save_account(&account).unwrap();
        store.save_folder(&account.id, "INBOX", Some("/"), lagom_core::store::FolderRole::Inbox).unwrap();
        // Fixture rows count as synced: opening one does not fetch its body or inline parts again.
        rusqlite::Connection::open(store.path()).unwrap().execute_batch(
            "CREATE TRIGGER fixture_synced AFTER INSERT ON messages BEGIN UPDATE messages SET inline_loaded=1 WHERE id=NEW.id; END").unwrap();
        cx.cx.update(|cx| cx.set_global(crate::notifications::State {
            service: crate::notifications::Service::new().0, _events: Task::ready(()),
        }));
        view.update(cx, |v, cx| { v.live = Some(fixture_live(store, bridge)); v.page = Page::Mail; cx.notify(); });
        (view, cx, rx)
    }

    #[gpui::test]
    fn close_window_saves_dirty_composer_without_removing_main(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("c");
        cx.simulate_input("recipient@example.com");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Keep this text");
        let (store, compose) = view.read_with(cx, |v, _| (v.live.as_ref().unwrap().store.clone(), v.compose.clone().unwrap()));
        let expected = compose.read_with(cx, |c, cx| c.outgoing(cx));
        assert_eq!(expected.text, "Keep this text");
        cx.simulate_keystrokes("secondary-w");
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
        view.read_with(cx, |v, _| {
            assert!(v.compose.is_none());
            assert_eq!(v.drafts.len(), 1);
            assert_eq!(v.toast.as_ref().unwrap().0, "Draft saved");
        });
        let drafts = store.drafts().unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].text, expected.text);
        assert_eq!(drafts[0].to, expected.to.join(", "));
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| matches!(cmd, Cmd::Drafts(_))));
        let revision = store.draft_revision(&drafts[0].id).unwrap();
        cx.simulate_keystrokes("c secondary-w");
        assert_eq!(store.drafts().unwrap(), drafts);
        assert_eq!(store.draft_revision(&drafts[0].id).unwrap(), revision);
        assert!(view.read_with(cx, |v, _| v.toast.is_none()));
        cx.simulate_keystrokes("c secondary-a");
        cx.simulate_input("Temporary edit");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(store.drafts().unwrap()[0].text, "Temporary edit");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input(&expected.text);
        cx.simulate_keystrokes("secondary-w");
        assert!(view.read_with(cx, |v, _| v.compose.is_none() && v.toast.is_none()));
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(store.drafts().unwrap(), drafts);
        cx.simulate_keystrokes("c");
        cx.simulate_input(" More text");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        let autosaved = store.drafts().unwrap();
        assert_ne!(autosaved[0].text, drafts[0].text);
        cx.simulate_keystrokes("secondary-w");
        assert_eq!(store.drafts().unwrap(), autosaved);
        assert_eq!(view.read_with(cx, |v, _| v.toast.as_ref().unwrap().0.clone()), "Draft saved");
    }

    #[gpui::test]
    #[cfg(target_os = "macos")]
    fn close_window_keeps_quit_guard_without_an_active_window(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.cx.update(crate::menus::init);
        cx.simulate_keystrokes("r");
        cx.simulate_input("Pending edits");
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute_batch("CREATE TRIGGER refuse_quit BEFORE UPDATE ON drafts BEGIN SELECT RAISE(ABORT, 'fixture refusal'); END;").unwrap();
        cx.deactivate_window();
        cx.cx.update(|cx| {
            assert!(cx.active_window().is_none());
            cx.dispatch_action(&crate::menus::Quit);
        });
        cx.run_until_parked();
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
        assert!(cx.cx.update(|cx| cx.active_window().is_some()));
        view.read_with(cx, |v, _| {
            assert!(v.compose.is_some());
            assert!(v.toast.as_ref().unwrap().0.contains("Could not save local edits"));
        });
    }

    #[gpui::test]
    fn close_window_failed_save_keeps_the_composer_and_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        cx.simulate_keystrokes("r");
        cx.simulate_input("Do not lose this");
        let (store, compose) = view.read_with(cx, |v, _| (v.live.as_ref().unwrap().store.clone(), v.compose.clone().unwrap()));
        let expected = compose.read_with(cx, |c, cx| c.outgoing(cx));
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute_batch("CREATE TRIGGER refuse_save BEFORE UPDATE ON drafts BEGIN SELECT RAISE(ABORT, 'fixture refusal'); END;").unwrap();
        cx.simulate_keystrokes("secondary-w");
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
        assert_eq!(view.read_with(cx, |v, _| v.compose.clone()), Some(compose.clone()));
        assert_eq!(compose.read_with(cx, |c, cx| c.outgoing(cx)), expected);
        assert!(view.read_with(cx, |v, _| v.toast.is_none()));
        db.execute_batch("DROP TRIGGER refuse_save").unwrap();
        cx.simulate_keystrokes("secondary-w");
        assert!(view.read_with(cx, |v, _| v.compose.is_none()));
        assert_eq!(store.drafts().unwrap()[0].text, expected.text);
    }

    #[gpui::test]
    fn close_window_drops_clean_composer_without_a_draft(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        #[cfg(target_os = "macos")]
        cx.cx.update(crate::menus::init);
        cx.update(|window, _| window.activate_window());
        for open in ["c", "r"] {
            cx.simulate_keystrokes(open);
            cx.simulate_keystrokes("secondary-w");
            assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
            view.read_with(cx, |v, _| {
                assert!(v.compose.is_none() && v.drafts.is_empty());
                assert!(v.live.as_ref().unwrap().store.drafts().unwrap().is_empty());
                assert!(v.toast.is_none());
            });
        }
    }

    #[gpui::test]
    fn newsletter_text_yields_and_is_reused_for_reply(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let summary = incoming(v, 1);
            let html = format!("{}<p>Full reply text</p>", "<div style='display:none'>Hidden preheader</div>".repeat(50_000));
            let id = v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message {
                summary, body_text: "Full reply text".into(), body_html: Some(html),
            }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            let start = Instant::now();
            v.open_message(v.inbox.single().unwrap(), false, cx);
            eprintln!("newsletter open returned in {:?}", start.elapsed());
            assert_ne!(v.inbox.mail[v.inbox.single().unwrap()].body, ["Full reply text"], "HTML preparation must yield before conversion");
            id
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(v.inbox.mail[v.inbox.single().unwrap()].body, ["Full reply text"]);
            let db = rusqlite::Connection::open(v.live.as_ref().unwrap().store.path()).unwrap();
            db.execute("UPDATE messages SET body_text=x'ff',body_html=x'ff' WHERE id=?1", [id]).unwrap();
            v.reload(cx);
        });
        cx.simulate_keystrokes("r");
        // The HTML original is quoted apart from the body, with the prepared text in its "> " part.
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx).quoted.map(|q| q.text).unwrap_or_default());
        assert!(quote.ends_with("> Full reply text"), "{quote:?}");
    }

    #[gpui::test]
    fn pending_reply_uses_full_text_and_respects_newer_actions(cx: &mut TestAppContext) {
        for action in ["reply", "forward", "compose", "page", "select"] {
            let (view, cx, _rx) = window(cx);
            view.update_in(cx, |v, window, cx| {
                let summary = incoming(v, 1);
                v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message {
                    summary, body_text: format!("{}\nQuote tail", "x".repeat(100_001)), body_html: Some("<p>HTML alternative</p>".into()),
                }).unwrap();
                v.inbox = Inbox::live();
                v.reload(cx);
                v.inbox.select(0);
                let kind = if action == "forward" { ComposeKind::Forward } else { ComposeKind::Reply };
                v.compose_kind(v.inbox.single(), kind, window, cx);
                assert!(v.compose.is_none(), "compose must wait for background text preparation");
                match action {
                    "compose" => v.compose_kind(None, ComposeKind::Reply, window, cx),
                    "page" => v.set_page(Page::Home, cx),
                    "select" => v.select(|inbox| inbox.select(0), cx),
                    _ => {},
                }
            });
            let newer = view.read_with(cx, |v, _| v.compose.as_ref().map(|c| c.entity_id()));
            cx.run_until_parked();
            view.read_with(cx, |v, cx| {
                match action {
                    "reply" | "forward" => {
                        let body = v.compose.as_ref().unwrap().read(cx).outgoing(cx).quoted.map(|q| q.text).unwrap_or_default();
                        assert!(body.ends_with("> Quote tail"), "compose must keep text beyond the reading cap");
                        assert!(!v.inbox.mail[v.inbox.single().unwrap()].body.join("\n").contains("Quote tail"));
                    }
                    _ => assert_eq!(v.compose.as_ref().map(|c| c.entity_id()), newer),
                }
            });
        }
    }

    #[gpui::test]
    fn legacy_newsletter_reads_and_quotes_visible_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let mut summary = incoming(v, 1);
            summary.from_address = "sender@example.test".into();
            v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message {
                summary, body_text: "Hidden preheader and padding \u{34f}\u{200c}\u{a0} Hidden preview Invisible preview \u{a0}\n\nHello & welcome\n\u{a0}\nRead the news\n\u{a0}".into(),
                body_html: Some(include_str!("../../../../crates/lagom-core/tests/fixtures/newsletter.html").into()),
            }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            let selected = v.inbox.single().unwrap();
            v.open_message(selected, false, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let mail = &v.inbox.mail[v.inbox.single().unwrap()];
            assert_eq!(mail.body, ["Hello & welcome", "Read the news"]);
            assert_eq!(mail.rich.is_some(), cfg!(target_os = "linux"), "GPUI draws the HTML only without a web view");
        });
        cx.simulate_keystrokes("r");
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx).quoted.map(|q| q.text).unwrap_or_default());
        assert!(quote.ends_with("> Hello & welcome\n> \n> Read the news"), "{quote:?}");
        assert!(!quote.contains("font-size") && !quote.contains("tracking.example.test"));
    }

    #[gpui::test]
    fn reply_waits_for_inline_images_still_loading(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            rusqlite::Connection::open(store.path()).unwrap().execute_batch("DROP TRIGGER fixture_synced").unwrap();
            let summary = incoming(v, 1);
            let id = summary.id;
            store.save_message(&lagom_core::store::Message {
                summary, body_text: "Logo".into(), body_html: Some("<p>Logo</p><img src='cid:logo@test'>".into()),
            }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            v.open_message(v.inbox.single().unwrap(), false, cx);
            id
        });
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Inline(row)) if row == id));
        cx.simulate_keystrokes("r");
        assert!(view.read_with(cx, |v, _| v.compose.is_none()), "the reply waits for the images");
        view.update_in(cx, |v, window, cx| {
            let db = rusqlite::Connection::open(v.live.as_ref().unwrap().store.path()).unwrap();
            let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
            db.execute("INSERT INTO inline_parts VALUES (?1,'logo@test','image/png',?2)", rusqlite::params![id, png.as_slice()]).unwrap();
            db.execute("UPDATE messages SET inline_loaded=1 WHERE id=?1", [id]).unwrap();
            v.on_events(vec![Event::Inline { id, error: None }], window, cx);
        });
        cx.run_until_parked();
        let html = view.read_with(cx, |v, cx| v.compose.as_ref().expect("the reply opens once the images are in").read(cx).outgoing(cx).quoted.unwrap().html);
        assert!(html.contains("data:image/png;base64,iVBORw0KGgo="), "{html}");
    }

    #[gpui::test]
    fn large_body_shows_open_in_another_app(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let summary = incoming(v, 1);
            let id = summary.id;
            store.save_message(&lagom_core::store::Message { summary, body_text: lagom_core::mime::BODY_UNAVAILABLE.into(), body_html: None }).unwrap();
            assert!(store.inline_loaded(id).unwrap());
            v.reload(cx);
            v.inbox.select(0);
            v.open_message(v.inbox.single().unwrap(), false, cx);
            cx.notify();
            id
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("Open in another app").unwrap();
        cx.simulate_click(button.center(), Default::default());
        assert!(matches!(rx.try_recv(), Ok(Cmd::OpenMessage(row)) if row == id));
    }

    #[gpui::test]
    fn opening_a_body_sync_left_out_fetches_it_and_shows_the_html(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            rusqlite::Connection::open(store.path()).unwrap().execute_batch("DROP TRIGGER fixture_synced").unwrap();
            let summary = incoming(v, 1);
            let id = summary.id;
            store.save_message(&lagom_core::store::Message { summary, body_text: lagom_core::mime::BODY_UNAVAILABLE.into(), body_html: None }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            v.open_message(v.inbox.single().unwrap(), false, cx);
            id
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Open in another app").is_none());
        view.update_in(cx, |v, window, cx| {
            let selected = v.inbox.single().unwrap();
            assert!(matches!(rx.try_recv(), Ok(Cmd::Inline(row)) if row == id));
            assert_eq!(v.inbox.mail[selected].body, [lagom_core::mime::BODY_UNAVAILABLE]);
            v.on_events(vec![Event::Inline { id, error: Some("offline".into()) }], window, cx);
            assert_eq!(v.toast.as_ref().unwrap().0, "Could not download this message: offline");
            v.open_message(selected, false, cx);
            assert!(rx.try_recv().is_err(), "a failed download waits before it retries");
            // What the worker stores after the fetch.
            let db = rusqlite::Connection::open(v.live.as_ref().unwrap().store.path()).unwrap();
            db.execute("UPDATE messages SET body_text='Full text',body_html='<p>Full text</p>',snippet='Full text',inline_loaded=1 WHERE id=?1", [id]).unwrap();
            v.on_events(vec![Event::Inline { id, error: None }], window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let mail = &v.inbox.mail[v.inbox.single().unwrap()];
            assert_eq!(mail.html.as_ref().map(|h| h.as_ref()), Some("<p>Full text</p>"));
            assert_eq!(mail.body, ["Full text"]);
            assert_eq!(mail.snippet, "Full text");
        });
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn legacy_inline_failure_waits_before_retry_and_completion_survives_summary_reload(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            rusqlite::Connection::open(store.path()).unwrap().execute_batch("DROP TRIGGER fixture_synced").unwrap();
            let mut summary = incoming(v, 1);
            summary.has_attachments = true;
            let id = summary.id;
            store.save_message(&lagom_core::store::Message {
                summary, body_text: "Inline fixture".into(), body_html: Some("<img src='cid:logo@test'>".into()),
            }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            let selected = v.inbox.single().unwrap();
            v.open_message(selected, false, cx);
            v.reload(cx);
            v.open_message(selected, false, cx);
            assert!(rx.try_recv().is_err(), "CID scanning must also yield to the background executor");
            id
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            let selected = v.inbox.single().unwrap();
            assert!(matches!(rx.try_recv(), Ok(Cmd::Inline(row)) if row == id));
            assert!(rx.try_recv().is_err());
            v.on_events(vec![Event::Inline { id, error: Some("offline".into()) }], window, cx);
            assert!(!v.inbox.mail[selected].body.is_empty());
            assert!(!v.inbox.mail[selected].inline_pending);
            assert!(rx.try_recv().is_err());
        });
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(rx.try_recv().is_err(), "render must not retry a failed inline load");
        view.update_in(cx, |v, window, cx| {
            let selected = v.inbox.single().unwrap();
            let store = v.live.as_ref().unwrap().store.clone();
            let id = v.inbox.mail[selected].store.unwrap();
            v.reload(cx);
            v.open_current(false, cx);
            assert!(rx.try_recv().is_err(), "summary reload must retain the retry gate");
            assert!(v.inbox.mail[selected].inline_retry_after.unwrap() > std::time::Instant::now());
            v.inbox.mail[selected].inline_retry_after = Some(std::time::Instant::now());
            v.open_current(false, cx);
            assert!(matches!(rx.try_recv(), Ok(Cmd::Inline(row)) if row == id));
            v.open_message(selected, false, cx);
            assert!(rx.try_recv().is_err());
            let db = rusqlite::Connection::open(store.path()).unwrap();
            db.execute("INSERT INTO inline_parts VALUES (?1,'logo@test','image/png',x'00ff')", [id]).unwrap();
            db.execute("UPDATE messages SET inline_loaded=1 WHERE id=?1", [id]).unwrap();
            v.on_events(vec![Event::Inline { id, error: None }], window, cx);
            assert!(v.inbox.mail[selected].inline_retry_after.is_none());
            assert_eq!(v.inbox.mail[selected].inline[0].data, [0, 255]);
            v.reload(cx);
            assert_eq!(v.inbox.mail[selected].inline[0].data, [0, 255]);
            assert!(rx.try_recv().is_err());
        });
    }

    #[gpui::test]
    fn event_delete_is_offered_on_writable_calendars_confirms_and_reports(cx: &mut TestAppContext) {
        use crate::sync::DeleteResult;
        let (view, cx, mut rx) = window(cx);
        // The week on screen keeps only its own events open; noon keeps the event inside today.
        let now = chrono::Local::now().date_naive().and_hms_opt(12, 0, 0).unwrap().and_local_timezone(chrono::Local).unwrap();
        let entry = |calendar: &str, account: &str| lagom_core::calendar::AgendaEvent {
            account: account.into(), calendar: "Fixture calendar".into(), calendar_id: calendar.into(),
            event: lagom_core::calendar::Event {
                remote_id: "standup".into(), title: "Standup".into(), start: now.to_rfc3339(), end: (now + chrono::Duration::minutes(15)).to_rfc3339(),
                start_utc: now.timestamp(), end_utc: now.timestamp() + 900, all_day: false, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false,
            },
        };
        let account = view.update_in(cx, |v, window, cx| {
            v.demo = false;
            let live = v.live.as_mut().unwrap();
            live.accounts[0].auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            let account = live.accounts[0].clone();
            live.store.save_authorized_account(&account, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            let calendars = [("primary", true), ("holidays", false)].map(|(id, writable)| (lagom_core::calendar::Calendar {
                remote_id: id.into(), name: "Fixture calendar".into(), color: None, shown: true, writable,
            }, vec![]));
            live.store.replace_calendar_window(&account.id, 0, i64::MAX, &calendars).unwrap();
            live.store.insert_calendar_event(&account.id, "primary", &entry("primary", &account.id).event).unwrap();
            live.store.insert_calendar_event(&account.id, "holidays", &entry("holidays", &account.id).event).unwrap();
            v.show_section(2, window, cx);
            v.show_event(entry("holidays", &account.id));
            assert!(!v.week.delete_offered, "a read-only calendar offers no Delete");
            v.show_event(entry("primary", &account.id));
            cx.notify();
            account.id
        });
        cx.run_until_parked();
        let click = |cx: &mut VisualTestContext, label: &'static str| {
            let at = cx.debug_bounds(label).unwrap_or_else(|| panic!("{label} is not shown")).center();
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
        };
        let mut command = |expected: Option<&str>| {
            let Cmd::DeleteEvent { op, account: a, calendar, id, etag } = rx.try_recv().unwrap() else { panic!("expected delete command") };
            assert_eq!((a.as_str(), calendar.as_str(), id.as_str(), etag.as_deref()), (account.as_str(), "primary", "standup", expected));
            op
        };
        let preview = |cx: &mut VisualTestContext, op, title: &str, etag: &str| {
            let mut event = entry("primary", &account).event;
            event.title = title.into();
            event.guests.push(lagom_core::calendar::Guest { email: "host@example.test".into(), name: None, reply: "accepted".into(), organizer: true });
            let result = DeleteResult::Confirm { event: Box::new(event), etag: etag.into() };
            view.update_in(cx, |v, window, cx| {
                v.on_events(vec![Event::EventDeleted { op, result }], window, cx);
                assert_eq!(v.displayed_event().unwrap().event.title, title);
            });
            cx.run_until_parked();
        };
        click(cx, "Delete event");
        preview(cx, command(None), "Moved standup", r#""v1""#);
        assert!(cx.debug_bounds("Remove this event from your calendar? The organizer keeps it.").is_some());
        click(cx, "Cancel");
        click(cx, "Delete event");
        let failed = command(None);
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::EventDeleted { op: failed, result: DeleteResult::Failed("Calendar unavailable".into()) }], window, cx);
            assert_eq!(v.toast.as_ref().unwrap().0, "Could not delete event: Calendar unavailable");
        });
        cx.run_until_parked();
        click(cx, "Delete event");
        preview(cx, command(None), "Moved standup", r#""v1""#);
        click(cx, "Delete");
        let first = command(Some(r#""v1""#));
        preview(cx, first, "Changed again", r#""v2""#);
        assert!(cx.debug_bounds("The event changed. Review it before deleting.").is_some());
        click(cx, "Delete");
        let retry = command(Some(r#""v2""#));
        assert_ne!(retry, first);

        view.update_in(cx, |v, window, cx| {
            v.show_event(entry("holidays", &account));
            v.show_event(entry("primary", &account));
            v.on_events(vec![Event::EventDeleted { op: first, result: DeleteResult::Deleted }], window, cx);
            assert_eq!(v.displayed_event().unwrap().event.title, "Changed again", "reselection and a late completion must keep the pending revision");
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("event-deleting").is_some(), "reselecting the event keeps its delete pending");
        view.update_in(cx, |v, window, cx| {
            v.show_event(entry("holidays", &account));
            let event = Box::new(entry("primary", &account).event);
            v.on_events(vec![Event::EventDeleted { op: retry, result: DeleteResult::Confirm { event, etag: "v3".into() } }], window, cx);
            assert_eq!(v.week.detail.as_ref().unwrap().calendar_id, "holidays", "a conflict must leave the other event open");
            assert_eq!(v.toast.as_ref().unwrap().0, "The event changed and was not deleted");
            v.show_event(entry("primary", &account));
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "Delete event");
        let gone = command(None);
        view.update_in(cx, |v, window, cx| {
            v.show_event(entry("holidays", &account));
            v.on_events(vec![Event::EventDeleted { op: gone, result: DeleteResult::Gone }], window, cx);
            assert_eq!(v.week.detail.as_ref().unwrap().calendar_id, "holidays", "removing the first event must leave the other event open");
            assert_eq!(v.toast.as_ref().unwrap().0, "Event is no longer on Google Calendar");
            v.show_event(entry("primary", &account));
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "Delete event");
        preview(cx, command(None), "Another attempt", r#""v3""#);
        click(cx, "Delete");
        command(Some(r#""v3""#));
        view.update(cx, |v, cx| {
            v.worker_gone(cx);
            assert!(v.toast.as_ref().unwrap().0.contains(crate::sync::DELETE_UNCONFIRMED));
            assert_eq!(v.displayed_event().unwrap().event.title, "Standup", "the worker stop clears the pending revision");
        });
    }

    #[gpui::test]
    fn calendar_creation_cancel_dispatch_and_completion_reload_immediately(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            v.demo = false;
            let live = v.live.as_mut().unwrap();
            live.accounts[0].auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            let account = &live.accounts[0];
            live.store.save_authorized_account(account, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            let calendars = [("a", true), ("b", true), ("read-only", false)].map(|(id, writable)| (lagom_core::calendar::Calendar {
                remote_id: id.into(), name: "Fixture calendar".into(), color: None, shown: true, writable,
            }, vec![]));
            live.store.replace_calendar_window(&account.id, 0, i64::MAX, &calendars).unwrap();
            v.show_section(2, window, cx);
        });
        cx.simulate_keystrokes("n");
        cx.simulate_input("Discard fixture");
        cx.simulate_keystrokes("escape");
        assert!(rx.try_recv().is_err(), "Esc must not send any command");
        cx.simulate_keystrokes("n");
        cx.simulate_input("Created fixture");
        cx.run_until_parked();
        assert!(cx.debug_bounds("event-calendar-0").is_some());
        assert!(cx.debug_bounds("event-calendar-1").is_some());
        assert!(cx.debug_bounds("event-calendar-2").is_none());
        let calendar = cx.debug_bounds("event-calendar-1").unwrap().center();
        cx.simulate_click(calendar, Default::default());
        let meet = cx.debug_bounds("Add Google Meet").unwrap().center();
        cx.simulate_click(meet, Default::default());
        for (field, value) in [("event-field-2", "09:00"), ("event-field-4", "09:45")] {
            let at = cx.debug_bounds(field).unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.simulate_keystrokes("secondary-a");
            cx.simulate_input(value);
        }
        cx.simulate_keystrokes("enter enter");
        let (mut op, account, calendar, draft) = match rx.try_recv().unwrap() {
            Cmd::CreateEvent { op, account, calendar, event } => (op, account, calendar, event),
            _ => panic!("expected calendar command"),
        };
        assert_eq!(calendar, "b");
        assert!(draft.meet);
        assert!(rx.try_recv().is_err(), "repeated Return must not duplicate a request");
        cx.simulate_input("Do not edit while saving");
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::EventCreated { op, error: Some("Fixture refused".into()) }], window, cx));
        cx.simulate_keystrokes("enter");
        match rx.try_recv().unwrap() {
            Cmd::CreateEvent { op: retry, event, .. } => { op = retry; assert_eq!(event.title, "Created fixture"); }
            _ => panic!("failed save must retain the original draft"),
        }
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::EventCreated { op: op + 1, error: None }], window, cx);
            assert!(v.week.editor.is_some(), "unrelated completions cannot close the sheet");
            let mut event = draft.event("created".into()).unwrap();
            event.join_url = None;
            v.live.as_ref().unwrap().store.insert_calendar_event(&account, &calendar, &event).unwrap();
            v.on_events(vec![Event::EventCreated { op, error: None }], window, cx);
            assert!(v.week.editor.is_none());
            assert!(v.today.events.iter().any(|e| e.event.remote_id == "created"));
        });
        cx.run_until_parked();
        // Keep the fixture's morning event visible independently of the current time.
        view.update(cx, |v, cx| { v.week.scroll_to_now = false; v.week.scroll.set_offset(gpui::point(px(0.), px(-480.))); cx.notify(); });
        cx.run_until_parked();
        let day = chrono::Datelike::weekday(&chrono::Local::now()).num_days_from_monday();
        let event = cx.debug_bounds(format!("week-event-{day}-0").leak()).unwrap();
        cx.simulate_click(event.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("event-detail").is_some());
        assert!(cx.debug_bounds("Join").is_none());
        view.update_in(cx, |v, window, cx| {
            let mut event = draft.event("created".into()).unwrap();
            event.join_url = Some("https://meet.example.test/fixture".into());
            let store = &v.live.as_ref().unwrap().store;
            let mut other = event.clone();
            other.start_utc -= 3600;
            other.join_url = Some("https://meet.example.test/other-calendar".into());
            store.insert_calendar_event(&account, "a", &other).unwrap();
            store.insert_calendar_event(&account, &calendar, &event).unwrap();
            v.on_events(vec![Event::Changed], window, cx);
            assert_eq!(v.week.detail.as_ref().unwrap().event, event, "an open detail must receive the completed conference");
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("event-detail").is_some());
        assert!(cx.debug_bounds("Join").is_some());
        assert!(rx.try_recv().is_err(), "completion must display the cached event without fetching");
        view.update_in(cx, |v, window, cx| {
            v.live.as_ref().unwrap().store.delete_calendar_event(&account, &calendar, "created").unwrap();
            v.on_events(vec![Event::Changed], window, cx);
            assert!(v.week.detail.is_none(), "a deleted event must not leave a stale detail or select a different calendar");
        });
    }

    #[gpui::test]
    fn shift_u_uses_batch_read_path_and_rolls_back_rejection(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=3 { incoming(v, uid); }
            v.panes.group_conversations = false;
            v.inbox = Inbox::live();
            v.reload(cx);
            v.filter_unread(true, cx);
            v.inbox.select_all();
        });
        cx.simulate_keystrokes("shift-u");
        let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(commands.len(), 3);
        let events = commands.into_iter().map(|cmd| match cmd {
            Cmd::Op { op, act: Act::Read(true), .. } => Event::Op { op, error: Some("fixture rejected read".into()) },
            _ => panic!("Shift+U must use the batch read command"),
        }).collect();
        assert!(view.read_with(cx, |v, _| v.inbox.list().is_empty()));
        view.update_in(cx, |v, window, cx| v.on_events(events, window, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.list().len(), 3);
            assert!(v.inbox.list().iter().all(|&id| v.inbox.mail[id].unread));
        });
    }

    #[gpui::test]
    fn review_home_count_excludes_pending_moves(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            for uid in 1..=7 { incoming(v, uid); }
            v.panes.group_conversations = false;
            v.inbox = Inbox::live();
            v.reload(cx);
            let moved = v.inbox.mail[v.inbox.current().unwrap()].store.unwrap();
            v.act(Move::Done, cx);
            assert!(matches!(rx.try_recv(), Ok(Cmd::Op { id, act: Act::Archive, .. }) if id == moved));
            v.show_home(window, cx);
            assert_eq!(v.today.unread, 6);
        });
    }

    #[gpui::test]
    fn review_home_rejects_deferred_click_after_move_replaces_store_row(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            incoming(v, 1);
            incoming(v, 2);
            v.panes.group_conversations = false;
            v.inbox = Inbox::live();
            v.reload(cx);
            let moved = v.inbox.mail[v.inbox.current().unwrap()].store.unwrap();
            let store = v.live.as_ref().unwrap().store.clone();
            let account = store.message_summary(moved).unwrap().account;
            v.act(Move::Done, cx);
            let Cmd::Op { op, id, act: Act::Archive } = rx.try_recv().unwrap() else { panic!("missing move") };
            assert_eq!(id, moved);
            v.show_home(window, cx);
            v.open_notification(crate::notifications::Target { account: account.clone(), message: Some(moved) }, window, cx);
            assert!(v.live.as_ref().unwrap().notification_target.is_some());
            // IMAP MOVE replaces the source row with a destination row during sync.
            let mut message = store.message(moved).unwrap();
            message.summary.folder = store.save_folder(&account, "Archive", None, lagom_core::store::FolderRole::Archive).unwrap();
            let replacement = store.save_message(&message).unwrap();
            store.delete_message(moved).unwrap();
            assert_ne!(replacement, moved);
            v.on_events(vec![Event::Op { op, error: None }], window, cx);
            assert!(matches!(v.page, Page::Home), "a stale target must not open the remaining Inbox message");
            assert!(v.live.as_ref().unwrap().notification_target.is_none());
            assert!(v.toast.as_ref().unwrap().0.contains("no longer available"));
        });
        cx.run_until_parked();
        assert!(rx.try_recv().is_err(), "rejecting the click must not mark another message read");
    }

    #[gpui::test]
    fn review_home_calendar_consent_survives_cached_events_and_mixed_accounts(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let account = view.update_in(cx, |v, window, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut account = store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            store.save_account(&account).unwrap();
            let day = chrono::Local::now().date_naive();
            let start = super::super::agenda::day_start(day, &chrono::Local);
            store.replace_calendar_window(&account.id, start - 7 * 86400, start + 60 * 86400,
                &[(lagom_core::calendar::Calendar { remote_id: "primary".into(), name: "Fixture".into(), color: None, shown: true, writable: false },
                    vec![lagom_core::calendar::Event { remote_id: "cached".into(), title: "Cached event".into(), start: day.to_string(), end: day.succ_opt().unwrap().to_string(),
                        start_utc: start, end_utc: start + 86400, all_day: true, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false }])]).unwrap();
            store.set_account_scopes(&account.id, "").unwrap();
            v.on_events(vec![Event::CalendarSync(account.id.clone(), SyncState::Failed("Calendar permission revoked".into())), Event::Changed], window, cx);
            v.show_section(2, window, cx);
            account
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("allow-calendar-0").is_some(), "cached events must not hide revoked consent");
        assert!(cx.debug_bounds("week-grid").is_some());
        view.update_in(cx, |v, window, cx| {
            let store = &v.live.as_ref().unwrap().store;
            let mut other = account.clone();
            other.id = "second-calendar".into();
            other.email = "second@example.test".into();
            store.save_authorized_account(&other, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            v.on_events(vec![Event::Changed], window, cx);
        });
        cx.run_until_parked();
        let ix = view.read_with(cx, |v, _| v.today.calendar_accounts.iter().position(|(a, _)| a.id == account.id).unwrap());
        let button = cx.debug_bounds(format!("allow-calendar-{ix}").leak()).expect("another authorized account must not hide consent");
        cx.simulate_click(button.center(), Default::default());
        assert!(matches!(rx.try_recv(), Ok(Cmd::AllowCalendar(id)) if id == account.id));
    }

    #[gpui::test]
    fn review_home_calendar_reopened_offline_uses_successful_fetch_bounds(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_mut().unwrap();
            let mut account = live.store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            live.store.save_authorized_account(&account, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            let fetched = chrono::Local::now().timestamp() - 90 * 86400;
            live.store.replace_calendar_window(&account.id, fetched - 7 * 86400, fetched + 60 * 86400, &[]).unwrap();
            live.store = Rc::new(Store::open(live.store.path()).unwrap());
            v.show_section(2, window, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("week-unsynced").is_some(), "today has never been fetched");
        assert!(cx.debug_bounds("week-grid").is_none());
    }

    #[gpui::test]
    fn home_unread_opens_inbox_and_default_tasks_include_future_tasks(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            for uid in 1..=7 { incoming(v, uid); }
            let store = &v.live.as_ref().unwrap().store;
            let list = store.default_task_list().unwrap();
            store.add_task(list, "Future task", "", Some("2099-12-31".into())).unwrap();
            v.reload(cx);
            v.show_home(window, cx);
            assert_eq!(v.today.unread, 7);
            assert_eq!(v.today.mail.len(), 3, "Today lists the newest three, as iOS and Android");
            assert_eq!(v.today.tasks.len(), 1);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("home-unread").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, _| {
            assert!(matches!(v.page, Page::Mail));
            assert!(v.inbox.open.is_none());
        });
        cx.simulate_keystrokes("secondary-4");
        view.read_with(cx, |v, _| { assert!(matches!(v.page, Page::Todo)); assert_eq!(v.today.tasks[0].title, "Future task"); });
        cx.simulate_keystrokes("secondary-1");
        assert_eq!(view.read_with(cx, |v, _| v.today.tasks.len()), 1);
        cx.run_until_parked();
        let newest = view.read_with(cx, |v, _| v.today.mail[0].store);
        let at = cx.debug_bounds("home-mail-0").unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(matches!(v.page, Page::Mail));
            assert_eq!(v.inbox.current().and_then(|id| v.inbox.mail[id].store), newest);
        });
    }

    #[gpui::test]
    fn review_shortcuts_share_batch_reads_and_require_one_compose_target(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=2 {
                let m = incoming(v, uid);
                v.live.as_ref().unwrap().store.set_flags(m.folder, m.uid, true, false).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
        });
        cx.simulate_keystrokes("f shift-r");
        assert!(view.read_with(cx, |v, _| v.compose.is_none()));
        cx.simulate_keystrokes("shift-u");
        let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(commands.len(), 2);
        assert!(commands.iter().all(|c| matches!(c, Cmd::Op { act: Act::Read(false), .. })));
        view.read_with(cx, |v, _| assert_eq!(v.inbox.batches.last().unwrap().len(), 2));
    }

    #[gpui::test]
    fn review_popout_toggle_reaches_a_filtered_message(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let target = view.update_in(cx, |v, window, cx| {
            let m = incoming(v, 1);
            v.live.as_ref().unwrap().store.set_flags(m.folder, m.uid, true, false).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.open_popout(window, cx);
            v.filter_unread(true, cx);
            assert!(v.inbox.list().is_empty());
            m.id
        });
        while rx.try_recv().is_ok() {}
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        cx.update_window(popout.into(), |_, window, cx| {
            window.draw(cx).clear();
            window.dispatch_action(Box::new(ToggleRead), cx);
        }).unwrap();
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Op { id, act: Act::Read(false), .. }) if id == target));
        view.read_with(cx, |v, _| assert_eq!(v.inbox.batches.last().unwrap().len(), 1));
    }

    #[gpui::test]
    fn review_read_callbacks_and_undo_survive_account_switch(cx: &mut TestAppContext) {
        for (completion, before_switch) in [(None, false), (Some(false), false), (Some(true), false), (Some(true), true)] {
            let (view, cx, mut rx) = window(cx);
            let (source, other) = view.update(cx, |v, cx| {
                let source = incoming(v, 1);
                let live = v.live.as_ref().unwrap();
                live.store.set_flags(source.folder, source.uid, true, true).unwrap();
                let mut other = live.accounts[0].clone();
                other.id = "other-read-account".into();
                other.email = "other@example.com".into();
                live.store.save_account(&other).unwrap();
                let folder = live.store.save_folder(&other.id, "INBOX", None, lagom_core::store::FolderRole::Inbox).unwrap();
                let other = live.store.save_message(&lagom_core::store::Message {
                    summary: lagom_core::store::MessageSummary { account: other.id, folder, uid: 1, seen: true, ..Default::default() },
                    ..Default::default()
                }).unwrap();
                v.inbox = Inbox::live();
                v.reload(cx);
                v.toggle_read(cx);
                (source, other)
            });
            let Cmd::Op { op, id, act: Act::Read(false) } = rx.try_recv().unwrap() else { panic!("missing unread command") };
            assert_eq!(id, source.id);
            view.update_in(cx, |v, window, cx| {
                if completion == Some(true) && before_switch {
                    v.live.as_ref().unwrap().store.set_flags(source.folder, source.uid, false, true).unwrap();
                    v.on_events(vec![Event::Op { op, error: None }], window, cx);
                }
                v.switch_account(1, cx);
                if completion.is_some() && !before_switch {
                    if completion == Some(true) {
                        v.live.as_ref().unwrap().store.set_flags(source.folder, source.uid, false, true).unwrap();
                    }
                    v.on_events(vec![Event::Op { op, error: (completion == Some(false)).then(|| "fixture refusal".into()) }], window, cx);
                } else if completion.is_none() {
                    v.worker_gone(cx);
                    v.reload(cx);
                }
                v.undo(cx);
                assert!(v.inbox.history.is_empty());
                assert!(v.inbox.batches.is_empty());
                assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(other));
                assert!(!v.inbox.mail[v.inbox.current().unwrap()].unread);
                let store = &v.live.as_ref().unwrap().store;
                assert!(store.message_summary(other).unwrap().seen);
                assert_eq!(store.message_summary(source.id).unwrap().seen, completion != Some(true));
            });
            assert!(rx.try_recv().is_err(), "Undo after switching accounts must not queue a read change");
        }
    }

    #[gpui::test]
    fn review_two_failed_toggles_preserve_confirmed_read_state_after_navigation(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let source = view.update(cx, |v, cx| {
            let source = incoming(v, 1);
            let store = &v.live.as_ref().unwrap().store;
            store.set_flags(source.folder, source.uid, true, true).unwrap();
            store.save_folder(&source.account, "Archive", None, lagom_core::store::FolderRole::Archive).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.toggle_read(cx);
            v.toggle_read(cx);
            v.open_kind(Kind::Done, cx);
            source
        });
        for seen in [false, true] {
            let Cmd::Op { op, id, act: Act::Read(value) } = rx.try_recv().unwrap() else { panic!("missing read command") };
            assert_eq!((id, value), (source.id, seen));
            view.update_in(cx, |v, window, cx| {
                v.on_events(vec![Event::Op { op, error: Some("fixture refusal".into()) }, Event::Changed], window, cx);
                let m = v.live.as_ref().unwrap().store.message_summary(source.id).unwrap();
                assert!(m.seen && m.flagged, "failed requests must retain the last server-confirmed flags");
            });
        }
        view.update(cx, |v, cx| {
            v.open_box(None, cx);
            assert!(!v.inbox.mail[v.inbox.current().unwrap()].unread);
            assert!(v.inbox.history.is_empty());
        });
    }

    #[gpui::test]
    fn review_explicit_composition_preserves_saved_reply(cx: &mut TestAppContext) {
        for keys in ["f", "shift-r"] {
            let (view, cx, mut rx) = window(cx);
            let source = view.update(cx, |v, cx| {
                let first = incoming(v, 1);
                let source = incoming(v, 2);
                let store = &v.live.as_ref().unwrap().store;
                let mut message = store.message(source.id).unwrap();
                message.summary.subject = "Selected message".into();
                message.summary.from_address = "sender@example.com".into();
                message.summary.to = "me@lagom.test, team@example.com".into();
                message.summary.cc = "copy@example.com".into();
                message.body_text = "Selected body".into();
                store.save_message(&message).unwrap();
                v.inbox = Inbox::live();
                v.reload(cx);
                v.select_found(first.id, cx);
                source.id
            });
            cx.simulate_keystrokes("r");
            cx.simulate_input("Saved reply");
            cx.simulate_keystrokes("escape");
            let saved = view.read_with(cx, |v, cx| v.drafts[0].read(cx).outgoing(cx));
            view.update(cx, |v, cx| v.select_found(source, cx));
            while rx.try_recv().is_ok() {}
            cx.simulate_keystrokes(keys);
            view.read_with(cx, |v, cx| {
                assert_eq!(v.drafts.len(), 1, "an explicit composition must leave the saved reply intact");
                assert_eq!(v.drafts[0].read(cx).outgoing(cx), saved);
                let mail = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
                assert_ne!(mail.message_id, saved.message_id);
                assert!(mail.text.contains("Selected body"));
                if keys == "f" {
                    assert_eq!(mail.subject, "Fwd: Selected message");
                    assert!(mail.to.is_empty() && mail.cc.is_empty());
                    assert!(mail.in_reply_to.is_none());
                } else {
                    assert_eq!(mail.subject, "Re: Selected message");
                    assert_eq!(mail.to, ["sender@example.com", "team@example.com"]);
                    assert_eq!(mail.cc, ["copy@example.com"]);
                }
            });
            if keys == "f" {
                let Cmd::ForwardAttachments { draft, id } = rx.try_recv().unwrap() else { panic!("missing forward download") };
                assert_eq!(id, source);
                view.update_in(cx, |v, window, cx| {
                    let parts = vec![lagom_core::smtp::OutgoingAttachment { filename: "selected.bin".into(), mime_type: "application/octet-stream".into(), data: vec![1, 2] }];
                    v.on_events(vec![Event::ForwardAttachments { draft, result: Ok(parts) }], window, cx);
                    assert_eq!(v.compose.as_ref().unwrap().read(cx).outgoing(cx).attachments[0].data, [1, 2]);
                });
            }
        }
    }

    #[gpui::test]
    fn review_forward_completion_saves_in_background_under_write_lock(cx: &mut TestAppContext) {
        for closed in [false, true] {
            let (view, cx, mut rx) = window(cx);
            view.update(cx, |v, cx| { incoming(v, 1); v.inbox = Inbox::live(); v.reload(cx); });
            cx.simulate_keystrokes("f");
            let draft = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
                Cmd::ForwardAttachments { draft, .. } => Some(draft), _ => None,
            }).unwrap();
            if closed { cx.simulate_keystrokes("escape"); }
            let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
            let lock = rusqlite::Connection::open(store.path()).unwrap();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            let data = vec![127; 2 * 1024 * 1024];
            let parts = vec![lagom_core::smtp::OutgoingAttachment { filename: "large.bin".into(), mime_type: "application/octet-stream".into(), data: data.clone() }];
            let started = Instant::now();
            view.update_in(cx, |v, window, cx| v.on_events(vec![Event::ForwardAttachments { draft: draft.clone(), result: Ok(parts) }], window, cx));
            let elapsed = started.elapsed();
            lock.execute_batch("ROLLBACK").unwrap();
            assert!(elapsed < Duration::from_secs(1), "completion blocked on a SQLite writer for {elapsed:?}");
            cx.run_until_parked();
            let saved = store.drafts().unwrap().into_iter().find(|d| d.id == draft).unwrap();
            assert!(saved.forward_source.is_none());
            assert_eq!(saved.attachments[0].data, data);
        }
    }

    #[gpui::test]
    fn a_message_counts_as_read_only_after_it_has_shown_for_the_pause(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let ids = view.update(cx, |v, cx| {
            let ids = [incoming(v, 1).id, incoming(v, 2).id];
            v.read_pause = READ_PAUSE;
            v.inbox = Inbox::live();
            v.reload(cx);
            ids
        });
        // An inactive window reads nothing and drops the pause.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let shown = |v: &MainWindow, _: &App| v.inbox.current().and_then(|id| v.inbox.mail[id].store).unwrap();
        let first = view.read_with(cx, shown);
        // A glance: the next message shows before the pause runs out, so the first stays unread.
        view.update(cx, |v, cx| v.open_current(true, cx));
        cx.executor().advance_clock(READ_PAUSE / 2);
        cx.simulate_keystrokes("j");
        let second = view.read_with(cx, shown);
        // A frame shows it; test windows draw only when asked.
        view.update(cx, |v, cx| v.open_current(true, cx));
        assert_ne!(first, second);
        assert!(ids.contains(&second));
        cx.executor().advance_clock(READ_PAUSE / 2);
        cx.run_until_parked();
        let mut seen = || std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|cmd| match cmd { Cmd::MarkSeen(id) => Some(id), _ => None }).collect::<Vec<_>>();
        assert!(seen().is_empty(), "a glance reads nothing");
        // Shown for the whole pause: read.
        cx.executor().advance_clock(READ_PAUSE);
        cx.run_until_parked();
        view.update(cx, |v, cx| v.open_current(true, cx));
        assert_eq!(seen(), [second]);
        // Back to the first for a moment, then to the second marked unread: the pause starts over.
        cx.simulate_keystrokes("k");
        view.update(cx, |v, cx| v.open_current(true, cx));
        cx.simulate_keystrokes("j");
        view.update(cx, |v, cx| { let id = v.inbox.current().unwrap(); v.inbox.set_unread(id, true); v.open_current(true, cx) });
        assert!(seen().is_empty(), "a finished pause is not reused");
        // On another page the pause stops.
        view.update(cx, |v, cx| { v.set_page(Page::Calendar, cx); v.drop_read_pause(); });
        cx.executor().advance_clock(READ_PAUSE * 2);
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.read_ready.is_none() && v.read_wait.is_none()));
    }

    #[gpui::test]
    fn the_sync_button_turns_only_while_a_sync_or_sign_in_runs(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, _| {
            let account = v.live.as_ref().unwrap().account().unwrap().id.clone();
            v.live.as_mut().unwrap().sync.remove(&account);
            assert!(!v.syncing(), "no state yet: an account waiting for a sign-in");
            for (state, turns) in [(SyncState::Syncing, true), (SyncState::SigningIn, true), (SyncState::Synced(0), false)] {
                v.live.as_mut().unwrap().sync.insert(account.clone(), state);
                v.live.as_mut().unwrap().quiet.remove(&account);
                assert_eq!(v.syncing(), turns);
            }
        });
    }

    #[gpui::test]
    fn sync_now_runs_from_its_shortcut(cx: &mut TestAppContext) {
        let (_view, cx, mut rx) = window(cx);
        while rx.try_recv().is_ok() {}
        cx.simulate_keystrokes("shift-secondary-n");
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| matches!(cmd, Cmd::Sync(None))));
    }

    #[gpui::test]
    fn unread_toggle_queues_flags_updates_store_and_undo_survives_render(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let store_id = view.update(cx, |v, cx| {
            let m = incoming(v, 1);
            v.live.as_ref().unwrap().store.set_flags(m.folder, m.uid, true, true).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.open_current(true, cx);
            m.id
        });
        cx.simulate_keystrokes("shift-u");
        let op = match rx.try_recv().unwrap() {
            Cmd::Op { op, id, act: Act::Read(false) } => { assert_eq!(id, store_id); op }
            _ => panic!("missing unread command"),
        };
        view.update_in(cx, |v, window, cx| {
            assert!(v.live.as_ref().unwrap().store.message_summary(store_id).unwrap().seen);
            let m = v.live.as_ref().unwrap().store.message_summary(store_id).unwrap();
            v.live.as_ref().unwrap().store.set_flags(m.folder, m.uid, false, m.flagged).unwrap();
            v.open_current(true, cx);
            assert!(v.inbox.mail[v.inbox.current().unwrap()].unread);
            v.on_events(vec![Event::Op { op, error: None }, Event::Changed], window, cx);
            v.open_current(true, cx);
            assert!(v.inbox.mail[v.inbox.current().unwrap()].unread);
        });
        assert!(rx.try_recv().is_err(), "redraw must not mark it read again");
        cx.simulate_keystrokes("secondary-z");
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::Read(true), .. } if id == store_id));
        view.read_with(cx, |v, _| {
            let m = v.live.as_ref().unwrap().store.message_summary(store_id).unwrap();
            assert!(!m.seen && m.flagged);
        });
        view.update(cx, |v, cx| { v.toggle_read(cx); v.inbox.keep_unread.clear(); v.open_message(v.inbox.current().unwrap(), true, cx); });
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { act: Act::Read(false), .. }));
        assert!(matches!(rx.try_recv().unwrap(), Cmd::MarkSeen(id) if id == store_id));
    }

    #[gpui::test]
    fn forward_signature_attachments_and_draft_reopen(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let source = view.update(cx, |v, cx| {
            let m = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            let mut original = live.store.message(m.id).unwrap();
            original.summary.subject = "Files".into();
            original.summary.from_address = "sender@example.com".into();
            original.summary.to = "me@lagom.test, colleague@example.com".into();
            original.summary.cc = "copy@example.com".into();
            original.body_text = "Original body".into();
            live.store.save_message(&original).unwrap();
            live.store.set_signature(&m.account, "**Team**").unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            m.id
        });
        cx.simulate_keystrokes("f");
        let draft = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
            Cmd::ForwardAttachments { draft, id } => { assert_eq!(id, source); Some(draft) }, _ => None,
        }).unwrap();
        cx.simulate_input("recipient@example.com");
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
        assert!(view.read_with(cx, |v, _| v.compose.is_some()), "pending attachments block Send");
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::ForwardAttachments { draft: draft.clone(), result: Err("fixture failure".into()) }], window, cx);
            assert!(v.live.as_ref().unwrap().store.due_outbox(&v.live.as_ref().unwrap().accounts[0].id, i64::MAX).unwrap().is_empty());
            let parts = vec![lagom_core::smtp::OutgoingAttachment { filename: "data.bin".into(), mime_type: "application/octet-stream".into(), data: vec![0, 255] }];
            v.on_events(vec![Event::ForwardAttachments { draft: draft.clone(), result: Ok(parts) }], window, cx);
        });
        let original = view.read_with(cx, |v, cx| {
            let outgoing = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
            assert_eq!(outgoing.subject, "Fwd: Files");
            assert_eq!(outgoing.text.matches("-- \n**Team**").count(), 1);
            assert!(outgoing.text.contains("> Original body"));
            assert!(outgoing.in_reply_to.is_none());
            assert_eq!(outgoing.attachments[0].data, [0, 255]);
            outgoing
        });
        cx.simulate_keystrokes("escape");
        view.update_in(cx, |v, window, cx| { v.drafts.clear(); v.restore_drafts(window, cx); });
        cx.simulate_keystrokes("c");
        assert_eq!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx)), original);
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
        view.read_with(cx, |v, _| assert_eq!(v.live.as_ref().unwrap().store.pending(&draft).unwrap().mail, original));
    }

    #[gpui::test]
    fn review_signature_fields_save_each_account_on_blur(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let (store, first, second) = view.update_in(cx, |v, window, cx| {
            let live = v.live.as_mut().unwrap();
            let first = live.accounts[0].id.clone();
            let config = live.accounts[0].imap.clone();
            let other = Account::new("other@example.com".into(), config.clone(), config).unwrap();
            live.store.save_account(&other).unwrap();
            live.store.set_signature(&first, "First").unwrap();
            live.store.set_signature(&other.id, "Second").unwrap();
            live.accounts.push(other.clone());
            let store = live.store.clone();
            v.open_settings(window, cx);
            (store, first, other.id)
        });
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        draw(cx);
        for id in [&first, &second] {
            assert!(cx.debug_bounds(format!("account-{id}").leak()).is_some());
        }
        view.update_in(cx, |v, window, cx| v.open_account_settings(first.clone(), window, cx));
        draw(cx);
        assert!(cx.debug_bounds(format!("signature-{first}").leak()).is_some());
        view.update_in(cx, |v, window, cx| window.focus(&v.signatures[&first].read(cx).focus_handle(cx)));
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("First edited");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("Team");
        assert_eq!(store.signature(&first).unwrap(), "First");
        // Esc in the field goes back to the list and saves on blur; the other account's page then opens.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None))));
        view.update_in(cx, |v, window, cx| v.open_account_settings(second.clone(), window, cx));
        draw(cx);
        view.update_in(cx, |v, window, cx| window.focus(&v.signatures[&second].read(cx).focus_handle(cx)));
        cx.run_until_parked();
        assert_eq!(store.signature(&first).unwrap(), "First edited\nTeam");
        assert_eq!(store.signature(&second).unwrap(), "Second");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Second edited");
        assert_eq!(store.signature(&second).unwrap(), "Second");
        view.update_in(cx, |v, window, _| window.focus(&v.focus));
        cx.run_until_parked();
        assert_eq!(store.signature(&first).unwrap(), "First edited\nTeam");
        assert_eq!(store.signature(&second).unwrap(), "Second edited");
        view.update_in(cx, |v, window, cx| {
            v.signatures.clear();
            v.prepare_signatures(window, cx);
            assert_eq!(v.signatures[&first].read(cx).text(), "First edited\nTeam");
            assert_eq!(v.signatures[&second].read(cx).text(), "Second edited");
        });
    }

    #[gpui::test]
    fn signature_mode_switch_saves_and_new_mail_gets_the_visible_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let (store, id) = view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            let id = live.accounts[0].id.clone();
            live.store.set_signature(&id, "<b>Team</b><br>Contact").unwrap();
            let store = live.store.clone();
            v.open_account_settings(id.clone(), window, cx);
            (store, id)
        });
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let click = |cx: &mut gpui::VisualTestContext, mode: &'static str| {
            draw(cx);
            let at = cx.debug_bounds(mode).unwrap().center();
            cx.simulate_click(at, Default::default());
        };
        assert!(!store.signature_html(&id).unwrap());
        click(cx, "signature-mode-HTML");
        assert!(store.signature_html(&id).unwrap());
        assert_eq!(store.signature(&id).unwrap(), "<b>Team</b><br>Contact", "the switch keeps the text");
        view.update_in(cx, |v, window, cx| {
            v.page = Page::Mail;
            v.compose_kind(None, ComposeKind::Reply, window, cx);
            assert_eq!(v.compose.take().unwrap().read(cx).outgoing(cx).text, "\n\n-- \nTeam\nContact");
            // A fresh Settings page reads the stored mode.
            v.signatures.clear();
            v.signature_html.clear();
            v.open_account_settings(id.clone(), window, cx);
            assert!(v.signature_html.contains(&id));
        });
        click(cx, "signature-mode-Markdown");
        assert!(!store.signature_html(&id).unwrap());
        view.update_in(cx, |v, window, cx| {
            v.page = Page::Mail;
            v.compose_kind(None, ComposeKind::Reply, window, cx);
            assert_eq!(v.compose.take().unwrap().read(cx).outgoing(cx).text, "\n\n-- \n<b>Team</b><br>Contact");
        });
    }

    #[gpui::test]
    fn account_page_saves_the_name_asks_before_remove_and_signs_in_again(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let id = view.update_in(cx, |v, window, cx| {
            let id = v.live.as_ref().unwrap().accounts[0].id.clone();
            v.open_settings(window, cx);
            v.open_account_settings(id.clone(), window, cx);
            id
        });
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(cx.debug_bounds(format!("signature-{id}").leak()).is_some());
        let email = view.read_with(cx, |v, cx| {
            let a = &v.live.as_ref().unwrap().accounts[0];
            assert_eq!(v.names[&a.id].read(cx).text(), "", "an unnamed account shows an empty name field");
            a.email.clone()
        });
        for (typed, label) in [("  Work  ", "Work"), ("  ", email.as_str())] {
            view.update_in(cx, |v, window, cx| {
                window.focus(&v.nicknames[&id].read(cx).focus_handle(cx));
                v.nicknames[&id].update(cx, |f, cx| f.set_text(typed, cx));
            });
            cx.run_until_parked();
            view.update_in(cx, |v, window, _| window.focus(&v.focus));
            cx.run_until_parked();
            view.read_with(cx, |v, _| {
                let live = v.live.as_ref().unwrap();
                assert_eq!(live.accounts[0].short_label(&live.accounts), label);
                assert_eq!(live.store.account(&id).unwrap().label(), label);
                assert_eq!(live.accounts[0].display_name, email);
            });
        }
        // A name saves on blur; an empty one falls back to the address.
        for (typed, saved) in [("  Alex  ", "Alex"), ("", email.as_str())] {
            view.update_in(cx, |v, window, cx| {
                window.focus(&v.names[&id].read(cx).focus_handle(cx));
                v.names[&id].update(cx, |f, cx| f.set_text(typed, cx));
            });
            cx.run_until_parked();
            view.update_in(cx, |v, window, _| window.focus(&v.focus));
            cx.run_until_parked();
            view.read_with(cx, |v, _| {
                let live = v.live.as_ref().unwrap();
                assert_eq!(live.accounts[0].display_name, saved);
                assert_eq!(live.accounts[0].short_label(&live.accounts), email);
                assert_eq!(live.store.accounts().unwrap().into_iter().find(|a| a.id == id).unwrap().display_name, saved);
            });
        }
        // Quitting with a field still in focus saves it: no blur arrives.
        view.update_in(cx, |v, window, cx| {
            window.focus(&v.nicknames[&id].read(cx).focus_handle(cx));
            v.nicknames[&id].update(cx, |f, cx| f.set_text("Home", cx));
            v.names[&id].update(cx, |f, cx| f.set_text("Ada", cx));
            assert!(!v.hold_exit(cx), "nothing failed, so nothing holds the exit");
        });
        view.read_with(cx, |v, _| {
            let saved = v.live.as_ref().unwrap().store.account(&id).unwrap();
            assert_eq!((saved.nickname.as_deref(), saved.display_name.as_str()), (Some("Home"), "Ada"));
        });
        // Remove asks first; Keep stays on the page; Esc goes back to the list.
        view.update_in(cx, |v, window, cx| { window.focus(&v.names[&id].read(cx).focus_handle(cx)); v.confirm_remove(Some(id.clone()), window, cx) });
        assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)), "the pressed button leaves; the window keeps the keys");
        assert!(view.read_with(cx, |v, _| v.confirm_remove_account && matches!(&v.page, Page::Settings(Some(open)) if *open == id)));
        assert_eq!(view.read_with(cx, |v, _| v.remove_note.clone()), "Your mail stays with your provider.", "the store's words, none lost here");
        view.update_in(cx, |v, window, cx| v.confirm_remove(None, window, cx));
        assert!(view.read_with(cx, |v, _| !v.confirm_remove_account && matches!(&v.page, Page::Settings(Some(_)))));
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Settings(None))));
        // Sign in again asks the worker; while the browser is open it cancels instead.
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| v.sign_in_again(&id, cx));
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Reauthenticate(a) if a == id));
        view.update(cx, |v, cx| { v.live.as_mut().unwrap().sync.insert(id.clone(), SyncState::SigningIn); v.sign_in_again(&id, cx); });
        assert!(matches!(rx.try_recv().unwrap(), Cmd::CancelSignIn));
        assert_eq!(view.read_with(cx, |v, _| v.signing_in_accounts()), std::slice::from_ref(&id));
        // A stopped sign-in on a working account clears "Cancel sign-in" and lets the next sync show.
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::SignInStopped { account: id.clone(), error: None }], window, cx));
        assert!(view.read_with(cx, |v, _| v.signing_in_accounts().is_empty() && v.live.as_ref().unwrap().sync[&id] == SyncState::Syncing));
        // Tab reaches Add account, then the account; Enter (on release) opens it.
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        draw(cx);
        cx.simulate_keystrokes("tab tab");
        draw(cx);
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        assert!(view.read_with(cx, |v, _| matches!(&v.page, Page::Settings(Some(open)) if *open == id)));
        assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
        // A removed account's page falls back to the list, with the keys on the window.
        draw(cx);
        view.update_in(cx, |v, window, cx| window.focus(&v.names[&id].read(cx).focus_handle(cx)));
        view.update(cx, |v, cx| { v.live.as_ref().unwrap().store.delete_account(&id).unwrap(); v.reload(cx); });
        draw(cx);
        view.read_with(cx, |v, _| assert!(matches!(v.page, Page::Settings(None)) && !v.confirm_remove_account && !v.names.contains_key(&id)));
        assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
    }

    #[cfg(unix)]
    #[gpui::test]
    fn remote_token_requires_explicit_disclosure(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            v.open_agents(window, cx);
            v.agents.detected.clear();
            v.agents.issued = Some((String::from("fixture").into(), "SSH line".into()));
            cx.notify();
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        for (label, shown) in [("Show token", false), ("Hide token", true)] {
            draw(cx);
            assert_eq!(cx.debug_bounds("Copy token").is_some(), shown);
            let button = cx.debug_bounds(label).unwrap().center();
            cx.simulate_click(button, Default::default());
        }
        assert!(!view.read_with(cx, |v, _| v.agents.show_token));
    }

    #[cfg(unix)]
    #[gpui::test]
    fn agents_page_starts_off_connects_on_click_only_narrows_and_disconnects_all(cx: &mut TestAppContext) {
        use lagom_core::agent::policy::{Access, Level, Resource, Setting};
        fn files(dir: &std::path::Path, found: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
            for child in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
                if child.file_type().unwrap().is_dir() { files(&child.path(), found) } else { found.push((child.path(), std::fs::read(child.path()).unwrap())) }
            }
        }
        let snapshot = |dir: &std::path::Path| { let mut found = Vec::new(); files(dir, &mut found); found.sort(); found };
        let (view, cx, _rx) = window(cx);
        let home = tempfile::tempdir().unwrap();
        for dir in [".hermes", ".openclaw", "bin"] { std::fs::create_dir(home.path().join(dir)).unwrap(); }
        let (store, account) = view.update_in(cx, |v, window, cx| {
            v.agents.home = home.path().into();
            v.agents.path = home.path().join("bin").into();
            v.open_agents(window, cx);
            let live = v.live.as_ref().unwrap();
            (live.store.clone(), live.accounts[0].id.clone())
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let click = |cx: &mut VisualTestContext, selector: String| {
            draw(cx);
            let at = cx.debug_bounds(selector.clone().leak()).unwrap_or_else(|| panic!("{selector}")).center();
            cx.simulate_click(at, Default::default());
        };
        // The master switch starts off, and opening the page and detection write nothing.
        let before = snapshot(home.path());
        view.read_with(cx, |v, _| assert!(!v.agents.enabled && v.agents.detected.len() == 2));
        assert!(!store.agent_setting(Setting::Enabled).unwrap());
        click(cx, "Enable agent access".into());
        assert!(store.agent_setting(Setting::Enabled).unwrap());
        // The first Connect only lists the files; the second writes them.
        click(cx, "connect-Hermes".into());
        assert!(view.read_with(cx, |v, _| v.agents.pending.as_ref().is_some_and(|(_, f)| f.iter().any(|f| f.ends_with("SKILL.md")))));
        assert_eq!(snapshot(home.path()), before);
        assert!(store.agents().unwrap().is_empty());
        click(cx, "confirm-connect-Hermes".into());
        let agent = store.agents().unwrap().into_iter().next().unwrap();
        assert!(agent.active && agent.kind == "Hermes");
        assert!(store.path().with_file_name("agents").join(format!("{}.token", agent.id)).is_file());
        // A global level persists; an agent's own level never shows above it.
        let mail = |account: &str, level| Access { resource: Resource::Mail, account: account.into(), level };
        view.update(cx, |v, cx| v.agent_change(AgentChange::Level(String::new(), mail(&account, Level::Triage)), cx));
        assert!(store.agent_access("").unwrap().contains(&mail(&account, Level::Triage)));
        store.set_agent_access(&agent.id, &mail(&account, Level::Send)).unwrap();
        view.update(cx, |v, cx| v.agent_change(AgentChange::Select(Some(agent.id.clone())), cx));
        view.read_with(cx, |v, _| assert_eq!(v.agents.shown(Resource::Mail, &account), Level::Triage));
        view.update(cx, |v, cx| v.agent_change(AgentChange::Level(String::new(), mail(&account, Level::Read)), cx));
        view.read_with(cx, |v, _| assert_eq!(v.agents.shown(Resource::Mail, &account), Level::Read));
        // A click on the shown Read pins the agent there, below its stored Send.
        click(cx, format!("mail-{account}-Read"));
        assert!(store.agent_access(&agent.id).unwrap().contains(&mail(&account, Level::Read)));
        // Disconnect all revokes every agent, switches access off and removes what Connect wrote.
        view.update(cx, |v, cx| v.agent_change(AgentChange::Select(None), cx));
        // A list that no longer matches the plan writes nothing.
        let written = snapshot(home.path());
        view.update(cx, |v, cx| v.agent_change(AgentChange::Connect("OpenClaw".into(), vec!["~/elsewhere".into()]), cx));
        assert_eq!(snapshot(home.path()), written);
        assert_eq!(store.agents().unwrap().len(), 1);
        click(cx, "connect-OpenClaw".into());
        click(cx, "confirm-connect-OpenClaw".into());
        assert_eq!(store.agents().unwrap().iter().filter(|a| a.active).count(), 2);
        click(cx, "Disconnect all".into());
        assert!(store.agents().unwrap().iter().all(|a| !a.active));
        assert!(!store.agent_setting(Setting::Enabled).unwrap());
        assert_eq!(snapshot(home.path()), before);
        view.read_with(cx, |v, _| assert_eq!(v.agents.active(), 0));
    }

    #[gpui::test]
    fn email_guests_writes_from_the_event_account_not_the_selected_one(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_mut().unwrap();
            let config = live.accounts[0].imap.clone();
            let other = Account::new("other@example.com".into(), config.clone(), config).unwrap();
            live.store.save_account(&other).unwrap();
            live.accounts = live.store.accounts().unwrap();
            live.current = live.accounts.iter().position(|a| a.email == "me@lagom.test").unwrap();
            let guest = |email: &str, reply: &str, organizer| lagom_core::calendar::Guest { email: email.into(), name: None, reply: reply.into(), organizer };
            v.week.detail = Some(lagom_core::calendar::AgendaEvent { account: other.id.clone(), calendar: "Work".into(), calendar_id: "primary".into(), event: lagom_core::calendar::Event {
                remote_id: "fixture".into(), title: "Fixture review".into(), start: "2026-11-09".into(), end: "2026-11-10".into(),
                start_utc: 0, end_utc: 86400, all_day: true, location: None, join_url: None, html_link: None,
                guests: vec![guest("team@group.calendar.google.com", "", true), guest("Other@Example.com", "accepted", false),
                    guest("me@lagom.test", "declined", false), guest("guest@example.test", "needsAction", false)], guests_omitted: false,
            } });
            v.email_guests(window, cx);
            let compose = v.compose.as_ref().expect("compose opens").read(cx);
            assert_eq!(compose.account_id(), Some(other.id.as_str()));
            // Only the event account's own address and the non-attending organizer are left out.
            assert_eq!(compose.outgoing(cx).to, ["me@lagom.test", "guest@example.test"]);
        });
    }

    #[gpui::test]
    fn signature_settings_and_reply_all_use_the_message_account(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let m = view.update_in(cx, |v, window, cx| {
            let m = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            let mut message = live.store.message(m.id).unwrap();
            message.summary.from_address = "sender@example.com".into();
            message.summary.to = "ME@lagom.test, colleague@example.com, sender@example.com".into();
            message.summary.cc = "COLLEAGUE@example.com, copy@example.com".into();
            live.store.save_message(&message).unwrap();
            let config = live.accounts[0].imap.clone();
            let other = Account::new("other@example.com".into(), config.clone(), config).unwrap();
            live.store.save_account(&other).unwrap();
            live.store.set_signature(&other.id, "Other signature").unwrap();
            v.open_account_settings(m.account.clone(), window, cx);
            m
        });
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        view.update_in(cx, |v, window, cx| {
            window.focus(&v.signatures[&m.account].read(cx).focus_handle(cx));
            v.signatures[&m.account].update(cx, |input, cx| input.set_text("Team", cx));
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, _| {
            let live = v.live.as_ref().unwrap();
            assert_eq!(live.store.signature(&live.accounts[0].id).unwrap(), "");
            window.focus(&v.focus);
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            assert_eq!(live.store.signature(&live.accounts[0].id).unwrap(), "Team");
            v.page = Page::Mail;
            v.inbox = Inbox::live();
            v.reload(cx);
            let live = v.live.as_mut().unwrap();
            live.current = live.accounts.iter().position(|a| a.email == "other@example.com").unwrap();
            window.focus(&v.focus);
        });
        cx.simulate_keystrokes("shift-r");
        view.read_with(cx, |v, cx| {
            assert_eq!(v.compose.as_ref().unwrap().read(cx).account_id(), Some(v.live.as_ref().unwrap().accounts[0].id.as_str()));
            let mail = v.compose.as_ref().unwrap().read(cx).outgoing(cx);
            assert_eq!(mail.to, ["sender@example.com", "colleague@example.com"]);
            assert_eq!(mail.cc, ["copy@example.com"]);
            assert!(mail.text.starts_with("\n\n-- \nTeam\n\n> On "));
        });
    }

    #[gpui::test]
    fn review_followup_undo_rebinds_selection_after_store_ids_change(cx: &mut TestAppContext) {
        for group in [false, true] {
            for count in [1, 2] {
                let (view, cx, mut rx) = window(cx);
                view.update_in(cx, |v, window, cx| {
                    let store = v.live.as_ref().unwrap().store.clone();
                    let account = v.live.as_ref().unwrap().accounts[0].id.clone();
                    let archive = store.save_folder(&account, "Archive", None, lagom_core::store::FolderRole::Archive).unwrap();
                    for uid in 1..=count {
                        let mut m = incoming(v, uid);
                        m.message_id = format!("message-{uid}@test");
                        m.subject = format!("Message {uid}");
                        store.save_message(&lagom_core::store::Message { summary: m, body_text: "Restored body".into(), ..Default::default() }).unwrap();
                    }
                    v.panes.group_conversations = group;
                    v.inbox = Inbox::live();
                    v.reload(cx);
                    v.inbox.select_all();
                    v.act(Move::Done, cx);
                    let mut moved = Vec::new();
                    let mut events = Vec::new();
                    while let Ok(cmd) = rx.try_recv() {
                        if let Cmd::Op { op, id, act: Act::Archive } = cmd {
                            let mut mail = store.message(id).unwrap();
                            let source = mail.summary.folder;
                            mail.summary.folder = archive;
                            let new = store.save_message(&mail).unwrap();
                            assert_ne!(new, id);
                            store.delete_message(id).unwrap();
                            moved.push((id, new, source));
                            events.push(Event::Op { op, error: None });
                        }
                    }
                    assert_eq!(moved.len(), count as usize);
                    v.on_events(events, window, cx);
                    assert!(v.inbox.list().is_empty());
                    v.undo(cx);
                    assert_eq!(v.inbox.selected_members().len(), count as usize);
                    let mut restored = HashSet::new();
                    let mut events = Vec::new();
                    while let Ok(cmd) = rx.try_recv() {
                        if let Cmd::Op { op, id, act: Act::Move(folder) } = cmd {
                            let (_, current, source) = moved.iter().find(|m| m.0 == id).unwrap();
                            assert_eq!(folder, *source);
                            let mut mail = store.message(*current).unwrap();
                            mail.summary.folder = folder;
                            mail.summary.uid += 100;
                            let new = store.save_message(&mail).unwrap();
                            assert_ne!(new, id);
                            store.delete_message(*current).unwrap();
                            restored.insert(new);
                            events.push(Event::Op { op, error: None });
                        }
                    }
                    assert_eq!(restored.len(), count as usize);
                    v.live.as_mut().unwrap().limit = 1;
                    v.on_events(events, window, cx);
                    let selected: HashSet<_> = v.inbox.selected_members().iter().map(|&id| v.inbox.mail[id].store.unwrap()).collect();
                    assert_eq!(selected, restored, "Undo must retain the selection through the completion reload");
                    v.open_current(false, cx);
                    if count == 1 {
                        assert!(v.inbox.single().is_some());
                        assert_eq!(v.reading_members.len(), 1);
                        assert_eq!(v.inbox.mail[v.inbox.single().unwrap()].body, ["Restored body"]);
                    }
                    v.act(Move::Delete, cx);
                    let deleted: HashSet<_> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|cmd| match cmd {
                        Cmd::Op { id, act: Act::Trash, .. } => Some(id), _ => None,
                    }).collect();
                    assert_eq!(deleted, restored);
                });
            }
        }
    }

    #[gpui::test]
    fn review_followup_html_task_uses_sole_selection(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            for uid in 1..=2 {
                let mut m = incoming(v, uid);
                m.message_id = format!("message-{uid}@test");
                m.subject = format!("Message {uid}");
                store.save_message(&lagom_core::store::Message { summary: m, body_html: Some("<p>Body</p>".into()), ..Default::default() }).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            let selected = v.inbox.current().unwrap();
            v.inbox.click(1, false, true);
            v.inbox.click(1, false, true);
            assert_ne!(v.inbox.current(), Some(selected));
            v.open_current(false, cx);
            assert_eq!(v.reading_thread, Some(selected));
            html::WebHost::new_task(v, cx);
            let tasks = store.tasks(store.default_task_list().unwrap(), false).unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].mail_message_id.as_deref(), Some(v.inbox.mail[selected].message_id.as_str()));
            assert_eq!(tasks[0].title, v.inbox.mail[selected].subject);
        });
    }

    #[gpui::test]
    fn review_followup_popout_reveals_read_message_before_acting(cx: &mut TestAppContext) {
        for what in [Move::Done, Move::Later, Move::Delete] {
            let (view, cx, mut rx) = window(cx);
            let target = view.update_in(cx, |v, window, cx| {
                let mut m = incoming(v, 1);
                m.seen = true;
                v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message { summary: m.clone(), ..Default::default() }).unwrap();
                v.inbox = Inbox::live();
                v.reload(cx);
                v.open_popout(window, cx);
                v.filter_unread(true, cx);
                assert!(v.inbox.list().is_empty());
                assert_eq!(v.inbox.raw_list().len(), 1);
                m.id
            });
            while rx.try_recv().is_ok() {}
            let popout = view.read_with(cx, |v, _| v.popouts[0].1);
            popout.update(cx, |p, _, cx| p.act(what, cx)).unwrap();
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|cmd| match cmd {
                Cmd::Op { id, act, .. } => Some((id, act)), _ => None,
            }).collect();
            assert_eq!(commands.len(), 1, "{what:?} must reach the worker");
            assert_eq!(commands[0].0, target);
            assert!(matches!((what, &commands[0].1), (Move::Done, Act::Archive) | (Move::Later, Act::Snooze(Some(_))) | (Move::Delete, Act::Trash)));
            assert!(!toast(&view, cx).contains("not in a loaded list"));
        }
    }

    #[gpui::test]
    fn review_failed_read_preserves_later_delete_undo(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            for uid in 1..=2 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            v.toggle_read(cx);
            let reads = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
            v.act(Move::Delete, cx);
            let deletes = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
            for cmd in reads {
                let Cmd::Op { op, .. } = cmd else { panic!("expected read") };
                v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx);
            }
            assert_eq!(v.inbox.batches.len(), 1);
            assert!(v.inbox.history.iter().all(|h| h.0 == Move::Delete));
            for cmd in deletes {
                let Cmd::Op { op, .. } = cmd else { panic!("expected delete") };
                v.on_events(vec![Event::Op { op, error: None }], window, cx);
            }
            v.undo(cx);
            assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).filter(|cmd| matches!(cmd, Cmd::Op { act: Act::Move(_), .. })).count(), 2);
        });
    }

    #[gpui::test]
    fn review_old_read_failure_cannot_revert_a_new_read(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            incoming(v, 1);
            v.inbox = Inbox::live();
            v.reload(cx);
            v.toggle_read(cx);
            let Cmd::Op { op, .. } = rx.try_recv().unwrap() else { panic!("expected read") };
            v.undo(cx);
            v.toggle_read(cx);
            v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx);
            assert!(!v.inbox.mail[0].unread);
            assert_eq!(v.inbox.batches.len(), 1);
            assert_eq!(v.inbox.history.len(), 1);
            v.undo(cx);
            assert!(v.inbox.mail[0].unread);
        });
    }

    #[gpui::test]
    fn review_stopped_worker_reverts_read_and_delete_in_reverse_order(cx: &mut TestAppContext) {
        let (view, cx, rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=2 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            v.toggle_read(cx);
            v.act(Move::Delete, cx);
        });
        drop(rx);
        view.update(cx, |v, cx| {
            v.worker_gone(cx);
            assert!(v.inbox.history.is_empty() && v.inbox.batches.is_empty());
            assert_eq!(v.inbox.items.len(), 2);
            assert!(v.inbox.mail.iter().all(|m| m.unread));
        });
    }

    #[gpui::test]
    fn review_sync_keeps_selection_past_page_boundary(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=200 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            let selected = v.inbox.selected_members();
            incoming(v, 201);
            v.reload(cx);
            assert_eq!(v.inbox.selected_members(), selected);
            assert_eq!(v.inbox.list().len(), 201);
            v.act(Move::Done, cx);
            assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).filter(|cmd| matches!(cmd, Cmd::Op { act: Act::Archive, .. })).count(), 200);
        });
    }

    #[gpui::test]
    fn review_sync_drops_selected_messages_that_leave_the_list(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let removed = incoming(v, 1);
            let snoozed = incoming(v, 2);
            incoming(v, 3);
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            let live = v.live.as_ref().unwrap();
            live.store.delete_message(removed.id).unwrap();
            live.store.snooze(snoozed.id, Some(now() + 3600)).unwrap();
            v.reload(cx);
            assert_eq!(v.inbox.selected_members().len(), 1);
            assert!(v.inbox.selected_members().iter().all(|&id| ![removed.id, snoozed.id].contains(&v.inbox.mail[id].store.unwrap())));
        });
    }

    #[gpui::test]
    fn review_search_reveals_read_target_under_unread_filter(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            let mut target = incoming(v, 1);
            target.seen = true;
            v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message { summary: target.clone(), ..Default::default() }).unwrap();
            incoming(v, 2);
            v.inbox = Inbox::live();
            v.reload(cx);
            v.filter_unread(true, cx);
            v.open_found(target.id, None, cx);
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(target.id));
            v.act(Move::Delete, cx);
            assert!(matches!(rx.try_recv(), Ok(Cmd::Op { id, act: Act::Trash, .. }) if id == target.id));
        });
    }

    #[gpui::test]
    fn review_trash_does_not_inherit_hidden_unread_filter(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let mut target = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            target.folder = live.store.save_folder(&target.account, "Trash", None, lagom_core::store::FolderRole::Trash).unwrap();
            target.seen = true;
            let target = live.store.save_message(&lagom_core::store::Message { summary: target, ..Default::default() }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.filter_unread(true, cx);
            v.open_box(v.inbox.find_kind(Kind::Trash), cx);
            assert!(!v.inbox.unread_only);
            assert!(v.inbox.list().iter().any(|&id| v.inbox.mail[id].store == Some(target)));
        });
    }

    #[gpui::test]
    fn review_cmd_toggle_reads_sole_selection_not_cursor(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=2 {
                let summary = incoming(v, uid);
                v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message {
                    summary, body_text: format!("Body {uid}"), body_html: Some(format!("<p>Body {uid}</p>")), ..Default::default()
                }).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select(0);
            let selected = v.inbox.current().unwrap();
            v.inbox.click(1, false, true);
            v.inbox.click(1, false, true);
            assert_ne!(v.inbox.current(), Some(selected));
            v.open_current(false, cx);
            assert_eq!(v.reading_thread, Some(selected));
            assert_eq!(v.inbox.mail[selected].html.as_ref().map(|html| html.as_ref()), Some("<p>Body 2</p>"));
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.inbox.mail[v.reading_thread.unwrap()].body, ["Body 2"]));
        assert!(cx.debug_bounds("Reply").is_some());
    }

    #[gpui::test]
    fn a_quick_sync_keeps_the_last_synced_status(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let id = v.live.as_ref().unwrap().accounts[0].id.clone();
            v.on_events(vec![Event::Sync(id.clone(), SyncState::Synced(0))], window, cx);
            let synced = v.sync_state().unwrap();
            assert!(synced.starts_with("synced"), "{synced}");
            v.on_events(vec![Event::Sync(id.clone(), SyncState::Syncing)], window, cx);
            assert_eq!(v.sync_state().unwrap(), synced, "a sync shorter than CALM shows nothing new");
            assert_eq!(v.sync_icon(), "icons/cloud-synced.svg");
            v.on_events(vec![Event::Sync(id.clone(), SyncState::Syncing)], window, cx);
            assert_eq!(v.sync_state().unwrap(), synced, "a repeated start keeps the first start time");
            let live = v.live.as_mut().unwrap();
            live.quiet.get_mut(&id).unwrap().0 -= crate::motion::CALM;
            assert_eq!(v.sync_state().unwrap().as_ref(), "syncing…");
            v.on_events(vec![Event::Sync(id.clone(), SyncState::Synced(60))], window, cx);
            assert!(v.live.as_ref().unwrap().quiet.is_empty());
            // A first sync, with nothing finished before it, shows at once.
            v.live.as_mut().unwrap().sync.clear();
            v.on_events(vec![Event::Sync(id, SyncState::Syncing)], window, cx);
            assert_eq!(v.sync_state().unwrap().as_ref(), "syncing…");
        });
    }

    #[gpui::test]
    fn new_mail_from_a_store_read_grows_in_instead_of_popping(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=3 { incoming(v, uid); }
            v.reload(cx);
            assert_eq!(v.inbox.list().len(), 3);
            assert!(v.entering.is_empty(), "the first read of a list draws at once");
            let new = incoming(v, 4);
            v.reload(cx);
            let id = v.inbox.by_store[&new.id];
            assert_eq!(v.inbox.list()[0], id, "newest first");
            assert!(v.entering.iter().any(|g| g.id == id && g.what == ARRIVE));
            let layout = v.row_layout(v.entering[0].at);
            assert!((layout.y(1) - layout.y(0)).abs() < 0.1, "the new row starts with no height");
        });
    }

    #[gpui::test]
    fn mail_sync_status_has_distinct_embedded_icons(cx: &mut TestAppContext) {
        use gpui::AssetSource;
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, _| {
            assert_eq!(v.sync_icon(), "icons/cloud-syncing.svg");
            for (state, path) in [(SyncState::Synced(0), "icons/cloud-synced.svg"),
                (SyncState::Failed("fixture".into()), "icons/cloud-failed.svg"),
                (SyncState::ReauthRequired, "icons/cloud-failed.svg"),
                (SyncState::SigningIn, "icons/cloud-syncing.svg"), (SyncState::Syncing, "icons/cloud-syncing.svg")] {
                let live = v.live.as_mut().unwrap();
                live.sync.insert(live.accounts[0].id.clone(), state);
                assert_eq!(v.sync_icon(), path);
                assert!(crate::Assets.load(path).unwrap().is_some());
            }
        });
    }

    #[gpui::test]
    fn unread_pages_remain_reachable_after_filter_hides_loaded_rows(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=205 {
                let mut m = incoming(v, uid);
                m.seen = uid > 2;
                m.subject = format!("Message {uid}");
                v.live.as_ref().unwrap().store.save_message(&lagom_core::store::Message { summary: m, ..Default::default() }).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.filter_unread(true, cx);
            assert!(v.inbox.list().is_empty());
            assert!(v.has_more());
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("Load more").unwrap().center();
        cx.simulate_click(at, Default::default());
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.list().len(), 2);
            assert!(!v.has_more());
            assert!(v.inbox.list().iter().all(|&id| v.inbox.mail[id].unread));
        });
    }

    #[gpui::test]
    fn multi_selection_queues_actions_and_one_undo_for_all_rows(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            for uid in 1..=3 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            v.open_current(true, cx);
            assert!(v.reading_members.is_empty());
            assert!(v.inbox.selected_members().iter().all(|&id| v.inbox.mail[id].unread));
        });
        assert!(rx.try_recv().is_err(), "the summary must not load or mark one message read");
        view.update(cx, |v, cx| v.act(Move::Done, cx));
        let moved = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
            Cmd::Op { id, act: Act::Archive, .. } => id,
            _ => panic!("expected archive"),
        }).collect::<Vec<_>>();
        assert_eq!(moved.len(), 3);
        assert!(view.read_with(cx, |v, _| v.inbox.list().is_empty()));
        view.update(cx, |v, cx| v.undo(cx));
        let restored = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
            Cmd::Op { id, act: Act::Move(_), .. } => id,
            _ => panic!("expected restore"),
        }).collect::<Vec<_>>();
        assert_eq!(restored, moved);
        assert_eq!(view.read_with(cx, |v, _| v.inbox.list().len()), 3);
        assert!(view.read_with(cx, |v, _| v.inbox.history.is_empty() && v.inbox.batches.is_empty()));
    }

    #[gpui::test]
    fn manual_read_flags_undo_failure_and_stopped_worker(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let ids = view.update(cx, |v, cx| {
            for uid in 1..=3 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            v.inbox.mail[1].unread = false;
            v.toggle_read(cx);
            assert!(v.inbox.mail.iter().all(|m| !m.unread));
            v.inbox.mail.iter().map(|m| m.store.unwrap()).collect::<Vec<_>>()
        });
        let marked = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
            Cmd::Op { id, act: Act::Read(true), .. } => id,
            _ => panic!("expected mark read"),
        }).collect::<Vec<_>>();
        assert_eq!(marked, [ids[0], ids[2]]);
        view.update(cx, |v, cx| v.undo(cx));
        let restored = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
            Cmd::Op { id, act: Act::Read(false), .. } => id,
            _ => panic!("expected mark unread"),
        }).collect::<Vec<_>>();
        assert_eq!(restored, marked);
        view.update_in(cx, |v, window, cx| {
            v.inbox.select_all();
            v.toggle_read(cx);
            let commands = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
            let Cmd::Op { op, .. } = commands[0] else { panic!("expected operation") };
            v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx);
            assert!(v.inbox.mail[0].unread);
            assert!(!v.inbox.mail[2].unread);
            v.undo(cx);
            assert!(v.inbox.mail[2].unread);
        });
        drop(rx);
        view.update(cx, |v, cx| {
            v.inbox.select_all();
            v.toggle_read(cx);
            assert!(v.inbox.mail[0].unread && v.inbox.mail[2].unread);
            assert!(!v.inbox.mail[1].unread);
        });
    }

    #[gpui::test]
    fn calendar_updates_preserve_unread_selection_and_pending_batch(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            for uid in 1..=3 { incoming(v, uid); }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.filter_unread(true, cx);
            v.inbox.select_all();
            let selected = v.inbox.selected_members();
            let account = v.live.as_ref().unwrap().accounts[0].id.clone();
            v.on_events(vec![Event::CalendarSync(account.clone(), SyncState::Synced(0)), Event::Changed], window, cx);
            assert!(v.inbox.unread_only);
            assert_eq!(v.inbox.selected_members(), selected);
            v.toggle_read(cx);
            let marked: HashSet<_> = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
                Cmd::Op { id, act: Act::Read(true), .. } => id,
                _ => panic!("expected mark read"),
            }).collect();
            assert_eq!(marked.len(), 3);
            v.on_events(vec![Event::CalendarSync(account, SyncState::Synced(1)), Event::Changed], window, cx);
            assert!(v.inbox.list().is_empty());
            assert_eq!(v.inbox.batches.len(), 1);
            v.undo(cx);
            assert_eq!(v.inbox.selected_members(), selected);
            let restored: HashSet<_> = std::iter::from_fn(|| rx.try_recv().ok()).map(|cmd| match cmd {
                Cmd::Op { id, act: Act::Read(false), .. } => id,
                _ => panic!("expected mark unread"),
            }).collect();
            assert_eq!(restored, marked);
        });
    }

    #[gpui::test]
    fn task_edits_notify_sync_after_commit_and_status_refresh_keeps_local_tasks(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update_in(cx, |v, window, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut account = store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            store.save_authorized_account(&account, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            v.reload(cx);
            v.show_section(3, window, cx);
            let list = store.default_task_list().unwrap();
            assert!(v.save_task(super::tasks::TaskChange::Add { list, title: "Durable before sync".into() }, cx));
            assert_eq!(store.tasks(list, false).unwrap()[0].title, "Durable before sync");
            assert!(matches!(rx.try_recv().unwrap(), Cmd::TasksEdited));
            v.on_events(vec![Event::TasksSync(account.id.clone(), SyncState::Synced(1)), Event::Changed], window, cx);
            assert_eq!(v.today.task_sync.get(&account.id), Some(&SyncState::Synced(1)));
            assert_eq!(store.tasks(list, false).unwrap().len(), 1);
            v.on_events(vec![Event::TasksSync(account.id.clone(), SyncState::Failed("offline".into()))], window, cx);
            assert_eq!(v.today.task_sync.get(&account.id), Some(&SyncState::Failed("offline".into())));
            account.id
        });
        cx.run_until_parked();
        let selector: &'static str = Box::leak(format!("tasks-sync-{id}").into_boxed_str());
        assert!(cx.debug_bounds(selector).is_some(), "Tasks status belongs on Todo");
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| matches!(v.page, Page::Home)));
        // GPUI retains debug selectors across frames; check absence in a fresh test window.
        let home = cx.cx.update(|cx| cx.open_window(Default::default(), |_, _| view.clone()).unwrap());
        let mut home = VisualTestContext::from_window(home.into(), cx);
        home.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(home.debug_bounds("home-tasks").is_some());
        assert!(home.debug_bounds(selector).is_none(), "Home keeps its calendar status");
    }

    #[gpui::test]
    fn synced_task_completion_keeps_keyboard_selection_visible(cx: &mut TestAppContext) {
        for (remaining, expanded) in [(true, false), (false, false), (true, true)] {
            let (view, cx, _rx) = window(cx);
            let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
            let list = store.default_task_list().unwrap();
            let fallback = remaining.then(|| store.add_task(list, "Still open", "", None).unwrap());
            let task = store.add_task(list, "Completed elsewhere", "", None).unwrap();
            if expanded { store.set_done(store.add_task(list, "Already done", "", None).unwrap().id, true).unwrap(); }
            view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
            cx.run_until_parked();
            if expanded {
                let at = cx.debug_bounds(format!("completed-{list}").leak()).unwrap().center();
                cx.simulate_click(at, Default::default());
            }
            let row = format!("task-{}", task.id).leak();
            let at = cx.debug_bounds(row).unwrap().center();
            cx.simulate_click(at, Default::default());
            let worker_store = Store::open(store.path()).unwrap();
            worker_store.set_done(task.id, true).unwrap();
            view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Changed], window, cx));
            cx.run_until_parked();
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            view.read_with(cx, |v, _| assert!(v.today.tasks.iter().find(|t| t.id == task.id).unwrap().done_at.is_some()));
            cx.simulate_keystrokes("enter");
            if remaining {
                cx.simulate_keystrokes("secondary-a");
                cx.simulate_input("Renamed visible task");
                cx.simulate_keystrokes("enter");
                let expected = if expanded { task.id } else { fallback.unwrap().id };
                assert_eq!(store.tasks(list, true).unwrap().iter().find(|t| t.id == expected).unwrap().title, "Renamed visible task");
            }
            view.update_in(cx, |v, window, _| assert!(v.focus.is_focused(window), "Enter must not focus a hidden editor"));
            assert!(store.tasks(list, true).unwrap().iter().find(|t| t.id == task.id).unwrap().done_at.is_some());
        }
    }

    #[gpui::test]
    fn review_tasks_scope_loss_offers_consent_with_calendar_still_authorized(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update_in(cx, |v, window, cx| {
            let store = &v.live.as_ref().unwrap().store;
            let mut account = store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            let scopes = lagom_core::oauth::GOOGLE_CALENDAR_SCOPES.split_whitespace()
                .filter(|s| *s != lagom_core::oauth::GOOGLE_TASKS_SCOPE).collect::<Vec<_>>().join(" ");
            store.save_authorized_account(&account, &scopes).unwrap();
            v.reload(cx);
            v.show_section(3, window, cx);
            assert!(v.today.calendar_accounts[0].1);
            account.id
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("allow-calendar-0").is_none());
        let selector: &'static str = Box::leak(format!("allow-tasks-{id}").into_boxed_str());
        let button = cx.debug_bounds(selector).expect("Tasks consent action");
        cx.simulate_click(button.center(), Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::AllowCalendar(account) if account == id));
        cx.run_until_parked();
        let button = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(button.center(), Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::CancelSignIn));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tasks-sign-in-error").is_none());
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::CalendarSync(id, SyncState::Failed("Wrong account".into()))], window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tasks-sign-in-error").is_some());
    }

    #[gpui::test]
    fn an_app_password_gmail_account_has_calendar_only_with_a_grant_or_a_google_client(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, _, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut account = store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::Password;
            (account.imap, account.smtp) = lagom_core::presets::servers("fixture@gmail.com").unwrap();
            store.save_account(&account).unwrap();
            v.reload(cx);
            let offered = lagom_core::oauth::available(lagom_core::oauth::Provider::Google);
            assert_eq!(v.today.calendar_accounts.iter().any(|(a, _)| a.id == account.id), offered);
            store.set_account_scopes(&account.id, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            v.reload(cx);
            assert!(v.today.calendar_accounts.iter().any(|(a, allowed)| a.id == account.id && *allowed));
        });
    }

    #[gpui::test]
    fn today_offers_calendar_access_for_existing_google_accounts(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let store = &v.live.as_ref().unwrap().store;
            let mut account = store.accounts().unwrap().remove(0);
            account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
            store.save_account(&account).unwrap();
            store.add_task(store.default_task_list().unwrap(), "Fixture task", "", None).unwrap();
            v.reload(cx);
            v.show_home(window, cx);
        });
        cx.run_until_parked();
        let consent = cx.debug_bounds("Show your Google Calendar").expect("Today must offer calendar access");
        assert!(cx.debug_bounds("home-tasks").is_some());
        assert!(cx.debug_bounds("calendar-heading").is_none(), "unconsented accounts get only a quiet row");
        let button = consent.center();
        cx.simulate_click(button, Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::AllowCalendar(_)));
        view.update_in(cx, |v, window, cx| {
            let store = &v.live.as_ref().unwrap().store;
            let account = store.accounts().unwrap().remove(0);
            store.set_account_scopes(&account.id, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
            let day = chrono::Local::now().date_naive();
            let start = day.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
            store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(lagom_core::calendar::Calendar {
                remote_id: "primary".into(), name: "Fixture calendar".into(), color: None, shown: true, writable: true,
            }, vec![lagom_core::calendar::Event {
                remote_id: "fixture".into(), title: "Fixture event".into(), start: day.to_string(), end: day.succ_opt().unwrap().to_string(),
                start_utc: start, end_utc: start + 86400, all_day: true, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false,
            }, lagom_core::calendar::Event {
                remote_id: "fixture-next".into(), title: "Next fixture event".into(), start: day.to_string(), end: day.succ_opt().unwrap().to_string(),
                start_utc: start, end_utc: start + 86400, all_day: true, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false,
            }])]).unwrap();
            v.on_events(vec![Event::CalendarSync(account.id, SyncState::Synced(0)), Event::Changed], window, cx);
            assert_eq!(v.today.events.len(), 2);
            assert!(v.today.calendar_accounts[0].1);
        });
        cx.run_until_parked();
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        // GPUI retains old debug bounds; check that the old consent position no longer dispatches.
        cx.simulate_click(button, Default::default());
        assert!(rx.try_recv().is_err());
        let event = cx.debug_bounds("agenda-event-0").unwrap();
        let groups = cx.debug_bounds("home-tasks").unwrap();
        let next = cx.debug_bounds("agenda-event-1").unwrap();
        assert!(event.bottom() <= next.top(), "events stay in agenda order");
        assert!(event.right() <= groups.left() || next.bottom() <= groups.top(), "columns sit alongside or stack");
    }

    #[gpui::test]
    fn local_tasks_commit_while_mail_operation_is_stalled(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let store = view.update(cx, |v, cx| {
            incoming(v, 1);
            v.inbox = Inbox::live();
            v.reload(cx);
            v.act(Move::Done, cx);
            v.live.as_ref().unwrap().store.clone()
        });
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| matches!(cmd, Cmd::Op { .. })));
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Saved during mail wait");
        cx.simulate_keystrokes("enter");
        let list = store.default_task_list().unwrap();
        assert_eq!(store.tasks(list, false).unwrap().len(), 1);
        cx.simulate_keystrokes("secondary-z");
        assert!(store.tasks(list, true).unwrap().is_empty());
        cx.simulate_keystrokes("t");
        cx.simulate_input("Complete during mail wait");
        cx.simulate_keystrokes("enter space");
        assert!(store.tasks(list, false).unwrap().is_empty());
        assert!(store.tasks(list, true).unwrap()[0].done_at.is_some());
        assert!(view.read_with(cx, |v, _| !v.live.as_ref().unwrap().ops.is_empty()));
        assert!(rx.try_recv().is_err(), "task writes must not use the mail queue");
    }

    #[gpui::test]
    fn local_task_busy_write_returns_quickly_and_keeps_editor_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let fixture = rusqlite::Connection::open(store.path()).unwrap();
        let list = store.default_task_list().unwrap();
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Keep locked text");
        fixture.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let started = std::time::Instant::now();
        cx.simulate_keystrokes("enter");
        let elapsed = started.elapsed();
        assert!(toast(&view, cx).contains("could not read or save its data on this device"));
        assert!(store.tasks(list, true).unwrap().is_empty());
        fixture.execute_batch("ROLLBACK;").unwrap();
        cx.simulate_input(" and retry");
        cx.simulate_keystrokes("enter");
        assert_eq!(store.tasks(list, false).unwrap()[0].title, "Keep locked text and retry");
        assert!(elapsed < Duration::from_millis(750), "task write blocked for {elapsed:?}");

        for key in ["secondary-z", "space"] {
            fixture.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let started = std::time::Instant::now();
            cx.simulate_keystrokes(key);
            let elapsed = started.elapsed();
            assert!(toast(&view, cx).contains("could not read or save its data on this device"));
            assert_eq!(store.tasks(list, false).unwrap().len(), 1);
            fixture.execute_batch("ROLLBACK;").unwrap();
            assert!(elapsed < Duration::from_millis(750), "{key} blocked for {elapsed:?}");
        }
        // A failed delete keeps the Undo of the one before it.
        store.add_task(list, "Second", "", None).unwrap();
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Changed], window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("backspace");
        assert_eq!(store.tasks(list, false).unwrap().len(), 1);
        fixture.execute_batch("BEGIN IMMEDIATE;").unwrap();
        cx.simulate_keystrokes("backspace");
        fixture.execute_batch("ROLLBACK;").unwrap();
        assert!(toast(&view, cx).contains("could not read or save its data on this device"));
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(store.tasks(list, false).unwrap().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Keep locked text and retry", "Second"]);

        cx.simulate_keystrokes("space");
        assert_eq!(store.tasks(list, false).unwrap().len(), 1);
        assert!(store.tasks(list, true).unwrap()[1].done_at.is_some());
    }

    #[gpui::test]
    fn local_task_failed_write_keeps_editor_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let fixture = rusqlite::Connection::open(store.path()).unwrap();
        fixture.execute_batch("CREATE TRIGGER refuse_task_write BEFORE INSERT ON tasks BEGIN SELECT RAISE(ABORT, 'fixture write failed'); END;").unwrap();
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Keep submitted text");
        cx.simulate_keystrokes("enter");
        assert!(toast(&view, cx).contains("could not read or save its data on this device"));
        fixture.execute_batch("DROP TRIGGER refuse_task_write;").unwrap();
        cx.simulate_input(" and retry");
        cx.simulate_keystrokes("enter");
        let tasks = store.tasks(store.default_task_list().unwrap(), false).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "Keep submitted text and retry");
        fixture.execute_batch("CREATE TRIGGER refuse_task_write BEFORE UPDATE ON tasks BEGIN SELECT RAISE(ABORT, 'fixture write failed'); END;").unwrap();
        cx.simulate_keystrokes("secondary-z");
        assert!(toast(&view, cx).contains("could not read or save its data on this device"), "failed Undo must keep the error toast");
        assert_eq!(store.tasks(tasks[0].list, false).unwrap().len(), 1);
        cx.simulate_keystrokes("enter secondary-a");
        cx.simulate_input("Keep renamed text");
        cx.simulate_keystrokes("enter");
        assert!(toast(&view, cx).contains("could not read or save its data on this device"));
        fixture.execute_batch("DROP TRIGGER refuse_task_write;").unwrap();
        cx.simulate_input(" and retry");
        cx.simulate_keystrokes("enter");
        assert_eq!(store.tasks(tasks[0].list, false).unwrap()[0].title, "Keep renamed text and retry");
    }

    #[gpui::test]
    fn review_task_controls_follow_page_and_visible_tasks(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(cx.debug_bounds("new-list").is_none());
        assert!(cx.debug_bounds("task-hint").is_none());
        let task = store.add_task(store.default_task_list().unwrap(), "Fixture task", "", None).unwrap();
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(cx.debug_bounds("new-list").is_none());
        assert!(cx.debug_bounds("task-hint").is_none());
        store.set_done(task.id, true).unwrap();
        view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(cx.debug_bounds("new-list").is_some());
        assert!(cx.debug_bounds("task-hint").is_none());
    }

    #[gpui::test]
    fn local_task_list_failed_writes_keep_editor_text(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let fixture = rusqlite::Connection::open(store.path()).unwrap();
        view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
        for rename in [false, true] {
            if rename {
                cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
                let at = cx.debug_bounds(format!("list-menu-{}", store.task_lists().unwrap().last().unwrap().id).leak()).unwrap().center();
                cx.simulate_click(at, Default::default());
            }
            let selector = if rename { format!("rename-list-{}", store.task_lists().unwrap().last().unwrap().id) } else { "new-list".into() };
            cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
            let at = cx.debug_bounds(selector.leak()).unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.simulate_keystrokes("secondary-a");
            cx.simulate_input(if rename { "Renamed list" } else { "New list" });
            let operation = if rename { "UPDATE" } else { "INSERT" };
            fixture.execute_batch(&format!("CREATE TRIGGER refuse_list_write BEFORE {operation} ON task_lists BEGIN SELECT RAISE(ABORT, 'fixture list write failed'); END;")).unwrap();
            cx.simulate_keystrokes("enter");
            assert!(toast(&view, cx).contains("could not read or save its data on this device"));
            fixture.execute_batch("DROP TRIGGER refuse_list_write;").unwrap();
            cx.simulate_input(" and retry");
            cx.simulate_keystrokes("enter");
            let lists = store.task_lists().unwrap();
            assert_eq!(lists.len(), 3);
            assert_eq!(lists.last().unwrap().name, if rename { "Renamed list and retry" } else { "New list and retry" });
        }
    }

    #[gpui::test]
    fn local_task_enter_is_durable_before_quit(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Durable on Enter");
        cx.simulate_keystrokes("enter");
        let path = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.path().to_path_buf());
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.tasks(reopened.default_task_list().unwrap(), false).unwrap().len(), 1);
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        let reopened = Store::open(path).unwrap();
        assert_eq!(reopened.tasks(reopened.default_task_list().unwrap(), false).unwrap()[0].title, "Durable on Enter");
    }

    #[gpui::test]
    fn local_task_closed_window_cannot_consume_new_window_write(cx: &mut TestAppContext) {
        let (old, cx, mut rx) = window(cx);
        old.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Old window task");
        cx.simulate_keystrokes("enter");
        assert!(!old.update(cx, |v, cx| v.hold_exit(cx)));
        let (store, bridge) = old.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            (live.store.clone(), live.bridge.clone())
        });
        old.update_in(cx, |_, window, _| window.remove_window());
        drop(old);
        let (view, cx) = cx.cx.add_window_view(|window, cx| {
            let mut v = MainWindow::new(true, window, cx);
            v.live = Some(fixture_live(store.clone(), bridge));
            v.show_home(window, cx);
            v
        });
        cx.simulate_keystrokes("t");
        cx.simulate_input("New window task");
        cx.simulate_keystrokes("enter");
        assert!(rx.try_recv().is_err(), "closed windows leave no task acknowledgements");
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Changed], window, cx));
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        let reopened = Store::open(store.path()).unwrap();
        let tasks = reopened.tasks(reopened.default_task_list().unwrap(), false).unwrap();
        assert_eq!(tasks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Old window task", "New window task"]);
    }

    #[gpui::test]
    fn review_task_link_waits_for_failed_move(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let (task, mail) = view.update(cx, |v, cx| {
            let mut mail = incoming(v, 1);
            mail.message_id = "<pending-task@test>".into();
            let store = &v.live.as_ref().unwrap().store;
            store.save_message(&lagom_core::store::Message { summary: mail.clone(), ..Default::default() }).unwrap();
            let task = store.task_from_mail(store.default_task_list().unwrap(), &mail).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.act(Move::Done, cx);
            (task.id, mail.id)
        });
        let op = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
            Cmd::Op { op, .. } => Some(op), _ => None,
        }).unwrap();
        view.update_in(cx, |v, window, cx| {
            v.show_home(window, cx);
            v.open_task_mail(task, cx);
            assert!(!v.inbox.mail.is_empty(), "pending move still needs its rollback row");
            assert!(matches!(v.page, Page::Home));
            v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx);
            assert!(matches!(v.page, Page::Mail));
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(mail));
        });
    }

    #[gpui::test]
    fn review_quit_commits_submitted_task_add_and_rename(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Submitted task");
        cx.simulate_keystrokes("enter");
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        view.read_with(cx, |v, _| {
            let store = Store::open(v.live.as_ref().unwrap().store.path()).unwrap();
            assert_eq!(store.tasks(store.default_task_list().unwrap(), false).unwrap()[0].title, "Submitted task");
        });
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        cx.simulate_keystrokes("enter secondary-a");
        cx.simulate_input("Submitted rename");
        cx.simulate_keystrokes("enter");
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        view.read_with(cx, |v, _| {
            let store = Store::open(v.live.as_ref().unwrap().store.path()).unwrap();
            assert_eq!(store.tasks(store.default_task_list().unwrap(), false).unwrap()[0].title, "Submitted rename");
        });
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        view.read_with(cx, |v, _| {
            let store = Store::open(v.live.as_ref().unwrap().store.path()).unwrap();
            let tasks = store.tasks(store.default_task_list().unwrap(), false).unwrap();
            assert_eq!(tasks.len(), 1, "quit must not repeat a committed write");
            assert_eq!(tasks[0].title, "Submitted rename");
        });
    }

    #[gpui::test]
    fn review_today_undo_cancels_pending_send(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        send_one(cx);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Drafts(_))));
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("secondary-z");
        assert!(view.read_with(cx, |v, _| v.compose.is_some() && v.sending.is_empty()));
        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        assert!(rx.try_recv().is_err(), "undone send must never reach delivery");
        view.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            assert!(live.store.due_outbox(&live.accounts[0].id, i64::MAX).unwrap().is_empty());
            assert_eq!(live.store.drafts().unwrap().len(), 1);
        });
    }

    #[gpui::test]
    fn task_key_creates_link_in_selected_default_and_undo_works_from_today(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (store, mail, default) = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut mail = incoming(v, 1);
            mail.subject = "Follow up".into();
            mail.message_id = "<task@test>".into();
            store.save_message(&lagom_core::store::Message { summary: mail.clone(), ..Default::default() }).unwrap();
            let default = store.task_lists().unwrap()[1].id;
            v.inbox = Inbox::live();
            v.reload(cx);
            v.save_task(TaskChange::DefaultList(default), cx);
            (store, mail, default)
        });
        cx.simulate_keystrokes("t");
        let tasks = store.tasks(default, false).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "Follow up");
        assert_eq!(tasks[0].mail_message_id.as_deref(), Some("<task@test>"));
        assert_eq!(tasks[0].mail_account.as_deref(), Some(mail.account.as_str()));
        assert!(view.read_with(cx, |v, _| v.toast.as_ref().is_some_and(|t| t.1)));
        view.update_in(cx, |v, window, cx| v.show_home(window, cx));
        cx.simulate_keystrokes("secondary-z");
        assert!(store.tasks(default, true).unwrap().is_empty());
        assert!(store.tasks_for_mail(&mail.account, &mail.message_id).unwrap().is_empty());
    }

    #[gpui::test]
    fn task_link_finds_moved_mail_in_another_account_and_reports_missing_mail(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (store, task, moved) = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut original = incoming(v, 1);
            original.message_id = "<linked@test>".into();
            original.subject = "Linked message".into();
            store.save_message(&lagom_core::store::Message { summary: original.clone(), ..Default::default() }).unwrap();
            let task = store.task_from_mail(store.default_task_list().unwrap(), &original).unwrap();
            store.delete_message(original.id).unwrap();
            original.folder = store.save_folder(&original.account, "Archive", Some("/"), lagom_core::store::FolderRole::Archive).unwrap();
            let moved = store.save_message(&lagom_core::store::Message { summary: original.clone(), ..Default::default() }).unwrap();
            let mut other = v.live.as_ref().unwrap().accounts[0].clone();
            other.id = "other-task-account".into();
            other.email = "other@lagom.test".into();
            store.save_account(&other).unwrap();
            original.account = other.id.clone();
            original.folder = store.save_folder(&other.id, "INBOX", None, lagom_core::store::FolderRole::Inbox).unwrap();
            store.save_message(&lagom_core::store::Message { summary: original, ..Default::default() }).unwrap();
            v.reload(cx);
            v.switch_account(1, cx);
            (store, task, moved)
        });
        view.update_in(cx, |v, window, cx| {
            v.show_home(window, cx);
            v.open_task_mail(task.id, cx);
            assert!(matches!(v.page, Page::Mail));
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(moved));
            assert_eq!(v.live.as_ref().unwrap().account().unwrap().id, task.mail_account.as_deref().unwrap());
            assert_eq!(v.inbox.open_kind(), Some(Kind::Done));
        });
        store.delete_message(moved).unwrap();
        view.update(cx, |v, cx| v.open_task_mail(task.id, cx));
        assert!(toast(&view, cx).contains("no longer available locally"));
        assert_eq!(store.tasks(task.list, true).unwrap(), [task]);
    }

    #[gpui::test]
    fn today_without_accounts_inline_add_rename_reorder_complete_and_palette(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.update_in(cx, |v, window, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            store.delete_account(&v.live.as_ref().unwrap().accounts[0].id).unwrap();
            v.reload(cx);
            v.show_home(window, cx);
            store
        });
        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("New task");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.simulate_input("First task");
        cx.simulate_keystrokes("enter");
        let created = |v: &MainWindow| match v.task_undo.last() { Some(TaskChange::Delete(id)) => *id, _ => panic!("no created task") };
        let first = view.read_with(cx, |v, _| created(v));
        cx.simulate_keystrokes("t");
        cx.simulate_input("Second task");
        cx.simulate_keystrokes("enter");
        let second = view.read_with(cx, |v, _| created(v));
        let list = store.default_task_list().unwrap();
        assert_eq!(store.tasks(list, false).unwrap().len(), 2);
        // The new task is selected; go back to the first.
        cx.simulate_keystrokes("up alt-down");
        assert_eq!(store.tasks(list, false).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [second, first]);
        cx.simulate_keystrokes("enter secondary-a");
        cx.simulate_input("Renamed task");
        cx.simulate_keystrokes("enter");
        assert_eq!(store.tasks(list, false).unwrap()[1].title, "Renamed task");
        cx.simulate_keystrokes("up space");
        assert_eq!(store.tasks(list, false).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [first]);
        cx.simulate_keystrokes("t");
        cx.simulate_input("Not saved");
        cx.simulate_keystrokes("escape");
        assert_eq!(store.tasks(list, true).unwrap().len(), 2);
        cx.simulate_keystrokes("backspace");
        assert!(store.tasks(list, false).unwrap().is_empty());
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(store.tasks(list, false).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [first]);
    }

    #[gpui::test]
    fn task_from_html_reading_and_text_fields_do_not_trigger_mail_shortcut(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.update(cx, |v, cx| {
            let store = v.live.as_ref().unwrap().store.clone();
            let mut mail = incoming(v, 1);
            mail.message_id = "<html-task@test>".into();
            mail.subject = "HTML task".into();
            store.save_message(&lagom_core::store::Message { summary: mail, body_html: Some("<p>Message</p>".into()), ..Default::default() }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            store
        });
        view.update(cx, |v, cx| html::WebHost::new_task(v, cx));
        assert_eq!(store.tasks(store.default_task_list().unwrap(), false).unwrap().len(), 1);
        assert_eq!(store.tasks(store.default_task_list().unwrap(), false).unwrap()[0].title, "HTML task");
        view.update_in(cx, |v, window, cx| v.open_palette("", window, cx));
        cx.simulate_input("t");
        assert_eq!(store.tasks(store.default_task_list().unwrap(), false).unwrap().len(), 1);
        assert_eq!(view.read_with(cx, |v, cx| v.palette.as_ref().unwrap().read(cx).query(cx)), "t");
    }

    #[gpui::test]
    fn task_list_controls_and_default_setting_move_tasks_on_delete(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds("new-list").unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.simulate_input("Custom list");
        cx.simulate_keystrokes("enter");
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let list = store.task_lists().unwrap().last().unwrap().id;
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds(format!("list-menu-{list}").leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds(format!("rename-list-{list}").leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Renamed list");
        cx.simulate_keystrokes("enter");
        assert_eq!(store.task_lists().unwrap().last().unwrap().name, "Renamed list");
        let task = store.add_task(list, "Keep when deleting", "", None).unwrap();
        cx.simulate_keystrokes("secondary-,");
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let default = store.task_lists().unwrap()[1].id;
        let at = cx.debug_bounds(format!("default-task-list-{default}").leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        assert_eq!(store.default_task_list().unwrap(), default);
        view.update_in(cx, |v, window, cx| v.show_section(3, window, cx));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert_eq!(view.read_with(cx, |v, _| v.today.default), Some(default));
        let at = cx.debug_bounds(format!("list-menu-{list}").leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds(format!("delete-list-{list}").leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(store.task_lists().unwrap().iter().any(|l| l.id == list));
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds("confirm-delete-list").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(!store.task_lists().unwrap().iter().any(|l| l.id == list));
        assert_eq!(store.tasks(default, false).unwrap()[0].id, task.id);
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        let at = cx.debug_bounds(format!("complete-task-{}", task.id).leak()).unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(store.tasks(default, false).unwrap().is_empty());
    }

    fn fixture_live(store: Rc<Store>, bridge: Bridge) -> Live {
        Live {
            bridge,
            store: store.clone(),
            accounts: store.accounts().unwrap(),
            current: 0,
            sync: HashMap::new(),
            quiet: HashMap::new(),
            ops: HashMap::new(),
            next_op: Rc::new(std::cell::Cell::new(0)),
            pending: Default::default(),
            stale: false,
            limit: PAGE,
            more: false,
            pin: None,
            want: None,
            jump: None,
            notification_target: None,
            task_target: None,
            move_target: None,
            seen: HashSet::new(),
            failed: Vec::new(),
            due: None,
            reads: 0,
            shown: 0,
            read: None,
        }
    }

    fn incoming(v: &MainWindow, uid: u32) -> lagom_core::store::MessageSummary {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let live = v.live.as_ref().unwrap();
        let a = live.account().unwrap();
        let folder = live.store.save_folder(&a.id, "INBOX", None, FolderRole::Inbox).unwrap();
        let summary = MessageSummary { account: a.id.clone(), folder, uid, date: uid as i64, ..Default::default() };
        let id = live.store.save_message(&Message { summary, ..Default::default() }).unwrap();
        live.store.message(id).unwrap().summary
    }

    #[gpui::test]
    fn search_shows_a_mail_in_several_folders_once(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            let account = live.account().unwrap().id.clone();
            let mut uid = 0;
            let mut save = |name: &str, role, message_id: &str, body: &str| {
                uid += 1;
                let folder = live.store.save_folder(&account, name, None, role).unwrap();
                live.store.save_message(&Message { summary: MessageSummary { account: account.clone(), folder, uid,
                    message_id: message_id.into(), from_name: "Ingrid".into(), subject: "Fixture plan".into(), ..Default::default() }, body_text: body.into(), ..Default::default() }).unwrap()
            };
            save("Trash", FolderRole::Trash, "<a@test>", "Balance 100");
            save("Sent", FolderRole::Sent, "<a@test>", "Balance 100");
            let inbox = save("INBOX", FolderRole::Inbox, "<a@test>", "Balance 100");
            save("Archive", FolderRole::Archive, "<a@test>", "Balance 100");
            // Not copies: no Message-ID to compare, or other text under a reused one.
            let others = [save("Archive", FolderRole::Archive, "", "Balance 100"), save("INBOX", FolderRole::Inbox, "", "Balance 100"),
                save("Archive", FolderRole::Archive, "<a@test>", "Balance 200")];
            let found = live.search().unwrap()("fixture");
            assert_eq!(found.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [others[2], others[1], others[0], inbox]);
            assert_eq!(found[3].1, "Ingrid · Fixture plan");
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn confirmation_scrolls_to_the_end_and_marks_withdrawals(cx: &mut TestAppContext) {
        use crate::agent::{confirm::Sheet,write::Snapshot};
        use lagom_core::agent::{protocol::{Code,Request},token::AgentRow};
        let (view,cx,_) = window(cx);
        let show = |id: &str, text: &str, cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |v,w,cx| {
                let agent = AgentRow { id:id.into(),name:id.into(),kind:"fixture".into(),host:"here".into(),remote:false,active:true, expires: None, last_used: None };
                let req: Request = serde_json::from_value(serde_json::json!({"v":1,"cmd":"draft.send","args":{}})).unwrap();
                let (done,closed) = tokio::sync::oneshot::channel();
                let mail = lagom_core::smtp::Outgoing {
                    to: if id == "three" { (0..80).map(|n| format!("person{n}@example.org")).collect() } else { vec![] },
                    text:text.into(), ..Default::default()
                };
                let (sheet, answer) = Sheet::new(agent,v.live.as_ref().unwrap().account().unwrap(),&req,
                    &Snapshot::Mail(String::new(),mail),closed,Default::default()).unwrap();
                v.on_events(vec![Event::AgentConfirm(sheet)],w,cx);
                (done,answer)
            })
        };
        let first = show("one","short",cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("Expand").is_none());
        let _second = show("two",&"Long message line\n".repeat(500),cx);
        drop(first);
        cx.run_until_parked();
        assert_eq!(show("one","again",cx).1.try_recv().unwrap(), Err(Code::Busy));
        view.update(cx,|v,_| {
            assert!(v.agent_sheets.withdrawn);
            let (serial, at) = v.agent_sheets.front_since.as_mut().unwrap();
            let serial = *serial;
            *at -= std::time::Duration::from_millis(800);
            assert!(!v.agent_sheets.armed(serial,false,false,true));
        });
        assert!(cx.debug_bounds("Expand").is_some());
        assert!(cx.debug_bounds("more-confirmation-body").is_some());
        view.update(cx,|v,cx| {
            let scroll = &v.agent_sheets.scroll[0];
            scroll.set_offset(gpui::point(px(0.),-scroll.max_offset().height));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("more-confirmation-body").is_none());
        cx.simulate_keystrokes("escape");
        let _later = show("three","later",cx);
        view.read_with(cx,|v,_| assert!(!v.agent_sheets.withdrawn));
        cx.run_until_parked();
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        assert!(cx.debug_bounds("more-agent-preview").is_some());
        view.update(cx,|v,cx| {
            let scroll = &v.agent_sheets.scroll[2];
            scroll.set_offset(gpui::point(px(0.),-scroll.max_offset().height));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("more-agent-preview").is_none());
    }

    #[cfg(unix)]
    #[gpui::test]
    fn agent_sheet_focus_keys_and_background_notice(cx: &mut TestAppContext) {
        use crate::agent::{confirm::Sheet,write::Snapshot};
        use lagom_core::agent::{protocol::{Code,Request},token::AgentRow};
        use std::{os::unix::net::UnixStream,sync::Arc};
        let (view,cx,_)=window(cx);
        let (client,server)=UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let server=Arc::new(server);
        let req:Request=serde_json::from_value(serde_json::json!({"v":1,"cmd":"draft.send","args":{}})).unwrap();
        let store = view.read_with(cx, |v,_| v.live.as_ref().unwrap().store.clone());
        let id = store.create_agent("fixture","Writer","here",false).unwrap();
        let token = store.issue_token(&id, lagom_core::agent::token::TokenScope::Local).unwrap();
        cx.deactivate_window();
        for action in ["deny", "busy", "approve", "revoke"] {
            let agent = AgentRow { id:if matches!(action,"deny"|"busy") { "other".into() } else { id.clone() },
                name:"Writer".into(), kind:"fixture".into(), remote:false, host:"here".into(),active:true, expires: None, last_used: None };
            let (_lifetime,done)=tokio::sync::oneshot::channel();
            let mut answer=view.update_in(cx,|v,w,cx|{
                let account=v.live.as_ref().unwrap().account().unwrap();
                let (sheet,answer)=Sheet::new(agent,account,&req,&Snapshot::Mail("rev".into(),Default::default()),done,Arc::downgrade(&server)).unwrap();
                v.on_events(vec![Event::AgentConfirm(sheet)],w,cx);
                if action != "busy" { assert!(v.agent_deny.is_focused(w)); }
                answer
            });
            cx.run_until_parked();
            if action == "busy" { assert_eq!(answer.try_recv().unwrap(), Err(Code::Busy)); continue; }
            if action == "deny" {
                cx.simulate_keystrokes("enter space secondary-enter");
                assert!(matches!(answer.try_recv(),Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
                cx.simulate_keystrokes("escape");
            } else {
                view.update_in(cx, |_, w, _| w.activate_window());
                cx.run_until_parked();
                let label = if action == "approve" { "Send" } else { "Deny and disconnect" };
                let at = cx.debug_bounds(label).unwrap().center();
                {
                    cx.simulate_click(at, Default::default());
                    assert!(matches!(answer.try_recv(),Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
                    view.update(cx,|v,_| v.agent_sheets.front_since.as_mut().unwrap().1 -= std::time::Duration::from_secs(1));
                }
                cx.simulate_click(at, Default::default());
            }
            assert_eq!(answer.try_recv().unwrap(), if action == "approve" { Ok(()) } else { Err(Code::Denied) });
        }
        assert!(store.authenticate(Some(&token),None).is_err());
        view.update(cx,|_,cx|assert!(cx.global::<crate::notifications::State>().service.posted_count()>0));
        drop(client);
    }

    #[gpui::test]
    fn notifications_respect_focus_setting_and_changes_while_permission_waits(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (service, mut events) = crate::notifications::Service::new();
        let m = view.update(cx, |v, cx| {
            cx.global_mut::<crate::notifications::State>().service = service;
            incoming(v, 1)
        });
        view.update_in(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            assert!(window.is_window_active());
            v.on_events(vec![Event::NewMail(vec![m.clone()])], window, cx);
        });
        assert!(events.try_recv().is_err());
        cx.deactivate_window();
        view.update_in(cx, |v, window, cx| {
            v.toggle_notifications(cx);
            assert!(!v.panes.notifications);
            v.on_events(vec![Event::NewMail(vec![m.clone()])], window, cx);
        });
        assert!(events.try_recv().is_err());
        view.update_in(cx, |v, window, cx| {
            v.toggle_notifications(cx);
            v.on_events(vec![Event::NewMail(vec![m.clone()])], window, cx);
        });
        assert!(matches!(events.try_recv(), Ok(crate::notifications::Event::Authorized(true))));
        view.update_in(cx, |v, window, cx| {
            v.live.as_ref().unwrap().store.snooze(m.id, Some(i64::MAX)).unwrap();
            v.on_notification(crate::notifications::Event::Authorized(true), window, cx);
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 0);
        });
        // A later new message uses the existing authorization, without another prompt.
        view.update_in(cx, |v, window, cx| {
            let m = incoming(v, 2);
            v.on_events(vec![Event::NewMail(vec![m])], window, cx);
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1);
            v.on_notification(crate::notifications::Event::Failed("fixture notification error"), window, cx);
        });
        assert!(events.try_recv().is_err());
        assert!(toast(&view, cx).contains("fixture notification error"));
    }

    #[gpui::test]
    fn reopening_reuses_worker_and_preserves_in_flight_outbox(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("lagom-reopen-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Another process is cleaning the store while the first window opens.
        let cleanup = std::fs::File::create(dir.join("desktop.lock")).unwrap();
        cleanup.try_lock().unwrap();
        cx.update(|cx| {
            bind_keys(cx);
            crate::text_input::bind_keys(cx);
            Mail::start(Store::open(dir.join("mail.sqlite3")).unwrap(), cx);
            crate::notifications::init(cx, |cx| crate::open_main_window(false, cx));
        });
        let first = cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        let (bridge, old_op, weak) = first.update(cx, |view, _, cx| {
            let live = view.live.as_mut().unwrap();
            (live.bridge.clone(), live.op(Op::Undo(0)), cx.entity().downgrade())
        }).unwrap();
        first.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
        let reopened = cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        let store = reopened.update(cx, |view, _, _| {
            let live = view.live.as_mut().unwrap();
            assert!(bridge.same_worker(&live.bridge), "Dock reopen must reuse the running worker");
            assert!(live.op(Op::Undo(0)) > old_op, "old completions must not match new operations");
            live.ops.clear();
            live.store.clone()
        }).unwrap();

        // Pause the real worker before adding fixtures so it cannot contact a server or keychain.
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        assert!(bridge.send(Cmd::Pause(ready_tx, resume_rx)));
        assert!(matches!(ready_rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        drop(cleanup);
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let config = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain, username: "sender@example.com".into() };
        let account = Account::new("sender@example.com".into(), config.clone(), config).unwrap();
        store.save_account(&account).unwrap();
        let draft = lagom_core::outbox::Draft {
            id: "<in-flight@example.com>".into(), account: account.id.clone(),
            to: "recipient@example.com".into(), text: "Original mail".into(), ..Default::default()
        };
        store.save_draft(&draft).unwrap();
        let mail = lagom_core::smtp::Outgoing {
            to: vec![draft.to.clone()], text: draft.text.clone(), message_id: Some(draft.id.clone()), ..Default::default()
        };
        let id = store.enqueue(&account, &mail, 0).unwrap();
        assert!(store.claim_send(&id, i64::MAX).unwrap());
        reopened.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        let sender = cx.update(|cx| cx.global::<crate::notifications::State>().service.event_sender());
        sender.send(crate::notifications::Event::Clicked(crate::notifications::Target { account: account.id.clone(), message: None })).unwrap();
        cx.run_until_parked();
        let handle = cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            cx.windows()[0].downcast::<MainWindow>().unwrap()
        });
        let op = handle.update(cx, |view, window, cx| {
            let live = view.live.as_ref().unwrap();
            assert!(bridge.same_worker(&live.bridge), "notification reopen must reuse the worker");
            assert!(Rc::ptr_eq(&store, &live.store));
            assert_eq!(store.pending(&id).unwrap().state, "ready", "reopen must not recover an active send");
            view.edit_failed(&id, window, cx);
            assert!(view.compose.is_none());
            assert_eq!(store.pending(&id).unwrap().mail.text, "Original mail");
            assert!(store.drafts().unwrap().is_empty());
            assert!(!store.retry_send(&id, i64::MAX).unwrap());
            assert!(!store.claim_send(&id, i64::MAX).unwrap());
            view.live.as_mut().unwrap().op(Op::Undo(0))
        }).unwrap();
        assert!(bridge.send(Cmd::Op { op, id: -1, act: Act::Snooze(None) }));
        store.delete_account(&account.id).unwrap();
        resume_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if handle.read_with(cx, |view, _| view.live.as_ref().unwrap().ops.is_empty()).unwrap() { break; }
            assert!(Instant::now() < deadline, "reopened window must receive worker completions");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[gpui::test]
    fn reopened_trash_waits_for_commands_from_the_closed_window(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, mut rx) = window(cx);
        let (store, bridge, next_op) = view.update(cx, |v, _| {
            let message = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            let trash = live.store.save_folder(&message.account, "Bin", Some("/"), FolderRole::Trash).unwrap();
            let mut message = live.store.message(message.id).unwrap();
            message.summary.id = 0;
            message.summary.folder = trash;
            live.store.save_message(&message).unwrap();
            (live.store.clone(), live.bridge.clone(), live.next_op.clone())
        });
        cx.cx.update(|cx| cx.set_global(Mail { store, bridge: bridge.clone(), next_op, pending: Default::default(), _events: Task::ready(()) }));
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        let mut handle = cx.cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        for action in 0..4 {
            handle.update(cx, |v, _, cx| {
                v.open_kind(Kind::Trash, cx);
                assert!(v.can_empty_trash());
                match action {
                    0 => v.create_folder("Pending", cx).unwrap(),
                    1 => v.act(Move::Inbox, cx),
                    _ => { v.confirm_empty_trash = true; v.empty_trash(cx); }
                }
            }).unwrap();
            let op = match rx.try_recv().unwrap() {
                Cmd::CreateFolder { op, .. } | Cmd::Op { op, act: Act::Inbox, .. } | Cmd::EmptyTrash { op, .. } => op,
                _ => panic!("expected folder, restore or empty command"),
            };
            let weak = handle.update(cx, |_, window, cx| {
                window.remove_window();
                cx.entity().downgrade()
            }).unwrap();
            cx.run_until_parked();
            assert!(weak.upgrade().is_none());
            handle = cx.cx.update(|cx| crate::open_main_window(false, cx).unwrap());
            handle.update(cx, |v, _, cx| {
                assert!(bridge.same_worker(&v.live.as_ref().unwrap().bridge));
                v.open_kind(Kind::Trash, cx);
                assert!(!v.can_empty_trash(), "reopen must retain pending command guards");
                v.confirm_empty_trash = true;
                v.empty_trash(cx);
                assert!(!v.confirm_empty_trash);
                if action >= 2 {
                    v.act(Move::Inbox, cx);
                    assert_eq!(v.inbox.list().len(), 1, "Restore must stay blocked while the old empty command is pending");
                }
            }).unwrap();
            assert!(rx.try_recv().is_err(), "no empty command while the old command is pending");
            if action == 0 || action == 3 {
                handle.update(cx, |_, window, _| window.remove_window()).unwrap();
                cx.run_until_parked();
            }
            cx.cx.update(|cx| Mail::dispatch(vec![Event::Op { op, error: Some("fixture refused".into()) }, Event::Changed], cx));
            if action == 0 || action == 3 {
                handle = cx.cx.update(|cx| crate::open_main_window(false, cx).unwrap());
            }
            handle.update(cx, |v, _, cx| {
                v.open_kind(Kind::Trash, cx);
                assert!(v.can_empty_trash(), "completion must release the guard even without a window");
                assert!(!v.emptying_trash());
                if action == 2 {
                    assert!(v.toast.as_ref().unwrap().0.contains("Could not empty Trash"));
                }
                assert!(v.create_folder("Parent/Child", cx).is_err(), "namespace validation survives reopen");
            }).unwrap();
            assert!(rx.try_recv().is_err());
        }
    }

    #[gpui::test]
    fn reopened_empty_trash_completion_closes_new_popouts(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let (store, bridge, next_op, pending, message) = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let folder = live.store.save_folder(account, "Trash", None, FolderRole::Trash).unwrap();
            let message = live.store.save_message(&Message { summary: MessageSummary {
                account: account.clone(), folder, uid: 1, seen: true, ..Default::default()
            }, ..Default::default() }).unwrap();
            v.inbox = Inbox::live();
            v.open_kind(Kind::Trash, cx);
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            let live = v.live.as_ref().unwrap();
            (live.store.clone(), live.bridge.clone(), live.next_op.clone(), live.pending.clone(), message)
        });
        let Cmd::EmptyTrash { op, .. } = rx.try_recv().unwrap() else { panic!("missing empty") };
        cx.cx.update(|cx| cx.set_global(Mail { store: store.clone(), bridge, next_op, pending, _events: Task::ready(()) }));
        let weak = view.downgrade();
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
        let handle = cx.cx.update(|cx| crate::open_main_window(false, cx).unwrap());
        let popout = handle.update(cx, |v, window, cx| {
            v.open_kind(Kind::Trash, cx);
            v.open_popout(window, cx);
            v.popouts[0].1
        }).unwrap();
        assert!(popout.read_with(cx, |_, _| ()).is_ok());
        popout.update(cx, |v, _, cx| v.act(Move::Inbox, cx)).unwrap();
        assert!(rx.try_recv().is_err(), "popout Restore must wait for the old empty command");
        store.delete_message(message).unwrap();
        cx.cx.update(|cx| Mail::dispatch(vec![Event::Op { op, error: None }], cx));
        cx.run_until_parked();
        assert!(popout.read_with(cx, |_, _| ()).is_err(), "completion must close popouts opened after reopening");
        handle.read_with(cx, |v, _| {
            assert!(v.inbox.list().is_empty());
            assert!(v.popouts.is_empty());
            assert!(v.can_empty_trash());
            assert_eq!(v.toast.as_ref().unwrap().0, "Trash emptied");
        }).unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn new_mail_posts_after_main_window_closes(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (message, store, bridge) = view.update(cx, |v, _| {
            let message = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            (message, live.store.clone(), live.bridge.clone())
        });
        cx.cx.update(|cx| {
            cx.set_global(Mail { store: store.clone(), bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: Task::ready(()) });
            crate::notifications::init(cx, |cx| crate::open_main_window(false, cx));
        });
        let weak = view.downgrade();
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
        cx.cx.update(|cx| Mail::dispatch(vec![Event::Changed, Event::NewMail(vec![message.clone()])], cx));
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert!(cx.windows().is_empty(), "new mail and permission must not reopen the window");
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1, "new mail must notify without a main window");
        });
        let sender = cx.cx.update(|cx| cx.global::<crate::notifications::State>().service.event_sender());
        sender.send(crate::notifications::Event::Clicked(crate::notifications::Target {
            account: message.account, message: Some(message.id),
        })).unwrap();
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            let reopened = cx.windows()[0].downcast::<MainWindow>().unwrap().read(cx).unwrap();
            assert_eq!(reopened.inbox.mail[reopened.inbox.current().unwrap()].store, Some(message.id));
        });
    }

    #[gpui::test]
    fn closed_window_notifications_respect_setting_and_revalidation(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (message, store, bridge) = view.update(cx, |v, _| {
            let message = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            (message, live.store.clone(), live.bridge.clone())
        });
        cx.cx.update(|cx| {
            cx.set_global(Mail { store: store.clone(), bridge, next_op: Rc::new(std::cell::Cell::new(0)), pending: Default::default(), _events: Task::ready(()) });
            crate::notifications::init(cx, |_| panic!("new mail must not reopen a window"));
        });
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        let path = store.path().with_file_name("window.json");
        let mut panes = Panes::new(1440.);
        panes.notifications = false;
        panes.save(&path).unwrap();
        cx.cx.update(|cx| Mail::dispatch(vec![Event::NewMail(vec![message.clone()])], cx));
        cx.run_until_parked();
        cx.cx.update(|cx| assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 0));

        panes.notifications = true;
        panes.save(&path).unwrap();
        cx.cx.update(|cx| Mail::dispatch(vec![Event::NewMail(vec![message.clone()])], cx));
        store.snooze(message.id, Some(i64::MAX)).unwrap();
        cx.run_until_parked();
        cx.cx.update(|cx| assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 0, "permission must revalidate pending mail"));

        store.snooze(message.id, None).unwrap();
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute("UPDATE messages SET body_text=x'ff',body_html=x'ff' WHERE id=?1", [message.id]).unwrap();
        assert!(store.message(message.id).is_err());
        cx.cx.update(|cx| Mail::dispatch(vec![Event::NewMail(vec![message])], cx));
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert!(cx.windows().is_empty());
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1, "authorized delivery must read only metadata");
        });
    }

    #[gpui::test]
    fn notification_click_survives_closed_main_window(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let (target, store, bridge) = view.update(cx, |v, _| {
            let m = incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            (crate::notifications::Target { account: m.account, message: Some(m.id) }, live.store.clone(), live.bridge.clone())
        });
        cx.cx.update(|cx| crate::notifications::init(cx, move |cx| {
            let handle = crate::open_main_window(true, cx)?;
            handle.update(cx, |v, _, cx| {
                if v.live.is_none() {
                    v.live = Some(fixture_live(store.clone(), bridge.clone()));
                    v.inbox = Inbox::live();
                    v.reload(cx);
                }
            })?;
            Ok(handle)
        }));
        let message = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.message_summary(target.message.unwrap()).unwrap());
        let sender = cx.cx.update(|cx| {
            let service = &mut cx.global_mut::<crate::notifications::State>().service;
            service.authorized(true);
            service.show(vec![message]);
            service.event_sender()
        });
        let weak = view.downgrade();
        view.update_in(cx, |_, window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "closed window must release its view");
        sender.send(crate::notifications::Event::Authorized(true)).unwrap();
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert!(cx.windows().is_empty(), "permission callbacks must not reopen mail");
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1);
        });
        assert!(sender.send(crate::notifications::Event::Clicked(target.clone())).is_ok(), "click listener must survive closing the main window");
        cx.run_until_parked();
        cx.cx.update(|cx| {
            let windows = cx.windows();
            assert_eq!(windows.len(), 1);
            let reopened = windows[0].downcast::<MainWindow>().unwrap();
            let v = reopened.read(cx).unwrap();
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, target.message);
        });
        sender.send(crate::notifications::Event::Clicked(crate::notifications::Target { message: None, ..target })).unwrap();
        cx.run_until_parked();
        cx.cx.update(|cx| {
            let windows = cx.windows();
            assert_eq!(windows.len(), 1, "later clicks must reuse the main window");
            let v = windows[0].downcast::<MainWindow>().unwrap().read(cx).unwrap();
            assert!(v.live.as_ref().unwrap().pin.is_none());
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1);
        });
    }

    #[gpui::test]
    fn notification_revalidation_does_not_read_message_bodies(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.deactivate_window();
        view.update_in(cx, |v, window, cx| {
            let m = incoming(v, 1);
            let live = v.live.as_mut().unwrap();
            let db = rusqlite::Connection::open(live.store.path()).unwrap();
            db.execute("UPDATE messages SET body_text=x'ff',body_html=x'ff' WHERE id=?1", [m.id]).unwrap();
            assert!(live.store.message(m.id).is_err());
            assert_eq!(live.store.message_summary(m.id).unwrap(), m);
            cx.global_mut::<crate::notifications::State>().service.authorized(true);
            v.on_events(vec![Event::NewMail(vec![m])], window, cx);
            assert_eq!(cx.global::<crate::notifications::State>().service.posted_count(), 1);
        });
    }

    #[gpui::test]
    fn inactive_inbox_does_not_mark_new_mail_read(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        cx.deactivate_window();
        let id = view.update(cx, |v, cx| {
            let id = incoming(v, 1).id;
            v.inbox = Inbox::live();
            v.reload(cx);
            id
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.inbox.mail[v.inbox.current().unwrap()].unread));
        assert!(rx.try_recv().is_err());
        view.update_in(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(), Ok(Cmd::MarkSeen(read)) if read == id));
    }

    #[gpui::test]
    fn inactive_conversation_marks_only_expanded_mail_read_after_activation(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        cx.deactivate_window();
        let ids = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let folder = live.store.folders(account, 0).unwrap()[0].id;
            let ids: Vec<_> = (1..=2).map(|uid| {
                let mut m = lagom_core::mime::parse(format!("From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <m{uid}@test>\r\nReferences: <root@test>\r\n\r\nBody {uid}").as_bytes()).unwrap();
                m.summary.account = account.clone();
                m.summary.folder = folder;
                m.summary.uid = uid;
                m.summary.date = uid as i64;
                live.store.save_message(&m).unwrap()
            }).collect();
            v.inbox = Inbox::live();
            v.reading_thread = None;
            v.reload(cx);
            ids
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.reading_members.len(), 2);
            assert_eq!(v.expanded.len(), 1);
            assert!(v.reading_members.iter().all(|&id| v.inbox.mail[id].unread));
        });
        assert!(rx.try_recv().is_err());
        view.update_in(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(), Ok(Cmd::MarkSeen(read)) if read == ids[1]));
        assert!(rx.try_recv().is_err());
        view.read_with(cx, |v, _| {
            assert!(v.inbox.mail[v.reading_members[0]].unread);
            assert!(!v.inbox.mail[v.reading_members[1]].unread);
        });
    }

    #[gpui::test]
    fn notification_click_expands_the_target_inside_a_conversation(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let target = view.update(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let folder = live.store.folders(account, 0).unwrap()[0].id;
            let mut target = None;
            for uid in 1..=2 {
                let mut m = lagom_core::mime::parse(format!("From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <m{uid}@test>\r\nReferences: <root@test>\r\n\r\nBody {uid}").as_bytes()).unwrap();
                m.summary.account = account.clone();
                m.summary.folder = folder;
                m.summary.uid = uid;
                m.summary.date = uid as i64;
                let id = live.store.save_message(&m).unwrap();
                if uid == 1 { target = Some(crate::notifications::Target { account: account.clone(), message: Some(id) }); }
            }
            target.unwrap()
        });
        view.update_in(cx, |v, window, cx| {
            v.on_notification(crate::notifications::Event::Clicked(target.clone()), window, cx);
            v.open_current(true, cx);
            assert_eq!(v.reading_members.len(), 2);
            assert_eq!(v.expanded.len(), 1);
            let expanded = *v.expanded.keys().next().unwrap();
            assert_eq!(v.inbox.mail[expanded].store, target.message);
        });
    }

    #[gpui::test]
    fn notification_click_switches_account_pins_old_message_and_summary_opens_inbox(cx: &mut TestAppContext) {
        use crate::notifications::Target;
        let (view, cx, _rx) = window(cx);
        let target = view.update_in(cx, |v, window, cx| {
            let live = v.live.as_mut().unwrap();
            let a = live.accounts[0].clone();
            let second = Account::new("other@example.test".into(), a.imap, a.smtp).unwrap();
            live.store.save_account(&second).unwrap();
            live.accounts.push(second.clone());
            live.current = 1;
            let first = incoming(v, 1).id;
            for uid in 2..=210 { incoming(v, uid); }
            v.live.as_mut().unwrap().current = 0;
            v.open_settings(window, cx);
            Target { account: second.id, message: Some(first) }
        });
        view.update_in(cx, |v, window, cx| {
            v.on_notification(crate::notifications::Event::Clicked(target.clone()), window, cx);
            assert!(matches!(v.page, Page::Mail));
            assert_eq!(v.live.as_ref().unwrap().current, 1);
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, target.message);
            assert_eq!(v.live.as_ref().unwrap().pin, target.message);
            v.on_notification(crate::notifications::Event::Clicked(Target { message: None, ..target }), window, cx);
            assert!(v.inbox.open.is_none());
            assert!(v.live.as_ref().unwrap().pin.is_none());
        });
    }

    #[gpui::test]
    fn notification_click_waits_for_pending_moves_and_preserves_compose(cx: &mut TestAppContext) {
        use crate::notifications::Target;
        let (view, cx, _rx) = window(cx);
        cx.simulate_keystrokes("r");
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).body_text(cx));
        cx.simulate_input("Unfinished fixture draft");
        let target = view.update(cx, |v, _| {
            let m = incoming(v, 1);
            v.live.as_mut().unwrap().ops.insert(1, Op::Undo(0));
            Target { account: m.account, message: Some(m.id) }
        });
        view.update_in(cx, |v, window, cx| {
            v.on_notification(crate::notifications::Event::Clicked(target.clone()), window, cx);
            assert!(v.live.as_ref().unwrap().notification_target.is_some());
            assert!(v.compose.is_some());
            v.on_events(vec![Event::Op { op: 1, error: None }], window, cx);
            assert!(v.live.as_ref().unwrap().notification_target.is_none());
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, target.message);
            assert!(v.compose.is_none());
            assert_eq!(v.drafts.len(), 1);
            assert_eq!(v.drafts[0].read(cx).body_text(cx), format!("Unfinished fixture draft{quote}"));
            assert!(!v.hold_exit(cx));
        });
    }

    #[gpui::test]
    fn notification_draft_survives_reopen_and_close_window(cx: &mut TestAppContext) {
        for autosaved in [false, true] {
            let (view, cx, _rx) = window(cx);
            #[cfg(target_os = "macos")]
            cx.cx.update(crate::menus::init);
            cx.simulate_keystrokes("c tab tab");
            cx.simulate_input("Keep the notification draft");
            let (store, compose) = view.read_with(cx, |v, _| (v.live.as_ref().unwrap().store.clone(), v.compose.clone().unwrap()));
            let expected = compose.read_with(cx, |c, cx| c.outgoing(cx));
            assert_eq!(expected.text, "Keep the notification draft");
            if autosaved {
                cx.executor().advance_clock(Duration::from_millis(300));
                cx.run_until_parked();
                assert_eq!(store.drafts().unwrap()[0].text, expected.text);
            }
            view.update_in(cx, |v, window, cx| {
                let message = incoming(v, 1);
                v.on_notification(crate::notifications::Event::Clicked(crate::notifications::Target {
                    account: message.account, message: Some(message.id),
                }), window, cx);
                assert!(v.compose.is_none());
                assert_eq!(v.drafts, [compose.clone()]);
            });
            cx.simulate_keystrokes("c");
            assert_eq!(view.read_with(cx, |v, _| v.compose.clone()), Some(compose.clone()));
            assert_eq!(compose.read_with(cx, |c, cx| c.outgoing(cx)), expected);
            cx.simulate_keystrokes("secondary-w");
            cx.executor().advance_clock(Duration::from_millis(300));
            cx.run_until_parked();
            let drafts = store.drafts().unwrap();
            assert_eq!(drafts.len(), 1);
            assert_eq!(drafts[0].text, expected.text);
            assert_eq!(drafts[0].id, expected.message_id.unwrap());
            view.read_with(cx, |v, _| {
                assert!(v.compose.is_none());
                assert_eq!(v.drafts, [compose]);
                assert!(v.toast.is_none());
            });
        }
    }

    #[gpui::test]
    fn failed_sync_shows_plain_words_and_keeps_the_reason(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let account = view.update(cx, |v, _| v.live.as_ref().unwrap().accounts[0].id.clone());
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::Sync(account.clone(), SyncState::Failed("connection refused".into()))], window, cx);
            assert_eq!(v.sync_state().unwrap().as_ref(), "not synced");
            assert_eq!(v.sync_error().as_deref(), Some("connection refused"));
            v.on_events(vec![Event::Sync(account, SyncState::Synced(0))], window, cx);
            assert_eq!(v.sync_error(), None);
        });
    }

    #[gpui::test]
    fn reauthentication_actions_and_events_preserve_selection_and_retry_state(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let account = view.update(cx, |v, _| v.live.as_ref().unwrap().accounts[0].id.clone());
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::ReauthRequired(account.clone()), Event::Sync(account.clone(), SyncState::Failed("expired".into()))], window, cx);
            assert_eq!(v.sync_state().unwrap().as_ref(), "Sign in again");
            assert_eq!(v.sync_icon(), "icons/cloud-failed.svg");
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("account-reauth-0").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Reauthenticate(id) if id == account));
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::Sync(account.clone(), SyncState::SigningIn), Event::Sync(account.clone(), SyncState::Synced(0))], window, cx);
            assert_eq!(v.sync_state().unwrap().as_ref(), "Signing in…");
            assert_eq!(v.sync_icon(), "icons/cloud-syncing.svg");
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("account-reauth-0").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::CancelSignIn));
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::ReauthRequired(account.clone()), Event::Reauthenticated { account: account.clone(), result: Err("Sign in with the same email address as this account".into()) }], window, cx);
            assert_eq!(v.sync_state().unwrap().as_ref(), "Sign in again");
            assert_eq!(v.sync_icon(), "icons/cloud-failed.svg");
            assert!(v.toast.as_ref().unwrap().0.contains("same email address"));
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("account-reauth-0").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Reauthenticate(id) if id == account));
        view.update_in(cx, |v, window, cx| {
            let mut second = v.live.as_ref().unwrap().accounts[0].clone();
            second.id = "second-fixture-account".into();
            second.email = "second@example.com".into();
            v.live.as_ref().unwrap().store.save_account(&second).unwrap();
            v.live.as_mut().unwrap().accounts.push(second);
            v.live.as_mut().unwrap().current = 1;
            v.on_events(vec![Event::Reauthenticated { account: account.clone(), result: Ok(()) }, Event::Sync(account.clone(), SyncState::Synced(0))], window, cx);
            let live = v.live.as_ref().unwrap();
            assert_eq!(live.current, 1);
            assert_eq!(live.sync[&account], SyncState::Synced(0));
            assert!(v.reauth_control(0, "test", cx).is_none());
            assert!(v.reauth_control(1, "test", cx).is_none());
        });
    }

    #[gpui::test]
    fn reading_deduplicates_folder_copies_but_actions_keep_their_ids(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, mut rx) = window(cx);
        let (inbox_id, archive_id) = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let inbox = live.store.folders(account, 0).unwrap()[0].id;
            let archive = live.store.save_folder(account, "All Mail", None, FolderRole::Archive).unwrap();
            let mut m = lagom_core::mime::parse(b"From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <copy@test>\r\n\r\nBody").unwrap();
            m.summary.account = account.clone();
            m.summary.folder = archive;
            m.summary.uid = 1;
            let archive_id = live.store.save_message(&m).unwrap();
            m.summary.folder = inbox;
            let inbox_id = live.store.save_message(&m).unwrap();
            v.inbox = Inbox::live();
            v.reading_thread = None;
            v.reload(cx);
            v.open_current(true, cx);
            assert_eq!(v.reading_members.len(), 1);
            assert_eq!(v.inbox.mail[v.reading_members[0]].store, Some(inbox_id));
            assert!(v.expanded.is_empty());
            let archive = v.inbox.folders.iter().position(|f| f.store == Some(archive)).unwrap();
            v.inbox.open = Some(archive);
            v.reload(cx); v.open_current(true, cx);
            assert_eq!(v.reading_members.len(), 1);
            assert_eq!(v.inbox.mail[v.reading_members[0]].store, Some(archive_id));
            v.inbox.open = None;
            v.reload(cx); v.open_current(true, cx);
            (inbox_id, archive_id)
        });
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| v.act(Move::Delete, cx));
        let moved: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|cmd| match cmd { Cmd::Op { id, .. } => Some(id), _ => None }).collect();
        assert_eq!(moved, [inbox_id]);
        assert!(!moved.contains(&archive_id));
    }

    #[gpui::test]
    fn reading_keeps_distinct_messages_without_message_ids(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let folder = live.store.folders(account, 0).unwrap()[0].id;
            for uid in 1..=2 {
                let mut m = lagom_core::mime::parse(b"From: sender@example.com\r\nTo: recipient@example.com\r\nSubject: Topic\r\n\r\nBody").unwrap();
                m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = uid;
                live.store.save_message(&m).unwrap();
            }
            v.inbox = Inbox::live(); v.reading_thread = None;
            v.reload(cx); v.open_current(true, cx);
            assert_eq!(v.inbox.list().len(), 1);
            assert_eq!(v.reading_members.len(), 2);
            assert!(v.reading_members.iter().all(|&id| v.inbox.mail[id].message_id.is_empty()));
        });
    }

    #[gpui::test]
    fn unsubscribe_line_confirms_before_the_worker_runs(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let folder = live.store.folders(account, 0).unwrap()[0].id;
            let mut m = lagom_core::mime::parse(b"From: News <news@list.example>\r\nSubject: Weekly\r\n\r\nBody").unwrap();
            m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = 1;
            let id = live.store.save_message(&m).unwrap();
            let choice = lagom_core::unsubscribe::parse("<https://list.example/one>", Some("List-Unsubscribe=One-Click"));
            live.store.set_unsubscribe(id, choice.as_ref()).unwrap();
            v.inbox = Inbox::live(); v.reading_thread = None;
            v.reload(cx); v.open_current(true, cx);
            cx.notify();
            id
        });
        cx.run_until_parked();
        while rx.try_recv().is_ok() {}
        let line = cx.debug_bounds("unsubscribe").expect("the quiet line shows").center();
        cx.simulate_click(line, Default::default());
        assert!(rx.try_recv().is_err(), "the first click only asks");
        let confirm = cx.debug_bounds("Unsubscribe").expect("the confirm step shows").center();
        cx.simulate_click(confirm, Default::default());
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| matches!(cmd, Cmd::Unsubscribe(row) if row == id)));
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Unsubscribed { id, error: None }], window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("unsubscribed").is_some());
    }

    #[gpui::test]
    fn first_sent_reply_opens_a_body_without_advancing_on_receipts(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, mut rx) = window(cx);
        let mut reply = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let inbox = live.store.folders(account, 0).unwrap()[0].id;
            let sent = live.store.save_folder(account, "Sent", None, FolderRole::Sent).unwrap();
            let mut m = lagom_core::mime::parse(b"From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <root@test>\r\n\r\nRoot").unwrap();
            m.summary.account = account.clone(); m.summary.folder = inbox; m.summary.uid = 1; m.summary.date = 1;
            live.store.save_message(&m).unwrap();
            m.summary.folder = sent; m.summary.message_id = "reply@test".into(); m.summary.thread_refs = "root@test".into(); m.summary.date = 2;
            v.inbox = Inbox::live(); v.reading_thread = None;
            v.reload(cx); v.open_current(true, cx);
            assert_eq!(v.reading_members.len(), 1);
            assert!(v.expanded.is_empty());
            m
        });
        view.update(cx, |v, cx| {
            let selected = v.reading_thread;
            let reply_id = v.live.as_ref().unwrap().store.save_message(&reply).unwrap();
            v.reload(cx); v.open_current(true, cx);
            assert_eq!(v.reading_thread, selected);
            assert_eq!(v.reading_members.len(), 2);
            assert_eq!(v.expanded.len(), 1);
            let expanded = *v.expanded.keys().next().unwrap();
            assert_eq!(v.inbox.mail[expanded].store, Some(reply_id));
            reply.summary.seen = true;
            v.live.as_ref().unwrap().store.save_message(&reply).unwrap();
            while rx.try_recv().is_ok() {}
            v.reload(cx); v.open_current(true, cx);
            assert!(v.expanded.contains_key(&expanded));
            assert_eq!(v.expanded.len(), 1);
            assert!(rx.try_recv().is_err());
            v.toggle_message(expanded, true, cx);
            v.reload(cx); v.open_current(true, cx);
            assert!(v.expanded.is_empty(), "a deliberate collapse survives a reload");
        });
    }

    #[gpui::test]
    fn popout_actions_follow_the_row_after_a_new_reply(cx: &mut TestAppContext) {
        for what in [Move::Done, Move::Later, Move::Delete] {
            for away in [false, true] {
                let (view, cx, mut rx) = window(cx);
                let (root, mut reply) = view.update(cx, |v, cx| {
                    let live = v.live.as_ref().unwrap();
                    let account = &live.accounts[0].id;
                    let folder = live.store.folders(account, 0).unwrap()[0].id;
                    let mut m = lagom_core::mime::parse(b"From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <root@test>\r\n\r\nRoot").unwrap();
                    m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = 1; m.summary.date = 1;
                    let root = live.store.save_message(&m).unwrap();
                    v.inbox = Inbox::live(); v.reading_thread = None;
                    v.reload(cx);
                    (root, m)
                });
                view.update_in(cx, |v, window, cx| v.open_popout(window, cx));
                let (original, popout) = view.read_with(cx, |v, _| v.popouts[0]);
                reply.summary.uid = 2; reply.summary.date = 2;
                reply.summary.message_id = "reply@test".into(); reply.summary.thread_refs = "root@test".into();
                let reply = view.update_in(cx, |v, window, cx| {
                    let reply = v.live.as_ref().unwrap().store.save_message(&reply).unwrap();
                    v.on_events(vec![Event::Changed], window, cx);
                    v.on_events(vec![Event::Changed], window, cx);
                    assert_eq!(v.inbox.list().len(), 1);
                    assert_ne!(v.inbox.current(), Some(original));
                    assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(reply));
                    if away { v.open_kind(Kind::Later, cx); }
                    reply
                });
                while rx.try_recv().is_ok() {}
                popout.update(cx, |p, _, cx| p.act(what, cx)).unwrap();
                let moved: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|cmd| match cmd { Cmd::Op { id, .. } => Some(id), _ => None }).collect();
                assert_eq!(moved, [root, reply], "{what:?}, away={away}");
                view.read_with(cx, |v, _| {
                    assert!(v.inbox.list().is_empty());
                    assert!(v.popouts.is_empty());
                });
            }
        }
    }

    #[gpui::test]
    fn review_custom_folder_batch_does_not_wait_for_a_writer(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            for uid in 1..=12 { incoming(v, uid); }
            let live = v.live.as_ref().unwrap();
            let target = live.store.save_folder(&live.accounts[0].id, "Projects", None, lagom_core::store::FolderRole::Other).unwrap();
            let lock = rusqlite::Connection::open(live.store.path()).unwrap();
            v.panes.group_conversations = false;
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            let folder = v.inbox.folders.iter().position(|f| f.store == Some(target)).unwrap();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            let started = std::time::Instant::now();
            v.act(Move::Folder(folder), cx);
            let elapsed = started.elapsed();
            lock.execute_batch("ROLLBACK").unwrap();
            assert!(elapsed < Duration::from_millis(750), "batch blocked on a writer for {elapsed:?}");
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert_eq!(commands.len(), 12);
            assert!(commands.iter().all(|cmd| matches!(cmd, Cmd::Op { act: Act::Move(id), .. } if *id == target)));
            assert!(v.inbox.list().is_empty());
            v.reload(cx);
            assert!(v.inbox.list().is_empty(), "reload must preserve queued moves");
            let events = commands.into_iter().map(|cmd| match cmd {
                Cmd::Op { op, .. } => Event::Op { op, error: Some("fixture refused".into()) },
                _ => unreachable!(),
            }).collect();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            let started = std::time::Instant::now();
            v.on_events(events, window, cx);
            let elapsed = started.elapsed();
            lock.execute_batch("ROLLBACK").unwrap();
            assert!(elapsed < Duration::from_millis(750), "batch rollback blocked on a writer for {elapsed:?}");
            assert_eq!(v.inbox.list().len(), 12);
        });
    }

    #[gpui::test]
    fn review_custom_folder_move_queues_old_id_while_undo_is_pending(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let mut original = incoming(v, 1);
            original.message_id = "queued@example.test".into();
            let live = v.live.as_ref().unwrap();
            let store = live.store.clone();
            store.save_message(&lagom_core::store::Message { summary: original.clone(), ..Default::default() }).unwrap();
            let target = store.save_folder(&original.account, "Projects", None, lagom_core::store::FolderRole::Other).unwrap();
            let next = store.save_folder(&original.account, "Next", None, lagom_core::store::FolderRole::Other).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            let folder = v.inbox.folders.iter().position(|f| f.store == Some(target)).unwrap();
            v.act(Move::Folder(folder), cx);
            let Cmd::Op { op, id, act: Act::Move(destination) } = rx.try_recv().unwrap() else { panic!("expected move") };
            assert_eq!((id, destination), (original.id, target));
            let mut moved = store.message(id).unwrap();
            moved.summary.folder = target;
            let replacement = store.save_message(&moved).unwrap();
            store.delete_message(id).unwrap();
            assert_ne!(replacement, id);
            v.on_events(vec![Event::Op { op, error: None }], window, cx);
            v.undo(cx);
            assert_eq!(v.move_account(), Ok(None));
            let folder = v.inbox.folders.iter().position(|f| f.store == Some(next)).unwrap();
            v.act(Move::Folder(folder), cx);
            assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::Move(folder), .. } if id == original.id && folder == original.folder));
            assert!(matches!(rx.try_recv().expect("new move must reach worker alias resolution"), Cmd::Op { id, act: Act::Move(folder), .. } if id == original.id && folder == next));
            assert!(rx.try_recv().is_err());
        });
    }

    #[gpui::test]
    fn custom_folder_batch_queues_persistence_and_restores_refused_messages(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let messages: Vec<_> = (1..=2).map(|uid| incoming(v, uid)).collect();
            let live = v.live.as_ref().unwrap();
            let target = live.store.save_folder(&live.accounts[0].id, "Projects", None, lagom_core::store::FolderRole::Other).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            let folder = v.inbox.folders.iter().position(|f| f.store == Some(target)).unwrap();
            v.act(Move::Folder(folder), cx);
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert_eq!(commands.len(), 2);
            let store = v.live.as_ref().unwrap().store.clone();
            assert!(store.list_messages(target, now(), 10, 0).unwrap().is_empty());
            for message in &messages {
                assert_eq!(store.message(message.id).unwrap().summary.folder, message.folder);
            }
            for command in commands {
                let Cmd::Op { op, id, act: Act::Move(destination) } = command else { panic!("expected move") };
                assert_eq!(destination, target);
                store.begin_move(id, destination).unwrap();
                assert_eq!(store.message_summary(id).unwrap().folder, target);
                store.cancel_move(id).unwrap();
                v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx);
                assert_ne!(v.live.as_ref().unwrap().store.message_summary(id).unwrap().folder, target);
            }
            assert!(v.live.as_ref().unwrap().store.list_messages(target, now(), 10, 0).unwrap().is_empty());
            assert_eq!(v.inbox.list().len(), 2);
            assert!(v.toast.as_ref().unwrap().0.contains("Not moved: fixture refused"));
        });
    }

    #[gpui::test]
    fn thread_actions_send_every_folder_member_and_undo_them(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, mut rx) = window(cx);
        let ids = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let inbox = live.store.folders(account, 0).unwrap()[0].id;
            let sent = live.store.save_folder(account, "Sent", None, FolderRole::Sent).unwrap();
            live.store.save_folder(account, "Target", None, FolderRole::Other).unwrap();
            let ids: Vec<_> = (1..=3).map(|uid| {
                let mut m = lagom_core::mime::parse(format!("From: sender@example.com\r\nTo: recipient@example.com\r\nSubject: Topic\r\nMessage-ID: <m{uid}@test>\r\nReferences: <root@test>\r\n\r\nBody {uid}").as_bytes()).unwrap();
                m.summary.account = account.clone();
                m.summary.folder = if uid == 2 { sent } else { inbox };
                m.summary.uid = uid;
                m.summary.date = uid as i64;
                live.store.save_message(&m).unwrap()
            }).collect();
            v.inbox = Inbox::live();
            v.reading_thread = None;
            v.reload(cx);
            assert_eq!(v.inbox.list().len(), 1);
            v.open_current(true, cx);
            assert_eq!(v.reading_members.iter().map(|&id| v.inbox.mail[id].store.unwrap()).collect::<Vec<_>>(), ids);
            assert_eq!(v.expanded.len(), 1);
            let newest = *v.expanded.keys().next().unwrap();
            assert_eq!(v.inbox.mail[newest].store, Some(ids[2]));
            assert!(v.inbox.members(v.inbox.current().unwrap()).iter().any(|&id| v.inbox.mail[id].unread));
            ids
        });
        while rx.try_recv().is_ok() {}
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            let summary = live.store.message(ids[2]).unwrap().summary;
            live.store.set_flags(summary.folder, summary.uid, true, false).unwrap();
            v.on_events(vec![Event::Seen(ids[2]), Event::Changed], window, cx);
            v.open_current(true, cx);
            assert_eq!(v.expanded.len(), 1);
            let expanded = *v.expanded.keys().next().unwrap();
            assert_eq!(v.inbox.mail[expanded].store, Some(ids[2]));
            assert!(rx.try_recv().is_err(), "a read receipt must not open the next unread message");
        });
        let target = view.read_with(cx, |v, _| v.inbox.folders.iter().position(|f| f.full == "Target").unwrap());
        for what in [Move::Done, Move::Later, Move::Delete, Move::Folder(target)] {
            view.update(cx, |v, cx| v.act(what, cx));
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            let moved: Vec<_> = commands.iter().filter_map(|cmd| match cmd { Cmd::Op { id, .. } => Some(*id), _ => None }).collect();
            assert_eq!(moved, [ids[0], ids[2]]);
            assert_eq!(view.read_with(cx, |v, _| v.inbox.list().len()), 0);
            view.update(cx, |v, cx| v.undo(cx));
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            let restored: Vec<_> = commands.iter().filter_map(|cmd| match cmd { Cmd::Op { id, act: Act::Move(_) | Act::Snooze(None), .. } => Some(*id), _ => None }).collect();
            assert_eq!(restored, moved);
            assert_eq!(view.read_with(cx, |v, _| v.inbox.list().len()), 1);
        }
        view.update(cx, |v, cx| {
            let row = v.inbox.current().unwrap();
            for id in v.inbox.members(row) { v.inbox.mail[id].snoozed_until = Some(i64::MAX); }
            v.act(Move::Done, cx);
        });
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| v.undo(cx));
        let restored_snoozes = std::iter::from_fn(|| rx.try_recv().ok()).filter(|cmd| matches!(cmd, Cmd::Op { act: Act::Snooze(Some(i64::MAX)), .. })).count();
        assert_eq!(restored_snoozes, 2);
    }

    #[gpui::test]
    fn inline_folder_creation_keeps_trash_guarded_until_reload(cx: &mut TestAppContext) {
        use lagom_core::store::FolderRole;
        let (view, cx, mut rx) = window(cx);
        let trash = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let trash = live.store.save_folder(&live.accounts[0].id, "Bin", Some("/"), FolderRole::Trash).unwrap();
            v.inbox = Inbox::live();
            v.open_kind(Kind::Trash, cx);
            assert!(v.can_empty_trash());
            v.confirm_empty_trash = true;
            trash
        });
        view.update_in(cx, |v, window, cx| v.new_folder(window, cx));
        cx.simulate_input("Taxes");
        cx.simulate_keystrokes("enter");
        let Cmd::CreateFolder { op, account, name } = rx.try_recv().unwrap() else { panic!("create command") };
        view.update(cx, |v, cx| {
            assert!(v.folder_name.is_none());
            assert!(!v.can_empty_trash());
            v.reload(cx);
            assert!(v.live.as_ref().unwrap().stale);
            assert!(!v.confirm_empty_trash);
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            assert!(rx.try_recv().is_err());
            v.live.as_ref().unwrap().store.save_folder(&account, &name, Some("/"), FolderRole::Other).unwrap();
        });
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::Op { op, error: None }, Event::Changed], window, cx);
            assert!(!v.live.as_ref().unwrap().stale);
            assert_eq!(v.inbox.folders[v.inbox.open.unwrap()].store, Some(trash));
            assert_eq!(v.inbox.folders.iter().filter(|f| f.full == "Taxes" && f.listed()).count(), 1);
            assert!(v.can_empty_trash());
            assert!(!v.confirm_empty_trash);
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
        });
        assert!(matches!(rx.try_recv().unwrap(), Cmd::EmptyTrash { folder, .. } if folder == trash));
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn search_in_second_trash_displays_and_empties_that_folder(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let trash = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            let first = live.store.save_folder(account, "Deleted Items", None, FolderRole::Trash).unwrap();
            let trash = live.store.save_folder(account, "Trash", None, FolderRole::Trash).unwrap();
            let mut hit = 0;
            for folder in [first, trash] {
                hit = live.store.save_message(&Message { summary: MessageSummary {
                    account: account.clone(), folder, uid: 1, seen: true, ..Default::default()
                }, ..Default::default() }).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.open_found(hit, None, cx);
            assert_eq!(v.inbox.folders[v.inbox.open.unwrap()].store, Some(trash));
            assert_eq!(v.inbox.list().iter().map(|&id| v.inbox.mail[id].store).collect::<Vec<_>>(), [Some(hit)]);
            v.confirm_empty_trash = true;
            v.reload(cx);
            assert!(v.confirm_empty_trash);
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].folder, mail::Place::Folder(trash));
            v.empty_trash(cx);
            trash
        });
        assert!(matches!(rx.try_recv().unwrap(), Cmd::EmptyTrash { folder, .. } if folder == trash));
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn empty_trash_waits_for_pending_restore_and_the_selected_folder(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let (trash, hit) = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            live.store.save_folder(account, "INBOX", None, FolderRole::Inbox).unwrap();
            let first = live.store.save_folder(account, "Deleted Items", None, FolderRole::Trash).unwrap();
            let trash = live.store.save_folder(account, "Trash", None, FolderRole::Trash).unwrap();
            let mut hit = 0;
            for (folder, uid) in [(first, 1), (first, 2), (trash, 1)] {
                hit = live.store.save_message(&Message { summary: MessageSummary {
                    account: account.clone(), folder, uid, seen: true, ..Default::default()
                }, ..Default::default() }).unwrap();
            }
            v.inbox = Inbox::live();
            v.open_kind(Kind::Trash, cx);
            v.act(Move::Inbox, cx);
            v.open_found(hit, None, cx);
            assert_eq!(v.inbox.folders[v.inbox.open.unwrap()].store, Some(trash));
            assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].folder, mail::Place::Folder(first));
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            (trash, hit)
        });
        let Cmd::Op { op, act: Act::Inbox, .. } = rx.try_recv().unwrap() else { panic!("missing restore") };
        assert!(rx.try_recv().is_err(), "must not empty a different folder from the displayed rows");
        cx.run_until_parked();
        assert!(cx.debug_bounds("Empty Trash").is_none());
        assert!(cx.debug_bounds("Delete all").is_none());
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx));
        view.read_with(cx, |v, _| {
            assert!(!v.confirm_empty_trash, "a stale confirmation must not survive the reload");
            assert_eq!(v.inbox.list().iter().map(|&id| v.inbox.mail[id].store).collect::<Vec<_>>(), [Some(hit)]);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("Empty Trash").unwrap().center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
        let question = cx.debug_bounds("list-subtitle").unwrap();
        let row = cx.debug_bounds("Delete all").unwrap();
        assert!(question.size.width > px(100.) && question.bottom() <= row.top(), "the whole question is above the buttons");
        let at = cx.debug_bounds("Delete all").unwrap().center();
        cx.simulate_click(at, Default::default());
        assert!(matches!(rx.try_recv().unwrap(), Cmd::EmptyTrash { folder, .. } if folder == trash));
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn trash_popout_restores_an_older_hit_after_its_page_is_unloaded(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let store = view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            live.limit = 2;
            let account = &live.accounts[0].id;
            live.store.save_folder(account, "INBOX", None, FolderRole::Inbox).unwrap();
            let folder = live.store.save_folder(account, "Trash", None, FolderRole::Trash).unwrap();
            let mut oldest = 0;
            for uid in 1..=3 {
                let id = live.store.save_message(&Message { summary: MessageSummary {
                    account: account.clone(), folder, uid, date: uid as i64, seen: true, ..Default::default()
                }, ..Default::default() }).unwrap();
                if uid == 1 { oldest = id; }
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            v.open_found(oldest, None, cx);
            v.live.as_mut().unwrap().limit = 2;
            oldest
        });
        view.update_in(cx, |v, window, cx| v.open_popout(window, cx));
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        view.update(cx, |v, cx| {
            v.open_box(None, cx);
            v.open_kind(Kind::Trash, cx);
            assert!(!v.inbox.trash.contains(&v.inbox.by_store[&store]));
        });
        let mut popup = VisualTestContext::from_window(popout.into(), cx);
        popup.run_until_parked();
        assert!(popup.debug_bounds("Done").is_none(), "Trash must keep its restore action outside the loaded page");
        let at = popup.debug_bounds("Move to Inbox").unwrap().center();
        popup.simulate_click(at, Default::default());
        popup.run_until_parked();
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::Inbox, .. } if id == store));
        assert!(rx.try_recv().is_err());
        assert!(view.read_with(cx, |v, _| v.popouts.is_empty()));
    }

    #[gpui::test]
    fn trash_confirmation_restore_and_worker_completion(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let folder = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let account = &live.accounts[0].id;
            live.store.save_folder(account, "INBOX", None, FolderRole::Inbox).unwrap();
            let folder = live.store.save_folder(account, "[Provider]/Bin", Some("/"), FolderRole::Trash).unwrap();
            live.store.save_message(&Message { summary: MessageSummary {
                account: account.clone(), folder, uid: 5, seen: true, ..Default::default()
            }, ..Default::default() }).unwrap();
            v.inbox = Inbox::live();
            // Open before the first folder merge: the role still resolves to the provider folder.
            v.open_kind(Kind::Trash, cx);
            assert_eq!(v.inbox.list().len(), 1);
            assert_eq!(v.inbox.folders[v.inbox.open.unwrap()].store, Some(folder));
            assert_eq!(v.list_title().as_ref(), "Trash");
            v.empty_trash(cx);
            assert!(!v.emptying_trash());
            v.confirm_empty_trash = true;
            v.open_box(None, cx);
            assert!(!v.confirm_empty_trash);
            v.open_kind(Kind::Trash, cx);
            v.act(Move::Inbox, cx);
            folder
        });
        let Cmd::Op { op, act: Act::Inbox, .. } = rx.try_recv().unwrap() else { panic!("missing restore") };
        assert!(rx.try_recv().is_err(), "no empty command before confirmation");
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx));
        let op = view.update(cx, |v, cx| {
            assert_eq!(v.inbox.list().len(), 1, "failed restore comes back");
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            assert!(v.emptying_trash());
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            v.act(Move::Inbox, cx);
            v.live.as_ref().unwrap().next_op.get()
        });
        assert!(matches!(rx.try_recv().unwrap(), Cmd::EmptyTrash { op: id, folder: f } if id == op && f == folder));
        assert!(rx.try_recv().is_err(), "no duplicate or move while emptying");
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Op { op, error: Some("fixture refused".into()) }], window, cx));
        view.update(cx, |v, cx| {
            assert!(!v.emptying_trash());
            assert_eq!(v.inbox.list().len(), 1);
            assert!(v.toast.as_ref().unwrap().0.contains("Could not empty Trash"));
            v.confirm_empty_trash = true;
            v.empty_trash(cx);
            let id = v.inbox.mail[v.inbox.current().unwrap()].store.unwrap();
            v.live.as_ref().unwrap().store.delete_message(id).unwrap();
        });
        let Cmd::EmptyTrash { op, .. } = rx.try_recv().unwrap() else { panic!("missing empty") };
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Op { op, error: None }], window, cx));
        view.read_with(cx, |v, _| {
            assert!(!v.emptying_trash());
            assert!(v.inbox.list().is_empty());
            assert!(v.inbox.history.is_empty());
        });
    }

    #[gpui::test]
    fn folder_creation_waits_for_the_accounts_namespace(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            let live = v.live.as_mut().unwrap();
            let mut account = live.accounts[0].clone();
            account.id = "unlisted-account".into();
            live.store.save_account(&account).unwrap();
            live.accounts.push(account.clone());
            v.switch_account(1, cx);
            let n = v.inbox.folders.len();
            assert_eq!(v.create_folder("Parent/Child", cx), Err("Sync folders before creating a folder".into()));
            assert_eq!(v.inbox.folders.len(), n);
            assert!(rx.try_recv().is_err());
            assert!(v.live.as_ref().unwrap().ops.is_empty());
            v.live.as_ref().unwrap().store.save_folder(&account.id, "INBOX", None, lagom_core::store::FolderRole::Inbox).unwrap();
            v.create_folder("Parent/Child", cx).unwrap();
            assert!(matches!(rx.try_recv().unwrap(), Cmd::CreateFolder { name, .. } if name == "Parent/Child"));
        });
    }

    #[gpui::test]
    fn folder_creation_is_optimistic_and_adopted_without_duplicates(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let f = view.update(cx, |v, cx| {
            v.create_folder("Taxes", cx).unwrap();
            let f = v.inbox.folders.len() - 1;
            assert!(v.inbox.folders[f].listed());
            assert!(v.all_folders);
            assert!(v.create_folder("taxes", cx).is_err());
            v.reload(cx);
            assert!(v.inbox.folders[f].listed());
            assert!(v.live.as_ref().unwrap().stale);
            f
        });
        let Cmd::CreateFolder { op, account, name } = rx.try_recv().unwrap() else { panic!("create command") };
        assert_eq!(name, "Taxes");
        assert!(rx.try_recv().is_err());
        let id = view.update_in(cx, |v, window, cx| {
            let store = &v.live.as_ref().unwrap().store;
            let id = store.save_folder(&account, &name, Some("/"), lagom_core::store::FolderRole::Other).unwrap();
            v.on_events(vec![Event::Op { op, error: None }, Event::Changed], window, cx);
            id
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.folders[f].store, Some(id));
            assert_eq!(v.inbox.folders.iter().filter(|f| f.full == "Taxes" && f.listed()).count(), 1);
            assert!(v.live.as_ref().unwrap().ops.is_empty());
        });
    }

    #[gpui::test]
    fn failed_folder_creation_removes_the_row_and_allows_retry(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            v.create_folder("Taxes", cx).unwrap();
            v.inbox.open(Some(v.inbox.folders.len() - 1));
        });
        let Cmd::CreateFolder { op, .. } = rx.try_recv().unwrap() else { panic!("create command") };
        view.update_in(cx, |v, window, cx| {
            v.on_events(vec![Event::Op { op, error: Some("refused".into()) }], window, cx);
            assert!(!v.inbox.folders.last().unwrap().listed());
            assert_eq!(v.inbox.open, None);
            assert!(v.live.as_ref().unwrap().ops.is_empty());
        });
        assert!(toast(&view, cx).contains("Could not create folder: refused"));
        view.update(cx, |v, cx| v.create_folder("Taxes", cx).unwrap());
        let Cmd::CreateFolder { op, account, .. } = rx.try_recv().unwrap() else { panic!("retry command") };
        view.update_in(cx, |v, window, cx| {
            let id = v.live.as_ref().unwrap().store.save_folder(&account, "Taxes", None, lagom_core::store::FolderRole::Other).unwrap();
            v.on_events(vec![Event::Op { op, error: None }], window, cx);
            assert_eq!(v.inbox.folders.last().unwrap().store, Some(id));
            assert_eq!(v.inbox.folders.iter().filter(|f| f.full == "Taxes" && f.listed()).count(), 1);
        });
    }

    #[gpui::test]
    fn stopped_worker_rolls_back_pending_folders(cx: &mut TestAppContext) {
        let (view, cx, rx) = window(cx);
        view.update(cx, |v, cx| v.create_folder("Pending", cx).unwrap());
        drop(rx);
        view.update(cx, |v, cx| {
            v.create_folder("Disconnected", cx).unwrap();
            assert!(v.inbox.folders.iter().filter(|f| ["Pending", "Disconnected"].contains(&f.full.as_str())).all(|f| !f.listed()));
            assert!(v.live.as_ref().unwrap().ops.is_empty());
        });
        assert!(toast(&view, cx).contains("Mail stopped working"));
    }

    #[gpui::test]
    fn folder_failure_does_not_remove_another_accounts_folder(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| v.create_folder("Taxes", cx).unwrap());
        let Cmd::CreateFolder { op, .. } = rx.try_recv().unwrap() else { panic!("create command") };
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_mut().unwrap();
            let mut other = live.accounts[0].clone();
            other.id = "other-account".into();
            live.store.save_account(&other).unwrap();
            live.store.save_folder(&other.id, "INBOX", Some("/"), lagom_core::store::FolderRole::Inbox).unwrap();
            live.accounts.push(other);
            v.switch_account(1, cx);
            v.create_folder("Taxes", cx).unwrap();
            v.on_events(vec![Event::Op { op, error: Some("refused".into()) }], window, cx);
            assert!(v.inbox.folders.last().unwrap().listed());
        });
    }

    #[gpui::test]
    fn folder_validation_includes_hidden_server_folders_and_delimiters(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            live.store.save_folder(&live.accounts[0].id, "INBOX", Some("."), lagom_core::store::FolderRole::Inbox).unwrap();
            let n = v.inbox.folders.len();
            for name in ["", "  ", "inbox", "Parent.Child"] {
                assert!(v.create_folder(name, cx).is_err(), "{name:?}");
            }
            assert_eq!(v.inbox.folders.len(), n);
            assert!(rx.try_recv().is_err());
            v.create_folder("Parent/Child", cx).unwrap();
        });
    }

    #[gpui::test]
    fn review_unified_navigation_visits_every_message_in_date_order(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        for group in [false, true] {
            let (view, cx, _rx) = window(cx);
            let expected = view.update(cx, |v, cx| {
                let live = v.live.as_ref().unwrap();
                let mut ids = Vec::new();
                for (ix, account) in mail::demo_accounts().iter().enumerate() {
                    live.store.save_account(account).unwrap();
                    let folder = live.store.save_folder(&account.id, "INBOX", None, FolderRole::Inbox).unwrap();
                    let count = if ix == 0 { 400 } else { 200 };
                    for uid in 1..=count {
                        let summary = MessageSummary { account: account.id.clone(), folder, uid,
                            date: if ix == 0 { 1000 + uid as i64 } else { uid as i64 }, seen: true, ..Default::default() };
                        ids.push((summary.date, live.store.save_message(&Message { summary, ..Default::default() }).unwrap()));
                    }
                }
                ids.sort_by_key(|row| std::cmp::Reverse(*row));
                v.panes.group_conversations = group;
                v.inbox = Inbox::live();
                v.reload(cx);
                ids.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
            });
            for (ix, id) in expected.iter().enumerate() {
                if ix > 0 { cx.simulate_keystrokes("j"); }
                view.read_with(cx, |v, _| {
                    assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(*id), "row {ix}, grouped={group}");
                });
            }
            assert!(!view.read_with(cx, |v, _| v.has_more()));
        }
    }

    #[gpui::test]
    fn review_later_navigation_visits_every_message_in_date_order(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        for group in [false, true] {
            let (view, cx, _rx) = window(cx);
            let expected = view.update(cx, |v, cx| {
                let live = v.live.as_ref().unwrap();
                let account = &live.accounts[0];
                live.store.save_account(account).unwrap();
                let folder = live.store.save_folder(&account.id, "INBOX", None, FolderRole::Inbox).unwrap();
                let mut ids = Vec::new();
                let now = chrono::Local::now().timestamp();
                for uid in 1..=400 {
                    let summary = MessageSummary { account: account.id.clone(), folder, uid,
                        date: uid as i64 / 2, seen: true, ..Default::default() };
                    let id = live.store.save_message(&Message { summary, ..Default::default() }).unwrap();
                    live.store.snooze(id, Some(now + 3600 + uid as i64)).unwrap();
                    ids.push(id);
                }
                ids.reverse();
                v.panes.group_conversations = group;
                v.inbox = Inbox::live();
                v.reload(cx);
                v.open_box(v.inbox.find_kind(Kind::Later), cx);
                ids
            });
            for (ix, id) in expected.iter().enumerate() {
                if ix > 0 { cx.simulate_keystrokes("j"); }
                view.read_with(cx, |v, _| {
                    assert_eq!(v.inbox.mail[v.inbox.current().unwrap()].store, Some(*id), "Later row {ix}, grouped={group}");
                });
            }
            assert!(!view.read_with(cx, |v, _| v.has_more()));
        }
    }

    #[gpui::test]
    fn virtual_list_navigation_loads_the_next_page(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, _rx) = window(cx);
        cx.simulate_resize(gpui::size(px(1440.), px(600.)));
        view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let a = &live.accounts[0];
            live.store.save_account(a).unwrap();
            let folder = live.store.save_folder(&a.id, "INBOX", Some("/"), FolderRole::Inbox).unwrap();
            for uid in 1..=220 {
                let summary = MessageSummary { account: a.id.clone(), folder, uid, subject: format!("Message {uid}"), date: uid as i64, ..Default::default() };
                live.store.save_message(&Message { summary, body_text: "text".into(), body_html: None }).unwrap();
            }
            v.inbox = Inbox::live();
            v.reload(cx);
            assert_eq!(v.inbox.list().len(), PAGE as usize);
            v.select(|inbox| inbox.select(179), cx);
        });
        cx.simulate_keystrokes("down");
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(); });
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox.selected, 180);
            assert_eq!(v.live.as_ref().unwrap().limit, PAGE * 2);
            assert_eq!(v.inbox.list().len(), 220);
            assert!(v.scroll.bounds_for_item(30).is_none());
            let y = row_y(180) + f32::from(v.scroll.offset().y);
            assert!(y >= -1. && y + ROW_H <= f32::from(v.scroll.bounds().size.height) + 1.);
        });
    }

    #[gpui::test]
    fn a_message_window_moves_an_older_hit_from_a_folder(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        // A folder with three messages, of which a read loads only the newest two.
        let store = view.update(cx, |v, _| {
            let live = v.live.as_mut().unwrap();
            live.limit = 2;
            let a = live.accounts[0].clone();
            live.store.save_account(&a).unwrap();
            let f = live.store.save_folder(&a.id, "Projects", Some("/"), FolderRole::Other).unwrap();
            let save = |uid: u32| {
                let summary = MessageSummary { account: a.id.clone(), folder: f, uid, subject: format!("Note {uid}"), date: uid as i64, ..Default::default() };
                live.store.save_message(&Message { summary, body_text: "text".into(), body_html: None }).unwrap()
            };
            let oldest = save(1);
            save(2);
            save(3);
            v.inbox = Inbox::live();
            oldest
        });
        // The oldest is a ⌘K hit, opened in its own window from the pinned folder.
        view.update(cx, |v, cx| {
            v.reload(cx);
            v.open_found(store, None, cx);
            // Selecting the last row grew the page; a hit further back stays past it.
            v.live.as_mut().unwrap().limit = 2;
        });
        view.update_in(cx, |v, window, cx| v.open_popout(window, cx));
        cx.run_until_parked();
        let popout = view.read_with(cx, |v, _| v.popouts[0].1);
        // The inbox opens in the main window; the folder's cached rows still hold the hit.
        view.update(cx, |v, cx| v.open_box(None, cx));
        popout.update(cx, |p, _, cx| p.act(Move::Done, cx)).unwrap();
        cx.run_until_parked();
        // Opening it marked it read first; then the move.
        let cmds: Vec<Cmd> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(cmds.iter().any(|c| matches!(c, Cmd::Op { id, act: Act::Archive, .. } if *id == store)), "no archive of the hit");
        assert_eq!(view.read_with(cx, |v, cx| (v.popouts.len(), cx.windows().len())), (0, 1));
    }

    fn send_one(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("c");
        cx.simulate_input("ana@example.com");
        cx.simulate_keystrokes(crate::shortcuts::submit().keystroke);
    }

    fn toast(view: &Entity<MainWindow>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |v, _| v.toast.as_ref().map(|t| t.0.to_string()).unwrap_or_default())
    }

    #[gpui::test]
    fn attachment_click_queues_work_and_failure_shows_toast(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            v.inbox.mail[0].store = Some(42);
            v.download(Cmd::Download { id: v.inbox.mail[0].store.unwrap(), section: "2.1".into() }, cx);
        });
        assert!(matches!(rx.try_recv(), Ok(Cmd::Download { id: 42, section }) if section == "2.1"));
        view.update_in(cx, |v, window, cx| v.on_events(vec![Event::Downloaded(Err("fixture failure".into()))], window, cx));
        assert_eq!(toast(&view, cx), "Could not download attachment: fixture failure");
        assert_eq!(attachment_size(0), "0 B");
        assert_eq!(attachment_size(2048), "2 KB");
        assert_eq!(attachment_size(1_572_864), "1.5 MB");
    }

    #[gpui::test]
    fn a_stopped_worker_keeps_the_outbox_and_allows_quit(cx: &mut TestAppContext) {
        let (view, cx, rx) = window(cx);
        drop(rx);
        send_one(cx);
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        view.update(cx, |v, cx| v.worker_gone(cx));
        let count = view.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            live.store.due_outbox(&live.accounts[0].id, i64::MAX).unwrap().len()
        });
        assert_eq!(count, 1);
        assert!(view.read_with(cx, |v, _| v.drafts.is_empty()));
        assert!(toast(&view, cx).contains("outbox"));
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
    }

    #[gpui::test]
    fn quit_does_not_wait_for_an_in_flight_send(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        send_one(cx);
        let id = view.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            let id = live.store.due_outbox(&live.accounts[0].id, i64::MAX).unwrap().remove(0);
            assert!(live.store.claim_send(&id, i64::MAX).unwrap());
            id
        });
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.pending(&id).is_ok()));
    }

    #[gpui::test]
    fn a_failed_local_write_keeps_the_unsaved_draft(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.simulate_keystrokes("r");
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).body_text(cx));
        cx.simulate_input("Keep this text");
        view.update(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            live.store.delete_account(&live.accounts[0].id).unwrap();
        });
        assert!(view.update(cx, |v, cx| v.hold_exit(cx)));
        assert!(toast(&view, cx).contains("Could not save local edits"));
        assert_eq!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).body_text(cx)), format!("Keep this text{quote}"));
        view.update(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            live.store.save_account(&live.accounts[0]).unwrap();
        });
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap()[0].text.clone()), format!("Keep this text{quote}"));
    }

    #[gpui::test]
    fn draft_summary_reload_yields_with_large_attachments(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, cx| {
            let store = &v.live.as_ref().unwrap().store;
            for index in 0..5 {
                store.save_draft(&lagom_core::outbox::Draft {
                    id: format!("<large-{index}@example.com>"), account: v.live.as_ref().unwrap().accounts[0].id.clone(),
                    subject: format!("Draft {index}"), attachments: vec![lagom_core::smtp::OutgoingAttachment {
                        filename: "large.bin".into(), mime_type: "application/octet-stream".into(), data: vec![255; 5 * 1024 * 1024],
                    }], ..Default::default()
                }).unwrap();
            }
            let started = Instant::now();
            v.reload(cx);
            eprintln!("draft reload returned in {:?}", started.elapsed());
            assert!(v.draft_rows.is_empty(), "summary reads must yield to the UI executor");
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.draft_rows.len()), 5);
        view.update(cx, |v, cx| {
            v.reload_draft_rows(cx);
            let store = &v.live.as_ref().unwrap().store;
            for row in &v.draft_rows { store.delete_draft(&row.id).unwrap(); }
            v.reload_draft_rows(cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.draft_rows.is_empty()), "the latest reload must win");
    }

    #[gpui::test]
    fn opening_foreign_draft_yields_before_reading_attachments_or_waiting_for_a_writer(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
        let account = view.read_with(cx, |v, _| v.live.as_ref().unwrap().accounts[0].id.clone());
        let id = "<large-foreign@example.com>";
        store.save_draft(&lagom_core::outbox::Draft {
            id: id.into(), account, text: "Foreign text".into(), attachments: vec![lagom_core::smtp::OutgoingAttachment {
                filename: "large.bin".into(), mime_type: "application/octet-stream".into(), data: vec![255; 5 * 1024 * 1024],
            }], ..Default::default()
        }).unwrap();
        let writer = rusqlite::Connection::open(store.path()).unwrap();
        writer.execute("UPDATE draft_sync SET owned=0 WHERE id=?1", [id]).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        view.update_in(cx, |v, window, cx| {
            v.open_draft(id, window, cx);
            assert!(v.compose.is_none(), "opening must yield before loading the draft");
            assert!(v.toast.is_none(), "opening must not attempt a write on the UI thread");
        });
        writer.execute_batch("ROLLBACK").unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            let compose = v.compose.as_ref().expect("draft should open after acquisition").read(cx);
            assert_eq!(compose.body_text(cx), "Foreign text");
            assert_eq!(compose.outgoing(cx).attachments[0].data, vec![255; 5 * 1024 * 1024]);
        });
        assert!(writer.query_row("SELECT owned FROM draft_sync WHERE id=?1", [id], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[gpui::test]
    fn pending_draft_open_cannot_replace_a_newer_action(cx: &mut TestAppContext) {
        for action in ["draft", "page", "compose"] {
            let (view, cx, _rx) = window(cx);
            view.update_in(cx, |v, window, cx| {
                let live = v.live.as_ref().unwrap();
                for id in ["<first@example.com>", "<second@example.com>"] {
                    live.store.save_draft(&lagom_core::outbox::Draft {
                        id: id.into(), account: live.accounts[0].id.clone(), ..Default::default()
                    }).unwrap();
                }
                v.open_draft("<first@example.com>", window, cx);
                match action {
                    "draft" => v.open_draft("<second@example.com>", window, cx),
                    "page" => v.set_page(Page::Home, cx),
                    _ => v.open_compose(false, window, cx),
                }
            });
            let newer = view.read_with(cx, |v, _| v.compose.as_ref().map(|c| c.entity_id()));
            cx.run_until_parked();
            view.read_with(cx, |v, cx| match action {
                "draft" => assert_eq!(v.compose.as_ref().unwrap().read(cx).draft_id(), "<second@example.com>"),
                "page" => { assert!(matches!(v.page, Page::Home)); assert!(v.compose.is_none()); }
                _ => assert_eq!(v.compose.as_ref().map(|c| c.entity_id()), newer),
            });
        }
    }

    #[gpui::test]
    fn drafts_view_opens_foreign_bcc_and_reuses_unsaved_compose(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        let id = "<foreign@example.com>";
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            let draft = lagom_core::outbox::Draft { id: id.into(), account: live.accounts[0].id.clone(),
                to: "to@example.com".into(), bcc: "private@example.com".into(), subject: "Foreign draft".into(),
                text: "Foreign text".into(), ..Default::default() };
            live.store.save_draft(&draft).unwrap();
            let db = rusqlite::Connection::open(live.store.path()).unwrap();
            db.execute("UPDATE draft_sync SET owned=0,revision=(SELECT revision FROM drafts WHERE id=?1) WHERE id=?1", [id]).unwrap();
            v.restore_drafts(window, cx);
            assert!(v.drafts.is_empty(), "foreign drafts are opened explicitly");
            v.show_drafts(window, cx);
            assert!(matches!(v.page, Page::Drafts));
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.draft_rows.len()), 1);
        view.update_in(cx, |v, window, cx| v.open_draft(id, window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            let compose = v.compose.as_ref().unwrap().clone();
            assert_eq!(compose.read(cx).outgoing(cx).bcc, ["private@example.com"]);
            assert_eq!(compose.read(cx).body_text(cx), "Foreign text");
            compose.update(cx, |c, cx| c.focus_body(window, cx));
        });
        cx.simulate_input("Local edits ");
        cx.simulate_keystrokes("escape");
        let expected = view.read_with(cx, |v, cx| v.drafts[0].read(cx).outgoing(cx));
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| matches!(cmd, Cmd::Drafts(_))));
        view.update_in(cx, |v, window, cx| {
            let entity = v.drafts[0].entity_id();
            v.open_draft(id, window, cx);
            assert_eq!(v.compose.as_ref().unwrap().entity_id(), entity);
            assert_eq!(v.compose.as_ref().unwrap().read(cx).outgoing(cx), expected);
        });
        cx.simulate_keystrokes("cmd-backspace");
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.draft_rows.is_empty()));
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap().is_empty()));
    }

    #[gpui::test]
    fn startup_restores_saved_edits_and_reply_headers(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        view.update(cx, |v, _| {
            let id = v.inbox.current().unwrap();
            v.inbox.mail[id].message_id = "<parent@example.com>".into();
            v.inbox.mail[id].thread_key = "<root@example.com>".into();
            v.inbox.mail[id].account = v.live.as_ref().unwrap().accounts[0].id.clone();
        });
        cx.simulate_keystrokes("r");
        cx.simulate_input("Draft **body**");
        let original = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx));
        assert_eq!(original.in_reply_to.as_deref(), Some("<parent@example.com>"));
        assert!(original.references.contains(&"<root@example.com>".into()));
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        let stored = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap());
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].text, original.text);
        view.update_in(cx, |v, window, cx| {
            v.compose = None;
            v.drafts.clear();
            v.restore_drafts(window, cx);
        });
        // The restored reply answers the selected message, so R brings it back.
        cx.simulate_keystrokes("r");
        assert_eq!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx)), original);
        // The same message in another account gets its own reply, not this account's draft.
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| {
            let live = v.live.as_mut().unwrap();
            let config = live.accounts[0].imap.clone();
            let other = Account::new("other@example.com".into(), config.clone(), config).unwrap();
            live.store.save_account(&other).unwrap();
            live.accounts.push(other.clone());
            let id = v.inbox.current().unwrap();
            v.inbox.mail[id].account = other.id;
        });
        cx.simulate_keystrokes("r");
        assert_ne!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx).text), original.text);
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| { let id = v.inbox.current().unwrap(); v.inbox.mail[id].account = v.live.as_ref().unwrap().accounts[0].id.clone(); });
        cx.simulate_keystrokes("r");
        assert_eq!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).outgoing(cx)), original);
        cx.simulate_keystrokes("cmd-backspace");
        // Only the other account's reply stays saved.
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap().iter().all(|d| d.text != original.text)));
    }

    #[gpui::test]
    fn review_popout_menu_keeps_unsaved_and_failed_drafts(cx: &mut TestAppContext) {
        for (action, failed_save) in [("Reply all", false), ("Forward", false), ("Reply all", true), ("Forward", true)] {
            let (view, cx, _rx) = window(cx);
            cx.simulate_keystrokes("secondary-o j r");
            cx.simulate_input("Unsaved edits");
            let (draft, outgoing, stored, popout) = view.read_with(cx, |v, cx| {
                let draft = v.compose.as_ref().unwrap();
                (draft.entity_id(), draft.read(cx).outgoing(cx), v.live.as_ref().unwrap().store.drafts().unwrap(), v.popouts[0].1)
            });
            assert_ne!(stored[0].text, outgoing.text);
            let store = view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.clone());
            let writer = rusqlite::Connection::open(store.path()).unwrap();
            if failed_save {
                writer.execute_batch("BEGIN IMMEDIATE").unwrap();
                view.update(cx, |v, cx| assert!(!store.with_short_lock_wait(|_| {
                    Ok(v.compose.as_ref().unwrap().update(cx, |c, cx| c.save(cx)))
                }).unwrap()));
            }
            let mut popup = VisualTestContext::from_window(popout.into(), cx);
            popup.run_until_parked();
            let at = popup.debug_bounds("message-menu-0").unwrap().center();
            popup.simulate_click(at, Default::default());
            popup.run_until_parked();
            let at = popup.debug_bounds(format!("menu-{action}").leak()).unwrap().center();
            popup.simulate_click(at, Default::default());
            view.read_with(cx, |v, cx| {
                let current = v.compose.as_ref().unwrap();
                assert_eq!(current.entity_id(), draft, "{action} replaced the open composer");
                assert_eq!(current.read(cx).outgoing(cx), outgoing);
                assert_eq!(v.live.as_ref().unwrap().store.drafts().unwrap(), stored);
            });
            if failed_save {
                writer.execute_batch("ROLLBACK").unwrap();
                view.update(cx, |v, cx| assert!(v.compose.as_ref().unwrap().update(cx, |c, cx| c.save(cx))));
            } else {
                cx.executor().advance_clock(Duration::from_millis(300));
                cx.run_until_parked();
            }
            assert_eq!(store.drafts().unwrap()[0].text, outgoing.text);
        }
    }

    #[gpui::test]
    fn autosave_waits_for_a_pause_and_keeps_the_latest_edit(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.simulate_keystrokes("r");
        let quote = view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).body_text(cx));
        cx.simulate_input("first");
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap()[0].text.clone()), quote);
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.simulate_input(" latest");
        cx.executor().advance_clock(Duration::from_millis(200));
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap()[0].text.clone()), quote);
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap()[0].text.clone()), format!("first latest{quote}"));
    }

    #[gpui::test]
    fn failed_send_actions_retry_or_restore_for_editing(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        send_one(cx);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Drafts(_))));
        let id = view.update(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            let id = live.store.due_outbox(&live.accounts[0].id, i64::MAX).unwrap().remove(0);
            assert!(live.store.claim_send(&id, i64::MAX).unwrap());
            live.store.send_failed(&id, &lagom_core::Error::MaybeSent, 0).unwrap();
            id
        });
        view.update(cx, |v, cx| v.reload(cx));
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().failed[0].state.clone()), "uncertain");
        view.update(cx, |v, cx| v.retry_failed(&id, cx));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Send(sent)) if sent == id));
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            assert!(live.store.claim_send(&id, i64::MAX).unwrap());
            live.store.send_failed(&id, &lagom_core::Error::Rejected, 0).unwrap();
            v.edit_failed(&id, window, cx);
        });
        assert!(view.read_with(cx, |v, cx| v.compose.as_ref().unwrap().read(cx).is_modal()));
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.pending(&id).is_err()));
        cx.simulate_keystrokes("cmd-backspace");
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap().is_empty()));
    }

    #[gpui::test]
    fn removing_an_account_releases_retained_drafts(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        cx.simulate_keystrokes("r");
        cx.simulate_input("Saved draft");
        cx.simulate_keystrokes("escape");
        assert_eq!(view.read_with(cx, |v, _| v.drafts.len()), 1);
        view.update_in(cx, |v, window, cx| {
            let live = v.live.as_ref().unwrap();
            live.store.delete_account(&live.accounts[0].id).unwrap();
            v.on_events(vec![Event::Changed], window, cx);
        });
        assert!(view.read_with(cx, |v, _| v.drafts.is_empty()));
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
    }

    #[gpui::test]
    fn undo_returns_the_persisted_send_to_drafts(cx: &mut TestAppContext) {
        let (view, cx, _rx) = window(cx);
        send_one(cx);
        assert!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap().is_empty()));
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(view.read_with(cx, |v, _| v.live.as_ref().unwrap().store.drafts().unwrap().len()), 1);
        assert!(view.read_with(cx, |v, _| {
            let live = v.live.as_ref().unwrap();
            live.store.due_outbox(&live.accounts[0].id, i64::MAX).unwrap().is_empty()
        }));
        assert!(!view.update(cx, |v, cx| v.hold_exit(cx)));
    }
    fn review_accounts(v: &mut MainWindow, cx: &mut Context<MainWindow>) -> (i64, i64) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let first = incoming(v, 1).id;
        incoming(v, 2);
        incoming(v, 3);
        let live = v.live.as_ref().unwrap();
        live.store.save_folder(&live.accounts[0].id, "Personal files", None, FolderRole::Other).unwrap();
        let mut other = live.accounts[0].clone();
        other.id = "work-review".into();
        other.email = "work@example.test".into();
        live.store.save_account(&other).unwrap();
        let folder = live.store.save_folder(&other.id, "INBOX", None, FolderRole::Inbox).unwrap();
        live.store.save_folder(&other.id, "Work files", None, FolderRole::Other).unwrap();
        let second = live.store.save_message(&Message { summary: MessageSummary {
            account: other.id, folder, uid: 1, date: 10, ..Default::default()
        }, ..Default::default() }).unwrap();
        v.panes.group_conversations = false;
        v.inbox = Inbox::live();
        v.reload(cx);
        (first, second)
    }

    #[gpui::test]
    fn review_move_failure_after_account_switch_keeps_other_mail(cx: &mut TestAppContext) {
        for worker_gone in [false, true] {
            let (view, cx, mut rx) = window(cx);
            let other = view.update(cx, |v, cx| {
                let (first, other) = review_accounts(v, cx);
                v.open_found(first, None, cx);
                v.act(Move::Done, cx);
                v.switch_account(1, cx);
                other
            });
            let Cmd::Op { op, .. } = rx.try_recv().unwrap() else { panic!("missing move") };
            view.update_in(cx, |v, window, cx| {
                if worker_gone { v.worker_gone(cx); v.reload(cx); }
                else { v.on_events(vec![Event::Op { op, error: Some("fixture refusal".into()) }], window, cx); }
                assert_eq!(v.inbox.mail[v.inbox.single().unwrap()].store, Some(other));
                assert!(v.inbox.history.is_empty());
            });
        }
    }

    #[gpui::test]
    fn review_message_move_waits_for_the_requested_message(cx: &mut TestAppContext) {
        for cross_account in [false, true] {
            let (view, cx, mut rx) = window(cx);
            let target = view.update_in(cx, |v, window, cx| {
                let (first, other) = review_accounts(v, cx);
                let target = if cross_account { other } else { first };
                let row = v.inbox.list().iter().position(|&id| v.inbox.mail[id].store != Some(target)
                    && v.inbox.mail[id].account != "work-review").unwrap();
                v.inbox.select(row);
                v.act(Move::Done, cx);
                let id = v.inbox.by_store[&target];
                v.message_action(id, polish::MessageAction::Move, window, cx);
                assert!(v.palette.is_none(), "Move must wait for its requested selection");
                target
            });
            let Cmd::Op { op, .. } = rx.try_recv().unwrap() else { panic!("missing move") };
            view.update_in(cx, |v, window, cx| {
                v.on_events(vec![Event::Op { op, error: Some("fixture refusal".into()) }], window, cx);
            });
            // The palette opens in the jump's completion, after the selection.
            view.read_with(cx, |v, _| {
                assert!(v.palette.is_some());
                assert_eq!(v.inbox.mail[v.inbox.single().unwrap()].store, Some(target));
            });
            cx.simulate_keystrokes("enter");
            assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd|
                matches!(cmd, Cmd::Op { id, act: Act::Move(_), .. } if id == target)));
        }
    }

    #[gpui::test]
    fn review_deferred_move_does_not_replace_a_missing_target(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update_in(cx, |v, window, cx| {
            let (target, _) = review_accounts(v, cx);
            v.inbox.select(0);
            v.act(Move::Done, cx);
            let id = v.inbox.by_store[&target];
            v.message_action(id, polish::MessageAction::Move, window, cx);
            assert!(v.palette.is_none());
            v.live.as_ref().unwrap().store.delete_message(target).unwrap();
            let Cmd::Op { op, .. } = rx.try_recv().unwrap() else { panic!("missing move") };
            v.on_events(vec![Event::Op { op, error: None }], window, cx);
            assert!(v.palette.is_none());
            assert!(v.toast.as_ref().unwrap().0.contains("no longer available"));
            assert!(rx.try_recv().is_err());
        });
    }

    #[gpui::test]
    fn review_generic_palette_prepares_move_on_entry(cx: &mut TestAppContext) {
        for typed in [false, true] {
            let (view, cx, mut rx) = window(cx);
            let (target, open) = view.update_in(cx, |v, window, cx| {
                let (_, target) = review_accounts(v, cx);
                let row = v.inbox.list().iter().position(|&id| v.inbox.mail[id].store == Some(target)).unwrap();
                v.inbox.select(row);
                v.open_palette("", window, cx);
                (target, v.live.as_ref().unwrap().account().unwrap().id.clone())
            });
            if typed { cx.simulate_input("MOVE Work files"); }
            else { cx.simulate_keystrokes("down down down down down enter"); }
            cx.run_until_parked();
            view.read_with(cx, |v, _| {
                assert_ne!(open, "work-review");
                assert_eq!(v.live.as_ref().unwrap().account().unwrap().id, open);
                assert_eq!(v.inbox.mail[v.inbox.single().unwrap()].store, Some(target));
            });
            cx.simulate_keystrokes("enter");
            let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            view.read_with(cx, |v, _| assert!(commands.iter().any(|cmd| match cmd {
                Cmd::Op { id, act: Act::Move(folder), .. } => *id == target
                    && v.live.as_ref().unwrap().store.folder(*folder).unwrap().account == "work-review",
                _ => false,
            })));
        }
    }

    #[gpui::test]
    fn review_bulk_destinations_do_not_read_messages(cx: &mut TestAppContext) {
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            review_accounts(v, cx);
            for uid in 4..=200 { incoming(v, uid); }
            v.reload(cx);
            v.load_more(cx);
            let live = v.live.as_ref().unwrap();
            for account in &live.accounts {
                live.store.save_folder(&account.id, "Archive", None, lagom_core::store::FolderRole::Archive).unwrap();
            }
            let fixture = rusqlite::Connection::open(live.store.path()).unwrap();
            // Destination routing must work without reading or counting any message rows.
            fixture.execute_batch("ALTER TABLE messages RENAME TO fixture_messages;").unwrap();
            v.inbox.select_all();
            v.act(Move::Done, cx);
            assert_eq!(v.live.as_ref().unwrap().ops.len(), 201);
            for mail in &v.inbox.mail {
                let mail::Place::Folder(folder) = mail.folder else { panic!("missing destination") };
                let destination = v.live.as_ref().unwrap().store.folder(folder).unwrap();
                assert_eq!(destination.account, mail.account);
                assert_eq!(destination.role, lagom_core::store::FolderRole::Archive);
            }
        });
        assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).filter(|cmd| matches!(cmd, Cmd::Op { act: Act::Archive, .. })).count(), 201);
    }

    #[gpui::test]
    fn unified_actions_keep_message_account_and_single_account_hides_controls(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        view.update(cx, |v, cx| {
            incoming(v, 1);
            v.inbox = Inbox::live();
            v.reload(cx);
        });
        let live = view.update(cx, |v, _| v.live.take().unwrap());
        let (view, cx) = cx.cx.add_window_view(|window, cx| {
            let mut v = MainWindow::with_screen(true, "inbox", window, cx);
            v.live = Some(live);
            v.inbox = Inbox::live();
            v.reload(cx);
            v
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Inbox-account-0").is_none());
        assert!(cx.debug_bounds("account-bar-0").is_none());
        let (message, source, archive, account) = view.update(cx, |v, cx| {
            let live = v.live.as_ref().unwrap();
            let mut account = live.accounts[0].clone();
            account.id = "work-fixture".into();
            account.email = "work@example.com".into();
            live.store.save_account(&account).unwrap();
            let source = live.store.save_folder(&account.id, "INBOX", None, FolderRole::Inbox).unwrap();
            let archive = live.store.save_folder(&account.id, "Archive", None, FolderRole::Archive).unwrap();
            let message = live.store.save_message(&Message { summary: MessageSummary {
                account: account.id.clone(), folder: source, uid: 1, date: 10, from_address: "sender@example.com".into(),
                ..Default::default()
            }, body_text: "Fixture".into(), body_html: None }).unwrap();
            v.reload(cx);
            assert_eq!(v.inbox.list().len(), 2);
            let row = v.inbox.list().iter().position(|&id| v.inbox.mail[id].store == Some(message)).unwrap();
            v.inbox.select(row);
            assert_ne!(v.live.as_ref().unwrap().account().unwrap().id, account.id);
            (message, source, archive, account.id)
        });
        view.update(cx, |v, cx| {
            let selected = v.inbox.single().unwrap();
            v.act(Move::Done, cx);
            assert_eq!(v.inbox.mail[selected].folder, mail::Place::Folder(archive));
            assert_eq!(v.inbox.mail[selected].account, account);
            v.undo(cx);
            assert_eq!(v.inbox.mail[selected].folder, mail::Place::Folder(source));
            assert_eq!(v.inbox.current(), Some(selected));
        });
        let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(commands.iter().any(|cmd| matches!(cmd, Cmd::Op { id, act: Act::Archive, .. } if *id == message)));
        assert!(commands.iter().any(|cmd| matches!(cmd, Cmd::Op { id, act: Act::Move(folder), .. } if *id == message && *folder == source)));
    }

    #[gpui::test]
    fn unified_move_uses_the_rows_account_and_keeps_the_list_and_undo(cx: &mut TestAppContext) {
        use crate::command_palette::MoveTo;
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let (open, inbox, work, first, message) = view.update_in(cx, |v, window, cx| {
            let first = incoming(v, 1).id;
            let live = v.live.as_ref().unwrap();
            let open = live.accounts[0].id.clone();
            let mut other = live.accounts[0].clone();
            other.id = "other-fixture".into();
            other.email = "other@example.com".into();
            live.store.save_account(&other).unwrap();
            let inbox = live.store.save_folder(&other.id, "INBOX", None, FolderRole::Inbox).unwrap();
            live.store.save_folder(&other.id, "Work", Some("/"), FolderRole::Other).unwrap();
            let work = live.store.save_folder(&other.id, "Work/Files", Some("/"), FolderRole::Other).unwrap();
            let message = live.store.save_message(&Message { summary: MessageSummary {
                account: other.id.clone(), folder: inbox, uid: 1, date: 10, ..Default::default()
            }, body_text: "Fixture".into(), body_html: None }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            v.inbox.select_all();
            v.open_palette("move ", window, cx);
            assert!(v.palette.is_none(), "a selection across accounts has no one folder list");
            assert!(v.toast.as_ref().is_some_and(|t| t.0.contains("one account")));
            // A drop onto a folder keeps the same rule.
            v.folder_drag = v.inbox.list().first().copied();
            v.drop_on_folder(0, &v.inbox.selected_rows(), cx);
            assert!(v.toast.as_ref().is_some_and(|t| t.0.contains("one account")));
            assert!(v.inbox.batches.is_empty());
            // Typed in ⌘K, the palette stays open and keeps the letters.
            v.open_palette("", window, cx);
            (open, inbox, work, first, message)
        });
        cx.simulate_input("move e");
        assert!(cx.debug_bounds("palette-no-move").is_some());
        cx.simulate_keystrokes("enter");
        view.update(cx, |v, _| {
            assert!(v.palette.is_none() && v.inbox.batches.is_empty());
            assert!(v.inbox.folders.iter().all(|f| f.full != "e"));
        });
        assert!(rx.try_recv().is_err(), "no letter acts on the mail");
        let row = |v: &MainWindow, store| v.inbox.list().iter().position(|&id| v.inbox.mail[id].store == Some(store));
        view.update_in(cx, |v, window, cx| {
            // An earlier action, which Undo must still reach.
            v.inbox.select(row(v, first).unwrap());
            v.act(Move::Read(true), cx);
            let Cmd::Op { op, act: Act::Read(true), .. } = rx.try_recv().unwrap() else { panic!("expected read") };
            v.on_events(vec![Event::Op { op, error: None }], window, cx);
            let batches = v.inbox.batches.len();
            assert_eq!(batches, 1);
            v.inbox.select(row(v, message).unwrap());
            for from_menu in [false, true] {
                if from_menu { v.message_action(v.inbox.by_store[&message], polish::MessageAction::Move, window, cx); }
                else { v.open_palette("move ", window, cx); }
                assert!(v.palette.is_some());
                v.close_palette(window, cx);
                assert_eq!(v.live.as_ref().unwrap().account().unwrap().id, open, "cancel leaves the account");
                assert_eq!((v.inbox.account_filter.clone(), v.inbox.batches.len()), (None, batches));
                assert!(row(v, first).is_some() && row(v, message).is_some());
            }
            assert!(!v.inbox.folders.iter().any(|f| f.listed() && f.full.starts_with("Work")), "the sidebar keeps the open account's folders");
            let known = v.inbox.folders.len();
            let targets = v.other_targets("other-fixture").unwrap();
            assert_eq!(targets.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["Work", "Work / Files"]);
            assert_eq!(v.inbox.folders.len(), known, "opening the palette again adds nothing");
            while rx.try_recv().is_ok() {}

            v.open_palette("move ", window, cx);
            let palette = v.palette.clone().unwrap();
            palette.update(cx, |_, cx| cx.emit(MoveTo::Folder(targets[1].0)));
        });
        view.update_in(cx, |v, window, cx| {
            assert!(row(v, message).is_none() && row(v, first).is_some());
            assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::Move(folder), .. } if id == message && folder == work));
            v.undo(cx);
            assert!(row(v, message).is_some());
            assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::Move(folder), .. } if id == message && folder == inbox));

            v.close_palette(window, cx);
            v.inbox.select(row(v, message).unwrap());
            v.open_palette("move ", window, cx);
            let palette = v.palette.clone().unwrap();
            palette.update(cx, |_, cx| cx.emit(MoveTo::New("Plans".into())));
        });
        view.update(cx, |v, _| {
            assert!(matches!(rx.try_recv().unwrap(), Cmd::Op { id, act: Act::NewFolder(name), .. } if id == message && name == "Plans"));
            assert!(!v.inbox.folders.iter().any(|f| f.listed() && f.full == "Plans"));
            assert_eq!(v.live.as_ref().unwrap().account().unwrap().id, open);
        });
    }

    #[gpui::test]
    fn the_palette_never_acts_on_a_message_selected_under_it(cx: &mut TestAppContext) {
        use crate::command_palette::MoveTo;
        for act in 0..5 {
            let (view, cx, mut rx) = window(cx);
            view.update_in(cx, |v, window, cx| {
                let (_, target) = review_accounts(v, cx);
                let row = v.inbox.list().iter().position(|&id| v.inbox.mail[id].store == Some(target)).unwrap();
                v.inbox.select(row);
                v.open_palette(if act < 2 { "move " } else { "" }, window, cx);
                let folder = v.other_targets("work-review").unwrap()[0].0;
                // Another device deletes the message; the next read selects a neighbour.
                v.live.as_ref().unwrap().store.delete_message(target).unwrap();
                v.reload(cx);
                assert!(v.inbox.single().is_some_and(|id| v.inbox.mail[id].store != Some(target)));
                while rx.try_recv().is_ok() {}
                let palette = v.palette.clone().unwrap();
                palette.update(cx, |_, cx| match act {
                    0 => cx.emit(MoveTo::Folder(folder)),
                    1 => cx.emit(MoveTo::New("Plans".into())),
                    2 => cx.emit(Run::Delete),
                    3 => cx.emit(Run::Done),
                    _ => {}
                });
            });
            // Typing "move" opens the palette again, which must not adopt the new selection.
            if act == 4 { cx.simulate_input("move Plans"); cx.simulate_keystrokes("enter"); }
            view.update(cx, |v, _| {
                assert!(rx.try_recv().is_err(), "nothing reaches the worker");
                assert!(v.inbox.batches.is_empty());
                assert!(!v.inbox.folders.iter().any(|f| f.full == "Plans"));
                assert!(v.toast.as_ref().is_some_and(|t| t.0.contains("selection changed")));
            });
        }
    }

    #[gpui::test]
    fn unified_popout_action_rebinds_store_id_after_account_switch(cx: &mut TestAppContext) {
        use lagom_core::store::{FolderRole, Message, MessageSummary};
        let (view, cx, mut rx) = window(cx);
        let message = view.update_in(cx, |v, window, cx| {
            incoming(v, 1);
            let live = v.live.as_ref().unwrap();
            let personal = live.accounts[0].id.clone();
            let empty = live.store.save_folder(&personal, "Empty", None, FolderRole::Other).unwrap();
            let mut other = live.accounts[0].clone();
            other.id = "other-fixture".into();
            live.store.save_account(&other).unwrap();
            let inbox = live.store.save_folder(&other.id, "INBOX", None, FolderRole::Inbox).unwrap();
            live.store.save_folder(&other.id, "Archive", None, FolderRole::Archive).unwrap();
            let message = live.store.save_message(&Message { summary: MessageSummary {
                account: other.id.clone(), folder: inbox, uid: 1, date: 10, ..Default::default()
            }, body_text: "Fixture".into(), body_html: None }).unwrap();
            v.inbox = Inbox::live();
            v.reload(cx);
            let id = v.inbox.by_store[&message];
            let folder = v.inbox.folders.iter().position(|f| f.store == Some(empty)).unwrap();
            v.open_box(Some(folder), cx);
            assert!(!v.inbox.raw_list().contains(&id));
            v.act_on(id, Move::Done, window, cx);
            assert_eq!(v.live.as_ref().unwrap().account().unwrap().id, other.id);
            message
        });
        // The move runs in the jump's completion, once the other account's list is on screen.
        let commands: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(commands.iter().any(|cmd| matches!(cmd, Cmd::Op { id, act: Act::Archive, .. } if *id == message)));
        assert!(!commands.iter().any(|cmd| matches!(cmd, Cmd::Op { id, .. } if *id != message)));
    }

}
