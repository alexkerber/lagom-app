use super::*;
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

const LIST: &str = r#"{"items":[{"id":"work","title":"Work","etag":"l1","updated":"2026-11-09T08:00:00Z"}]}"#;
const SAVED_LIST: &str = r#"{"id":"work","title":"Work","etag":"l2","updated":"2026-11-09T09:00:00Z"}"#;
const TASK: &str = r#"{"id":"task","title":"Local title","etag":"t2","updated":"2026-11-09T09:00:00Z"}"#;
const EMPTY: &str = r#"{"items":[]}"#;

thread_local! {
    static RECOVERY_OWNER_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn after_recovery_owner_check() {
    if let Some(hook) = RECOVERY_OWNER_CHECK.with(|hook| hook.borrow_mut().take()) { hook(); }
}

async fn server(replies: Vec<(&str, &str)>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    server_default(replies, SAVED_LIST).await
}

async fn server_default(replies: Vec<(&str, &str)>, default: &str) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let default = default.to_owned();
    let replies: Vec<_> = replies.into_iter().map(|(s, b)| (s.to_owned(), b.to_owned())).collect();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let mut requests = Vec::new();
        let mut replies = replies.into_iter().peekable();
        while replies.peek().is_some() {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") { head.push(socket.read_u8().await.unwrap()); }
            let head = String::from_utf8(head).unwrap();
            let length: usize = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").map(|s| s.parse().unwrap())).unwrap_or(0);
            let mut data = vec![0; length];
            socket.read_exact(&mut data).await.unwrap();
            if head.starts_with("GET /users/@me/lists/@default ") {
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{default}", default.len()).as_bytes()).await.unwrap();
                continue;
            }
            let (status, body) = replies.next().unwrap();
            requests.push(format!("{head}{}", String::from_utf8(data).unwrap()));
            socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (url, handle)
}

fn setup(linked: bool) -> (tempfile::TempDir, Store, Account, i64) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("fixture.db")).unwrap();
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let account = Account::new("fixture@gmail.com".into(), imap, smtp).unwrap();
    store.save_authorized_account(&account, oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
    let list = store.default_task_list().unwrap();
    store.db.execute("DELETE FROM task_lists WHERE id<>?1", [list]).unwrap();
    if linked { store.db.execute("UPDATE task_lists SET account=?1,remote_id='work',dirty=0", [&account.id]).unwrap(); }
    (dir, store, account, list)
}
/// Another local account, so its mail counts as another account's mail.
fn second_account(store: &Store) -> String {
    let (imap, smtp) = crate::presets::servers("second@gmail.com").unwrap();
    let account = Account::new("second@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&account).unwrap();
    account.id
}
fn token(_: Option<String>) -> std::future::Ready<Result<Zeroizing<String>>> { std::future::ready(Ok(Zeroizing::new("fixture".into()))) }
fn linked_task(store: &Store, list: i64) -> Task {
    let task = store.add_task(list, "Local title", "Local notes", None).unwrap();
    store.db.execute("UPDATE tasks SET remote_id='task',remote_list_id='work',dirty=0 WHERE id=?1", [task.id]).unwrap();
    store.tasks(list, true).unwrap().remove(0)
}

#[tokio::test]
async fn paging_and_updated_min_include_completed_hidden_and_deleted() {
    let (_dir, mut store, account, list) = setup(true);
    let (url, handle) = server(vec![("200 OK", include_str!("../fixtures/task-lists.json")), ("200 OK", EMPTY),
        ("200 OK", include_str!("../fixtures/tasks.json")), ("200 OK", EMPTY), ("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(store.tasks(list, true).unwrap()[0].title, "Remote title");
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].contains("pageToken=lists-2"));
    assert!(requests[3].contains("pageToken=tasks-2"));
    for flag in ["showCompleted=true", "showHidden=true", "showDeleted=true", "maxResults=100"] { assert!(requests[2].contains(flag)); }
    assert!(requests[5].contains("updatedMin=2026-11-09T09%3A00%3A00"));
}

#[tokio::test]
async fn pushes_before_pull_and_local_edit_wins_even_over_stale_pull() {
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    store.rename_task(task.id, "Local wins").unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", include_str!("../fixtures/tasks.json")), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let saved = &store.tasks(list, true).unwrap()[0];
    assert_eq!(saved.title, "Local wins");
    assert!(!saved.dirty);
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("PATCH /lists/work/tasks/task "));
    assert!(requests[1].contains("Local wins"));
    assert!(requests[2].starts_with("GET /lists/work/tasks?"));
}

#[tokio::test]
async fn acknowledged_push_survives_failed_pull_and_does_not_insert_again() {
    let (_dir, mut store, account, list) = setup(true);
    let task = store.add_task(list, "Local title", "", None).unwrap();
    store.db.execute("UPDATE tasks SET dirty=0 WHERE id=?1", [task.id]).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("503 Offline", "{}"), ("200 OK", LIST), ("200 OK", EMPTY)]).await;
    assert!(sync_tasks_with(&mut store, &account.id, &url, token).await.is_err());
    let saved = &store.tasks(list, true).unwrap()[0];
    assert_eq!(saved.id, task.id);
    assert_eq!(saved.remote_id.as_deref(), Some("task"));
    assert!(!saved.dirty);
    assert!(store.google_lists(&account.id).unwrap()[0].cursor.is_none());
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(handle.await.unwrap().iter().filter(|r| r.starts_with("POST")).count(), 1);
}

#[tokio::test]
async fn failed_push_retains_dirty_and_never_pulls() {
    let (_dir, mut store, account, list) = setup(true);
    store.add_task(list, "Retry", "", None).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("503 Offline", "{}")]).await;
    assert!(sync_tasks_with(&mut store, &account.id, &url, token).await.is_err());
    assert!(store.tasks(list, true).unwrap()[0].dirty);
    assert_eq!(handle.await.unwrap().len(), 2);
}

#[tokio::test]
async fn delete_tasks_in_both_directions_and_never_resurrect_a_local_tombstone() {
    for local in [true, false] {
        let (_dir, mut store, account, list) = setup(true);
        let task = linked_task(&store, list);
        let remote = if local { r#"{"items":[{"id":"task","title":"stale"}]}"# } else { r#"{"items":[{"id":"task","deleted":true,"updated":"2026-11-09T09:00:00Z"}]}"# };
        let mut replies = vec![("200 OK", LIST)];
        if local { store.delete_task(task.id).unwrap(); replies.push(("204 No Content", "")); }
        replies.push(("200 OK", remote));
        let (url, handle) = server(replies).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        assert!(store.tasks(list, true).unwrap().is_empty());
        assert_eq!(store.db.query_row("SELECT count(*) FROM tasks WHERE deleted=1 AND dirty=0", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let requests = handle.await.unwrap();
        assert_eq!(requests.iter().filter(|r| r.starts_with("DELETE")).count(), usize::from(local));
    }
}

#[tokio::test]
async fn an_undone_delete_sends_nothing_until_the_delete_was_sent_and_then_recreates_the_task() {
    // Never sent: the other device's new title comes down instead of being deleted or overwritten.
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    store.db.execute("UPDATE task_lists SET pulled_through='2026-11-09T09:00:00Z'", []).unwrap();
    store.delete_task(task.id).unwrap();
    store.restore_task(task.id, task.dirty).unwrap();
    assert!(store.restore_task(task.id, task.dirty).is_err(), "only a deleted task");
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", r#"{"items":[{"id":"task","title":"Renamed elsewhere"}]}"#)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests.iter().all(|r| r.starts_with("GET ") && !r.contains("updatedMin")), "a pull that skipped the task is made up for");
    assert_eq!(store.tasks(list, true).unwrap()[0].title, "Renamed elsewhere");

    // In flight: undone after the sync read the deletion. The task stays, and the next sync pushes it.
    store.delete_task(task.id).unwrap();
    let editor = Store::open(store.path()).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("204 No Content", ""), ("200 OK", r#"{"items":[{"id":"task","deleted":true}]}"#)]).await;
    let mut requests = 0;
    sync_tasks_with(&mut store, &account.id, &url, |_| {
        requests += 1;
        if requests == 3 { editor.restore_task(task.id, false).unwrap(); }
        token(None)
    }).await.unwrap();
    assert!(handle.await.unwrap()[1].starts_with("DELETE "));
    assert_eq!(store.tasks(list, true).unwrap().iter().map(|t| (t.id, t.dirty)).collect::<Vec<_>>(), [(task.id, true)]);

    // Sent: the old task is gone or answers with its tombstone, and a new one takes its place.
    for gone in [("404 Not Found", ""), ("200 OK", r#"{"id":"task","deleted":true}"#)] {
        let (_dir, mut store, account, list) = setup(true);
        let task = linked_task(&store, list);
        store.delete_task(task.id).unwrap();
        let (url, handle) = server(vec![("200 OK", LIST), ("204 No Content", ""), ("200 OK", r#"{"items":[]}"#)]).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        handle.await.unwrap();
        store.restore_task(task.id, task.dirty).unwrap();
        let (url, handle) = server(vec![("200 OK", LIST), gone, ("200 OK", r#"{"id":"new","title":"Local title"}"#),
            ("200 OK", r#"{"items":[{"id":"task","deleted":true},{"id":"new","title":"Local title"}]}"#)]).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        assert!(handle.await.unwrap()[2].starts_with("POST "));
        assert_eq!(store.tasks(list, true).unwrap().iter().map(|t| (t.id, t.remote_id.as_deref())).collect::<Vec<_>>(), [(task.id, Some("new"))]);
    }
}

#[tokio::test]
async fn first_sync_maps_names_creates_missing_lists_and_repeats_without_duplicates() {
    let (_dir, mut store, account, _) = setup(false);
    store.add_task_list("Local only").unwrap();
    let lists = r#"{"items":[{"id":"work","title":"Work"},{"id":"remote","title":"Remote only"}]}"#;
    let all = r#"{"items":[{"id":"work","title":"Work"},{"id":"remote","title":"Remote only"},{"id":"local","title":"Local only"}]}"#;
    let (url, handle) = server(vec![("200 OK", lists), ("200 OK", SAVED_LIST), ("200 OK", r#"{"id":"local","title":"Local only"}"#),
        ("200 OK", EMPTY), ("200 OK", EMPTY), ("200 OK", EMPTY), ("200 OK", all), ("200 OK", EMPTY), ("200 OK", EMPTY), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let before = store.task_lists().unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(store.task_lists().unwrap(), before);
    assert_eq!(before.len(), 3);
    assert!(before.iter().all(|l| l.account.as_deref() == Some(&account.id)));
    assert_eq!(handle.await.unwrap().iter().filter(|r| r.starts_with("POST")).count(), 1);
}

#[tokio::test]
async fn mail_link_round_trips_in_plain_notes_with_escaping_and_preserves_notes() {
    let (_dir, mut store, account, list) = setup(true);
    let task = store.task_from_mail(list, &crate::store::MessageSummary { account: account.id.clone(), message_id: "<one+two@example.test>".into(), subject: "A & B\nsecond line".into(), ..Default::default() }).unwrap();
    store.update_task(task.id, "Mail", "Keep\nnotes\n", Some("2026-11-10".into())).unwrap();
    let task = store.tasks(list, true).unwrap().remove(0);
    let body = task_body(&task, false).unwrap();
    assert_eq!(body["due"], "2026-11-10T00:00:00Z");
    assert!(body.get("links").is_none());
    let notes = body["notes"].as_str().unwrap();
    assert!(notes.contains("\nlagom://mail?account="));
    let appended = format!("{notes}\nAdded in Google");
    let (text, link) = split_notes(&appended, |_| true);
    assert_eq!(text, "Keep\nnotes\n\nAdded in Google");
    assert_eq!(link.unwrap().1, "<one+two@example.test>");
    let mut remote = body;
    remote["id"] = json!("task");
    let page = json!({"items":[remote]}).to_string();
    store.db.execute("DELETE FROM tasks", []).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &page)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.notes, saved.mail_account, saved.mail_message_id, saved.mail_subject), (task.notes, task.mail_account, task.mail_message_id, task.mail_subject));
    handle.await.unwrap();
    assert_eq!(split_notes("ordinary lagom://mail?not-a-link", |_| true).0, "ordinary lagom://mail?not-a-link");
}

#[tokio::test]
async fn unauthorized_refreshes_once_and_insufficient_scope_marks_only_tasks_access() {
    for (responses, kind, refreshes) in [
        (vec![("401 Unauthorized", "{}"), ("200 OK", LIST), ("200 OK", EMPTY)], "ok", 1),
        (vec![("401 Unauthorized", "{}"), ("401 Unauthorized", "{}")], "auth", 1),
        (vec![("403 Forbidden", r#"{"error":{"errors":[{"reason":"insufficientPermissions"}]}}"#)], "scope", 0),
        (vec![("403 Forbidden", r#"{"error":{"details":[{"reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}"#)], "scope", 0),
        (vec![("403 Forbidden", r#"{"error":{"errors":[{"reason":"rateLimitExceeded"}]}}"#)], "quota", 0),
    ] {
        let (_dir, mut store, account, _) = setup(true);
        let (url, handle) = server(responses).await;
        let mut refresh = 0;
        let result = sync_tasks_with(&mut store, &account.id, &url, |rejected| {
            if rejected.is_some() { refresh += 1; }
            std::future::ready(Ok(Zeroizing::new(if refresh == 0 { "old" } else { "fresh" }.into())))
        }).await;
        assert_eq!(refresh, refreshes);
        match kind { "ok" => result.unwrap(), "auth" => assert!(matches!(result, Err(Error::ReauthRequired))), "scope" => assert!(matches!(result, Err(Error::TasksConsent))), _ => assert!(matches!(result, Err(Error::Network(_)))) }
        let scopes = store.account_scopes(&account.id).unwrap();
        assert_eq!(oauth::tasks_allowed(&scopes), kind != "scope");
        assert!(oauth::calendar_allowed(&scopes));
        let requests = handle.await.unwrap();
        if refreshes > 0 { assert!(requests[1].contains("Bearer fresh")); }
    }
}

#[tokio::test]
async fn edits_during_push_and_pull_remain_dirty_even_with_same_second_timestamp() {
    for edit_at in [3, 4] {
        let (_dir, mut store, account, list) = setup(true);
        let task = linked_task(&store, list);
        store.rename_task(task.id, "First edit").unwrap();
        let editor = Store::open(store.path()).unwrap();
        let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", include_str!("../fixtures/tasks.json")), ("200 OK", EMPTY)]).await;
        let mut requests = 0;
        sync_tasks_with(&mut store, &account.id, &url, |_| {
            requests += 1;
            if requests == edit_at { editor.rename_task(task.id, "Newer local edit").unwrap(); }
            token(None)
        }).await.unwrap();
        let saved = store.tasks(list, true).unwrap().remove(0);
        assert_eq!(saved.title, "Newer local edit");
        assert!(saved.dirty);
        handle.await.unwrap();
    }
}

#[test]
fn account_removal_keeps_linked_lists_tasks_and_mail_links_but_drops_google_metadata() {
    let (_dir, store, account, list) = setup(true);
    let task = linked_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account=?1,mail_message_id='<fixture@example.test>',etag='etag',remote_updated='time'", [&account.id]).unwrap();
    store.delete_account(&account.id).unwrap();
    let lists = store.task_lists().unwrap();
    assert_eq!(lists.len(), 1);
    assert!(lists[0].account.is_none() && lists[0].remote_id.is_none());
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!(saved.id, task.id);
    assert_eq!(saved.mail_account.as_deref(), Some(account.id.as_str()));
    assert!(saved.remote_id.is_none() && saved.dirty);
    assert_eq!(store.db.query_row("SELECT etag,remote_updated,remote_list_id FROM tasks", [], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).unwrap(), (None, None, None));
}

#[test]
fn v10_migration_keeps_local_data_and_marks_lists_for_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for schema in [include_str!("../../schema_v1.sql"), include_str!("../../schema_v2.sql"), include_str!("../../schema_v3.sql"), include_str!("../../schema_v4.sql"), include_str!("../../schema_v5.sql"), include_str!("../../schema_v6.sql"), include_str!("../../schema_v7.sql"), include_str!("../../schema_v8.sql"), include_str!("../../schema_v9.sql"), include_str!("../../schema_v10.sql")] { db.execute_batch(schema).unwrap(); }
    db.execute_batch("INSERT INTO tasks(list,title,notes,updated,created,dirty) SELECT list,'Keep','Notes',42,41,1 FROM task_settings;").unwrap();
    drop(db);
    let store = Store::open(path).unwrap();
    let task = store.tasks(store.default_task_list().unwrap(), true).unwrap().remove(0);
    assert_eq!((task.title.as_str(), task.notes.as_str(), task.updated, task.created), ("Keep", "Notes", 42, 41));
    assert_eq!(store.task_lists().unwrap().len(), 2);
    assert_eq!(store.db.query_row("SELECT count(*) FROM task_lists WHERE dirty=1 AND deleted=0", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    assert_eq!(store.db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 30);
    assert_eq!(store.db.prepare("PRAGMA foreign_key_check").unwrap().query([]).unwrap().next().unwrap().is_none(), true);
}

#[tokio::test]
async fn list_rename_and_delete_both_ways_preserve_tasks_in_default_list() {
    for local in [true, false] {
        let (_dir, mut store, account, default) = setup(true);
        let extra = store.add_task_list("Extra").unwrap();
        store.db.execute("UPDATE task_lists SET account=?2,remote_id='extra',dirty=0 WHERE id=?1", params![extra.id, account.id]).unwrap();
        let task = store.add_task(extra.id, "Keep on deletion", "Notes", None).unwrap();
        store.db.execute("UPDATE tasks SET remote_id='old-task',remote_list_id='extra',dirty=0 WHERE id=?1", [task.id]).unwrap();
        if local { store.delete_task_list(extra.id).unwrap(); }
        let mut replies = vec![("200 OK", LIST)];
        if local { replies.extend([("404 Not Found", "{}"), ("200 OK", TASK)]); }
        replies.push(("200 OK", EMPTY));
        let (url, handle) = server(replies).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        assert_eq!(store.task_lists().unwrap().len(), 1);
        let kept = store.tasks(default, true).unwrap();
        assert_eq!(kept[0].id, task.id);
        assert_eq!(kept[0].notes, "Notes");
        if !local { assert!(kept[0].dirty && kept[0].remote_id.is_none()); }
        handle.await.unwrap();
    }
    let (_dir, mut store, account, list) = setup(true);
    store.rename_task_list(list, "Local rename").unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", SAVED_LIST), ("200 OK", EMPTY),
        ("200 OK", r#"{"items":[{"id":"work","title":"Remote rename"}]}"#), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(store.task_lists().unwrap()[0].name, "Local rename");
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(store.task_lists().unwrap()[0].name, "Remote rename");
    assert!(handle.await.unwrap()[1].contains("Local rename"));
}

#[tokio::test]
async fn failed_or_repeated_pull_page_keeps_cache_and_cursor() {
    for second in [("503 Offline", "{}"), ("200 OK", include_str!("../fixtures/tasks.json"))] {
        let (_dir, mut store, account, list) = setup(true);
        let original = linked_task(&store, list);
        let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", include_str!("../fixtures/tasks.json")), second]).await;
        assert!(sync_tasks_with(&mut store, &account.id, &url, token).await.is_err());
        assert_eq!(store.tasks(list, true).unwrap(), [original]);
        assert!(store.google_lists(&account.id).unwrap()[0].cursor.is_none());
        handle.await.unwrap();
    }
}

#[tokio::test]
async fn moving_during_insert_queues_cleanup_without_binding_the_old_list_id() {
    let (_dir, mut store, account, list) = setup(true);
    let extra = store.add_task_list("Extra").unwrap();
    store.db.execute("UPDATE task_lists SET account=?1,remote_id='extra',dirty=0 WHERE id=?2", params![account.id, extra.id]).unwrap();
    let task = store.add_task(list, "Move", "", None).unwrap();
    let editor = Store::open(store.path()).unwrap();
    let lists = r#"{"items":[{"id":"work","title":"Work"},{"id":"extra","title":"Extra"}]}"#;
    let (url, handle) = server(vec![("200 OK", lists), ("200 OK", TASK), ("200 OK", r#"{"id":"new-task","title":"Move"}"#), ("200 OK", EMPTY), ("200 OK", EMPTY)]).await;
    let mut requests = 0;
    sync_tasks_with(&mut store, &account.id, &url, |_| {
        requests += 1;
        if requests == 3 { editor.move_task(task.id, extra.id, 0).unwrap(); }
        token(None)
    }).await.unwrap();
    let moved = store.tasks(extra.id, true).unwrap();
    assert_eq!(moved[0].remote_id.as_deref(), Some("new-task"));
    let cleanup = store.pending_google_tasks(list, &account.id).unwrap();
    assert_eq!(cleanup.len(), 1);
    assert!(cleanup[0].0.deleted);
    assert_eq!(cleanup[0].0.remote_id.as_deref(), Some("task"));
    handle.await.unwrap();
}

#[test]
fn cross_account_move_leaves_deletion_with_original_account() {
    let (_dir, store, account, list) = setup(true);
    let task = linked_task(&store, list);
    let (imap, smtp) = crate::presets::servers("other@gmail.com").unwrap();
    let other = Account::new("other@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&other).unwrap();
    let extra = store.add_task_list("Other").unwrap();
    store.db.execute("UPDATE task_lists SET account=?1,remote_id='other-list',dirty=0 WHERE id=?2", params![other.id, extra.id]).unwrap();
    store.move_task(task.id, extra.id, 0).unwrap();
    let moved = store.tasks(extra.id, true).unwrap();
    assert!(moved[0].dirty && moved[0].remote_id.is_none());
    let cleanup = store.pending_google_tasks(list, &account.id).unwrap();
    assert_eq!(cleanup.len(), 1);
    assert!(cleanup[0].0.deleted);
    assert_eq!(store.google_lists(&account.id).unwrap()[0].id, list);
}

#[test]
fn reordering_keeps_remote_identity_and_deleted_lists_reject_new_tasks() {
    let (_dir, store, _, list) = setup(true);
    let task = linked_task(&store, list);
    store.move_task(task.id, list, 1).unwrap();
    assert_eq!(store.tasks(list, true).unwrap()[0].remote_id, task.remote_id);
    let deleted = store.add_task_list("Deleted").unwrap();
    store.delete_task_list(deleted.id).unwrap();
    assert!(store.add_task(deleted.id, "Hidden", "", None).is_err());
    assert!(store.move_task(task.id, deleted.id, 0).is_err());
    assert_eq!(store.tasks(list, true).unwrap()[0].id, task.id);
}

#[tokio::test]
async fn completion_due_and_notes_sync_both_ways_and_acknowledged_deletes_stay_deleted() {
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    store.update_task(task.id, "Done", "Notes", Some("2026-11-10".into())).unwrap();
    store.set_done(task.id, true).unwrap();
    let remote = r#"{"items":[{"id":"task","title":"Reopened","notes":"Changed remotely","status":"needsAction","due":"2026-11-11T00:00:00Z","updated":"2026-11-09T10:00:00Z"}]}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", EMPTY),
        ("200 OK", LIST), ("200 OK", remote),
        ("200 OK", LIST), ("204 No Content", ""), ("200 OK", EMPTY),
        ("200 OK", LIST), ("200 OK", remote)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert!(saved.done_at.is_none());
    assert_eq!(saved.notes, "Changed remotely");
    assert_eq!(saved.due.as_deref(), Some("2026-11-11T00:00:00Z"));
    store.delete_task(task.id).unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(store.tasks(list, true).unwrap().is_empty());
    let requests = handle.await.unwrap();
    let body: Value = serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["status"], "completed");
    assert_eq!(body["due"], "2026-11-10T00:00:00Z");
    assert!(body["completed"].as_str().is_some());
}

#[tokio::test]
async fn review_detached_lists_are_not_uploaded_to_remaining_account() {
    let (_dir, mut store, work, list) = setup(true);
    let task = linked_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account=?1,mail_message_id='<private@example.test>' WHERE id=?2", params![work.id, task.id]).unwrap();
    let (imap, smtp) = crate::presets::servers("other@gmail.com").unwrap();
    let personal = Account::new("other@gmail.com".into(), imap, smtp).unwrap();
    store.save_authorized_account(&personal, oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
    store.delete_account(&work.id).unwrap();
    let fresh = store.add_task_list("Fresh").unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", r#"{"id":"fresh","title":"Fresh"}"#), ("200 OK", EMPTY), ("200 OK", EMPTY)]).await;
    let result = sync_tasks_with(&mut store, &personal.id, &url, token).await;
    let lists = store.task_lists().unwrap();
    assert!(lists.iter().find(|l| l.id == list).unwrap().account.is_none());
    result.unwrap();
    assert_eq!(lists.iter().find(|l| l.id == fresh.id).unwrap().account.as_deref(), Some(personal.id.as_str()));
    let saved = &store.tasks(list, true).unwrap()[0];
    assert_eq!(saved.id, task.id);
    assert_eq!(saved.mail_account.as_deref(), Some(work.id.as_str()));
    assert!(saved.remote_id.is_none());
    assert!(handle.await.unwrap().iter().all(|r| !r.contains("Local notes") && !r.contains("lagom://mail")));
}

#[tokio::test]
async fn review_full_task_page_with_maximum_notes_advances_cursor() {
    let (_dir, mut store, account, list) = setup(true);
    let notes = "📝".repeat(8192);
    let page = json!({"items": (0..100).map(|id| json!({"id": id.to_string(), "title": "Full notes", "notes": notes, "updated": "2026-11-09T09:00:00Z"})).collect::<Vec<_>>()}).to_string();
    assert!(page.len() > 256 * 1024);
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &page)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let tasks = store.tasks(list, true).unwrap();
    assert_eq!(tasks.len(), 100);
    assert!(tasks.iter().all(|t| t.notes == notes));
    assert!(store.google_lists(&account.id).unwrap()[0].cursor.is_some());
    handle.await.unwrap();
}

#[tokio::test]
async fn review_google_default_is_protected_and_old_tombstone_recovers() {
    for deleted in [false, true] {
        let (_dir, mut store, account, local_default) = setup(true);
        let other = store.add_task_list("Google default").unwrap();
        store.db.execute("UPDATE task_lists SET account=?2,remote_id='primary',dirty=0 WHERE id=?1", params![other.id, account.id]).unwrap();
        if deleted { store.delete_task_list(other.id).unwrap(); }
        let lists = r#"{"items":[{"id":"work","title":"Work"},{"id":"primary","title":"Google default"}]}"#;
        let (url, handle) = server_default(vec![("200 OK", lists), ("200 OK", EMPTY), ("200 OK", EMPTY)],
            r#"{"id":"primary","title":"Google default"}"#).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        assert_eq!(store.default_task_list().unwrap(), local_default);
        assert!(store.task_lists().unwrap().iter().any(|l| l.id == other.id));
        assert!(matches!(store.delete_task_list(other.id), Err(Error::Invalid(_))));
        assert!(handle.await.unwrap().iter().all(|r| !r.starts_with("DELETE")));
    }
}

#[tokio::test]
async fn review_rejected_list_deletion_restores_visibility_and_continues_sync() {
    let (_dir, mut store, account, list) = setup(true);
    let other = store.add_task_list("Cannot delete").unwrap();
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='other',dirty=0 WHERE id=?1", params![other.id, account.id]).unwrap();
    store.delete_task_list(other.id).unwrap();
    store.add_task(list, "Local title", "", None).unwrap();
    let lists = r#"{"items":[{"id":"work","title":"Work"},{"id":"other","title":"Cannot delete"}]}"#;
    let (url, handle) = server(vec![("200 OK", lists), ("400 Bad Request", "{}"), ("200 OK", TASK), ("200 OK", EMPTY), ("200 OK", EMPTY),
        ("200 OK", lists), ("200 OK", EMPTY), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(store.task_lists().unwrap().iter().any(|l| l.id == other.id));
    assert!(!store.tasks(list, false).unwrap()[0].dirty);
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(handle.await.unwrap().iter().filter(|r| r.starts_with("DELETE")).count(), 1);
}

#[test]
fn review_v13_migration_keeps_unowned_lists_local_and_new_lists_mappable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for schema in [include_str!("../../schema_v1.sql"), include_str!("../../schema_v2.sql"), include_str!("../../schema_v3.sql"), include_str!("../../schema_v4.sql"), include_str!("../../schema_v5.sql"), include_str!("../../schema_v6.sql"), include_str!("../../schema_v7.sql"), include_str!("../../schema_v8.sql"), include_str!("../../schema_v9.sql"), include_str!("../../schema_v10.sql"), include_str!("../../schema_v11.sql"), include_str!("../../schema_v12.sql"), include_str!("../../schema_v13.sql")] { db.execute_batch(schema).unwrap(); }
    db.execute_batch("INSERT INTO tasks(list,title,notes,updated,created,dirty) SELECT list,'Keep','Private notes',42,41,1 FROM task_settings;").unwrap();
    drop(db);
    let store = Store::open(&path).unwrap();
    let list = store.default_task_list().unwrap();
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let account = Account::new("fixture@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&account).unwrap();
    let fresh = store.add_task_list("Fresh").unwrap();
    store.link_google_lists(&account.id, &serde_json::from_str::<Page<RemoteList>>(LIST).unwrap().items).unwrap();
    let lists = store.task_lists().unwrap();
    assert!(lists.iter().find(|l| l.id == list).unwrap().account.is_none());
    assert_eq!(lists.iter().find(|l| l.id == fresh.id).unwrap().account.as_deref(), Some(account.id.as_str()));
    let task = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((task.notes.as_str(), task.updated, task.created), ("Private notes", 42, 41));
    store.delete_account(&account.id).unwrap();
    assert!(store.task_lists().unwrap().iter().all(|l| l.account.is_none()));
    assert!(store.db.prepare("PRAGMA foreign_key_check").unwrap().query([]).unwrap().next().unwrap().is_none());
}

#[tokio::test]
async fn review_task_responses_remain_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") { head.push(socket.read_u8().await.unwrap()); }
        let size = 16 * 1024 * 1024 + 1;
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let _ = socket.write_all(&vec![b' '; size]).await;
    });
    let mut client = Client { http: oauth::http(Duration::from_secs(5)).unwrap(), base, token };
    let result = client.request(Method::GET, client.url(&["lists", "work", "tasks"]).unwrap(), None).await;
    assert!(matches!(result, Err(Error::Network("HTTP response too large"))));
    server.await.unwrap();
}

#[tokio::test]
async fn remote_list_deletion_never_uploads_work_tasks_to_personal_default() {
    let (_dir, mut store, personal, default) = setup(true);
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let work = Account::new("work@example.test".into(), imap, smtp).unwrap();
    store.save_authorized_account(&work, oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
    let list = store.add_task_list("Extra").unwrap().id;
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='extra',dirty=0 WHERE id=?1", params![list, work.id]).unwrap();
    let task = store.add_task(list, "Work task", "Private work notes", None).unwrap();
    store.db.execute("UPDATE tasks SET remote_id='old-task',remote_list_id='extra',dirty=0,mail_account=?2,mail_message_id='<work@example.test>',mail_subject='Work mail' WHERE id=?1", params![task.id, work.id]).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(store.tasks(default, true).unwrap().is_empty(), "work tasks must never enter the personal default list");
    assert_eq!(store.task_lists().unwrap().iter().find(|l| l.id == list).unwrap().account.as_deref(), Some(work.id.as_str()));
    let kept = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((kept.id, kept.notes.as_str(), kept.mail_account.as_deref(), kept.mail_message_id.as_deref(), kept.mail_subject.as_deref()),
        (task.id, "Private work notes", Some(work.id.as_str()), Some("<work@example.test>"), Some("Work mail")));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &personal.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ") && !r.contains("Private work notes")));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", r#"{"id":"recovered","title":"Extra"}"#),
        ("200 OK", TASK), ("200 OK", EMPTY), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("POST /users/@me/lists "));
    assert!(requests[2].starts_with("POST /lists/recovered/tasks "));
    assert!(requests[2].contains("Private work notes") && requests[2].contains(&work.id));
    assert_eq!(store.tasks(list, true).unwrap()[0].id, task.id);
    assert_eq!(store.default_task_list().unwrap(), default);
}

#[tokio::test]
async fn default_change_between_recovery_check_and_move_cannot_leak_tasks() {
    let (dir, mut store, work, default) = setup(true);
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let personal = Account::new("personal@example.test".into(), imap, smtp).unwrap();
    store.save_authorized_account(&personal, oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
    let personal_list = store.add_task_list("Personal").unwrap().id;
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='work',dirty=0 WHERE id=?1", params![personal_list, personal.id]).unwrap();
    let extra = store.add_task_list("Extra").unwrap().id;
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='extra',dirty=0 WHERE id=?1", params![extra, work.id]).unwrap();
    let task = store.add_task(extra, "Work task", "Private work notes", None).unwrap();
    store.db.execute("UPDATE tasks SET remote_id='old-task',remote_list_id='extra',dirty=0,mail_account=?2,mail_message_id='<work@example.test>',mail_subject='Work mail' WHERE id=?1", params![task.id, work.id]).unwrap();
    let settings = Store::open(dir.path().join("fixture.db")).unwrap();
    settings.db.busy_timeout(Duration::ZERO).unwrap();
    let change = std::rc::Rc::new(std::cell::RefCell::new(None));
    let observed = change.clone();
    RECOVERY_OWNER_CHECK.with(|hook| *hook.borrow_mut() = Some(Box::new(move || {
        assert_eq!(settings.default_task_list().unwrap(), default);
        *observed.borrow_mut() = Some(settings.set_default_task_list(personal_list));
    })));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(store.tasks(personal_list, true).unwrap().is_empty(), "a default switch during recovery must not expose work tasks");
    assert!(matches!(change.borrow_mut().take().unwrap(), Err(Error::Store(rusqlite::Error::SqliteFailure(error, _))) if error.code == rusqlite::ErrorCode::DatabaseBusy));
    let kept = store.tasks(default, true).unwrap().remove(0);
    assert_eq!((kept.id, kept.notes.as_str(), kept.mail_account.as_deref(), kept.mail_message_id.as_deref(), kept.mail_subject.as_deref()),
        (task.id, "Private work notes", Some(work.id.as_str()), Some("<work@example.test>"), Some("Work mail")));
    assert!(kept.dirty && kept.remote_id.is_none());
    assert!(!store.task_lists().unwrap().iter().any(|list| list.id == extra));
    let settings = Store::open(dir.path().join("fixture.db")).unwrap();
    settings.set_default_task_list(personal_list).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &personal.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ") && !r.contains("Private work notes")));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("POST /lists/work/tasks "));
    assert!(requests[1].contains("Private work notes") && requests[1].contains(&work.id));
    assert_eq!(store.default_task_list().unwrap(), personal_list);
}

#[tokio::test]
async fn unassigned_lists_stay_local_while_two_accounts_have_tasks_access() {
    let (_dir, mut store, work, list) = setup(false);
    let task = store.add_task(list, "Private", "Private notes", None).unwrap();
    let (imap, smtp) = crate::presets::servers("other@gmail.com").unwrap();
    let personal = Account::new("other@gmail.com".into(), imap, smtp).unwrap();
    store.save_authorized_account(&personal, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    // The remote list has the local list's name: neither the name nor the first sync may claim it.
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    let lists = store.task_lists().unwrap();
    let local = lists.iter().find(|l| l.id == list).unwrap();
    assert!(local.account.is_none() && local.remote_id.is_none());
    assert_eq!(lists.iter().find(|l| l.id != list).unwrap().remote_id.as_deref(), Some("work"));
    assert!(store.tasks(list, true).unwrap()[0].remote_id.is_none());
    // Losing the other grant does not establish ownership of the earlier list.
    store.set_account_scopes(&personal.id, "https://mail.google.com/").unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(store.task_lists().unwrap().iter().find(|l| l.id == list).unwrap().account.is_none());
    assert_eq!(store.tasks(list, true).unwrap()[0].id, task.id);
}

#[tokio::test]
async fn undoing_task_from_own_mail_keeps_default_list_syncing() {
    let (_dir, mut store, account, list) = setup(false);
    let mail = crate::store::MessageSummary { account: account.id.clone(), subject: "Own mail".into(), ..Default::default() };
    let task = store.task_from_mail(list, &mail).unwrap();
    store.delete_task(task.id).unwrap();
    store.add_task(list, "Later plain task", "", None).unwrap();

    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", SAVED_LIST), ("200 OK", TASK), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[2].starts_with("POST /lists/work/tasks ") && requests[2].contains("Later plain task"));
}

#[test]
fn preferred_local_list_wins_over_an_owned_list() {
    let (_dir, store, account, owned) = setup(true);
    let local = store.add_task_list("Preferred").unwrap();
    let mail = crate::store::MessageSummary { account: account.id, subject: "Subject".into(), ..Default::default() };
    assert_eq!(store.task_from_mail(local.id, &mail).unwrap().list, local.id);
    assert_eq!(store.task_from_mail(owned, &mail).unwrap().list, owned);
}

#[test]
fn list_created_between_syncs_stays_local_after_a_grant_is_lost() {
    let (_dir, store, account, _) = setup(true);
    let (imap, smtp) = crate::presets::servers("other@gmail.com").unwrap();
    let other = Account::new("other@gmail.com".into(), imap, smtp).unwrap();
    store.save_authorized_account(&other, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    let local = store.add_task_list("Private").unwrap();
    store.set_account_scopes(&other.id, "").unwrap();
    store.link_google_lists(&account.id, &[]).unwrap();
    assert!(store.task_lists().unwrap().iter().find(|l| l.id == local.id).unwrap().account.is_none());
}

#[tokio::test]
async fn shortened_mail_title_stays_out_of_another_account() {
    let (_dir, mut store, account, list) = setup(true);
    let mail = crate::store::MessageSummary { account: second_account(&store), subject: "Private subject".into(), ..Default::default() };
    let task = store.task_from_mail(list, &mail).unwrap();
    store.rename_task(task.id, "Private").unwrap();
    store.move_task(task.id, list, 0).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(store.tasks(list, true).unwrap()[0].remote_id.is_none());
}

#[tokio::test]
async fn foreign_mail_task_does_not_recreate_a_remotely_deleted_list() {
    let (_dir, mut store, account, default) = setup(true);
    let extra = store.add_task_list("Extra").unwrap().id;
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='extra',dirty=0 WHERE id=?1", params![extra, account.id]).unwrap();
    let synced = linked_task(&store, extra);
    let mail = crate::store::MessageSummary { account: second_account(&store), subject: "Private subject".into(), ..Default::default() };
    let task = store.task_from_mail(extra, &mail).unwrap();
    store.move_task(task.id, extra, 1).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(!store.task_lists().unwrap().iter().any(|l| l.id == extra));
    let recovered = store.tasks(default, true).unwrap();
    assert!(recovered.iter().any(|t| t.id == task.id));
    assert!(recovered.iter().any(|t| t.id == synced.id));
}

#[tokio::test]
async fn mail_subject_only_reaches_a_list_owned_by_its_account() {
    let (_dir, mut store, personal, default) = setup(true);
    let (imap, smtp) = crate::presets::servers("work@gmail.com").unwrap();
    let work = Account::new("work@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&work).unwrap();
    let mut mail = crate::store::MessageSummary { account: work.id.clone(), subject: "Private subject".into(), ..Default::default() };
    let local = store.task_from_mail(default, &mail).unwrap();
    let (url, requests) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &personal.id, &url, token).await.unwrap();
    assert!(requests.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert!(store.task_lists().unwrap().iter().find(|l| l.id == local.list).unwrap().account.is_none());

    store.move_task(local.id, default, 0).unwrap();
    let (url, requests) = server(vec![("200 OK", LIST), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &personal.id, &url, token).await.unwrap();
    assert!(requests.await.unwrap().iter().all(|r| r.starts_with("GET ")));

    store.set_account_scopes(&work.id, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    store.link_google_lists(&work.id, &serde_json::from_str::<Page<RemoteList>>(LIST).unwrap().items).unwrap();
    mail.message_id = "<private@example.test>".into();
    let owned = store.task_from_mail(default, &mail).unwrap();
    assert_eq!(store.task_lists().unwrap().iter().find(|l| l.id == owned.list).unwrap().account.as_deref(), Some(work.id.as_str()));
    let (url, requests) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &work.id, &url, token).await.unwrap();
    let requests = requests.await.unwrap();
    assert!(requests[1].starts_with("POST /lists/work/tasks ") && requests[1].contains("Private subject"));
}

#[tokio::test]
async fn pull_preserves_foreign_mail_link_and_clears_removed_own_link() {
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    let other = second_account(&store);
    store.db.execute("UPDATE tasks SET mail_account=?2,mail_message_id='<private@example.test>',mail_subject='Private subject' WHERE id=?1", params![task.id, other]).unwrap();
    let page = r#"{"items":[{"id":"task","title":"Remote title","notes":"Remote notes","updated":"2026-11-09T10:00:00Z"}]}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", page)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    handle.await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.title.as_str(), saved.notes.as_str(), saved.mail_account.as_deref(), saved.mail_message_id.as_deref(), saved.mail_subject.as_deref()),
        ("Remote title", "Remote notes", Some(other.as_str()), Some("<private@example.test>"), Some("Private subject")));
    // A link this account does upload is still removed when Google's notes no longer have it.
    store.db.execute("UPDATE tasks SET mail_account=?1 WHERE id=?2", params![account.id, task.id]).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", page)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    handle.await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.mail_account, saved.mail_message_id, saved.mail_subject), (Some(account.id), None, None));
}

fn legacy_task() -> (tempfile::TempDir, Store, Account, i64, String) {
    let (dir, store, account, list) = setup(true);
    let task = linked_task(&store, list);
    let other = second_account(&store);
    store.set_account_scopes(&other, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    store.db.execute("UPDATE tasks SET mail_account=?1,mail_message_id='<one+two>',mail_subject='Private subject' WHERE id=?2",
        params![other, task.id]).unwrap();
    store.db.execute("UPDATE task_lists SET pulled_through='2026-11-10T00:00:00Z' WHERE id=?1", [list]).unwrap();
    store.db.pragma_update(None, "user_version", 23).unwrap();
    drop(store);
    let store = Store::open(dir.path().join("fixture.db")).unwrap();

    (dir, store, account, list, other)
}

fn legacy_page(notes: &str, etag: Option<&str>) -> String {
    json!({"items": [{"id": "task", "title": "Mail", "notes": notes,
        "updated": "2026-11-09T00:00:00Z", "etag": etag}]}).to_string()
}

#[tokio::test]
async fn cleanup_conflict_preserves_both_list_cursors() {
    let (_dir, mut store, account, list, other) = legacy_task();
    let link = mail_link(&other, "<one+two>", Some("Private subject"));
    let mut page: Value = serde_json::from_str(&legacy_page(link.as_str(), Some("v1"))).unwrap();
    page["items"].as_array_mut().unwrap().push(json!({"id": "next", "updated": "2026-11-09T01:00:00Z"}));
    let lists = r#"{"items":[{"id":"work","title":"Work"},{"id":"later","title":"Later"}]}"#;
    let later = r#"{"items":[{"id":"last","updated":"2026-11-09T02:00:00Z"}]}"#;
    let (url, handle) = server(vec![("200 OK", lists), ("200 OK", &page.to_string()),
        ("412 Precondition Failed", "{}"), ("200 OK", later)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(handle.await.unwrap()[2].starts_with("PATCH "));
    assert_eq!(store.tasks(list, true).unwrap().len(), 2);
    let lists = store.google_lists(&account.id).unwrap();
    for (list, hour) in lists.iter().zip([1, 2]) {
        assert_eq!(list.cursor.as_deref().and_then(timestamp), timestamp(&format!("2026-11-09T0{hour}:00:00Z")));
    }
    assert_eq!(lists.len(), 2);
}

#[tokio::test]
async fn cleanup_requires_an_etag() {
    let (_dir, mut store, account, list, other) = legacy_task();
    let link = mail_link(&other, "<one+two>", Some("Private subject"));
    let page = legacy_page(link.as_str(), None);
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &page),
        ("200 OK", LIST), ("200 OK", &page)]).await;
    for _ in 0..2 { sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap(); }
    assert!(handle.await.unwrap().iter().all(|r| r.starts_with("GET ")));
    assert_eq!(store.tasks(list, true).unwrap()[0].notes, link.as_str());
}

#[tokio::test]
async fn cleanup_leaves_an_identical_user_link_on_a_later_pull() {
    let (_dir, mut store, account, list, other) = legacy_task();
    let link = mail_link(&other, "<one+two>", Some("Private subject"));
    let page = legacy_page(link.as_str(), Some("v1"));
    let later = legacy_page(link.as_str(), Some("v3"));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &page), ("200 OK", TASK),
        ("200 OK", LIST), ("200 OK", &later), ("200 OK", LIST), ("200 OK", EMPTY)]).await;
    for _ in 0..3 { sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap(); }
    assert_eq!(handle.await.unwrap().iter().filter(|r| r.starts_with("PATCH ")).count(), 1);
    assert_eq!(store.tasks(list, true).unwrap()[0].notes, link.as_str());
}

#[tokio::test]
async fn cleanup_preserves_trailing_carriage_return_and_saves_patch_version() {
    let (_dir, mut store, account, list, other) = legacy_task();
    let link = mail_link(&other, "<one+two>", Some("Private subject"));
    let page = legacy_page(&format!("memo\r\n{link}"), Some("v1"));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &page), ("200 OK", TASK)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    let (_, body) = requests[2].split_once("\r\n\r\n").unwrap();
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), json!({"notes": "memo\r"}));
    assert_eq!(store.tasks(list, true).unwrap()[0].notes, "memo\r");
    assert_eq!(store.google_lists(&account.id).unwrap()[0].cursor.as_deref().and_then(timestamp), timestamp("2026-11-09T00:00:00Z"));
    let version = store.db.query_row("SELECT etag,remote_updated FROM tasks WHERE remote_id='task'", [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
    assert_eq!(version, ("t2".into(), "2026-11-09T09:00:00Z".into()));
}

#[tokio::test]
async fn cleanup_matches_parsed_fields_and_keeps_other_links_as_text() {
    let (_dir, mut store, account, list, other) = legacy_task();
    let before = format!("Edited remotely\nLAGOM://mail?account={other}&message-id=%3Cone%2Btwo%3E");
    let after = "LAGOM://mail?account=other&message-id=keep\n ";
    let link = format!("  LAGOM://mail?message-id=%3cone%2btwo%3e&subject=Older&account={other}  ");
    let clean = format!("{before}\n{after}");
    let old = legacy_page(&format!("{before}\n{link}\n{after}"), Some("\"v1\""));
    let cleaned = legacy_page(&clean, Some("\"v2\""));
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", &old), ("200 OK", TASK),
        ("200 OK", LIST), ("200 OK", &cleaned)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(!requests[1].contains("updatedMin="));
    assert!(requests[2].starts_with("PATCH /lists/work/tasks/task "));
    assert!(requests[2].to_lowercase().contains("if-match: \"v1\""));
    let (_, body) = requests[2].split_once("\r\n\r\n").unwrap();
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), json!({"notes": clean}));
    assert!(requests[4].contains("updatedMin="));
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.notes, saved.mail_account, saved.mail_message_id), (clean, Some(other), Some("<one+two>".into())));
    assert_eq!(store.task_lists().unwrap()[0].account.as_ref(), Some(&account.id));
}

#[tokio::test]
async fn a_foreign_mail_task_does_not_disown_a_google_list() {
    let (_dir, mut store, account, list) = setup(true);
    let other = second_account(&store);
    store.set_account_scopes(&other, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    let task = linked_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account=?2,mail_message_id='foreign' WHERE id=?1",
        params![task.id, other]).unwrap();
    store.add_task(list, "New task", "", None).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", r#"{"id":"new"}"#), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("POST /lists/work/tasks ") && requests[1].contains("New task"));
    assert_eq!(store.task_lists().unwrap()[0].account.as_ref(), Some(&account.id));
}

#[tokio::test]
async fn pulled_mail_task_from_another_install_still_pushes_edits() {
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    // A link pulled from Google names the account by another install's UUID.
    store.db.execute("UPDATE tasks SET mail_account='another-install',mail_message_id='<own@example.test>' WHERE id=?1", [task.id]).unwrap();
    store.rename_task(task.id, "Edited elsewhere").unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", TASK), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("PATCH /lists/work/tasks/task "));
    assert!(requests[1].contains("account=another-install"), "the other install keeps its link");
    assert!(!store.tasks(list, true).unwrap()[0].dirty);

    // A move to another of this account's lists clears remote_id; the task must still go up.
    let other = store.add_task_list("Other").unwrap().id;
    store.db.execute("UPDATE task_lists SET account=?2,remote_id='other',dirty=0 WHERE id=?1", params![other, account.id]).unwrap();
    store.move_task(task.id, other, 0).unwrap();
    assert!(store.pending_google_tasks(other, &account.id).unwrap().iter().any(|t| t.0.id == task.id && !t.3));
}

#[tokio::test]
async fn older_copy_of_another_accounts_mail_is_not_put_back() {
    let (_dir, mut store, account, list) = setup(true);
    let (imap, smtp) = crate::presets::servers("work@gmail.com").unwrap();
    let work = Account::new("work@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&work).unwrap();
    let task = linked_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account=?2,mail_message_id='<work@example.test>' WHERE id=?1", params![task.id, work.id]).unwrap();
    store.set_done(task.id, true).unwrap();
    let (url, handle) = server(vec![("200 OK", LIST), ("404 Not Found", "{}"), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests[1].starts_with("PATCH ") && !requests[1].contains("lagom://mail"));
    assert!(!requests.iter().any(|r| r.starts_with("POST ")));
    assert!(store.tasks(list, true).unwrap()[0].remote_id.is_none());
}

#[test]
fn own_mail_task_before_tasks_consent_keeps_the_list_syncable() {
    let (_dir, store, account, list) = setup(false);
    store.set_account_scopes(&account.id, "").unwrap();
    let mail = crate::store::MessageSummary { account: account.id.clone(), subject: "Own subject".into(), ..Default::default() };
    assert_eq!(store.task_from_mail(list, &mail).unwrap().list, list);
    store.set_account_scopes(&account.id, oauth::GOOGLE_TASKS_SCOPE).unwrap();
    store.link_google_lists(&account.id, &[]).unwrap();
    assert_eq!(store.task_lists().unwrap().iter().find(|l| l.id == list).unwrap().account.as_deref(), Some(account.id.as_str()));
}

#[tokio::test]
async fn removed_link_from_another_install_stays_removed() {
    let (_dir, mut store, account, list) = setup(true);
    let task = linked_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account='another-install',mail_message_id='<own@example.test>' WHERE id=?1", [task.id]).unwrap();
    // Google now has the task without its link: the person removed it there.
    let page = r#"{"items":[{"id":"task","title":"Local title","notes":"Local notes","status":"needsAction","updated":"2026-11-09T09:00:00.000Z"}]}"#;
    let (url, _handle) = server(vec![("200 OK", LIST), ("200 OK", page)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(store.tasks(list, true).unwrap()[0].mail_message_id.is_none());
}

fn local_fields(task: &Task) -> Fields { fields(&task.title, &task.notes, task.due.as_deref(), task.done_at) }
/// `linked_task` after a sync: Google and lagom agree on its fields.
fn synced_task(store: &Store, list: i64) -> Task {
    let task = linked_task(store, list);
    store.db.execute("UPDATE tasks SET synced=?2 WHERE id=?1", params![task.id, text(&local_fields(&task))]).unwrap();
    task
}
fn body(request: &str) -> Value { serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap() }

#[tokio::test]
async fn a_change_sends_only_its_fields_and_takes_the_rest_from_the_answer() {
    let (_dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.set_done(task.id, true).unwrap();
    let answer = r#"{"id":"task","title":"Local title","notes":"Note from the phone","due":"2026-12-30T00:00:00.000Z","status":"completed","completed":"2026-12-27T09:00:00Z","etag":"t2","updated":"2026-12-27T09:00:00Z"}"#;
    let renamed = answer.replace("Local title", "Renamed");
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY), ("200 OK", LIST), ("200 OK", &renamed), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.notes.as_str(), saved.due.as_deref()), ("Note from the phone", Some("2026-12-30")));
    assert!(saved.done_at.is_some() && !saved.dirty);
    // The answer is what both sides now have, so the next change sends only its own field too.
    store.rename_task(task.id, "Renamed").unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let requests = handle.await.unwrap();
    let sent = body(&requests[1]);
    assert_eq!((sent["status"].as_str(), sent.as_object().unwrap().len()), (Some("completed"), 2), "{sent}");
    assert_eq!(body(&requests[4]), json!({"title": "Renamed"}));
}

#[tokio::test]
async fn a_reordered_task_takes_an_edit_from_another_device() {
    let (_dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.move_task(task.id, list, 3).unwrap();
    let answer = r#"{"id":"task","title":"Local title","notes":"Note from the phone","status":"needsAction","etag":"t2","updated":"2026-12-27T09:00:00Z"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.notes.as_str(), saved.dirty), ("Note from the phone", false));
    assert!(handle.await.unwrap()[1].starts_with("GET /lists/work/tasks/task "));
}

#[tokio::test]
async fn an_edit_made_during_the_request_stays_and_goes_up_next() {
    let (dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.set_done(task.id, true).unwrap();
    let answer = r#"{"id":"task","title":"Title from the phone","notes":"Note from the phone","status":"completed","completed":"2026-12-27T09:00:00Z"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY), ("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    let other = Store::open(dir.path().join("fixture.db")).unwrap();
    let mut calls = 0;
    sync_tasks_with(&mut store, &account.id, &url, |_| {
        calls += 1;
        // The third request is the PATCH, whose body is already made.
        if calls == 3 { other.update_task(task.id, "Local title", "Typed meanwhile", None).unwrap(); }
        std::future::ready(Ok(Zeroizing::new("fixture".to_string())))
    }).await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.title.as_str(), saved.notes.as_str(), saved.dirty), ("Title from the phone", "Typed meanwhile", true));
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(body(&handle.await.unwrap()[4]), json!({"notes": "Typed meanwhile"}));
}

#[tokio::test]
async fn a_task_gone_from_google_is_made_again_whole_and_a_short_answer_erases_nothing() {
    for (first, second) in [(("404 Not Found", "{}"), Some(("200 OK", TASK))), (("200 OK", TASK), None)] {
        let (_dir, mut store, account, list) = setup(true);
        let task = synced_task(&store, list);
        store.set_done(task.id, true).unwrap();
        let (url, handle) = server([("200 OK", LIST), first].into_iter().chain(second).chain([("200 OK", EMPTY)]).collect()).await;
        sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
        assert_eq!(store.tasks(list, true).unwrap()[0].notes, "Local notes");
        let requests = handle.await.unwrap();
        if second.is_some() { assert_eq!(body(&requests[2])["notes"], "Local notes"); }
    }
}

#[test]
fn v29_migration_trusts_only_the_fields_google_has() {
    let (dir, store, _account, list) = setup(true);
    let clean = linked_task(&store, list);
    let waiting = store.add_task(list, "Waiting", "", None).unwrap();
    store.db.execute("UPDATE tasks SET remote_id='waiting' WHERE id=?1", [waiting.id]).unwrap();
    store.db.execute_batch("ALTER TABLE tasks DROP COLUMN synced; PRAGMA user_version=29").unwrap();
    drop(store);
    let store = Store::open(dir.path().join("fixture.db")).unwrap();
    let synced = |id: i64| store.db.query_row("SELECT synced FROM tasks WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0)).unwrap();
    assert!(serde_json::from_str::<Fields>(&synced(clean.id).unwrap()).unwrap() == local_fields(&clean));
    assert_eq!(synced(waiting.id), None);
    assert!(store.tasks(list, true).unwrap().iter().any(|t| t.id == waiting.id && t.dirty));
}

#[tokio::test]
async fn a_change_taken_back_after_a_lost_answer_is_sent() {
    let (_dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.set_done(task.id, true).unwrap();
    let answer = r#"{"id":"task","title":"Local title","notes":"Local notes","status":"needsAction"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("503 Lost", "{}"), ("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    assert!(sync_tasks_with(&mut store, &account.id, &url, token).await.is_err());
    store.set_done(task.id, false).unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert!(store.tasks(list, true).unwrap()[0].done_at.is_none());
    assert_eq!(body(&handle.await.unwrap()[3]), json!({"status": "needsAction", "completed": null}));
}

#[tokio::test]
async fn the_same_date_in_another_form_is_not_a_change() {
    let (_dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.db.execute("UPDATE tasks SET due='2026-12-30T00:00:00.000Z',synced=json_set(synced,'$.due','2026-12-30') WHERE id=?1", [task.id]).unwrap();
    store.edit_task(task.id, Some("Renamed"), true, Some("2026-12-30".into())).unwrap();
    let answer = r#"{"id":"task","title":"Renamed","notes":"Local notes","due":"2027-01-10T00:00:00.000Z","status":"needsAction"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(store.tasks(list, true).unwrap()[0].due.as_deref(), Some("2027-01-10"));
    assert_eq!(body(&handle.await.unwrap()[1]), json!({"title": "Renamed"}));
}

#[tokio::test]
async fn a_mail_link_removed_on_google_stays_removed_when_the_note_is_edited_meanwhile() {
    let (dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.db.execute("UPDATE tasks SET mail_account=?2,mail_message_id='<mail@example.com>',mail_subject='Subject' WHERE id=?1", params![task.id, account.id]).unwrap();
    store.rename_task(task.id, "Renamed").unwrap();
    let answer = r#"{"id":"task","title":"Renamed","notes":"Local notes","status":"needsAction"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY), ("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    let other = Store::open(dir.path().join("fixture.db")).unwrap();
    let mut calls = 0;
    sync_tasks_with(&mut store, &account.id, &url, |_| {
        calls += 1;
        if calls == 3 { other.update_task(task.id, "Renamed", "Typed meanwhile", None).unwrap(); }
        std::future::ready(Ok(Zeroizing::new("fixture".to_string())))
    }).await.unwrap();
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    assert_eq!(body(&handle.await.unwrap()[4]), json!({"notes": "Typed meanwhile"}));
}

#[tokio::test]
async fn a_task_moved_while_another_waits_is_left_alone() {
    let (dir, mut store, account, list) = setup(true);
    let first = synced_task(&store, list);
    let second = store.add_task(list, "Second", "", Some("2026-12-30T00:00:00.000Z".into())).unwrap();
    store.db.execute("UPDATE tasks SET remote_id='second',remote_list_id='work',synced=?2 WHERE id=?1", params![second.id, text(&local_fields(&second))]).unwrap();
    let elsewhere = store.add_task_list("Elsewhere").unwrap().id;
    store.rename_task(second.id, "Waiting").unwrap();
    store.rename_task(first.id, "Renamed").unwrap();
    let answer = r#"{"id":"task","title":"Renamed","notes":"Local notes","status":"needsAction"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    let other = Store::open(dir.path().join("fixture.db")).unwrap();
    let mut calls = 0;
    // Only the first task is sent; the list "Elsewhere" is not this account's.
    store.db.execute("UPDATE task_lists SET account=NULL,detached=1 WHERE id=?1", [elsewhere]).unwrap();
    sync_tasks_with(&mut store, &account.id, &url, |_| {
        calls += 1;
        if calls == 3 {
            other.rename_task(second.id, "Newer").unwrap();
            other.move_task(second.id, elsewhere, 0).unwrap();
        }
        std::future::ready(Ok(Zeroizing::new("fixture".to_string())))
    }).await.unwrap();
    let requests = handle.await.unwrap();
    assert!(requests.iter().all(|r| !r.contains("/tasks/second")));
    let synced: String = store.db.query_row("SELECT synced FROM tasks WHERE id=?1", [second.id], |r| r.get(0)).unwrap();
    assert_eq!(synced, text(&local_fields(&second)));
    assert_eq!(store.tasks(elsewhere, true).unwrap()[0].title, "Newer");
}

#[tokio::test]
async fn an_unchanged_date_keeps_its_form() {
    let (_dir, mut store, account, list) = setup(true);
    let task = synced_task(&store, list);
    store.db.execute("UPDATE tasks SET due='2026-12-30T00:00:00.000Z',synced=json_set(synced,'$.due','2026-12-30') WHERE id=?1", [task.id]).unwrap();
    store.rename_task(task.id, "Renamed").unwrap();
    let answer = r#"{"id":"task","title":"Renamed","notes":"Note from the phone","due":"2026-12-30T00:00:00.000Z","status":"needsAction"}"#;
    let (url, handle) = server(vec![("200 OK", LIST), ("200 OK", answer), ("200 OK", EMPTY)]).await;
    sync_tasks_with(&mut store, &account.id, &url, token).await.unwrap();
    handle.await.unwrap();
    let saved = store.tasks(list, true).unwrap().remove(0);
    assert_eq!((saved.notes.as_str(), saved.due.as_deref()), ("Note from the phone", Some("2026-12-30T00:00:00.000Z")));
}
