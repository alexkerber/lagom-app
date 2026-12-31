use super::*;
use lagom_core::store::{Message, MessageSummary};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// A guard against a hung fake server, not a speed check: Windows CI runners took over 10 s now and then.
const HANG: std::time::Duration = std::time::Duration::from_secs(30);

#[path = "../../lagom-core/tests/support/memory_secrets.rs"]
pub(crate) mod memory_secrets;
fn fixture() -> (tempfile::TempDir, Arc<LagomCore>) {
    memory_secrets::install();
    let dir = tempfile::tempdir().unwrap();
    let core = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    (dir, core)
}
fn fixture_account(store: &Store, email: &str, port: u16) -> Account {
    let server = ServerConfig { host: "127.0.0.1".into(), port, username: email.into(), security: Security::Plain };
    let a = Account::new(email.into(), server.clone(), server).unwrap();
    a.set_password("fixture").unwrap();
    store.save_account(&a).unwrap();
    a
}
fn mail(store: &mut Store, a: &Account, uid: u32, date: i64) -> i64 {
    let folder = store.save_folder(&a.id, "INBOX", None, FolderRole::Inbox).unwrap();
    store.reset_uidvalidity(folder, 7).unwrap();
    store.save_message(&Message { summary: MessageSummary { account: a.id.clone(), folder, uid, date,
        from_address: "sender@example.test".into(), subject: "Hello".into(), message_id: format!("m{uid}@example.test"),
        thread_refs: "root@example.test".into(), has_attachments: true, ..Default::default() },
        body_text: "line one\nline two".into(), body_html: Some("<p>Hello</p>".into()) }).unwrap()
}

#[tokio::test]
async fn contacts_are_refreshed_per_account_and_removed_with_the_account() {
    let (dir, core) = fixture();
    let (a, b) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        mail(&mut s, &a, 1, now());
        (a, b)
    };
    assert!(core.suggest_contacts(a.id.clone(), "sen".into()).is_empty());
    core.refresh_contacts(a.id.clone()).await.unwrap();
    let expected = vec![ContactSuggestion { name: String::new(), address: "sender@example.test".into(), recipient: "sender@example.test".into() }];
    assert_eq!(core.suggest_contacts(a.id.clone(), "sen".into()), expected);
    assert!(core.suggest_contacts(b.id.clone(), "sen".into()).is_empty());
    core.refresh_contacts(b.id.clone()).await.unwrap();
    assert!(core.suggest_contacts(b.id, "sen".into()).is_empty());
    let reopened = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    assert_eq!(reopened.suggest_contacts(a.id.clone(), "sen".into()), expected);
    core.stores.local.lock().unwrap().delete_account(&a.id).unwrap();
    assert!(core.refresh_contacts(a.id.clone()).await.is_err());
    // Restore the fixture to exercise successful removal and eviction on both handles.
    core.stores.local.lock().unwrap().save_account(&a).unwrap();
    core.refresh_contacts(a.id.clone()).await.unwrap();
    assert!(core.suggest_contacts(a.id.clone(), "sen".into()).is_empty());
    mail(&mut core.stores.local.lock().unwrap(), &a, 1, now());
    core.refresh_contacts(a.id.clone()).await.unwrap();
    core.remove_account(a.id.clone()).await.unwrap();
    assert!(reopened.suggest_contacts(a.id, "sen".into()).is_empty());
}

#[tokio::test]
async fn unified_pages_snooze_details_and_account_removal() {
    let (dir, core) = fixture();
    let (a, b, first, second, third) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        let first = mail(&mut s, &a, 1, 20);
        let second = mail(&mut s, &b, 1, 30);
        let third = mail(&mut s, &a, 2, 30);
        (a, b, first, second, third)
    };
    assert_eq!(core.inbox(2, 0).await.unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [third, second]);
    assert!(core.inbox(2, 2).await.unwrap().is_empty());
    assert_eq!(core.inbox(1, 1).await.unwrap()[0].id, second);
    assert_eq!(core.inbox(1, 0).await.unwrap()[0].message_ids, [third, first]);
    assert!(core.inbox(501, 0).await.is_err());
    assert!(core.inbox(0, 0).await.unwrap().is_empty());
    assert_eq!(core.mailbox(Some(b.id.clone()), Mailbox::Inbox, 20, 0).await.unwrap().len(), 1);
    assert!(core.later(vec![first, -1], now() + 100).await.is_err());
    assert_eq!(core.inbox(20, 0).await.unwrap().len(), 2);
    core.later(vec![third], now() + 100).await.unwrap();
    assert_eq!(core.mailbox(None, Mailbox::Later, 20, 0).await.unwrap()[0].id, third);
    assert_eq!(core.inbox(20, 0).await.unwrap()[0].id, second);
    core.stores.local.lock().unwrap().snooze(third, Some(now() - 1)).unwrap();
    assert_eq!(core.inbox(20, 0).await.unwrap()[0].id, third);
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("INSERT INTO attachments VALUES (?1,'2','fixture.txt','text/plain',8,'base64')", [first]).unwrap();
    let message = core.message(first).await.unwrap();
    assert_eq!(message.attachments[0].filename, "fixture.txt");
    assert_eq!(message.attachments[0].size, 8);
    assert_eq!(message.text_body, "line one\nline two");
    assert_eq!(message.html_body.as_deref(), Some("<p>Hello</p>"));
    assert!(message.row.unread);
    assert!(core.message(-1).await.unwrap_err().to_string().contains("no longer here"));
    core.remove_account(a.id.clone()).await.unwrap();
    assert_eq!(core.accounts().await.unwrap()[0].id, b.id);
    assert_eq!(core.inbox(20, 0).await.unwrap().len(), 1);
    assert!(a.password().is_err());
}

#[tokio::test]
async fn replies_queue_markdown_durably_without_network_or_cross_account_sends() {
    let (dir, core) = fixture();
    let (a, b, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        let id = mail(&mut s, &a, 1, 1);
        (a, b, id)
    };
    let reply = core.reply_draft(id).await.unwrap();
    assert_eq!(reply.account, a.id);
    assert_eq!(reply.subject, "Re: Hello");
    let quoted = reply.quoted.clone().unwrap();
    assert!(quoted.text.ends_with("> line two") && quoted.html.contains("<p>Hello</p>") && !reply.body.contains("> line two"));
    // The quote is saved, reopened and sent with the draft.
    let draft_id = "<quoted@example.test>".to_string();
    core.save_draft(draft_id.clone(), a.id.clone(), "sender@example.test".into(), "".into(), "".into(), reply.subject.clone(),
        "Thanks".into(), Some(id), vec![], reply.quoted.clone()).await.unwrap();
    assert_eq!(core.local_draft(draft_id.clone()).await.unwrap().quoted, Some(quoted.clone()));
    let queued = core.send_draft(draft_id.clone()).await.unwrap();
    let pending = core.stores.local.lock().unwrap().pending(&queued).unwrap();
    assert_eq!(pending.mail.quoted, Some(quoted.clone().into()));
    let sent = lagom_core::mime::parse(&pending.raw).unwrap();
    assert!(sent.body_text.replace("\r\n", "\n").starts_with("Thanks\n\n> On "));
    assert!(sent.body_html.unwrap().contains("<blockquote type=\"cite\" style=\"margin:0 0 0 .8ex;border-left:1px solid #ccc;padding-left:1ex\"><p>Hello</p></blockquote>"));
    assert!(core.undo_send(queued).await.unwrap());
    // Removing the quote: a save without it.
    core.save_draft(draft_id.clone(), a.id.clone(), "".into(), "".into(), "".into(), "".into(), "Thanks".into(), Some(id), vec![], None).await.unwrap();
    assert_eq!(core.local_draft(draft_id).await.unwrap().quoted, None);
    assert!(core.send(b.id, vec![reply.to.clone()], vec![], reply.subject.clone(), "body".into(), Some(id), vec![]).await.is_err());
    assert!(core.send(a.id.clone(), vec!["invalid".into()], vec![], "subject".into(), "body".into(), None, vec![]).await.is_err());
    let queued = core.send(a.id.clone(), vec![reply.to], vec![], reply.subject, "**bold**".into(), Some(id), vec![]).await.unwrap();
    let s = core.stores.local.lock().unwrap();
    let pending = s.pending(&queued).unwrap();
    assert_eq!(pending.mail.in_reply_to.as_deref(), Some("<m1@example.test>"));
    assert_eq!(pending.mail.references, ["<root@example.test>", "<m1@example.test>"]);
    assert!(String::from_utf8_lossy(&pending.raw).contains("<strong>bold</strong>"));
    assert!(s.claim_send(&queued, i64::MAX).unwrap());
    drop(s);
    let same = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    assert!(Arc::ptr_eq(&same.stores, &core.stores));
    assert!(same.send_failures().await.unwrap().is_empty(), "reopening must not recover an active send");
    drop(same); drop(core);
    let reopened = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    assert!(reopened.send_failures().await.unwrap()[0].message.contains("uncertain"));
    assert!(reopened.stores.local.lock().unwrap().due_outbox(&a.id, i64::MAX).unwrap().is_empty());
}

#[tokio::test]
async fn imap_fixture_sync_and_rejected_flags_preserve_confirmed_state() {
    // SQLite migrations are setup, not part of the protocol hang guard.
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let a = fixture_account(&core.stores.local.lock().unwrap(), "fixture@example.test", listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let mut flags = 0;
            for _ in 0..3 {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                loop {
                    let mut line = String::new();
                    if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let data = if cmd.starts_with("LOGIN ") { String::new() }
                    else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n".into() }
                    else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n".into() }
                    else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into() }
                    else if cmd == "UID SEARCH ALL" { "* SEARCH 1\r\n".into() }
                    else if cmd.contains("BODYSTRUCTURE") {
                        let header = "From: Sender <sender@example.test>\r\nSubject: Fixture\r\nMessage-ID: <fixture@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                        format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                    } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                    else if cmd == "UID FETCH 1 (UID FLAGS)" { "* 1 FETCH (UID 1 FLAGS ())\r\n".into() }
                    else if cmd.starts_with("UID STORE 1 ") {
                        flags += 1;
                        if flags == 2 {
                            socket.get_mut().write_all(format!("{tag} NO refused\r\n").as_bytes()).await.unwrap();
                            continue;
                        }
                        assert_eq!(cmd, "UID STORE 1 +FLAGS.SILENT (\\Seen)");
                        String::new()
                    } else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                    else { panic!("unexpected command {cmd}"); };
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
            }
            assert_eq!(flags, 2);
        });
        core.sync(a.id).await.unwrap();
        let row = core.inbox(10, 0).await.unwrap().remove(0);
        assert_eq!(row.sender_name, "Sender");
        assert_eq!(core.message(row.id).await.unwrap().text_body, "body");
        core.mark_read(row.id, true).await.unwrap();
        assert!(!core.message(row.id).await.unwrap().row.unread);
        assert!(core.mark_read(row.id, false).await.is_err());
        assert!(!core.message(row.id).await.unwrap().row.unread);
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn folder_failure_keeps_inbox_first_and_reconnects_for_remaining_folders() {
    struct Progress(tokio::sync::mpsc::UnboundedSender<bool>);
    impl SyncProgress for Progress {
        fn inbox_synced(&self, complete: bool) { self.0.send(complete).unwrap(); }
        fn planner_failed(&self, reason: String) { panic!("unexpected planner error: {reason}"); }
    }
    for all in [false, true] {
        // Each independent fixture gets a protocol budget after its SQLite migrations.
        let (_dir, core) = fixture();
        tokio::time::timeout(HANG, async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let a = fixture_account(&core.stores.local.lock().unwrap(), "fixture@example.test", listener.local_addr().unwrap().port());
            let (ready, mut progress) = tokio::sync::mpsc::unbounded_channel::<bool>();
            let reader = core.clone();
            let server = tokio::spawn(async move {
                let mut selected = Vec::new();
                for connection in 0..2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = BufReader::new(socket);
                    socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                    let mut failed = false;
                    loop {
                        let mut line = String::new();
                        if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                        assert!(!failed, "a failed session must be dropped without another command");
                        let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                        let data = if cmd.starts_with("LOGIN ") { String::new() }
                        else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n".into() }
                        else if cmd.starts_with("LIST ") {
                            "* LIST (\\Archive) NIL \"Archive\"\r\n* LIST () NIL \"INBOX\"\r\n* LIST (\\Sent) NIL \"Sent\"\r\n".into()
                        } else if let Some(name) = cmd.strip_prefix("SELECT ") {
                            selected.push((connection, name.to_owned()));
                            if name == "\"Archive\"" {
                                if all {
                                    assert!(progress.try_recv().expect("Inbox unlocked before Archive"));
                                    assert_eq!(reader.inbox(10, 0).await.unwrap().len(), 1);
                                }
                                failed = true;
                                socket.get_mut().write_all(format!("{tag} NO refused\r\n").as_bytes()).await.unwrap();
                                continue;
                            }
                            "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into()
                        } else if cmd == "UID SEARCH ALL" { "* SEARCH 1\r\n".into() }
                        else if cmd.contains("BODYSTRUCTURE") {
                            let header = "From: sender@example.test\r\nSubject: Fixture\r\nMessage-ID: <fixture@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                            format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                        } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                        else if cmd == "UID FETCH 1 (UID FLAGS)" {
                            if all && selected.last().is_some_and(|(_, name)| name == "\"INBOX\"") {
                                assert!(!progress.try_recv().expect("first committed Inbox row before flag reconciliation"));
                                assert_eq!(reader.inbox(10, 0).await.unwrap().len(), 1);
                            }
                            "* 1 FETCH (UID 1 FLAGS ())\r\n".into()
                        }
                        else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                        else { panic!("unexpected command {cmd}"); };
                        socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                        if cmd == "LOGOUT" { break; }
                    }
                }
                selected
            });
            let result = if all { core.sync_all_with_progress(Some(Box::new(Progress(ready)))).await } else { core.sync(a.id.clone()).await };
            assert!(result.unwrap_err().to_string().contains("Archive"));
            let inbox = core.inbox(10, 0).await.unwrap();
            assert_eq!(inbox.len(), 1, "Archive failure must not prevent incoming mail");
            assert_eq!(core.message(inbox[0].id).await.unwrap().text_body, "body");
            assert_eq!(core.mailbox(Some(a.id), Mailbox::Sent, 10, 0).await.unwrap().len(), 1);
            assert_eq!(server.await.unwrap(), [(0, "\"INBOX\"".into()), (0, "\"Archive\"".into()), (1, "\"Sent\"".into())]);
        }).await.unwrap();
    }
}

#[test]
fn local_later_is_tomorrow_at_eight() {
    use chrono::{Local, TimeZone, Timelike};
    let (_dir, core) = fixture();
    let choices = core.later_choices();
    assert_eq!(choices.len(), 3);
    assert_eq!(choices[1].label, "Later: tomorrow 08:00");
    let timestamp = choices[1].until_unix;
    let next = Local.timestamp_opt(timestamp, 0).unwrap();
    assert_eq!(next.date_naive(), Local::now().date_naive().succ_opt().unwrap());
    assert_eq!((next.hour(), next.minute(), next.second()), (8, 0, 0));
}

#[test]
fn html_privacy_and_recipients_share_core_policy() {
    let html = "<LINK rel=preconnect href='https://tracker.example'><img src='https://tracker.example/pixel'><script>fetch('/secret')</script><iframe srcdoc='&lt;link rel=preconnect href=https://tracker.example&gt;'></iframe><object data='https://tracker.example'></object><embed src='https://tracker.example'><frame src='https://tracker.example'>";
    for dark in [false, true] {
        let document = mail_document(html.into(), dark, 42, false);
        assert!(document.contains("default-src 'none'; img-src data: lagom-cid:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"));
        assert!(document.find("Content-Security-Policy").unwrap() < document.find("<img").unwrap());
        assert!(document.contains("<x-LINK"));
        assert!(!document.contains("<LINK"));
        for tag in ["iframe", "object", "embed", "frame"] {
            assert!(document.contains(&format!("<x-{tag}")));
            assert!(!document.contains(&format!("<{tag}")));
            assert!(!document.contains(&format!("</{tag}")));
        }
        assert!(document.contains("system-ui,-apple-system,sans-serif"));
    }
    assert_eq!(split_recipients("\"Example, Sender\" <sender@example.test>, next@example.test".into()), ["\"Example, Sender\" <sender@example.test>", "next@example.test"]);
    assert_eq!(parse_mailto("mailto:a@example.test?cc=b@example.test&subject=Hi".into()), Some(Mailto { to: vec!["a@example.test".into()],
        cc: vec!["b@example.test".into()], bcc: vec![], subject: "Hi".into(), body: String::new() }));
    assert_eq!(parse_mailto("https://example.test".into()), None);
}

#[tokio::test]
async fn done_and_delete_move_through_imap_without_crossing_accounts() {
    // SQLite migrations are setup, not part of the protocol hang guard.
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, other, id, untouched) = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "moving@example.test", listener.local_addr().unwrap().port());
            let other = fixture_account(&s, "other@example.test", 1);
            let id = mail(&mut s, &a, 1, 1);
            let untouched = mail(&mut s, &other, 1, 1);
            (a, other, id, untouched)
        };
        let server = tokio::spawn(async move {
            let mut location = "INBOX".to_string();
            for destination in ["Archive", "Trash"] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                let mut selected = String::new();
                let mut moved = false;
                loop {
                    let mut line = String::new();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let data = if cmd.starts_with("LOGIN ") { String::new() }
                    else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1 MOVE\r\n".into() }
                    else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n* LIST (\\Archive) NIL \"Archive\"\r\n* LIST (\\Trash) NIL \"Trash\"\r\n".into() }
                    else if let Some(name) = cmd.strip_prefix("SELECT ") {
                        selected = name.trim_matches('"').into();
                        "* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into()
                    } else if cmd.starts_with("UID MOVE ") {
                        assert_eq!(cmd, format!("UID MOVE 1 \"{destination}\""));
                        assert_eq!(selected, location);
                        location = destination.into(); moved = true; String::new()
                    } else if cmd == "UID SEARCH ALL" {
                        if selected == location { "* SEARCH 1\r\n".into() } else { "* SEARCH\r\n".into() }
                    } else if cmd.contains("BODYSTRUCTURE") {
                        assert_eq!(selected, location);
                        let header = "From: sender@example.test\r\nSubject: Moved\r\nMessage-ID: <m1@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                        format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                    } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                    else if cmd == "UID FETCH 1 (UID FLAGS)" { "* 1 FETCH (UID 1 FLAGS ())\r\n".into() }
                    else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                    else { panic!("unexpected command {cmd}"); };
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
                assert!(moved);
            }
        });
        core.done(vec![id]).await.unwrap();
        assert_eq!(core.inbox(20, 0).await.unwrap()[0].id, untouched);
        let archived = core.mailbox(Some(a.id.clone()), Mailbox::Done, 20, 0).await.unwrap();
        assert_eq!(archived.len(), 1);
        core.delete(vec![archived[0].id]).await.unwrap();
        assert!(core.mailbox(Some(a.id.clone()), Mailbox::Done, 20, 0).await.unwrap().is_empty());
        let s = core.stores.local.lock().unwrap();
        assert_eq!(s.mailbox_messages(Some(&a.id), Some(FolderRole::Trash), now(), 20, 0).unwrap().len(), 1);
        assert_eq!(s.message_summary(untouched).unwrap().account, other.id);
        drop(s);
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn manual_add_verifies_both_servers_before_saving() {
    // SQLite migrations are setup, not part of the protocol hang guard.
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        for accepted in [false, true] {
            let imap = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let smtp = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let config = |port| MailServer { host: "127.0.0.1".into(), port, username: "fixture@example.test".into(), security: TransportSecurity::Plain };
            let (imap_config, smtp_config) = (config(imap.local_addr().unwrap().port()), config(smtp.local_addr().unwrap().port()));
            let imap_server = tokio::spawn(async move {
                let (socket, _) = imap.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                loop {
                    let mut line = String::new();
                    if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let data = if cmd.starts_with("LOGIN ") { "" }
                    else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                    else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                    else { panic!("unexpected command {cmd}"); };
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
            });
            let smtp_server = tokio::spawn(async move {
                let (socket, _) = smtp.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"220 fixture ESMTP\r\n").await.unwrap();
                loop {
                    let mut line = String::new();
                    if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                    let data = if line.starts_with("EHLO ") { "250-fixture\r\n250 AUTH PLAIN\r\n" }
                    else if line.starts_with("AUTH PLAIN ") { if accepted { "235 authenticated\r\n" } else { "535 rejected\r\n" } }
                    else if line == "NOOP\r\n" { "250 OK\r\n" }
                    else if line == "QUIT\r\n" { "221 bye\r\n" }
                    else { panic!("unexpected SMTP command"); };
                    socket.get_mut().write_all(data.as_bytes()).await.unwrap();
                    if line == "QUIT\r\n" || !accepted && line.starts_with("AUTH ") { break; }
                }
            });
            let result = core.add_account_manual("fixture@example.test".into(), "fixture".into(), imap_config, smtp_config).await;
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(core.accounts().await.unwrap().len(), usize::from(accepted));
            if let Ok(a) = result { assert_eq!(&*account(&core.stores.local.lock().unwrap(), &a.id).unwrap().password().unwrap(), "fixture"); }
            imap_server.await.unwrap(); smtp_server.await.unwrap();
        }
        assert!(core.add_account("not-an-address".into(), "fixture".into()).await.is_err());
        assert!(core.sync("missing-account".into()).await.is_err());
    }).await.unwrap();
}

#[tokio::test]
async fn stalled_sync_keeps_cached_mail_and_durable_enqueue_available() {
    let (dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (a, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "slow@example.test", listener.local_addr().unwrap().port());
        let id = mail(&mut s, &a, 1, 1);
        (a, id)
    };
    let sync = tokio::spawn({ let core = core.clone(); async move { core.sync_all().await } });
    let (socket, _) = listener.accept().await.unwrap();
    // The stall never ends, so a generous bound still proves local work does not wait; Windows CI is slow.
    let local = tokio::time::timeout(HANG, async {
        let same = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
        assert_eq!(same.message(id).await.unwrap().text_body, "line one\nline two");
        assert_eq!(same.mailbox(Some(a.id.clone()), Mailbox::Inbox, 100, 0).await.unwrap()[0].id, id);
        assert!(same.mailbox(None, Mailbox::Done, 100, 0).await.unwrap().is_empty());
        let queued = same.send(a.id.clone(), vec!["to@example.test".into()], vec![], "Queued".into(), "body".into(), None, vec![]).await.unwrap();
        let disk = Store::open(dir.path().join("lagom.sqlite3")).unwrap();
        assert_eq!(disk.pending(&queued).unwrap().mail.subject, "Queued");
    }).await;
    drop(socket);
    assert!(sync.await.unwrap().is_err());
    assert!(local.is_ok(), "cached mail and enqueue waited for the IMAP greeting");
}

#[tokio::test]
async fn done_clears_snooze_when_already_in_archive_but_not_on_failure() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "archived@example.test", listener.local_addr().unwrap().port());
        let id = mail(&mut s, &a, 1, 1);
        let mut message = s.message(id).unwrap();
        s.delete_message(id).unwrap();
        message.summary.folder = s.save_folder(&a.id, "Archive", None, FolderRole::Archive).unwrap();
        s.save_message(&message).unwrap()
    };
    let server = tokio::spawn(async move {
        for accepted in [false, true] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") {
                    if !accepted {
                        socket.get_mut().write_all(format!("{tag} NO refused\r\n").as_bytes()).await.unwrap();
                        break;
                    }
                    ""
                }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                else if cmd.starts_with("LIST ") {
                    "* LIST (\\Archive) NIL \"Archive\"\r\n"
                } else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        }
    });
    let until = now() + 3600;
    core.later(vec![id], until).await.unwrap();
    assert!(core.done(vec![id]).await.is_err());
    assert_eq!(core.mailbox(None, Mailbox::Later, 100, 0).await.unwrap()[0].id, id);
    let changes = core.done(vec![id]).await.unwrap();
    server.await.unwrap();
    assert!(core.mailbox(None, Mailbox::Later, 100, 0).await.unwrap().is_empty());
    assert_eq!(core.mailbox(None, Mailbox::Done, 100, 0).await.unwrap()[0].id, id);
    // Nothing moved, so Undo needs no server: it only brings the snooze back.
    assert_eq!((changes.len(), changes[0].from_folder == changes[0].to_folder, changes[0].snoozed_until), (1, true, Some(until)));
    core.undo(changes).await.unwrap();
    assert_eq!(core.mailbox(None, Mailbox::Later, 100, 0).await.unwrap()[0].id, id);
}

#[tokio::test]
async fn undo_later_restores_the_old_snooze_without_a_server() {
    let (_dir, core) = fixture();
    let (first, second) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "later@example.test", 1);
        (mail(&mut s, &a, 1, 1), mail(&mut s, &a, 2, 2))
    };
    let earlier = now() + 100;
    core.later(vec![second], earlier).await.unwrap();
    let changes = core.later(vec![first, second], now() + 3600).await.unwrap();
    assert_eq!(changes.iter().map(|c| (c.id, c.snoozed_until)).collect::<Vec<_>>(), [(first, None), (second, Some(earlier))]);
    core.undo(changes).await.unwrap();
    assert_eq!(core.inbox(20, 0).await.unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [first]);
    assert_eq!(core.stores.local.lock().unwrap().message_summary(second).unwrap().snoozed_until, Some(earlier));
}

#[tokio::test]
async fn undo_done_moves_the_message_back_to_the_inbox() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, id) = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "undo@example.test", listener.local_addr().unwrap().port());
            let id = mail(&mut s, &a, 1, 1);
            (a, id)
        };
        let server = tokio::spawn(async move {
            let mut location = "INBOX".to_string();
            for destination in ["Archive", "INBOX"] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                let mut selected = String::new();
                let mut moved = false;
                loop {
                    let mut line = String::new();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let data = if cmd.starts_with("LOGIN ") { String::new() }
                    else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1 MOVE\r\n".into() }
                    else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n* LIST (\\Archive) NIL \"Archive\"\r\n".into() }
                    else if let Some(name) = cmd.strip_prefix("SELECT ") {
                        selected = name.trim_matches('"').into();
                        "* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into()
                    } else if cmd.starts_with("UID MOVE ") {
                        assert_eq!(cmd, format!("UID MOVE 1 \"{destination}\""));
                        assert_eq!(selected, location);
                        location = destination.into(); moved = true; String::new()
                    } else if cmd == "UID SEARCH ALL" {
                        if selected == location { "* SEARCH 1\r\n".into() } else { "* SEARCH\r\n".into() }
                    } else if cmd.contains("BODYSTRUCTURE") {
                        let header = "From: sender@example.test\r\nSubject: Moved\r\nMessage-ID: <m1@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                        format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                    } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                    else if cmd == "UID FETCH 1 (UID FLAGS)" { "* 1 FETCH (UID 1 FLAGS ())\r\n".into() }
                    else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                    else { panic!("unexpected command {cmd}"); };
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
                assert!(moved);
            }
        });
        let changes = core.done(vec![id]).await.unwrap();
        assert!(core.inbox(20, 0).await.unwrap().is_empty());
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].id, changes[0].header_id.as_str()), (id, "m1@example.test"));
        assert_ne!(changes[0].from_folder, changes[0].to_folder);
        core.undo(changes).await.unwrap();
        server.await.unwrap();
        let inbox = core.mailbox(Some(a.id.clone()), Mailbox::Inbox, 20, 0).await.unwrap();
        assert_eq!(inbox.len(), 1);
        assert!(core.mailbox(Some(a.id), Mailbox::Done, 20, 0).await.unwrap().is_empty());
    }).await.unwrap();
}

#[tokio::test]
async fn signature_is_per_account_and_starts_new_mail() {
    let (_dir, core) = fixture();
    let (a, b) = {
        let s = core.stores.local.lock().unwrap();
        (fixture_account(&s, "a@example.test", 1), fixture_account(&s, "b@example.test", 1))
    };
    assert_eq!(core.new_mail_body(a.id.clone()).await.unwrap(), "");
    core.set_signature(a.id.clone(), "**Team**\nContact".into(), false).await.unwrap();
    assert_eq!(core.signature(a.id.clone()).await.unwrap(), "**Team**\nContact");
    assert!(!core.signature_html(a.id.clone()).await.unwrap());
    assert_eq!(core.new_mail_body(a.id.clone()).await.unwrap(), "\n\n-- \n**Team**\nContact");
    assert_eq!(core.signature(b.id.clone()).await.unwrap(), "");
    assert!(core.set_signature("missing".into(), "x".into(), false).await.is_err());
    assert!(core.signature_html("missing".into()).await.is_err());
    // HTML mode: Settings keeps the source, new mail starts with its visible text.
    core.set_signature(a.id.clone(), "<b>Team</b><br><a href=\"https://example.test\">Contact</a>".into(), true).await.unwrap();
    assert!(core.signature_html(a.id.clone()).await.unwrap() && !core.signature_html(b.id).await.unwrap());
    assert_eq!(core.signature(a.id.clone()).await.unwrap(), "<b>Team</b><br><a href=\"https://example.test\">Contact</a>");
    assert_eq!(core.new_mail_body(a.id.clone()).await.unwrap(), "\n\n-- \nTeam\nContact");
    let body = format!("Hi{}", core.new_mail_body(a.id.clone()).await.unwrap());
    let queued = core.send(a.id.clone(), vec!["to@example.test".into()], vec![], "Hi".into(), body, None, vec![]).await.unwrap();
    let raw = core.stores.local.lock().unwrap().pending(&queued).unwrap().raw;
    assert!(String::from_utf8_lossy(&raw).contains("overflow:hidden\"><b>Team</b><br>"), "the HTML part carries the signature's HTML");
    core.set_signature(a.id.clone(), "  ".into(), false).await.unwrap();
    assert_eq!(core.new_mail_body(a.id).await.unwrap(), "");
}

#[tokio::test]
async fn next_snooze_uses_earliest_future_deadline_across_accounts() {
    let (_dir, core) = fixture();
    let (first, second) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        (mail(&mut s, &a, 1, 1), mail(&mut s, &b, 1, 2))
    };
    assert_eq!(core.next_snooze().await.unwrap(), None);
    let due = now() + 3600;
    core.later(vec![first], due + 100).await.unwrap();
    core.later(vec![second], due).await.unwrap();
    assert_eq!(core.next_snooze().await.unwrap(), Some(due));
    core.stores.local.lock().unwrap().snooze(second, Some(now() - 1)).unwrap();
    assert_eq!(core.next_snooze().await.unwrap(), Some(due + 100));
    core.stores.local.lock().unwrap().snooze(first, None).unwrap();
    assert_eq!(core.next_snooze().await.unwrap(), None);
}

#[tokio::test]
async fn a_panic_in_one_action_leaves_the_store_usable() {
    let (_dir, core) = fixture();
    for lane in [Lane::Local, Lane::Network, Lane::Own] {
        assert!(core.run_on(lane, |_| -> lagom_core::Result<()> { panic!("action panicked") }).await.is_err());
        assert!(core.run_on(lane, |s| s.accounts()).await.unwrap().is_empty());
    }
    assert!(core.run_sync(|_| -> lagom_core::Result<()> { panic!("action panicked") }).await.is_err());
    assert!(core.run_sync(|s| s.network.blocking_lock().accounts()).await.unwrap().is_empty());
}

#[tokio::test]
async fn reply_all_uses_source_identity_cc_signature_and_thread() {
    let (_dir, core) = fixture();
    let (a, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let mut a = fixture_account(&s, "me@example.test", 1);
        a.imap.username = "alias@example.test".into();
        s.save_account(&a).unwrap();
        s.set_signature(&a.id, "Team").unwrap();
        let id = mail(&mut s, &a, 1, 1);
        let mut message = s.message(id).unwrap();
        message.summary.to = "Me <ME@example.test>, Alias <alias@example.test>, Other <other@example.test>".into();
        message.summary.cc = "other@example.test, Copy <copy@example.test>".into();
        s.save_message(&message).unwrap();
        (a, id)
    };
    let reply = core.compose_draft(id, ComposeKind::ReplyAll).await.unwrap();
    assert_eq!(reply.account, a.id);
    assert_eq!(reply.to, "sender@example.test, Other <other@example.test>");
    assert_eq!(reply.cc, "Copy <copy@example.test>");
    assert_eq!(reply.reply_to, Some(id));
    assert_eq!(reply.body, "\n\n-- \nTeam");
    let quoted = reply.quoted.clone().unwrap();
    assert!(quoted.text.starts_with("> On ") && quoted.text.ends_with("> line one\n> line two"));
    assert!(quoted.html.contains("wrote:</div><blockquote type=\"cite\"") && quoted.html.contains("<p>Hello</p>"));
    assert!(reply.attachments.is_empty());
    {
        // A plain-text original quotes into the body, as before.
        let s = core.stores.local.lock().unwrap();
        let mut message = s.message(id).unwrap();
        message.body_html = None;
        s.save_message(&message).unwrap();
    }
    let plain = core.compose_draft(id, ComposeKind::ReplyAll).await.unwrap();
    assert!(plain.quoted.is_none() && plain.body.starts_with("\n\n-- \nTeam\n\n> On ") && plain.body.ends_with("> line one\n> line two"));
    let queued = core.send(reply.account, split_recipients(reply.to), split_recipients(reply.cc), reply.subject,
        reply.body, reply.reply_to, reply.attachments).await.unwrap();
    let pending = core.stores.local.lock().unwrap().pending(&queued).unwrap();
    assert_eq!(pending.mail.cc, ["Copy <copy@example.test>"]);
    assert_eq!(pending.mail.in_reply_to.as_deref(), Some("<m1@example.test>"));
    assert_eq!(pending.mail.references, ["<root@example.test>", "<m1@example.test>"]);
    for kind in [ComposeKind::Reply, ComposeKind::ReplyAll, ComposeKind::Forward] {
        assert!(core.compose_draft(-1, kind).await.is_err());
    }
}

#[tokio::test]
async fn attachment_returns_cached_decoded_bytes_offline_and_rejects_unknown_sections() {
    let (dir, core) = fixture();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "me@example.test", 1);
        mail(&mut s, &a, 1, 1)
    };
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("INSERT INTO attachments VALUES (?1,'2','fixture.bin','application/octet-stream',8,'base64')", [id]).unwrap();
    db.execute("INSERT INTO attachment_cache VALUES (?1,'2',?2)", rusqlite::params![id, b"\0\xffhi".as_slice()]).unwrap();
    assert_eq!(core.attachment(id, "2".into()).await.unwrap(), b"\0\xffhi");
    for (message, section) in [(id, "3"), (id, "../2"), (-1, "2")] {
        assert!(matches!(core.attachment(message, section.into()).await, Err(MailError::NotFound)));
    }
}

#[tokio::test]
async fn forward_preserves_cached_attachments_offline_and_starts_a_new_thread() {
    let (dir, core) = fixture();
    let (a, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "me@example.test", 1);
        let id = mail(&mut s, &a, 1, 1);
        (a, id)
    };
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("UPDATE messages SET attachments_loaded=1 WHERE id=?1", [id]).unwrap();
    db.execute("INSERT INTO attachments VALUES (?1,'2','fixture.txt','text/plain',4,'base64')", [id]).unwrap();
    db.execute("INSERT INTO attachment_cache VALUES (?1,'2',?2)", rusqlite::params![id, b"file".as_slice()]).unwrap();
    let forward = core.compose_draft(id, ComposeKind::Forward).await.unwrap();
    assert_eq!(forward.account, a.id);
    assert!(forward.to.is_empty() && forward.cc.is_empty());
    assert_eq!(forward.subject, "Fwd: Hello");
    assert!(forward.reply_to.is_none());
    let quoted = forward.quoted.clone().unwrap();
    assert!(quoted.text.contains("> Forwarded message\n> From: ") && quoted.text.ends_with("> line one\n> line two"));
    assert!(quoted.html.starts_with("<div>Forwarded message<br>From: ") && !quoted.html.contains("<blockquote"));
    assert_eq!(forward.attachments.len(), 1);
    assert_eq!(forward.attachments[0].data, b"file");
    let queued = core.send(forward.account, vec!["next@example.test".into()], vec![], forward.subject,
        forward.body, forward.reply_to, forward.attachments).await.unwrap();
    let pending = core.stores.local.lock().unwrap().pending(&queued).unwrap();
    assert!(pending.mail.in_reply_to.is_none() && pending.mail.references.is_empty());
    assert_eq!(pending.mail.attachments[0].filename, "fixture.txt");
    assert_eq!(pending.mail.attachments[0].mime_type, "text/plain");
    assert_eq!(pending.mail.attachments[0].data, b"file");
    assert!(String::from_utf8_lossy(&pending.raw).contains("filename=\"fixture.txt\""));
}

#[tokio::test]
async fn forward_refuses_unknown_or_unavailable_attachments_instead_of_dropping_them() {
    let (dir, core) = fixture();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "me@example.test", 1);
        mail(&mut s, &a, 1, 1)
    };
    assert!(core.compose_draft(id, ComposeKind::Forward).await.unwrap_err().to_string().contains("sync attachments"));
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("UPDATE messages SET attachments_loaded=1 WHERE id=?1", [id]).unwrap();
    assert!(core.compose_draft(id, ComposeKind::Forward).await.unwrap().attachments.is_empty());
    db.execute("INSERT INTO attachments VALUES (?1,'2','fixture.txt','text/plain',4,'base64')", [id]).unwrap();
    assert!(core.compose_draft(id, ComposeKind::Forward).await.is_err());
    assert!(core.stores.local.lock().unwrap().failed_outbox().unwrap().is_empty());
}

#[tokio::test]
async fn attachment_and_forward_fetch_only_missing_parts_and_reuse_the_cache() {
    for attachment_first in [false, true] {
        // SQLite migrations are setup, not part of the protocol hang guard.
        let (dir, core) = fixture();
        tokio::time::timeout(HANG, async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let id = {
                let mut s = core.stores.local.lock().unwrap();
                let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
                mail(&mut s, &a, 1, 1)
            };
            let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
            db.execute("UPDATE messages SET attachments_loaded=1 WHERE id=?1", [id]).unwrap();
            db.execute("INSERT INTO attachments VALUES (?1,'2','cached.txt','text/plain',4,'7bit')", [id]).unwrap();
            db.execute("INSERT INTO attachment_cache VALUES (?1,'2',?2)", rusqlite::params![id, b"file".as_slice()]).unwrap();
            db.execute("INSERT INTO attachments VALUES (?1,'3','data.bin','application/octet-stream',8,'base64')", [id]).unwrap();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                let mut downloads = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let data = if cmd.starts_with("LOGIN ") { "" }
                    else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                    else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n" }
                    else if cmd == "UID FETCH 1 (UID BODY.PEEK[3])" {
                        downloads += 1;
                        "* 1 FETCH (UID 1 BODY[3] {8}\r\nAP9oaQ==)\r\n"
                    } else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                    else { panic!("unexpected command {cmd}"); };
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
                assert_eq!(downloads, 1);
            });
            if attachment_first {
                assert_eq!(core.attachment(id, "3".into()).await.unwrap(), b"\0\xffhi");
            }
            for _ in 0..2 {
                let draft = core.compose_draft(id, ComposeKind::Forward).await.unwrap();
                assert_eq!(draft.attachments.len(), 2);
                assert_eq!(draft.attachments[0].data, b"file");
                assert_eq!(draft.attachments[1].data, b"\0\xffhi");
            }
            assert_eq!(core.attachment(id, "3".into()).await.unwrap(), b"\0\xffhi");
            server.await.unwrap();
        }).await.unwrap();
    }
}

#[tokio::test]
async fn inline_resources_are_scoped_to_the_open_message() {
    use lagom_core::inline::url;
    let (dir, core) = fixture();
    let (first, second) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        (mail(&mut s, &a, 1, 1), mail(&mut s, &b, 1, 2))
    };
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    for (id, bytes) in [(first, b"first".as_slice()), (second, b"second".as_slice())] {
        db.execute("INSERT INTO inline_parts VALUES (?1,'same','image/png',?2)", rusqlite::params![id, bytes]).unwrap();
        db.execute("UPDATE messages SET inline_loaded=1 WHERE id=?1", [id]).unwrap();
        core.load_inline(id).await.unwrap();
        let resource = core.inline_resource(id, url(id, "same", false)).await.unwrap();
        assert_eq!(resource.data, bytes);
        assert_eq!(resource.mime_type, "image/png");
    }
    db.execute("INSERT INTO inline_parts VALUES (?1,'private','image/png',?2)", rusqlite::params![second, b"private".as_slice()]).unwrap();
    for request in [url(second, "same", false), url(first, "private", false), url(second, "private", false), url(first, "missing", false),
        format!("{}?other=1", url(first, "same", false)), "lagom-cid://evil/1/c2FtZQ".into(),
        "file:///1/c2FtZQ".into(), "https://example.test/pixel".into()] {
        assert!(core.inline_resource(first, request).await.is_err());
    }
    assert!(core.inline_resource(-1, url(first, "same", false)).await.is_err());
    assert!(core.load_inline(-1).await.is_err());
    core.stores.local.lock().unwrap().delete_message(first).unwrap();
    assert!(core.inline_resource(first, url(first, "same", false)).await.is_err());
}

#[tokio::test]
async fn inline_resource_reads_only_the_requested_blob() {
    use lagom_core::inline::url;
    let (dir, core) = fixture();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "fixture@example.test", 1);
        mail(&mut s, &a, 1, 1)
    };
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("WITH RECURSIVE ids(n) AS (SELECT 0 UNION ALL SELECT n+1 FROM ids WHERE n<1023)
        INSERT INTO inline_parts SELECT ?1, CAST(n AS TEXT), 'image/png', zeroblob(10240) FROM ids", [id]).unwrap();
    // Evaluating any unrelated BLOB fails deterministically instead of timing cache amplification.
    db.execute_batch("ALTER TABLE inline_parts RENAME TO cached_parts;
        CREATE VIEW inline_parts AS SELECT message,cid,mime_type,
        CASE WHEN cid='0' THEN data ELSE abs(-9223372036854775808) END AS data FROM cached_parts;").unwrap();
    for windows in [false, true] {
        let resource = core.inline_resource(id, url(id, "0", windows)).await.unwrap();
        assert_eq!(resource.mime_type, "image/png");
        assert_eq!(resource.data, vec![0; 10240]);
    }
    for request in [url(id + 1, "0", false), url(id, "missing", false),
        format!("{}?query=1", url(id, "0", false)), "https://example.test/pixel".into()] {
        assert_eq!(core.inline_resource(id, request).await.unwrap_err().to_string(), "it is no longer here");
    }
}

#[test]
fn mobile_document_rewrites_cids_and_only_opts_in_remote_images() {
    let html = "<img src='cid:logo'><img src='https://example.test/pixel'><link rel=prefetch href='https://example.test'>";
    for remote in [false, true] {
        let document = mail_document(html.into(), false, 42, remote);
        assert!(document.contains(&lagom_core::inline::url(42, "logo", false)));
        assert!(!document.contains("src='cid:logo'"));
        assert!(document.contains(&lagom_core::html::csp(remote, "lagom-cid:")));
        assert_eq!(document.contains("lagom-cid: https: http:"), remote);
        assert!(document.contains("<x-link"));
    }
}

#[tokio::test]
async fn unified_search_uses_desktop_prefixes_and_pages_across_accounts() {
    let (_dir, core) = fixture();
    let (a, first, second, snoozed) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        let first = mail(&mut s, &a, 1, 30);
        let second = mail(&mut s, &b, 1, 20);
        let snoozed = mail(&mut s, &a, 2, 10);
        s.snooze(snoozed, Some(now() + 3600)).unwrap();
        (a, first, second, snoozed)
    };
    assert_eq!(core.search(None, "hel".into(), 1, 0).await.unwrap()[0].id, first);
    assert_eq!(core.search(None, "hello".into(), 1, 1).await.unwrap()[0].id, second);
    assert!(core.search(None, "hello".into(), 1, 2).await.unwrap().is_empty());
    assert_eq!(core.search(Some(a.id), "line on".into(), 100, 0).await.unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [first]);
    for query in ["", "   ", "no-match", "\" OR nonsense"] {
        assert!(core.search(None, query.into(), 100, 0).await.unwrap().is_empty());
    }
    assert!(core.search(None, "hello".into(), 501, 0).await.is_err());
    assert!(core.search(None, "a".repeat(4097), 100, 0).await.is_err());
    assert!(core.search(Some("missing".into()), "hello".into(), 100, 0).await.is_err());
    core.stores.local.lock().unwrap().snooze(snoozed, None).unwrap();
    let rows = core.search(None, "hello".into(), 100, 0).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].message_count, 2);
}

#[tokio::test]
async fn inline_loading_fetches_legacy_mail_and_reuses_cache() {
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (dir, core) = fixture();
        let id = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
            mail(&mut s, &a, 1, 1)
        };
        // HTML without CID references needs no network, even before the cache was classified.
        core.load_inline(id).await.unwrap();
        let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
        db.execute("UPDATE messages SET body_html='<img src=\"cid:logo\">' WHERE id=?1", [id]).unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") { "" }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n" }
                else if cmd == "UID FETCH 1 (UID BODYSTRUCTURE)" {
                    "* 1 FETCH (UID 1 BODYSTRUCTURE ((\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 20 1)(\"IMAGE\" \"PNG\" NIL \"<logo>\" NIL \"BASE64\" 8) \"RELATED\"))\r\n"
                } else if cmd == "UID FETCH 1 (UID BODY.PEEK[2])" { "* 1 FETCH (UID 1 BODY[2] {8}\r\nAP9oaQ==)\r\n" }
                else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
        core.load_inline(id).await.unwrap();
        server.await.unwrap();
        core.load_inline(id).await.unwrap();
        assert_eq!(core.inline_resource(id, lagom_core::inline::url(id, "logo", false)).await.unwrap().data, b"\0\xffhi");
    }).await.unwrap();
}

#[tokio::test]
async fn reply_fetches_inline_images_before_it_quotes() {
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (dir, core) = fixture();
        let id = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
            mail(&mut s, &a, 1, 1)
        };
        let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
        db.execute("UPDATE messages SET body_html='<p>Logo</p><img src=\"cid:logo\">',inline_loaded=0 WHERE id=?1", [id]).unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") { "" }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n" }
                else if cmd == "UID FETCH 1 (UID BODYSTRUCTURE)" {
                    "* 1 FETCH (UID 1 BODYSTRUCTURE ((\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 20 1)(\"IMAGE\" \"PNG\" NIL \"<logo>\" NIL \"BASE64\" 12) \"RELATED\"))\r\n"
                } else if cmd == "UID FETCH 1 (UID BODY.PEEK[2])" { "* 1 FETCH (UID 1 BODY[2] {12}\r\niVBORw0KGgo=)\r\n" }
                else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
        // The image was still loading when Reply was pressed: the quote holds it all the same.
        let quoted = core.reply_draft(id).await.unwrap().quoted.unwrap();
        server.await.unwrap();
        assert!(quoted.html.contains("<img src=\"data:image/png;base64,iVBORw0KGgo=\""), "{}", quoted.html);
    }).await.unwrap();
}

#[tokio::test]
async fn local_drafts_restore_headers_tokens_attachments_and_queue_atomically() {
    let (dir, core) = fixture();
    let (a, b, source, other) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let b = fixture_account(&s, "b@example.test", 1);
        let source = mail(&mut s, &a, 1, 1);
        let other = mail(&mut s, &b, 1, 1);
        (a, b, source, other)
    };
    let id = smtp::message_id(&a.email);
    let save = |body: &str, reply| core.save_draft(id.clone(), a.id.clone(), "\"Doe, Jo\" <jo@example.test>".into(),
        "copy@example.test".into(), "hidden@example.test".into(), "Re: Hello".into(), body.into(), reply,
        vec![SendAttachment { filename: "data.bin".into(), mime_type: "application/octet-stream".into(), data: vec![0, 255] }], None);
    let first = save("unfinished", Some(source)).await.unwrap();
    assert!(first.updated_unix >= now() - 1);
    let first = core.local_draft(id.clone()).await.unwrap();
    assert_eq!(first.in_reply_to.as_deref(), Some("<m1@example.test>"));
    assert_eq!(first.references, ["<root@example.test>", "<m1@example.test>"]);
    assert_eq!(core.saved_reply(source).await.unwrap().unwrap().id, id);
    assert!(core.saved_reply(other).await.unwrap().is_none());
    assert!(core.save_draft(id.clone(), b.id, "".into(), "".into(), "".into(), "".into(), "wrong account".into(), None, vec![], None).await.is_err());
    core.stores.local.lock().unwrap().delete_message(source).unwrap();
    save("latest edits", Some(source)).await.unwrap();
    let last = core.local_draft(id.clone()).await.unwrap();
    assert_eq!(last.references, first.references, "editing must survive the source being deleted");
    drop(core);
    let core = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    let restored = core.local_drafts().await.unwrap();
    assert_eq!(restored.len(), 1);
    let restored = core.local_draft(restored[0].id.clone()).await.unwrap();
    assert_eq!(restored.body, "latest edits");
    assert_eq!(restored.bcc, "hidden@example.test");
    assert_eq!(restored.attachments[0].data, [0, 255]);
    let queued = core.send_draft(id.clone()).await.unwrap();
    assert_eq!(queued, id);
    assert!(core.local_drafts().await.unwrap().is_empty());
    let pending = core.stores.local.lock().unwrap().pending(&id).unwrap();
    assert_eq!(pending.mail.to, ["\"Doe, Jo\" <jo@example.test>"]);
    assert_eq!(pending.mail.cc, ["copy@example.test"]);
    assert_eq!(pending.mail.bcc, ["hidden@example.test"]);
    assert_eq!(pending.mail.text, "latest edits");
    assert_eq!(pending.mail.in_reply_to, first.in_reply_to);
    assert_eq!(pending.mail.references, first.references);
    assert_eq!(pending.mail.attachments[0].data, [0, 255]);
    assert!(core.send_draft(id.clone()).await.is_err());
    assert!(core.save_draft(id.clone(), a.id.clone(), "".into(), "".into(), "".into(), "".into(), "late".into(), None, vec![], None).await.is_err());
    {
        let s = core.stores.local.lock().unwrap();
        assert!(s.due_outbox(&a.id, milliseconds()).unwrap().is_empty());
        assert!(!s.claim_send(&id, milliseconds()).unwrap());
    }
    assert!(core.undo_send(id.clone()).await.unwrap());
    assert_eq!(core.stores.local.lock().unwrap().draft(&id).unwrap().text, "latest edits");
    assert!(matches!(core.stores.local.lock().unwrap().pending(&id), Err(lagom_core::Error::NotFound)));
    let restored = core.local_draft(id.clone()).await.unwrap();
    assert_eq!(restored.references, first.references);
    assert_eq!(restored.attachments[0].data, [0, 255]);
    core.send_draft(id.clone()).await.unwrap();
    assert!(core.stores.local.lock().unwrap().claim_send(&id, i64::MAX).unwrap());
    assert!(!core.undo_send(id.clone()).await.unwrap());
    assert!(core.local_drafts().await.unwrap().is_empty());
}

#[tokio::test]
async fn draft_invalid_tokens_and_failed_enqueue_preserve_edits_and_discard_is_durable() {
    let (dir, core) = fixture();
    let a = fixture_account(&core.stores.local.lock().unwrap(), "a@example.test", 1);
    let id = smtp::message_id(&a.email);
    let mut draft = lagom_core::outbox::Draft { id: id.clone(), account: a.id.clone(), to: "Name, <valid@example.test>".into(),
        recipient_tokens: Some([vec!["Name".into(), "<valid@example.test>".into()], vec![]]), text: "keep me".into(), ..Default::default() };
    core.stores.local.lock().unwrap().save_draft(&draft).unwrap();
    core.save_draft(id.clone(), a.id, draft.to.clone(), "".into(), "".into(), "edited".into(), draft.text.clone(), None, vec![], None).await.unwrap();
    draft.subject = "edited".into();
    assert!(core.send_draft(id.clone()).await.is_err());
    assert_eq!(core.stores.local.lock().unwrap().draft(&id).unwrap(), draft);
    core.delete_draft(id.clone()).await.unwrap();
    core.delete_draft(id).await.unwrap();
    drop(core);
    let core = LagomCore::open(dir.path().to_string_lossy().into()).unwrap();
    assert!(core.local_drafts().await.unwrap().is_empty());
}

#[tokio::test]
async fn mobile_sync_all_keeps_local_drafts_off_the_server() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let a = fixture_account(&core.stores.local.lock().unwrap(), "a@example.test", listener.local_addr().unwrap().port());
        let id = smtp::message_id(&a.email);
        // Even an invalid recipient is a valid local draft and must not break refresh.
        core.save_draft(id.clone(), a.id.clone(), "unfinished".into(), "".into(), "".into(), "".into(), "local".into(), None, vec![], None).await.unwrap();
        assert_eq!(core.stores.local.lock().unwrap().due_drafts(&a.id, milliseconds()).unwrap(), [id.clone()]);
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") { "" }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n* LIST (\\Drafts) NIL \"Drafts\"\r\n" }
                else if cmd.starts_with("SELECT ") { "* 0 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 1] next\r\n" }
                else if cmd == "UID SEARCH ALL" || cmd == "UID SEARCH UNDELETED" { "* SEARCH\r\n" }
                else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                else { panic!("local draft caused unexpected network work: {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
        core.sync_all().await.unwrap();
        server.await.unwrap();
        assert_eq!(core.local_drafts().await.unwrap()[0].id, id);
    }).await.unwrap();
}

#[tokio::test]
async fn mobile_draft_list_and_reply_resume_only_offer_locally_owned_drafts() {
    let (dir, core) = fixture();
    let (a, source) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let source = mail(&mut s, &a, 1, 1);
        (a, source)
    };
    let id = smtp::message_id(&a.email);
    core.save_draft(id.clone(), a.id, "sender@example.test".into(), "".into(), "".into(), "".into(), "local".into(), Some(source), vec![], None).await.unwrap();
    assert_eq!(core.local_drafts().await.unwrap().len(), 1);
    assert!(core.saved_reply(source).await.unwrap().is_some());
    // The existing folder reader marks imported server drafts as unowned. Server editing is outside this API.
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("UPDATE draft_sync SET owned=0 WHERE id=?1", [&id]).unwrap();
    assert!(core.local_drafts().await.unwrap().is_empty());
    assert!(core.saved_reply(source).await.unwrap().is_none());
    assert_eq!(core.stores.local.lock().unwrap().draft(&id).unwrap().text, "local");
}

#[tokio::test]
async fn first_reply_save_survives_deleted_parent() {
    let (_dir, core) = fixture();
    let (a, source) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        let source = mail(&mut s, &a, 1, 1);
        s.delete_message(source).unwrap();
        (a, source)
    };
    let id = smtp::message_id(&a.email);
    let row = core.save_draft(id.clone(), a.id, "unfinished".into(), "".into(), "".into(), "Reply".into(),
        "keep edits".into(), Some(source), vec![], None).await.unwrap();
    assert_eq!(row.id, id);
    let draft = core.local_draft(id.clone()).await.unwrap();
    assert_eq!(draft.body, "keep edits");
    assert!(draft.in_reply_to.is_none());
    assert!(draft.references.is_empty());
    core.delete_draft(id.clone()).await.unwrap();
    assert!(matches!(core.local_draft(id).await, Err(MailError::NotFound)));
}

#[tokio::test]
async fn background_sync_reports_new_unseen_mail_once_and_survives_a_locked_account() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let a = fixture_account(&core.stores.local.lock().unwrap(), "fixture@example.test", listener.local_addr().unwrap().port());
        let locked = fixture_account(&core.stores.local.lock().unwrap(), "a-locked@example.test", 1);
        locked.delete_password().unwrap();
        let server = tokio::spawn(async move {
            for (count, validity) in [(1, 7), (3, 7), (3, 7), (4, 8)] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
                loop {
                    let mut line = String::new();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                    let mut data = String::new();
                    if cmd.starts_with("LOGIN ") {}
                    else if cmd == "CAPABILITY" { data += "* CAPABILITY IMAP4rev1\r\n"; }
                    else if cmd.starts_with("LIST ") { data += "* LIST () NIL \"INBOX\"\r\n"; }
                    else if cmd.starts_with("SELECT ") {
                        data += &format!("* {count} EXISTS\r\n* OK [UIDVALIDITY {validity}] valid\r\n* OK [UIDNEXT {}] next\r\n", count + 1);
                    } else if cmd == "UID SEARCH ALL" {
                        data += &format!("* SEARCH {}\r\n", (1..=count).map(|uid| uid.to_string()).collect::<Vec<_>>().join(" "));
                    } else if let Some(rest) = cmd.strip_prefix("UID FETCH ") {
                        let (set, items) = rest.split_once(' ').unwrap();
                        for uid in set.split(',').map(|uid| uid.parse::<u32>().unwrap()) {
                            let flags = if uid == 3 { "\\Seen" } else { "" };
                            if items.contains("BODYSTRUCTURE") {
                                let header = format!("From: Sender <sender@example.test>\r\nSubject: Mail {uid}\r\nMessage-ID: <{uid}@example.test>\r\nContent-Type: text/plain\r\n\r\n");
                                data += &format!("* {uid} FETCH (UID {uid} FLAGS ({flags}) RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len());
                            } else if items.contains("BODY.PEEK[TEXT]") {
                                data += &format!("* {uid} FETCH (UID {uid} BODY[TEXT] {{4}}\r\nbody)\r\n");
                            } else {
                                assert_eq!(items, "(UID FLAGS)");
                                data += &format!("* {uid} FETCH (UID {uid} FLAGS ({flags}))\r\n");
                            }
                        }
                    } else if cmd == "LOGOUT" { data += "* BYE bye\r\n"; }
                    else { panic!("unexpected command {cmd}"); }
                    socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                    if cmd == "LOGOUT" { break; }
                }
            }
        });
        // The foreground sync makes the Inbox known; background sync only refreshes known Inboxes.
        let _ = core.sync_all().await;
        let queued = core.stores.local.lock().unwrap().enqueue(&a, &Outgoing {
            to: vec!["recipient@example.test".into()], text: "background must not send".into(), ..Default::default()
        }, 0).unwrap();
        let rows = core.background_sync().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].account.as_str(), rows[0].subject.as_str(), rows[0].unread), (a.id.as_str(), "Mail 2", true));
        assert_eq!(core.inbox(10, 0).await.unwrap().len(), 3, "seen mail still syncs");
        assert!(core.background_sync().await.unwrap().is_empty(), "no duplicate notice");
        assert!(core.background_sync().await.unwrap().is_empty(), "UIDVALIDITY reset is silent");
        let s = core.stores.local.lock().unwrap();
        assert!(s.due_outbox(&a.id, milliseconds()).unwrap().contains(&queued));
        assert!(!s.pending(&queued).unwrap().submitted);
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn cancelled_background_handle_never_connects() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
        mail(&mut s, &a, 1, now());
    }
    // Swift may cancel before the call is polled; the handle stays cancelled.
    core.cancel_background_sync();
    assert!(core.background_sync().await.unwrap().is_empty());
    assert!(core.background_sync().await.unwrap().is_empty());
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await.is_err(), "no IMAP connection");
}

#[tokio::test]
async fn conversations_count_visible_members_and_read_whole_thread_without_duplicate_copies() {
    let (dir, core) = fixture();
    let (account, old, newest, sent, copy, other) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "thread@example.test", 1);
        let b = fixture_account(&s, "other@example.test", 1);
        let old = mail(&mut s, &a, 1, 10);
        let newest = mail(&mut s, &a, 2, 30);
        let other = mail(&mut s, &b, 1, 30);
        let folder = s.save_folder(&a.id, "Sent", None, FolderRole::Sent).unwrap();
        let mut m = s.message(old).unwrap();
        m.summary.folder = folder;
        let copy = s.save_message(&m).unwrap();
        m.summary.uid = 3; m.summary.date = 20; m.summary.message_id = "sent@example.test".into();
        let sent = s.save_message(&m).unwrap();
        (a.id, old, newest, sent, copy, other)
    };
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("UPDATE messages SET seen=1 WHERE id=?1", [newest]).unwrap();
    for id in [old, copy] {
        db.execute("INSERT INTO attachments VALUES (?1,'2','fixture.txt','text/plain',8,'base64')", [id]).unwrap();
        db.execute("UPDATE messages SET attachments_loaded=1 WHERE id=?1", [id]).unwrap();
    }
    let rows = core.inbox(1, 0).await.unwrap();
    assert_eq!(rows[0].id, other); // Same date, newest ID wins across accounts.
    let rows = core.inbox(1, 1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, newest);
    assert_eq!(rows[0].message_count, 2);
    assert_eq!(rows[0].message_ids, [newest, old]);
    assert!(!rows[0].thread_id.is_empty());
    assert!(rows[0].unread); // Newest is read, older member is not.
    let messages = core.conversation(newest).await.unwrap();
    assert_eq!(messages.iter().map(|m| m.row.id).collect::<Vec<_>>(), [old, sent, newest]);
    assert_eq!(messages[0].attachments[0].filename, "fixture.txt");
    assert!(messages.iter().all(|m| m.text_body == "line one\nline two" && m.html_body.as_deref() == Some("<p>Hello</p>")));
    let from_sent = core.conversation(copy).await.unwrap();
    assert_eq!(from_sent.iter().map(|m| m.row.id).collect::<Vec<_>>(), [copy, sent, newest]);
    assert!(matches!(core.conversation(-1).await, Err(MailError::NotFound)));
    let found = core.search(Some(account.clone()), "hello".into(), 1, 0).await.unwrap();
    assert_eq!((found[0].id, found[0].message_count), (newest, 2));
    let found = core.search(Some(account.clone()), "hello".into(), 1, 1).await.unwrap();
    assert_eq!((found[0].id, found[0].message_count), (sent, 2));
    db.execute("UPDATE messages SET body_text='unique term' WHERE id=?1", [old]).unwrap();
    let found = core.search(Some(account.clone()), "unique".into(), 10, 0).await.unwrap();
    assert_eq!((found[0].id, found[0].message_count), (old, 1));
    core.later(vec![old], now() + 3600).await.unwrap();
    let inbox = core.mailbox(Some(account.clone()), Mailbox::Inbox, 10, 0).await.unwrap();
    assert_eq!((inbox[0].message_count, inbox[0].unread), (1, false));
    assert_eq!(core.mailbox(Some(account), Mailbox::Later, 10, 0).await.unwrap()[0].message_ids, [old]);
    // Reading also includes snoozed members. The Sent copy now holds other text than `old`, so both show.
    assert_eq!(core.conversation(newest).await.unwrap().iter().map(|m| m.row.id).collect::<Vec<_>>(), [old, copy, sent, newest]);
}

#[tokio::test]
async fn browser_sign_in_takes_only_its_own_redirect_once() {
    let (_dir, core) = fixture();
    let stray = "msauth.com.example.app://auth?code=stray&state=guess";
    // Nothing pending: a redirect from another app is refused before any network use.
    assert!(core.finish_sign_in(stray.into()).await.is_err());
    configure_sign_in("com.example.app".into(), String::new(), "fixture-client".into());
    assert!(!sign_in_available(SignInProvider::Google) && sign_in_available(SignInProvider::Microsoft));
    assert!(core.begin_sign_in(SignInProvider::Google).is_err());
    let start = core.begin_sign_in(SignInProvider::Microsoft).unwrap();
    assert_eq!(start.callback_scheme, "msauth.com.example.app");
    let url = start.url;
    let state = url.split("state=").nth(1).unwrap().split('&').next().unwrap();
    assert!(url.contains("client_id=fixture-client") && url.contains("code_challenge_method=S256"));
    assert!(url.contains("redirect_uri=msauth.com.example.app%3A%2F%2Fauth"));
    // A wrong state leaves the real sign-in pending.
    assert!(matches!(core.finish_sign_in(stray.into()).await, Err(MailError::Failed { reason }) if reason == "Sign-in was interrupted. Try again."));
    let denied = format!("msauth.com.example.app://auth?error=access_denied&state={state}");
    {
        // A denied callback can finish while a one-message action holds the removal lock.
        let _refresh = core.stores.removal.read().unwrap();
        let result = tokio::time::timeout(HANG, core.finish_sign_in(denied.clone())).await.unwrap();
        assert!(matches!(result, Err(MailError::Failed { reason }) if reason == "sign-in cancelled"));
    }
    // The redirect is single use.
    assert!(matches!(core.finish_sign_in(denied).await, Err(MailError::Failed { reason }) if reason == "Sign-in was interrupted. Try again."));
    assert!(core.accounts().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_provider_account_signs_in_again_as_itself() {
    use lagom_core::{account::Auth, oauth::{Provider, SignedIn}};
    let (_dir, core) = fixture();
    configure_sign_in("com.example.app".into(), String::new(), "fixture-client".into());
    let (microsoft, google, password) = {
        let s = core.stores.local.lock().unwrap();
        let mut microsoft = fixture_account(&s, "again@example.test", 1);
        microsoft.auth = Auth::OAuth(Provider::Microsoft);
        s.save_account(&microsoft).unwrap();
        let mut google = fixture_account(&s, "google@example.test", 1);
        google.auth = Auth::OAuth(Provider::Google);
        s.save_account(&google).unwrap();
        (microsoft, google, fixture_account(&s, "password@example.test", 1))
    };
    let offered: Vec<_> = core.accounts().await.unwrap().into_iter().filter(|a| a.can_sign_in_again).map(|a| a.id).collect();
    assert_eq!(offered, [microsoft.id.clone()], "only a provider that this build can open");
    assert!(core.begin_sign_in_again(google.id).is_err() && core.begin_sign_in_again(password.id).is_err());
    let start = core.begin_sign_in_again(microsoft.id.clone()).unwrap();
    assert!(start.url.contains("login_hint=again%40example.test") && start.url.contains("client_id=fixture-client"));
    assert_eq!(core.stores.sign_in.lock().unwrap().as_ref().unwrap().account().map(|a| a.id.clone()), Some(microsoft.id.clone()));
    let signed = |email: &str, refresh: &str| SignedIn { email: email.into(), display_name: String::new(),
        account: Account { provider_subject: Some("subject".into()), ..microsoft.clone() }, scopes: String::new(),
        refresh_token: Zeroizing::new(refresh.into()), access_token: Zeroizing::new("access".into()), expires_in: 3600 };
    let saved = || account(&core.stores.local.lock().unwrap(), &microsoft.id).unwrap().password().map(|p| p.to_string());
    let before = saved().ok();
    assert!(core.install_sign_in(signed("other@example.test", "stranger"), Some(microsoft.id.clone())).await.is_err());
    assert_eq!(saved().ok(), before, "another person's sign-in changes nothing");
    let result = core.install_sign_in(signed("again@example.test", "renewed"), Some(microsoft.id.clone())).await.unwrap();
    assert!(result.account.id == microsoft.id && !result.calendar_grant);
    assert_eq!(saved().unwrap(), "renewed");
    assert_eq!(core.accounts().await.unwrap().len(), 3, "the account is replaced, not added again");
}

#[tokio::test]
async fn a_send_stopped_by_the_old_token_goes_out_after_the_new_sign_in() {
    use lagom_core::{account::Auth, oauth::{Provider, SignedIn}};
    let (_dir, core) = fixture();
    let a = {
        let s = core.stores.local.lock().unwrap();
        let mut a = fixture_account(&s, "again@example.test", 1);
        a.auth = Auth::OAuth(Provider::Microsoft);
        s.save_account(&a).unwrap();
        a
    };
    let id = core.send(a.id.clone(), vec!["to@example.test".into()], vec![], "Hello".into(), "Hi".into(), None, vec![]).await.unwrap();
    let later = i64::MAX / 4;
    let signed = SignedIn { email: a.email.clone(), display_name: String::new(), account: Account { provider_subject: Some("subject".into()), ..a.clone() },
        scopes: String::new(), refresh_token: Zeroizing::new("renewed".into()), access_token: Zeroizing::new("access".into()), expires_in: 3600 };
    let sending = core.stores.network.lock().await;
    assert!(sending.claim_send(&id, later).unwrap());
    let mut install = std::pin::pin!(core.install_sign_in(signed, Some(a.id.clone())));
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100), &mut install).await.is_err(), "the running send ends first");
    sending.send_failed(&id, &lagom_core::Error::ReauthRequired, 0).unwrap();
    drop(sending);
    tokio::time::timeout(HANG, install).await.unwrap().unwrap();
    assert_eq!(core.stores.local.lock().unwrap().due_outbox(&a.id, later).unwrap(), [id]);
}

/// Two accounts sync; the first has failed and signs in again while the second connects. Returns the reported error.
async fn error_after_a_sign_in_during_sync(refused: bool) -> String {
    use lagom_core::{account::Auth, oauth::{Provider, SignedIn}};
    configure_sign_in("com.example.app".into(), String::new(), "fixture-client".into());
    let (_dir, core) = fixture();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let id = {
        let s = core.stores.local.lock().unwrap();
        let mut a = fixture_account(&s, "again@example.test", 1);
        a.auth = Auth::OAuth(Provider::Microsoft);
        s.save_account(&a).unwrap();
        fixture_account(&s, "next@example.test", server.local_addr().unwrap().port());
        a.id
    };
    let signed = || {
        let a = account(&core.stores.local.lock().unwrap(), &id).unwrap();
        SignedIn { email: a.email.clone(), display_name: String::new(), account: Account { provider_subject: Some("subject".into()), ..a },
            scopes: String::new(), refresh_token: Zeroizing::new("renewed".into()), access_token: Zeroizing::new("access".into()), expires_in: 3600 }
    };
    if refused { account(&core.stores.local.lock().unwrap(), &id).unwrap().delete_password().unwrap(); }
    // The cached access token keeps the sync away from the provider, so the closed port is what fails.
    else { core.install_sign_in(signed(), Some(id.clone())).await.unwrap(); }
    let (synced, ()) = tokio::time::timeout(HANG, async {
        tokio::join!(core.sync_all(), async {
            let (socket, _) = server.accept().await.unwrap();
            core.install_sign_in(signed(), Some(id.clone())).await.unwrap();
            drop((socket, server));
        })
    }).await.unwrap();
    synced.unwrap_err().to_string()
}
#[tokio::test]
async fn a_sign_in_during_sync_drops_only_the_refused_credentials_error() {
    let reason = error_after_a_sign_in_during_sync(true).await;
    assert!(reason.contains("next@example.test"), "{reason}");
    // An unreachable server has nothing to do with the sign-in: Android's send job must still try again.
    let reason = error_after_a_sign_in_during_sync(false).await;
    assert_eq!(reason, "again@example.test: could not reach your mail provider");
}

#[tokio::test]
async fn unsubscribe_offer_and_a_web_page_is_never_fetched() {
    use lagom_core::unsubscribe::parse;
    let (_dir, core) = fixture();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "a@example.test", 1);
        mail(&mut s, &a, 1, now())
    };
    assert!(core.message(id).await.unwrap().unsubscribe.is_none());
    assert!(matches!(core.unsubscribe(id).await, Err(MailError::NotFound)));
    core.stores.local.lock().unwrap().set_unsubscribe(id, parse("<https://list.example/u>", None).as_ref()).unwrap();
    let offer = core.message(id).await.unwrap().unsubscribe.unwrap();
    assert_eq!((offer.list.as_str(), offer.link.as_deref()), ("sender@example.test", Some("https://list.example/u")));
    assert!(core.unsubscribe(id).await.is_err());
    core.stores.local.lock().unwrap().set_unsubscribe(id, parse("<https://list.example/one>", Some("List-Unsubscribe=One-Click")).as_ref()).unwrap();
    assert_eq!(core.message(id).await.unwrap().unsubscribe.unwrap().link, None);
}

/// Empty INBOX and Archive. The first `stall_on` command waits for `release`.
#[derive(Default)]
struct SlowFolder { stall_on: &'static str, stalls: std::sync::atomic::AtomicUsize, stalled: tokio::sync::Notify, release: tokio::sync::Notify,
    searches: std::sync::atomic::AtomicUsize, open: std::sync::atomic::AtomicUsize, most_open: std::sync::atomic::AtomicUsize,
    moved: std::sync::atomic::AtomicBool }
fn slow_folder_server(listener: tokio::net::TcpListener, slow: Arc<SlowFolder>) {
    use std::sync::atomic::Ordering::SeqCst;
    tokio::spawn(async move { loop {
        let (socket, _) = listener.accept().await.unwrap();
        let slow = slow.clone();
        tokio::spawn(async move {
            slow.most_open.fetch_max(slow.open.fetch_add(1, SeqCst) + 1, SeqCst);
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                if cmd == slow.stall_on && slow.stalls.fetch_add(1, SeqCst) == 0 { slow.stalled.notify_one(); slow.release.notified().await; }
                let data = if cmd.starts_with("LOGIN ") { "" }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n* LIST () NIL \"Archive\"\r\n" }
                else if cmd == "SELECT \"INBOX\"" { "* 0 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n" }
                else if cmd == "SELECT \"Archive\"" {
                    assert!(slow.moved.load(SeqCst), "the sync went on to the next folder before the waiting action");
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\n"
                } else if cmd == "UID SEARCH ALL" { slow.searches.fetch_add(1, SeqCst); "* SEARCH\r\n" } else if cmd == "UID STORE 1 +FLAGS.SILENT (\\Seen)" { "" }
                // Counted closed before the reply, so the next sync cannot connect first.
                else if cmd == "LOGOUT" { slow.open.fetch_sub(1, SeqCst); "* BYE bye\r\n" }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
    } });
}

#[tokio::test]
async fn outbox_precedes_planner_and_planner_failure_does_not_fail_mail() {
    struct Progress(Mutex<Vec<String>>);
    impl SyncProgress for Progress {
        fn inbox_synced(&self, _: bool) {}
        fn planner_failed(&self, reason: String) { self.0.lock().unwrap().push(reason); }
    }
    let (dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let s = core.stores.local.lock().unwrap();
    let a = fixture_account(&s, "order@example.test", listener.local_addr().unwrap().port());
    let id = s.enqueue(&a, &Outgoing { to: vec!["reader@example.test".into()], text: "queued".into(), ..Default::default() }, 0).unwrap();
    drop(s);
    // Resume a queued message whose SMTP submission and Sent copy already succeeded.
    rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap()
        .execute("UPDATE outbox SET submitted=1,copied=1 WHERE id=?1", [&id]).unwrap();
    let slow = Arc::new(SlowFolder { moved: true.into(), ..Default::default() });
    slow_folder_server(listener, slow.clone());
    let progress = Progress(Mutex::new(Vec::new()));
    core.run_sync(move |stores| {
        sync_account(stores, &a, Some(&progress), || {
            assert!(matches!(stores.local.lock().unwrap().pending(&id), Err(lagom_core::Error::NotFound)));
            assert_eq!(slow.searches.load(std::sync::atomic::Ordering::SeqCst), 0);
            Err(lagom_core::Error::ReauthRequired)
        })?;
        assert!(slow.searches.load(std::sync::atomic::Ordering::SeqCst) > 0);
        sync_account(stores, &a, Some(&progress), || Err(lagom_core::Error::NotFound))?;
        assert_eq!(*progress.0.lock().unwrap(), [
            "Google Calendar and Tasks for order@example.test: sign in again",
            "Google Calendar and Tasks for order@example.test: It is no longer here.",
        ]);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn user_actions_do_not_wait_for_a_slow_folder_sync() {
    use std::sync::atomic::Ordering::SeqCst;
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (a, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "slow@example.test", listener.local_addr().unwrap().port());
        let id = mail(&mut s, &a, 1, 1);
        (a, id)
    };
    // Inside the INBOX folder sync.
    let slow = Arc::new(SlowFolder { stall_on: "UID SEARCH ALL", ..Default::default() });
    slow_folder_server(listener, slow.clone());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let sync = tokio::spawn({ let core = core.clone(); async move { core.sync(a.id).await } });
        slow.stalled.notified().await;
        // The sync now holds the folder lock in the middle of INBOX.
        tokio::time::timeout(std::time::Duration::from_secs(10), core.mark_read(id, true)).await
            .expect("the read flag waited for the sync").unwrap();
        assert!(!core.message(id).await.unwrap().row.unread);
        // Stands in for a move: it waits for INBOX only and runs before Archive. The first poll queues it.
        let mut step = std::pin::pin!(core.stores.network.lock());
        assert!(tokio::time::timeout(std::time::Duration::ZERO, step.as_mut()).await.is_err(), "a folder-state step ran inside a folder sync");
        slow.release.notify_one();
        let guard = step.await;
        slow.moved.store(true, SeqCst);
        drop(guard);
        sync.await.unwrap().unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn two_syncs_of_one_account_never_overlap() {
    use std::sync::atomic::Ordering::SeqCst;
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let a = fixture_account(&core.stores.local.lock().unwrap(), "slow@example.test", listener.local_addr().unwrap().port());
    // Logout holds no folder lock: only the sync lock keeps the second sync out.
    let slow = Arc::new(SlowFolder { stall_on: "LOGOUT", moved: true.into(), ..Default::default() });
    slow_folder_server(listener, slow.clone());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let first = tokio::spawn({ let core = core.clone(); let id = a.id.clone(); async move { core.sync(id).await } });
        slow.stalled.notified().await;
        // Deterministic part: the sync lock is held outside the folder lock too.
        assert!(core.stores.sync.try_lock().is_err());
        let second = tokio::spawn({ let core = core.clone(); async move { core.sync_all().await } });
        // A slow scheduler can only make this part pass without testing anything, never fail falsely.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(slow.open.load(SeqCst), 1, "the second sync connected during the first");
        slow.release.notify_one();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        // Two searches per folder, two folders, two syncs.
        assert_eq!(slow.searches.load(SeqCst), 8);
        assert_eq!(slow.most_open.load(SeqCst), 1);
    }).await.unwrap();
}

#[tokio::test]
async fn a_read_flag_leaves_a_changed_mailbox_to_the_sync() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let id = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
        mail(&mut s, &a, 1, 1)
    };
    tokio::time::timeout(HANG, async {
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") { "" }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n" }
                // The store knows UIDVALIDITY 7: the mailbox was recreated.
                else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 8] valid\r\n" }
                else if cmd == "LOGOUT" { "* BYE bye\r\n" }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
        assert!(core.mark_read(id, true).await.is_err());
        server.await.unwrap();
    }).await.unwrap();
    // A running sync owns the folder checkpoint: the action reset nothing.
    let s = core.stores.local.lock().unwrap();
    let message = s.message(id).unwrap().summary;
    assert_eq!(s.folder(message.folder).unwrap().uidvalidity, Some(7));
}

#[tokio::test]
async fn a_sync_with_older_flags_does_not_undo_a_read_flag() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (a, id) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "fixture@example.test", listener.local_addr().unwrap().port());
        let id = mail(&mut s, &a, 1, 1);
        (a, id)
    };
    let stalled = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    tokio::spawn({ let (stalled, release) = (stalled.clone(), release.clone()); async move { loop {
        let (socket, _) = listener.accept().await.unwrap();
        let (stalled, release) = (stalled.clone(), release.clone());
        tokio::spawn(async move {
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                let data = if cmd.starts_with("LOGIN ") { String::new() }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1\r\n".into() }
                else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n".into() }
                else if cmd == "SELECT \"INBOX\"" { "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n".into() }
                else if cmd == "UID SEARCH ALL" { "* SEARCH 1\r\n".into() }
                else if cmd.contains("BODYSTRUCTURE") {
                    let header = "From: Sender <sender@example.test>\r\nSubject: Fixture\r\nMessage-ID: <fixture@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                    format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                else if cmd == "UID FETCH 1 (UID FLAGS)" {
                    // The server read the flags before the read flag; the reply arrives after it.
                    stalled.notify_one();
                    release.notified().await;
                    "* 1 FETCH (UID 1 FLAGS ())\r\n".into()
                } else if cmd == "UID STORE 1 +FLAGS.SILENT (\\Seen)" { String::new() }
                else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
    } } });
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let sync = tokio::spawn({ let core = core.clone(); async move { core.sync(a.id).await } });
        stalled.notified().await;
        core.mark_read(id, true).await.unwrap();
        release.notify_one();
        sync.await.unwrap().unwrap();
    }).await.unwrap();
    assert!(!core.message(id).await.unwrap().row.unread);
}

/// One message (UID 1) on a server with INBOX, Archive and Trash. The first command that starts with
/// `stall_on` waits for `release` before it runs.
#[derive(Default)]
struct OneMessage { stall_on: &'static str, stalls: std::sync::atomic::AtomicUsize, stalled: tokio::sync::Notify,
    release: tokio::sync::Notify, state: Mutex<(String, bool)>, refuse_store: bool }
fn one_message_server(listener: tokio::net::TcpListener, server: Arc<OneMessage>) {
    use std::sync::atomic::Ordering::SeqCst;
    *server.state.lock().unwrap() = ("INBOX".into(), false);
    tokio::spawn(async move { loop {
        let (socket, _) = listener.accept().await.unwrap();
        let server = server.clone();
        tokio::spawn(async move {
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            let mut selected = String::new();
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
                if !server.stall_on.is_empty() && cmd.starts_with(server.stall_on) && server.stalls.fetch_add(1, SeqCst) == 0 {
                    server.stalled.notify_one();
                    server.release.notified().await;
                }
                if server.refuse_store && cmd.starts_with("UID STORE") {
                    socket.get_mut().write_all(format!("{tag} NO refused\r\n").as_bytes()).await.unwrap();
                    continue;
                }
                let (location, seen) = server.state.lock().unwrap().clone();
                let here = selected == location;
                let flags = if seen { "(\\Seen)" } else { "()" };
                let data = if cmd.starts_with("LOGIN ") { String::new() }
                else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1 MOVE\r\n".into() }
                else if cmd.starts_with("LIST ") { "* LIST () NIL \"INBOX\"\r\n* LIST (\\Archive) NIL \"Archive\"\r\n* LIST (\\Trash) NIL \"Trash\"\r\n".into() }
                else if let Some(name) = cmd.strip_prefix("SELECT ") {
                    selected = name.trim_matches('"').into();
                    "* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into()
                } else if cmd == "UID SEARCH ALL" { if here { "* SEARCH 1\r\n".into() } else { "* SEARCH\r\n".into() } }
                else if cmd.contains("BODYSTRUCTURE") {
                    let header = "From: sender@example.test\r\nSubject: One\r\nMessage-ID: <m1@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                    format!("* 1 FETCH (UID 1 FLAGS {flags} RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
                } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
                else if cmd == "UID FETCH 1 (UID FLAGS)" { if here { format!("* 1 FETCH (UID 1 FLAGS {flags})\r\n") } else { String::new() } }
                else if let Some(change) = cmd.strip_prefix("UID STORE 1 ") {
                    // A STORE on a UID that moved away changes nothing, as on a real server.
                    if here { server.state.lock().unwrap().1 = change.starts_with('+'); }
                    String::new()
                } else if let Some(target) = cmd.strip_prefix("UID MOVE 1 ") {
                    if here { server.state.lock().unwrap().0 = target.trim_matches('"').into(); }
                    String::new()
                } else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
                else { panic!("unexpected command {cmd}"); };
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
                if cmd == "LOGOUT" { break; }
            }
        });
    } });
}
fn one_message_fixture(core: &LagomCore, port: u16) -> (Account, i64) {
    let mut s = core.stores.local.lock().unwrap();
    let a = fixture_account(&s, "one@example.test", port);
    let id = mail(&mut s, &a, 1, 1);
    (a, id)
}

#[tokio::test]
async fn a_read_flag_from_before_a_sync_never_overrides_what_that_sync_fetched() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (_, id) = one_message_fixture(&core, listener.local_addr().unwrap().port());
    let server = Arc::new(OneMessage::default());
    one_message_server(listener, server.clone());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        core.mark_read(id, true).await.unwrap();
        // Later another device marks it unread; the next Inbox sync fetches that.
        server.state.lock().unwrap().1 = false;
        core.background_sync().await.unwrap();
    }).await.unwrap();
    assert!(core.message(id).await.unwrap().row.unread);
}

#[tokio::test]
async fn done_and_move_to_folder_wait_for_a_read_flag_already_on_its_way() {
    for to_folder in [false, true] {
        let (_dir, core) = fixture();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, id) = one_message_fixture(&core, listener.local_addr().unwrap().port());
        let archive = core.stores.local.lock().unwrap().save_folder(&a.id, "Archive", None, FolderRole::Archive).unwrap();
        let server = Arc::new(OneMessage { stall_on: "UID STORE", ..Default::default() });
        one_message_server(listener, server.clone());
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            // Open an unread message, then tap Done (or Move to) at once.
            let read = tokio::spawn({ let core = core.clone(); async move { core.mark_read(id, true).await } });
            server.stalled.notified().await;
            let moved = tokio::spawn({ let core = core.clone(); async move {
                if to_folder { core.move_to_folder(vec![id], archive).await } else { core.done(vec![id]).await }
            } });
            // Without the wait, the move runs now. A slow scheduler can only make this pass without testing anything.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            server.release.notify_one();
            read.await.unwrap().unwrap();
            moved.await.unwrap().unwrap();
        }).await.unwrap();
        assert_eq!(*server.state.lock().unwrap(), ("Archive".to_string(), true), "the moved copy must be read (to_folder {to_folder})");
        let archived = core.mailbox(Some(a.id), Mailbox::Done, 20, 0).await.unwrap();
        assert!(!archived[0].unread);
    }
}

#[tokio::test]
async fn done_carries_a_read_flag_asked_for_but_not_yet_run() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (a, id) = one_message_fixture(&core, listener.local_addr().unwrap().port());
    let server = Arc::new(OneMessage::default());
    one_message_server(listener, server.clone());
    // mark_read was called and is still on its way to its lock.
    core.stores.pending_reads.lock().unwrap().insert(id, (true, 0));
    tokio::time::timeout(std::time::Duration::from_secs(20), core.done(vec![id])).await.unwrap().unwrap();
    assert_eq!(*server.state.lock().unwrap(), ("Archive".to_string(), true), "the move stores the read flag first");
    assert!(core.stores.pending_reads.lock().unwrap().is_empty(), "the late mark_read then does nothing");
    assert!(!core.mailbox(Some(a.id), Mailbox::Done, 20, 0).await.unwrap()[0].unread);
}

#[tokio::test]
async fn a_refused_carried_read_flag_stays_for_its_own_call() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (_, id) = one_message_fixture(&core, listener.local_addr().unwrap().port());
    let server = Arc::new(OneMessage { refuse_store: true, ..Default::default() });
    one_message_server(listener, server.clone());
    core.stores.pending_reads.lock().unwrap().insert(id, (true, 0));
    assert!(tokio::time::timeout(std::time::Duration::from_secs(20), core.done(vec![id])).await.unwrap().is_err());
    // The waiting mark_read runs it and reports the refusal itself.
    assert_eq!(core.stores.pending_reads.lock().unwrap().get(&id), Some(&(true, 0)));
    assert_eq!(server.state.lock().unwrap().0, "INBOX");
}

#[tokio::test]
async fn a_read_flag_keeps_a_star_set_meanwhile() {
    let (_dir, core) = fixture();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (_, id) = one_message_fixture(&core, listener.local_addr().unwrap().port());
    let server = Arc::new(OneMessage { stall_on: "UID STORE", ..Default::default() });
    one_message_server(listener, server.clone());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let read = tokio::spawn({ let core = core.clone(); async move { core.mark_read(id, true).await } });
        server.stalled.notified().await;
        // A sync stores a star while the read flag is on its way.
        let s = core.stores.local.lock().unwrap();
        let m = s.message(id).unwrap().summary;
        s.set_flags(m.folder, m.uid, false, true).unwrap();
        drop(s);
        server.release.notify_one();
        read.await.unwrap().unwrap();
    }).await.unwrap();
    let m = core.stores.local.lock().unwrap().message(id).unwrap().summary;
    assert_eq!((m.seen, m.flagged), (true, true));
}

#[tokio::test]
async fn folders_list_own_folders_in_tree_order_and_open_their_mail() {
    let (_dir, core) = fixture();
    let (a, travel) = {
        let mut s = core.stores.local.lock().unwrap();
        let a = fixture_account(&s, "folders@example.test", 1);
        let other = fixture_account(&s, "other@example.test", 1);
        mail(&mut s, &a, 1, 1);
        for (name, role) in [("Travel 2", FolderRole::Other), ("Travel/Trains", FolderRole::Other), ("Spam", FolderRole::Junk),
                             ("Trash", FolderRole::Trash), ("Archive", FolderRole::Archive), ("Sent", FolderRole::Sent), ("Drafts", FolderRole::Drafts)] {
            s.save_folder(&a.id, name, Some("/"), role).unwrap();
        }
        s.save_folder(&other.id, "Elsewhere", Some("/"), FolderRole::Other).unwrap();
        let travel = s.save_folder(&a.id, "Travel", Some("/"), FolderRole::Other).unwrap();
        s.save_message(&Message { summary: MessageSummary { account: a.id.clone(), folder: travel, uid: 1, date: 5,
            from_address: "trains@example.test".into(), subject: "Tickets".into(), message_id: "t1@example.test".into(), ..Default::default() },
            body_text: "seat 12".into(), body_html: None }).unwrap();
        (a, travel)
    };
    let folders = core.folders(Some(a.id.clone())).await.unwrap();
    assert_eq!(folders.iter().map(|f| (f.path.as_str(), f.name.as_str(), f.depth)).collect::<Vec<_>>(),
        [("Spam", "Spam", 0), ("Travel", "Travel", 0), ("Travel / Trains", "Trains", 1), ("Travel 2", "Travel 2", 0)]);
    assert_eq!((folders[1].id, folders[1].unread), (travel, 1));
    assert_eq!(core.folders(None).await.unwrap().len(), 5, "every account's folders without a filter");
    assert!(matches!(core.folders(Some("missing".into())).await, Err(MailError::NotFound)));
    let rows = core.folder_mail(travel, 20, 0).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.subject.as_str()).collect::<Vec<_>>(), ["Tickets"]);
    assert!(core.folder_mail(travel, 20, 1).await.unwrap().is_empty());
    assert!(matches!(core.folder_mail(-1, 20, 0).await, Err(MailError::NotFound)));
}

#[tokio::test]
async fn account_name_is_trimmed_and_an_empty_name_falls_back_to_the_address() {
    let (_dir, core) = fixture();
    let a = fixture_account(&core.stores.local.lock().unwrap(), "name@example.test", 1);
    assert_eq!(core.set_account_name(a.id.clone(), "  Ada Lovelace ".into()).await.unwrap().display_name, "Ada Lovelace");
    assert_eq!(core.accounts().await.unwrap()[0].display_name, "Ada Lovelace");
    assert_eq!(core.set_account_name(a.id.clone(), "   ".into()).await.unwrap().display_name, "name@example.test");
    assert!(matches!(core.set_account_name("missing".into(), "x".into()).await, Err(MailError::NotFound)));
}

#[tokio::test]
async fn account_nickname_is_local_and_clears_to_the_address() {
    let (_dir, core) = fixture();
    let a = fixture_account(&core.stores.local.lock().unwrap(), "firstname.lastname@gmail.com", 1);
    let named = core.set_account_name(a.id.clone(), "Ada".into()).await.unwrap();
    assert_eq!(named.label, a.email);
    let saved = core.set_account_nickname(a.id.clone(), " Work ".into()).await.unwrap();
    assert_eq!(saved.nickname.as_deref(), Some("Work"));
    assert_eq!(saved.short_label, "Work");
    assert_eq!(saved.label_with_email, "Work · firstname.lastname@gmail.com");
    assert_eq!(saved.display_name, "Ada");
    assert_eq!(core.accounts().await.unwrap()[0].label, "Work");
    let cleared = core.set_account_nickname(a.id, "  ".into()).await.unwrap();
    assert_eq!(cleared.nickname, None);
    assert_eq!(cleared.short_label, "first…@gmail.com");
    assert_eq!(cleared.label, a.email);
    assert_eq!(cleared.label_with_email, a.email);
    assert!(matches!(core.set_account_nickname("missing".into(), "x".into()).await, Err(MailError::NotFound)));
}

/// An IMAP server holding one message (UID 1) that moves through `destinations` in order, one connection each.
async fn moving_server(listener: tokio::net::TcpListener, destinations: &[&str]) {
    let mut location = "INBOX".to_string();
    for destination in destinations {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
        let mut selected = String::new();
        let mut moved = false;
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
            let data = if cmd.starts_with("LOGIN ") { String::new() }
            else if cmd == "CAPABILITY" { "* CAPABILITY IMAP4rev1 MOVE\r\n".into() }
            else if let Some(name) = cmd.strip_prefix("SELECT ") {
                selected = name.trim_matches('"').into();
                "* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n".into()
            } else if cmd.starts_with("UID MOVE ") {
                assert_eq!(cmd, format!("UID MOVE 1 \"{destination}\""));
                assert_eq!(selected, location);
                location = destination.to_string(); moved = true; String::new()
            } else if cmd == "UID SEARCH ALL" {
                if selected == location { "* SEARCH 1\r\n".into() } else { "* SEARCH\r\n".into() }
            } else if cmd.contains("BODYSTRUCTURE") {
                let header = "From: sender@example.test\r\nSubject: Receipt\r\nMessage-ID: <m1@example.test>\r\nContent-Type: text/plain\r\n\r\n";
                format!("* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 200 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1) BODY[HEADER]<0> {{{}}}\r\n{header})\r\n", header.len())
            } else if cmd == "UID FETCH 1 (UID BODY.PEEK[TEXT])" { "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\nbody)\r\n".into() }
            else if cmd == "UID FETCH 1 (UID FLAGS)" { "* 1 FETCH (UID 1 FLAGS ())\r\n".into() }
            else if cmd == "LOGOUT" { "* BYE bye\r\n".into() }
            else { panic!("unexpected command {cmd}"); };
            socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
            if cmd == "LOGOUT" { break; }
        }
        assert!(moved);
    }
}

#[tokio::test]
async fn move_to_folder_and_undo_move_the_message_back() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, id, receipts) = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "mover@example.test", listener.local_addr().unwrap().port());
            let id = mail(&mut s, &a, 1, 1);
            let receipts = s.save_folder(&a.id, "Receipts", None, FolderRole::Other).unwrap();
            s.reset_uidvalidity(receipts, 7).unwrap();
            (a, id, receipts)
        };
        let server = tokio::spawn(moving_server(listener, &["Receipts", "INBOX"]));
        let changes = core.move_to_folder(vec![id], receipts).await.unwrap();
        assert!(core.inbox(20, 0).await.unwrap().is_empty());
        assert_eq!(core.folder_mail(receipts, 20, 0).await.unwrap().len(), 1);
        assert_eq!((changes.len(), changes[0].to_folder, changes[0].header_id.as_str()), (1, receipts, "m1@example.test"));
        core.undo(changes).await.unwrap();
        server.await.unwrap();
        assert_eq!(core.mailbox(Some(a.id.clone()), Mailbox::Inbox, 20, 0).await.unwrap().len(), 1);
        assert!(core.folder_mail(receipts, 20, 0).await.unwrap().is_empty());
    }).await.unwrap();
}

#[tokio::test]
async fn empty_trash_deletes_only_the_chosen_accounts_trash() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, other) = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "trash@example.test", listener.local_addr().unwrap().port());
            // Port 1 refuses: emptying must never connect to the other account.
            let other = fixture_account(&s, "other@example.test", 1);
            for account in [&a, &other] {
                let trash = s.save_folder(&account.id, "Trash", None, FolderRole::Trash).unwrap();
                s.reset_uidvalidity(trash, 7).unwrap();
                s.save_message(&Message { summary: MessageSummary { account: account.id.clone(), folder: trash, uid: 1, date: 1,
                    subject: "Old".into(), message_id: format!("old@{}", account.email), ..Default::default() },
                    body_text: String::new(), body_html: None }).unwrap();
            }
            (a, other)
        };
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            let script = [
                ("LOGIN \"trash@example.test\" \"fixture\"", ""),
                ("CAPABILITY", "* CAPABILITY IMAP4rev1 UIDPLUS\r\n"),
                ("SELECT \"Trash\"", "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n"),
                ("UID SEARCH ALL", "* SEARCH 1\r\n"),
                ("UID STORE 1 +FLAGS.SILENT (\\Deleted)", ""),
                ("UID EXPUNGE 1", ""),
                ("SELECT \"Trash\"", "* 0 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n"),
                ("UID SEARCH ALL", "* SEARCH\r\n"),
                ("UID SEARCH ALL", "* SEARCH\r\n"),
                ("LOGOUT", "* BYE bye\r\n"),
            ];
            for (command, data) in script {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, actual) = line.trim_end().split_once(' ').unwrap();
                assert_eq!(actual, command);
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
            }
        });
        core.empty_trash(Some(a.id.clone())).await.unwrap();
        server.await.unwrap();
        assert!(core.mailbox(Some(a.id), Mailbox::Trash, 20, 0).await.unwrap().is_empty());
        assert_eq!(core.mailbox(Some(other.id), Mailbox::Trash, 20, 0).await.unwrap().len(), 1);
    }).await.unwrap();
}

#[tokio::test]
async fn moving_later_mail_to_its_own_folder_ends_the_snooze_and_undo_restores_it() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (a, id, inbox) = {
            let mut s = core.stores.local.lock().unwrap();
            let a = fixture_account(&s, "later@example.test", listener.local_addr().unwrap().port());
            let id = mail(&mut s, &a, 1, 1);
            let inbox = s.message_summary(id).unwrap().folder;
            (a, id, inbox)
        };
        // The server folder is unchanged, so only a login and a logout reach it.
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            for (command, data) in [("LOGIN \"later@example.test\" \"fixture\"", ""), ("CAPABILITY", "* CAPABILITY IMAP4rev1 MOVE\r\n"), ("LOGOUT", "* BYE bye\r\n")] {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, actual) = line.trim_end().split_once(' ').unwrap();
                assert_eq!(actual, command);
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
            }
        });
        let until = now() + 3600;
        core.later(vec![id], until).await.unwrap();
        assert!(core.mailbox(Some(a.id.clone()), Mailbox::Inbox, 20, 0).await.unwrap().is_empty());
        let changes = core.move_to_folder(vec![id], inbox).await.unwrap();
        server.await.unwrap();
        assert_eq!((changes[0].from_folder, changes[0].to_folder, changes[0].snoozed_until), (inbox, inbox, Some(until)));
        assert_eq!(core.mailbox(Some(a.id.clone()), Mailbox::Inbox, 20, 0).await.unwrap().len(), 1, "back in its folder, out of Later");
        core.undo(changes).await.unwrap();
        assert_eq!(core.mailbox(Some(a.id), Mailbox::Later, 20, 0).await.unwrap().len(), 1, "Undo snoozes it again");
    }).await.unwrap();
}

#[tokio::test]
async fn create_folder_checks_the_name_as_desktop_and_creates_it_on_the_server() {
    let (_dir, core) = fixture();
    tokio::time::timeout(HANG, async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let a = fixture_account(&core.stores.local.lock().unwrap(), "folders@example.test", listener.local_addr().unwrap().port());
        // No folder list yet: desktop's words, and no connection.
        let refused = |result: Result<MailFolder>| match result { Err(MailError::Failed { reason }) => reason, other => panic!("{other:?}") };
        assert_eq!(refused(core.create_folder(a.id.clone(), "Taxes".into()).await), "Sync folders before creating a folder");
        {
            let s = core.stores.local.lock().unwrap();
            s.save_folder(&a.id, "INBOX", Some("/"), FolderRole::Inbox).unwrap();
            s.save_folder(&a.id, "Receipts", Some("/"), FolderRole::Other).unwrap();
        }
        assert_eq!(refused(core.create_folder(a.id.clone(), "   ".into()).await), "Enter a folder name");
        assert_eq!(refused(core.create_folder(a.id.clone(), "receipts".into()).await), "A folder with this name already exists");
        assert_eq!(refused(core.create_folder(a.id.clone(), "Travel/Trains".into()).await), "Folder names cannot contain the hierarchy delimiter");
        assert_eq!(refused(core.create_folder(a.id.clone(), "Tax\nes".into()).await), "Invalid folder name");
        assert!(matches!(core.create_folder("missing".into(), "Taxes".into()).await, Err(MailError::NotFound)));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"* OK fixture\r\n").await.unwrap();
            let script = [
                ("LOGIN \"folders@example.test\" \"fixture\"", ""),
                ("CAPABILITY", "* CAPABILITY IMAP4rev1\r\n"),
                ("CREATE \"Taxes\"", ""),
                ("LIST \"\" \"*\"", "* LIST () \"/\" \"INBOX\"\r\n* LIST () \"/\" \"Receipts\"\r\n* LIST () \"/\" \"Taxes\"\r\n"),
                ("LOGOUT", "* BYE bye\r\n"),
            ];
            for (command, data) in script {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                let (tag, actual) = line.trim_end().split_once(' ').unwrap();
                assert_eq!(actual, command);
                socket.get_mut().write_all(format!("{data}{tag} OK done\r\n").as_bytes()).await.unwrap();
            }
        });
        // Trimmed as desktop's input is.
        let created = core.create_folder(a.id.clone(), "  Taxes ".into()).await.unwrap();
        server.await.unwrap();
        assert_eq!((created.name.as_str(), created.path.as_str(), created.depth, created.account.as_str()), ("Taxes", "Taxes", 0, a.id.as_str()));
        assert!(core.folders(Some(a.id.clone())).await.unwrap().contains(&created), "the new folder lists with the others");
    }).await.unwrap();
}

#[test]
fn browser_sign_in_replaces_the_credential_and_keeps_the_account() {
    let (dir, core) = fixture();
    let mut store = core.stores.local.lock().unwrap();
    let mut old = fixture_account(&store, "work@example.com", 3143);
    old.imap.host = "IMAP.GMAIL.COM".into();
    old.imap.security = Security::Tls;
    old.display_name = "Work".into();
    old.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
    store.save_account(&old).unwrap();
    store.set_signature(&old.id, "Work signature").unwrap();
    let draft = lagom_core::outbox::Draft { id: "draft".into(), account: old.id.clone(), text: "Unsent".into(), ..Default::default() };
    store.save_draft(&draft).unwrap();
    let queued = store.enqueue(&old, &Outgoing { to: vec!["reader@example.com".into()], text: "Queued".into(), ..Default::default() }, 0).unwrap();
    let message = mail(&mut store, &old, 1, 1);
    let browser = |source: &Account, email: &str, subject: &str| {
        let mut account = source.clone();
        account.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
        account.provider_subject = Some(subject.into());
        lagom_core::oauth::SignedIn { account, email: email.into(), display_name: "Provider".into(),
            scopes: "mail".into(), refresh_token: Zeroizing::new("replacement".into()),
            access_token: Zeroizing::new("access".into()), expires_in: 3600 }
    };
    let email = "WORK@example.com";
    assert!(store.save_browser_sign_in(browser(&old, email, "one"), None).is_err());
    for wrong in ["else@example.com", email] {
        let mut target = old.clone();
        if wrong == email { target.imap.username = "else@example.com".into(); }
        store.save_account(&target).unwrap();
        let error = store.save_browser_sign_in(browser(&target, wrong, "one"), Some(&old.id)).unwrap_err();
        assert_eq!(error.to_string(), format!("Google signed in as {wrong}, which is not this account."));
        assert_eq!(old.password().unwrap().as_str(), "fixture");
    }
    store.save_account(&old).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER fail_scopes BEFORE UPDATE OF scopes ON accounts
        BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;").unwrap();
    assert!(store.save_browser_sign_in(browser(&old, email, "one"), Some(&old.id)).is_err());
    db.execute_batch("DROP TRIGGER fail_scopes").unwrap();
    let pending: String = db.query_row("SELECT credential_key FROM pending_credentials", [], |r| r.get(0)).unwrap();
    let mut orphan = old.clone();
    orphan.credential_key = Some(pending);
    orphan.set_password("interrupted").unwrap();
    drop(Store::open(store.path()).unwrap());
    assert!(orphan.password().is_err());
    assert_eq!(old.password().unwrap().as_str(), "fixture");
    memory_secrets::deny_deletes(Some(&old.id));
    let saved = store.save_browser_sign_in(browser(&old, email, "one"), Some(&old.id)).unwrap();
    drop(Store::open(store.path()).unwrap());
    let pending: String = db.query_row("SELECT credential_key FROM pending_credentials WHERE account=?1", [&old.id], |r| r.get(0)).unwrap();
    assert_eq!(pending, "");
    assert!(old.password().is_ok());
    memory_secrets::deny_deletes(None);
    db.execute("INSERT INTO pending_credentials VALUES (?1,?2)", rusqlite::params![saved.id, saved.credential_key]).unwrap();
    drop(Store::open(store.path()).unwrap());
    assert_eq!(saved.password().unwrap().as_str(), "replacement");
    assert!(old.password().is_err());
    assert!(store.save_browser_sign_in(browser(&saved, email, "two"), Some(&saved.id)).is_err());
    let renewed = store.save_browser_sign_in(browser(&saved, email, "one"), Some(&saved.id)).unwrap();
    Store::persist_rotated_token(store.path(), &saved, "replacement", "stale").unwrap();
    assert!(saved.password().is_err());
    assert_eq!(renewed.provider_subject.as_deref(), Some("one"));
    let accounts = store.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    let a = &accounts[0];
    assert_eq!(a.id, old.id);
    assert_eq!(a.display_name, old.display_name);
    assert_eq!(store.signature(&a.id).unwrap(), "Work signature");
    assert_eq!(store.draft(&draft.id).unwrap(), draft);
    assert_eq!(store.due_outbox(&a.id, 0).unwrap(), [queued]);
    assert_eq!(a.imap, old.imap);
    assert_eq!(a.auth, renewed.auth);
    assert_eq!(a.password().unwrap().as_str(), "replacement");
    assert_eq!(store.account_scopes(&a.id).unwrap(), "mail");
    assert_eq!(store.message(message).unwrap().summary.account, old.id);
    db.execute("INSERT INTO pending_credentials VALUES (?1,?2)", rusqlite::params![old.id, orphan.credential_key]).unwrap();
    orphan.set_password("leftover").unwrap();
    store.remove_credentials_and_account(&a.id, Account::delete_password).unwrap();
    assert!(matches!(store.save_browser_sign_in(browser(a, email, "one"), Some(&a.id)), Err(lagom_core::Error::NotFound)));
    Store::persist_rotated_token(store.path(), a, "replacement", "removed").unwrap();
    assert!(orphan.password().is_err());
    assert!(old.password().is_err());
    assert!(a.password().is_err());
}

#[test]
fn rotated_token_waits_for_credential_replacement() {
    let (_dir, core) = fixture();
    let store = core.stores.local.lock().unwrap();
    let account = fixture_account(&store, "rotation@example.com", 1);
    let path = store.path().to_path_buf();
    let mut writer = rusqlite::Connection::open(&path).unwrap();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
    tx.execute("UPDATE accounts SET credential_key='replacement' WHERE id=?1", [&account.id]).unwrap();

    std::thread::scope(|scope| {
        let (started, ready) = std::sync::mpsc::channel();
        let (finished, done) = std::sync::mpsc::channel();
        let account = &account;
        scope.spawn(move || {
            started.send(()).unwrap();
            Store::persist_rotated_token(&path, account, "fixture", "stale").unwrap();
            finished.send(()).unwrap();
        });
        ready.recv().unwrap();
        assert!(matches!(done.recv_timeout(std::time::Duration::from_millis(50)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
        tx.commit().unwrap();
        done.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    });
    assert_eq!(account.password().unwrap().as_str(), "fixture");
}

#[tokio::test]
async fn new_google_sign_in_uses_the_returned_planner_scopes() {
    for (scopes, granted) in [("https://mail.google.com/", false), (lagom_core::oauth::GOOGLE_TASKS_SCOPE, true),
        ("https://www.googleapis.com/auth/calendar.readonly", true)] {
        let (_dir, core) = fixture();
        let server = ServerConfig { host: "imap.gmail.com".into(), port: 993, username: "grant@example.test".into(), security: Security::Tls };
        let mut a = Account::new(server.username.clone(), server.clone(), server).unwrap();
        a.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
        a.provider_subject = Some("subject".into());
        let signed = lagom_core::oauth::SignedIn { email: a.email.clone(), display_name: a.display_name.clone(),
            account: a, scopes: scopes.into(), refresh_token: Zeroizing::new("new".into()),
            access_token: Zeroizing::new("access".into()), expires_in: 3600 };
        assert_eq!(core.install_sign_in(signed, None).await.unwrap().calendar_grant, granted);
    }
}

#[tokio::test]
async fn calendar_grant_waits_for_planner_but_not_mail_locks() {
    let (_dir, core) = fixture();
    let store = core.stores.local.lock().unwrap();
    let mut a = fixture_account(&store, "grant@example.test", 1);
    a.imap.host = "imap.gmail.com".into();
    a.imap.security = Security::Tls;
    store.save_account(&a).unwrap();
    drop(store);
    let target = a.id.clone();
    a.provider_subject = Some("subject".into());
    let signed = lagom_core::oauth::SignedIn { email: a.email.clone(), display_name: a.display_name.clone(),
        account: a, scopes: lagom_core::oauth::GOOGLE_CALENDAR_SCOPES.into(), refresh_token: Zeroizing::new("new".into()),
        access_token: Zeroizing::new("access".into()), expires_in: 3600 };
    let _sync = core.stores.sync.lock().unwrap();
    let _folder = core.stores.network.lock().await;
    let calendar = core.stores.calendar.lock().unwrap();
    let mut install = std::pin::pin!(core.install_sign_in(signed, Some(target.clone())));
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100), &mut install).await.is_err());
    core.stores.local.lock().unwrap().drop_calendar_scopes(&target).unwrap();
    drop(calendar);
    let result = tokio::time::timeout(HANG, install).await.unwrap().unwrap();
    assert!(result.calendar_grant);
    assert_eq!(result.account.id, target);
    assert_eq!(core.stores.local.lock().unwrap().account_scopes(&target).unwrap(), lagom_core::oauth::GOOGLE_CALENDAR_SCOPES);
}

#[tokio::test]
async fn planner_sync_reports_a_failed_granted_service() {
    let (_dir, core) = fixture();
    let id = {
        let s = core.stores.local.lock().unwrap();
        let mut a = fixture_account(&s, "planner@example.test", 1);
        a.auth = lagom_core::account::Auth::OAuth(lagom_core::oauth::Provider::Google);
        s.save_authorized_account(&a, lagom_core::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
        a.delete_password().unwrap();
        a.id
    };
    assert!(core.sync_google(id).await.is_err());
}

#[tokio::test]
async fn foreground_cleanup_clears_the_pending_vacuum_once() {
    let (dir, core) = fixture();
    let db = rusqlite::Connection::open(dir.path().join("lagom.sqlite3")).unwrap();
    db.execute("INSERT INTO pending_vacuum VALUES (1)", []).unwrap();
    let pending = || db.query_row("SELECT count(*) FROM pending_vacuum", [], |r| r.get::<_, u32>(0)).unwrap();
    assert_eq!(pending(), 1);
    // A running sync owns the store: the cleanup waits for the next foreground start.
    {
        let _sync = core.stores.sync.lock().unwrap();
        assert!(!core.clean_up_store().await.unwrap());
    }
    {
        // A draft save on the local lane likewise.
        let _local = core.stores.local.lock().unwrap();
        assert!(!core.clean_up_store().await.unwrap());
    }
    assert_eq!(pending(), 1);
    assert!(core.clean_up_store().await.unwrap());
    assert_eq!(pending(), 0);
    // Nothing pending: a no-op that reports done.
    assert!(core.clean_up_store().await.unwrap());
}
