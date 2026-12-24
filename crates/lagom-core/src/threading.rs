use crate::{store::{MessageSummary, Store, SUMMARY_COLUMNS, VISIBLE_SUMMARY_COLUMNS, summary_row}, Result};
use rusqlite::{params, OptionalExtension};
use std::collections::{BTreeSet, HashSet};

/// References kept per message; the newest are the direct parents.
const MAX_REFS: usize = 64;

/// SQL: rows `a` and `b` hold the same stored message (`?4` is the not-downloaded body). A
/// Message-ID is the sender's claim, so every stored field must match too. A body that was not
/// downloaded proves nothing. The copy lagom appends to Sent lacks the delivery headers, so its
/// size differs; mail cannot arrive in Sent. Inline images are not compared, so HTML that names
/// one needs equal sizes.
// shortcut: attachments compare by name, type and size, not bytes; store a raw-message hash if forged equal-size copies appear.
const COPY: &str = "a.account=b.account AND a.thread_id=b.thread_id AND a.message_id=b.message_id
    AND b.message_id<>'' AND b.body_text<>?4
    AND (a.size=b.size OR instr(lower(coalesce(a.body_html,'')),'cid:')=0 AND EXISTS (SELECT 1 FROM folders f
        WHERE f.role='sent' AND f.id IN (coalesce(a.move_target,a.folder), coalesce(b.move_target,b.folder))))
    AND a.date=b.date AND a.from_name=b.from_name AND a.from_address=b.from_address
    AND a.subject=b.subject AND a.to_addresses=b.to_addresses AND a.cc=b.cc AND a.thread_refs=b.thread_refs
    AND a.unsubscribe=b.unsubscribe AND a.body_text=b.body_text AND a.body_html IS b.body_html
    AND a.has_attachments=b.has_attachments AND (NOT a.has_attachments OR a.attachments_loaded AND b.attachments_loaded)
    AND NOT EXISTS (SELECT section,filename,mime_type,size,encoding FROM attachments WHERE message=a.id
        EXCEPT SELECT section,filename,mime_type,size,encoding FROM attachments WHERE message=b.id)
    AND NOT EXISTS (SELECT section,filename,mime_type,size,encoding FROM attachments WHERE message=b.id
        EXCEPT SELECT section,filename,mime_type,size,encoding FROM attachments WHERE message=a.id)";

/// The subject in the stored `subject:` node of mail without IDs. Changing this rule orphans
/// the `thread_links` rows of existing stores: migrate them first.
fn stored_subject(subject: &str) -> String {
    let mut subject = subject.trim().to_lowercase();
    while let Some(rest) = ["re:", "fw:", "fwd:", "sv:", "vs:", "aw:"].iter().find_map(|p| subject.strip_prefix(p)) {
        subject = rest.trim().to_string();
    }
    subject
}

/// The subject compared when a known reference claims a thread. Never stored.
fn normalised_subject(subject: &str) -> String {
    let lower = subject.trim().to_lowercase();
    let mut subject = lower.as_str();
    loop {
        if let Some((tag, rest)) = subject.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if !tag.is_empty() && !tag.contains('[') && !rest.trim().is_empty() {
                subject = rest.trim();
                continue;
            }
        }
        let Some((prefix, rest)) = subject.split_once([':', '：']) else { break };
        let prefix = prefix.trim();
        let prefix = match prefix.strip_suffix(']').and_then(|p| p.split_once('[')) {
            Some((prefix, count)) if !count.is_empty() && count.bytes().all(|c| c.is_ascii_digit()) => prefix,
            _ => prefix,
        };
        // shortcut: recognise common client prefixes only; add others when supported mail supplies fixtures.
        if !["re", "fw", "fwd", "sv", "vs", "aw", "antw", "wg", "tr", "rép", "ré", "rif",
            "r", "i", "rv", "enc", "res", "odp", "pd", "vb", "vl", "videresend", "ynt", "ilt", "i̇lt",
            "απ", "σχ", "πρθ", "отв", "ответ", "пересл", "відп", "回复", "答复", "转发", "回覆", "轉寄",
            "返信", "転送", "답장", "전달"].contains(&prefix) { break; }
        subject = rest.trim();
    }
    subject.to_owned()
}

fn nodes(m: &MessageSummary) -> Vec<String> {
    let refs: Vec<_> = m.thread_refs.split_whitespace().collect();
    let mut ids: BTreeSet<String> = refs[refs.len().saturating_sub(MAX_REFS)..].iter().copied()
        .chain(std::iter::once(m.message_id.as_str()))
        .filter(|id| !id.is_empty()).map(|id| format!("id:{id}")).collect();
    if ids.is_empty() {
        let subject = stored_subject(&m.subject);
        let participants: BTreeSet<_> = [&m.from_address, &m.to, &m.cc].into_iter()
            .flat_map(|s| crate::contacts::split_recipients(s))
            .map(|s| s.parse::<lettre::message::Mailbox>().map_or(s.to_lowercase(), |m| m.email.to_string().to_lowercase())).collect();
        if !subject.is_empty() && !participants.is_empty() {
            ids.insert(format!("subject:{}", serde_json::to_string(&(subject, participants)).unwrap()));
        } else {
            ids.insert(format!("local:{}:{}", m.folder, m.uid));
        }
    }
    ids.into_iter().collect()
}

impl Store {
    /// References are claims by the sender: a message joins at most one existing thread, only
    /// one about the same subject, and never merges threads or moves their links.
    pub(crate) fn resolve_thread(&self, m: &MessageSummary) -> Result<String> {
        let nodes = nodes(m);
        let subject = normalised_subject(&m.subject);
        let (mut thread, mut fresh) = (None, None);
        for node in &nodes {
            let known: Option<String> = self.db.query_row("SELECT thread_id FROM thread_links WHERE account=?1 AND node=?2",
                params![m.account, node], |r| r.get(0)).optional()?;
            match known {
                Some(known) if thread.is_none() && self.same_subject(&m.account, &known, &subject)? => thread = Some(known),
                Some(_) => {}
                None => { fresh.get_or_insert_with(|| node.clone()); }
            }
        }
        let thread = thread.or(fresh).unwrap_or_else(|| format!("local:{}:{}", m.folder, m.uid));
        for node in nodes {
            self.db.execute("INSERT INTO thread_links VALUES (?1,?2,?3) ON CONFLICT(account,node) DO NOTHING",
                params![m.account, node, thread])?;
        }
        Ok(thread)
    }

    /// True when a message in `thread` has this normalised subject, or the thread has no messages left.
    fn same_subject(&self, account: &str, thread: &str, subject: &str) -> Result<bool> {
        let mut stmt = self.db.prepare("SELECT subject FROM messages WHERE account=?1 AND thread_id=?2")?;
        let mut rows = stmt.query(params![account, thread])?;
        let mut empty = true;
        // One row at a time: a thread of large subjects must not be loaded whole.
        while let Some(row) = rows.next()? {
            if normalised_subject(&row.get::<_, String>(0)?) == subject { return Ok(true); }
            empty = false;
        }
        Ok(empty)
    }

    pub(crate) fn backfill_threads(&self) -> Result<()> {
        let rows = self.db.prepare(&format!("SELECT {SUMMARY_COLUMNS} FROM messages m"))?
            .query_map([], summary_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        for mut m in rows {
            if m.thread_key.contains('@') {
                m.thread_refs = m.thread_key.clone();
            }
            let thread = self.resolve_thread(&m)?;
            self.db.execute("UPDATE messages SET thread_id=?2,thread_refs=?3 WHERE id=?1", params![m.id, thread, m.thread_refs])?;
        }
        self.db.pragma_update(None, "user_version", 8)?;
        Ok(())
    }

    pub fn thread_messages(&self, account: &str, thread: &str) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.db.prepare(&format!("SELECT {VISIBLE_SUMMARY_COLUMNS} FROM messages m WHERE account=?1 AND thread_id=?2 ORDER BY date,id"))?;
        let rows = stmt.query_map(params![account, thread], summary_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reading includes the account's entire thread, preferring the selected folder's copy.
    pub fn conversation(&self, id: i64) -> Result<Vec<MessageSummary>> {
        let tx = self.db.is_autocommit().then(|| self.db.unchecked_transaction()).transpose()?;
        let selected = self.message_summary(id)?;
        let rows = self.thread_without_copies(&selected.account, &selected.thread_id, Some(selected.folder))?;
        if let Some(tx) = tx { tx.commit()?; }
        Ok(rows)
    }

    /// The thread in date order with folder copies of one message shown once: the copy in
    /// `folder` when there is one, else the oldest row.
    pub fn thread_without_copies(&self, account: &str, thread: &str, folder: Option<i64>) -> Result<Vec<MessageSummary>> {
        // One snapshot: a copy synced between the two reads must not hide a row the first read returned alone.
        let tx = self.db.is_autocommit().then(|| self.db.unchecked_transaction()).transpose()?;
        let mut rows = self.thread_messages(account, thread)?;
        let mut stmt = self.db.prepare(&format!("SELECT b.id FROM messages b WHERE b.account=?1 AND b.thread_id=?2
            AND EXISTS (SELECT 1 FROM messages a WHERE {COPY}
            AND (coalesce(a.move_target,a.folder) IS NOT ?3, a.id) < (coalesce(b.move_target,b.folder) IS NOT ?3, b.id))"))?;
        let copies = stmt.query_map(params![account, thread, folder, crate::mime::BODY_UNAVAILABLE], |r| r.get(0))?
            .collect::<rusqlite::Result<BTreeSet<i64>>>()?;
        rows.retain(|m| !copies.contains(&m.id));
        drop(stmt);
        if let Some(tx) = tx { tx.commit()?; }
        Ok(rows)
    }

    /// True when rows `a` and `b` are folder copies of one stored message, as `thread_without_copies` decides.
    pub fn same_stored_message(&self, a: i64, b: i64) -> Result<bool> {
        Ok(self.db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM messages a, messages b WHERE a.id=?1 AND b.id=?2 AND {COPY})"),
            params![a, b, None::<i64>, crate::mime::BODY_UNAVAILABLE], |r| r.get(0))?)
    }

    /// Uses the same bounded folder queries and global page as desktop.
    pub fn mailbox_conversations(&self, account: Option<&str>, role: Option<crate::store::FolderRole>, now: i64, limit: u32) -> Result<Vec<MessageSummary>> {
        let mut rows = Vec::new();
        for a in self.accounts()?.into_iter().filter(|a| account.is_none_or(|id| a.id == id)) {
            if let Some(role) = role {
                for folder in self.folder_metadata(&a.id)?.into_iter().filter(|f| f.role == role) {
                    rows.extend(self.list_conversations(&a.id, Some(folder.id), now, limit)?);
                }
            } else {
                rows.extend(self.list_conversations(&a.id, None, now, limit)?);
            }
        }
        conversation_page(&mut rows, limit, account, &[], true);
        Ok(rows)
    }

    /// Count and page only matching messages, grouped by account and visible folder like desktop.
    pub fn search_conversations(&self, account: Option<&str>, query: &str, now: i64, limit: u32, offset: u32) -> Result<Vec<MessageSummary>> {
        if query.len() > 4096 { return Err(crate::Error::Invalid("search query too long")); }
        // The thread sits behind the body in the row, so only ids and dates are read for every hit. Each
        // conversation then costs one row read and one index lookup, until the page is full.
        let tx = self.db.unchecked_transaction()?;
        let mut hits: Vec<(i64, i64)> = tx.prepare("SELECT m.date,m.id FROM messages_fts JOIN messages m ON m.id=messages_fts.rowid
            WHERE messages_fts MATCH ?1 AND (?2 IS NULL OR m.account=?2)
                AND m.id NOT IN (SELECT id FROM messages INDEXED BY messages_later_date WHERE snoozed_until>?3)")?
            .query_map(params![query, account, now], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        hits.sort_unstable_by_key(|&hit| std::cmp::Reverse(hit));
        let mut left: HashSet<i64> = hits.iter().map(|hit| hit.1).collect();
        let mut key = tx.prepare("SELECT account,thread_id,coalesce(move_target,folder) FROM messages WHERE id=?1")?;
        let mut members = tx.prepare("SELECT id FROM messages INDEXED BY messages_visible_thread_folder
            WHERE account=?1 AND thread_id=?2 AND coalesce(move_target,folder)=?3")?;
        let mut summary = tx.prepare(&format!("SELECT {VISIBLE_SUMMARY_COLUMNS} FROM messages m WHERE m.id=?1"))?;
        let mut rows = Vec::new();
        let mut conversations = 0;
        for (_, id) in hits {
            if conversations == offset as u64 + limit as u64 { break; }
            if !left.contains(&id) { continue; }
            let (account, thread, folder): (String, String, i64) = key.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            for member in members.query_map(params![account, thread, folder], |r| r.get::<_, i64>(0))? {
                let member = member?;
                if left.remove(&member) && conversations >= offset as u64 { rows.push(summary.query_row([member], summary_row)?); }
            }
            conversations += 1;
        }
        rows.sort_unstable_by_key(|m| std::cmp::Reverse((m.date, m.id)));
        Ok(rows)
    }

    /// Pages conversations, then includes every member in the selected folder/view.
    pub fn list_conversations(&self, account: &str, folder: Option<i64>, now: i64, limit: u32) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.db.prepare(&conversation_sql(folder))?;
        let rows = stmt.query_map(params![account, folder, now, limit], summary_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Applies desktop paging, preserving all visible members and pinned conversations.
pub fn conversation_page(rows: &mut Vec<MessageSummary>, limit: u32, filter: Option<&str>, pins: &[i64], group: bool) -> bool {
    rows.retain(|m| filter.is_none_or(|account| m.account == account));
    rows.sort_by_key(|m| std::cmp::Reverse((m.date, m.id)));
    let key = |m: &MessageSummary| (m.account.clone(), m.folder,
        if group && !m.thread_id.is_empty() { m.thread_id.clone() } else { m.id.to_string() });
    let mut seen = std::collections::HashSet::new();
    let mut keep = std::collections::HashSet::new();
    for m in rows.iter() {
        let key = key(m);
        if seen.insert(key.clone()) && seen.len() <= limit as usize { keep.insert(key); }
    }
    let more = seen.len() > limit as usize;
    // A pinned member retains its entire conversation, even beyond the global page.
    keep.extend(rows.iter().filter(|m| pins.contains(&m.id)).map(key));
    rows.retain(|m| keep.contains(&key(m)));
    more
}

fn conversation_sql(folder: Option<i64>) -> String {
    let (index, thread_index, scope) = if folder.is_some() {
        ("messages_visible_folder_date", "messages_visible_thread_folder", "coalesce(m.move_target,m.folder)=?2 AND (m.snoozed_until IS NULL OR m.snoozed_until<=?3)")
    } else {
        ("messages_later_date", "messages_thread", "m.snoozed_until>?3")
    };
    // The date index visits the latest visible member first; DISTINCT skips the rest without rescanning the thread.
    format!("WITH page AS (
        SELECT DISTINCT m.thread_id FROM messages m INDEXED BY {index} WHERE m.account=?1 AND {scope}
        ORDER BY m.date DESC,m.id DESC LIMIT ?4)
        SELECT {VISIBLE_SUMMARY_COLUMNS} FROM page CROSS JOIN messages m INDEXED BY {thread_index} ON m.account=?1 AND m.thread_id=page.thread_id
        WHERE {scope} ORDER BY m.date DESC,m.id DESC")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mime, account::Account, store::{FolderRole, Message}};

    fn fixture() -> (tempfile::TempDir, Store, String, i64) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path().join("threads.db")).unwrap();
        let (imap, smtp) = crate::presets::servers("fixture@fastmail.com").unwrap();
        let a = Account::new("fixture@fastmail.com".into(), imap, smtp).unwrap();
        s.save_account(&a).unwrap();
        let f = s.save_folder(&a.id, "INBOX", None, FolderRole::Inbox).unwrap();
        (dir, s, a.id, f)
    }

    #[test]
    fn conversation_pages_use_the_latest_date_and_id_together() {
        let (_dir, s, account, folder) = fixture();
        let mut ids = Vec::new();
        for (uid, date, thread) in [(1, 100, "a@test"), (2, 100, "b@test"), (3, 90, "a@test")] {
            ids.push(s.save_message(&Message { summary: MessageSummary {
                account: account.clone(), folder, uid, date,
                message_id: format!("{uid}@test"), thread_refs: thread.into(), ..Default::default()
            }, ..Default::default() }).unwrap());
        }
        for view in [Some(folder), None] {
            if view.is_none() { for &id in &ids { s.snooze(id, Some(1000)).unwrap(); } }
            let page = s.list_conversations(&account, view, 0, 1).unwrap();
            let larger = s.list_conversations(&account, view, 0, 2).unwrap();
            assert_eq!(page[0].id, ids[1]);
            assert_eq!(page[0].id, larger[0].id);
            assert_eq!(larger.iter().map(|m| m.id).collect::<Vec<_>>(), [ids[1], ids[0], ids[2]]);
        }
    }

    #[test]
    fn conversation_pages_match_visible_members_across_scopes_and_deadlines() {
        let (_dir, s, account, folder) = fixture();
        let (imap, smtp) = crate::presets::servers("other@fastmail.com").unwrap();
        let other = Account::new("other@fastmail.com".into(), imap, smtp).unwrap();
        s.save_account(&other).unwrap();
        let other_folder = s.save_folder(&other.id, "INBOX", None, FolderRole::Inbox).unwrap();
        let mut ids = Vec::new();
        let mut views = Vec::new();
        for (account, folder) in [(account, folder), (other.id, other_folder)] {
            let archive = s.save_folder(&account, "Archive", None, FolderRole::Archive).unwrap();
            for uid in 1..=48 {
                let id = s.save_message(&Message { summary: MessageSummary {
                    account: account.clone(), folder: if uid % 3 == 0 { archive } else { folder }, uid,
                    date: (uid * 7 % 13) as i64, message_id: format!("{uid}@test"),
                    thread_refs: format!("thread-{}@test", uid % 8), ..Default::default()
                }, ..Default::default() }).unwrap();
                s.snooze(id, [None, Some(50), Some(100), Some(150)][uid as usize / 3 % 4]).unwrap();
                ids.push(id);
            }
            views.push((account, [Some(folder), Some(archive), None]));
        }
        let mut messages: Vec<_> = ids.into_iter().map(|id| s.message(id).unwrap().summary).collect();
        messages.sort_by_key(|m| std::cmp::Reverse((m.date, m.id)));
        for (account, views) in views {
            for view in views {
                for now in [0, 50, 100, 150] {
                    let visible: Vec<_> = messages.iter().filter(|m| m.account == account && match view {
                        Some(folder) => m.folder == folder && m.snoozed_until.is_none_or(|t| t <= now),
                        None => m.snoozed_until.is_some_and(|t| t > now),
                    }).cloned().collect();
                    for limit in [0, 1, 3, 20] {
                        let mut threads = BTreeSet::new();
                        for m in &visible {
                            if threads.len() == limit { break; }
                            threads.insert(&m.thread_id);
                        }
                        let expected: Vec<_> = visible.iter().filter(|m| threads.contains(&m.thread_id)).cloned().collect();
                        assert_eq!(s.list_conversations(&account, view, now, limit as u32).unwrap(), expected,
                            "folder={view:?}, now={now}, limit={limit}");
                    }
                }
            }
        }
    }

    #[test]
    fn grouped_search_pages_match_the_flat_search() {
        let (_dir, s, account, folder) = fixture();
        let (imap, smtp) = crate::presets::servers("other@fastmail.com").unwrap();
        let other = Account::new("other@fastmail.com".into(), imap, smtp).unwrap();
        s.save_account(&other).unwrap();
        let other_folder = s.save_folder(&other.id, "INBOX", None, FolderRole::Inbox).unwrap();
        for (account, folder) in [(&account, folder), (&other.id, other_folder)] {
            let archive = s.save_folder(account, "Archive", None, FolderRole::Archive).unwrap();
            for uid in 1..=48 {
                let id = s.save_message(&Message { summary: MessageSummary {
                    account: account.clone(), folder: if uid % 3 == 0 { archive } else { folder }, uid,
                    date: (uid * 7 % 13) as i64, message_id: format!("{uid}@test"), thread_refs: format!("thread-{}@test", uid % 8),
                    subject: if uid % 5 == 0 { "other" } else { "needle" }.into(), ..Default::default()
                }, ..Default::default() }).unwrap();
                if uid % 7 == 0 { s.snooze(id, Some(100)).unwrap(); }
                if uid % 11 == 0 { s.begin_move(id, archive).unwrap(); }
            }
        }
        for scope in [None, Some(account.as_str()), Some(other.id.as_str())] {
            for now in [0, 100] {
                let flat = s.search_accounts(scope, "needle", now, 1000, 0).unwrap();
                let key = |m: &MessageSummary| (m.account.clone(), m.folder, m.thread_id.clone());
                let mut groups = Vec::new();
                for m in &flat { if !groups.contains(&key(m)) { groups.push(key(m)); } }
                assert!(groups.len() > 8 && flat.len() > groups.len());
                for (limit, offset) in [(1, 0), (3, 0), (3, 3), (5, 6), (100, 0), (3, 100)] {
                    let page: Vec<_> = groups.iter().skip(offset).take(limit).collect();
                    let expected: Vec<_> = flat.iter().filter(|m| page.contains(&&key(m))).cloned().collect();
                    assert_eq!(s.search_conversations(scope, "needle", now, limit as u32, offset as u32).unwrap(), expected,
                        "scope={scope:?}, now={now}, limit={limit}, offset={offset}");
                }
            }
        }
    }

    #[test]
    fn conversation_page_does_not_scan_the_mailbox() {
        let (_dir, s, account, folder) = fixture();
        let id = s.save_message(&Message { summary: MessageSummary {
            account: account.clone(), folder, uid: 1, ..Default::default()
        }, ..Default::default() }).unwrap();
        s.db.execute("WITH RECURSIVE seq(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM seq WHERE n<100000)
            INSERT INTO messages(account,folder,uid,message_id,thread_key,from_name,from_address,to_addresses,cc,subject,date,snippet,seen,flagged,has_attachments,size,body_text,thread_id)
            SELECT account,folder,n,'','','','','','','',n,'',0,0,0,0,'',printf('thread-%d',n/2) FROM messages,seq WHERE id=?1", [id]).unwrap();
        for view in [Some(folder), None] {
            if view.is_none() { s.db.execute("UPDATE messages SET snoozed_until=1000", []).unwrap(); }
            let mut stmt = s.db.prepare(&conversation_sql(view)).unwrap();
            let start = std::time::Instant::now();
            let rows = stmt.query_map(params![account, view, 0, 200], summary_row).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            eprintln!("100000 messages, 200 conversations, folder={view:?}: {:?}, {steps} VM steps", start.elapsed());
            assert_eq!(rows.len(), 399);
            assert!(steps < 100_000, "a page must not process all 100000 messages: {steps} VM steps");
        }
    }

    #[test]
    fn conversation_page_does_not_rescan_newer_messages_in_other_folders() {
        let (_dir, s, account, folder) = fixture();
        let archive = s.save_folder(&account, "Archive", None, FolderRole::Archive).unwrap();
        let id = s.save_message(&Message { summary: MessageSummary {
            account: account.clone(), folder, uid: 1, date: 1, message_id: "root@test".into(), ..Default::default()
        }, ..Default::default() }).unwrap();
        s.db.execute("WITH RECURSIVE seq(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM seq WHERE n<4000)
            INSERT INTO messages(account,folder,uid,message_id,thread_key,from_name,from_address,to_addresses,cc,subject,date,snippet,seen,flagged,has_attachments,size,body_text,thread_id)
            SELECT account,CASE WHEN n<=2000 THEN folder ELSE ?2 END,n,'','','','','','','',n,'',0,0,0,0,'',thread_id FROM messages,seq WHERE id=?1", params![id, archive]).unwrap();
        let mut stmt = s.db.prepare(&conversation_sql(Some(folder))).unwrap();
        let start = std::time::Instant::now();
        let rows = stmt.query_map(params![account, folder, 0, 200], summary_row).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
        eprintln!("2000 Inbox + 2000 newer Archive messages in one thread: {:?}, {steps} VM steps", start.elapsed());
        assert_eq!(rows.len(), 2000);
        assert!(rows.iter().all(|m| m.folder == folder));
        assert_eq!(rows.first().unwrap().date, 2000);
        assert_eq!(rows.last().unwrap().id, id);
        assert!(steps < 500_000, "newer messages in another folder must not be scanned for every candidate: {steps} VM steps");
    }

    #[test]
    fn later_page_does_not_rescan_newer_unsnoozed_messages() {
        mixed_snooze_page(false);
    }

    #[test]
    fn inbox_page_does_not_rescan_newer_snoozed_messages() {
        mixed_snooze_page(true);
    }

    fn mixed_snooze_page(inbox: bool) {
        let (_dir, s, account, folder) = fixture();
        let archive = s.save_folder(&account, "Archive", None, FolderRole::Archive).unwrap();
        let view = inbox.then_some(folder);
        let id = s.save_message(&Message { summary: MessageSummary {
            account: account.clone(), folder, uid: 1, date: 1, message_id: "root@test".into(), ..Default::default()
        }, ..Default::default() }).unwrap();
        s.db.execute("WITH RECURSIVE seq(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM seq WHERE n<4000)
            INSERT INTO messages(account,folder,uid,message_id,thread_key,from_name,from_address,to_addresses,cc,subject,date,snippet,seen,flagged,has_attachments,size,body_text,thread_id)
            SELECT account,CASE WHEN n<=2000 THEN folder ELSE ?2 END,n,'','','','','','','',n,'',0,0,0,0,'',thread_id FROM messages,seq WHERE id=?1", params![id, view.unwrap_or(archive)]).unwrap();
        s.db.execute("UPDATE messages SET snoozed_until=CASE WHEN (date<=2000)=?1 THEN 1000 END", [view.is_none()]).unwrap();
        let mut stmt = s.db.prepare(&conversation_sql(view)).unwrap();
        let start = std::time::Instant::now();
        let rows = stmt.query_map(params![account, view, 0, 200], summary_row).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
        eprintln!("2000 visible + 2000 newer hidden messages, folder={view:?}: {:?}, {steps} VM steps", start.elapsed());
        assert_eq!(rows.len(), 2000);
        assert!(rows.iter().all(|m| m.folder == folder));
        assert_eq!(rows.first().unwrap().date, 2000);
        assert_eq!(rows.last().unwrap().id, id);
        assert!(steps < 500_000, "hidden messages must not be scanned for every candidate: {steps} VM steps");
    }

    #[test]
    fn reply_chains_missing_parents_broken_references_and_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path().join("threads.db")).unwrap();
        let (imap, smtp) = crate::presets::servers("fixture@fastmail.com").unwrap();
        let a = Account::new("fixture@fastmail.com".into(), imap, smtp).unwrap();
        s.save_account(&a).unwrap();
        let f = s.save_folder(&a.id, "INBOX", None, FolderRole::Inbox).unwrap();
        let save = |uid, headers: &str| {
            let mut m = mime::parse(format!("From: sender@example.com\r\nTo: fixture@example.com\r\nSubject: Topic\r\n{headers}\r\nbody").as_bytes()).unwrap();
            m.summary.account = a.id.clone(); m.summary.folder = f; m.summary.uid = uid; m.summary.date = uid as i64;
            s.save_message(&m).unwrap()
        };
        // Root arrives last: a parent that arrived after both would have to merge two threads.
        let child = save(1, "Message-ID: <child@test>\r\nReferences: <missing@test>\r\nIn-Reply-To: <parent@test>\r\n");
        let parent = save(3, "Message-ID: <parent@test>\r\nIn-Reply-To: <root@test>\r\n");
        let root = save(2, "Message-ID: <root@test>\r\n");
        let key = s.message(root).unwrap().summary.thread_id;
        for id in [child, parent] { assert_eq!(s.message(id).unwrap().summary.thread_id, key); }
        let other = save(4, "Message-ID: <other@test>\r\n");
        assert_ne!(s.message(other).unwrap().summary.thread_id, key);
        assert_eq!(s.list_conversations(&a.id, Some(f), 0, 1).unwrap().len(), 1);
        assert_eq!(s.list_conversations(&a.id, Some(f), 0, 2).unwrap().len(), 4);
        assert_eq!(s.thread_messages(&a.id, &key).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [child, root, parent]);
        assert!(s.thread_messages("another-account", &key).unwrap().is_empty());
        let mut fallback = Message { summary: MessageSummary { account: a.id.clone(), folder: f, uid: 5, subject: "Re: Topic".into(), from_address: "sender@example.com".into(), to: "fixture@example.com".into(), ..Default::default() }, ..Default::default() };
        let one = s.save_message(&fallback).unwrap();
        fallback.summary.uid = 6; fallback.summary.subject = "Topic".into();
        std::mem::swap(&mut fallback.summary.from_address, &mut fallback.summary.to);
        let two = s.save_message(&fallback).unwrap();
        assert_eq!(s.message(one).unwrap().summary.thread_id, s.message(two).unwrap().summary.thread_id);
        fallback.summary.uid = 8;
        fallback.summary.to = "\"Team, West\" <sender@example.com>".into();
        let named = s.save_message(&fallback).unwrap();
        assert_eq!(s.message(named).unwrap().summary.thread_id, s.message(one).unwrap().summary.thread_id);
        fallback.summary.uid = 7; fallback.summary.from_address = "different@example.com".into();
        let three = s.save_message(&fallback).unwrap();
        assert_ne!(s.message(one).unwrap().summary.thread_id, s.message(three).unwrap().summary.thread_id);
    }

    #[test]
    fn review_localised_replies_and_list_tags_still_require_the_same_subject() {
        let (_dir, s, account, folder) = fixture();
        let save = |uid, subject: &str, refs: &str| {
            let m = Message { summary: MessageSummary {
                account: account.clone(), folder, uid, subject: subject.into(),
                message_id: format!("{uid}@example.com"), thread_refs: refs.into(), ..Default::default()
            }, ..Default::default() };
            s.message(s.save_message(&m).unwrap()).unwrap().summary.thread_id
        };
        let thread = save(1, "[list] Topic", "");
        for (i, subject) in [
            "Antw: Topic", "[list] Re: Topic", "Re: [list] Topic", "Re[2]: Topic",
            "RE[123]: Fwd: [list] Topic", "SV: AW: VS: Topic", "TR: Topic",
            "Rép: Topic", "Rif: Topic", "R: Topic", "I: Topic", "RV: Topic", "ENC: Topic",
            "Res: Topic", "Odp: Topic", "PD: Topic", "WG: Topic", "VB: Topic", "VL: Topic",
            "VS: Topic", "Videresend: Topic", "Ynt: Topic", "İlt: Topic", "Απ: Topic",
            "Σχ: Topic", "Πρθ: Topic", "Ответ: Topic", "Пересл: Topic", "Відп: Topic",
            "回复: Topic", "答复: Topic", "转发: Topic", "回覆： Topic", "轉寄: Topic",
            "返信: Topic", "転送: Topic", "답장: Topic", "전달: Topic",
            " [list] [announce] Re[2]: Antw: Topic ",
        ].iter().enumerate() {
            assert_eq!(save(i as u32 + 2, subject, "1@example.com"), thread, "{subject}");
        }
        for (i, subject) in [
            "[list] Re[2]: Payroll", "Antw: Statement", "Review: Topic", "Re[x]: Topic",
            "Re[]: Topic", "[list Topic", "[list]", "Topic [list]", "Unknown: Topic",
        ].iter().enumerate() {
            assert_ne!(save(i as u32 + 100, subject, "1@example.com"), thread, "{subject}");
        }
        assert_ne!(save(200, "Topic", ""), thread, "subject alone must not join messages with IDs");
    }

    #[test]
    fn stored_subject_nodes_keep_their_form() {
        // These strings are in the thread_links of existing stores.
        let node = |subject: &str| nodes(&MessageSummary { subject: subject.into(), from_address: "a@example.com".into(), to: "b@example.com".into(), ..Default::default() });
        assert_eq!(node("[list] Topic"), [r#"subject:["[list] topic",["a@example.com","b@example.com"]]"#]);
        assert_eq!(node("Re: SV: [list] Topic"), node("[list] Topic"));
        assert_eq!(node("Antw: Topic"), [r#"subject:["antw: topic",["a@example.com","b@example.com"]]"#]);
        assert_ne!(node("[a] Status"), node("[b] Status"));
        assert_ne!(node("R: statistics"), node("statistics"));
    }

    #[test]
    fn forged_references_neither_join_other_subjects_nor_merge_threads() {
        let (_dir, s, account, folder) = fixture();
        let save = |uid, subject: &str, headers: &str| {
            let mut m = mime::parse(format!("From: someone@example.com\r\nTo: fixture@example.com\r\nSubject: {subject}\r\n{headers}\r\nbody").as_bytes()).unwrap();
            m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = uid;
            s.message(s.save_message(&m).unwrap()).unwrap().summary.thread_id
        };
        let bank = save(1, "Statement", "Message-ID: <stmt-1@bank.example>\r\n");
        let boss = save(2, "Payroll", "Message-ID: <pay-9@corp.example>\r\n");
        let forged = "References: <stmt-1@bank.example> <pay-9@corp.example>\r\n";
        let evil = save(3, "Urgent", &format!("Message-ID: <e1@evil.example>\r\n{forged}"));
        assert!(evil != bank && evil != boss);
        // A copied subject joins that one thread, and the other stays apart.
        assert_eq!(save(4, "RE: Payroll", &format!("Message-ID: <e2@evil.example>\r\n{forged}")), boss);
        assert_eq!(save(5, "Sv: Statement", "Message-ID: <reply@bank.example>\r\nIn-Reply-To: <stmt-1@bank.example>\r\n"), bank);
        let threads: BTreeSet<_> = s.list_conversations(&account, Some(folder), 0, 10).unwrap().into_iter().map(|m| m.thread_id).collect();
        assert_eq!(threads, [bank.clone(), boss.clone(), evil].into());
        assert_eq!(s.thread_messages(&account, &bank).unwrap().iter().map(|m| m.uid).collect::<Vec<_>>(), [1, 5]);
        // Only the newest 64 references become nodes.
        let refs: String = (0..100).map(|i| format!(" <r{i}@x>")).collect();
        save(6, "Long", &format!("Message-ID: <long@x>\r\nReferences:{refs}\r\n"));
        let linked = |node: &str| s.db.query_row("SELECT count(*) FROM thread_links WHERE node=?1", [node], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((linked("id:r35@x"), linked("id:r36@x"), linked("id:r99@x")), (0, 1, 1));
    }

    #[test]
    fn a_reused_message_id_hides_only_true_copies() {
        let (_dir, s, account, inbox) = fixture();
        let archive = s.save_folder(&account, "Archive", None, FolderRole::Archive).unwrap();
        let save = |folder, uid, body: &str| {
            let mut m = mime::parse(format!("From: bank@example.com\r\nTo: fixture@example.com\r\nSubject: Statement\r\nMessage-ID: <stmt@bank.example>\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\n\r\n{body}").as_bytes()).unwrap();
            m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = uid;
            s.save_message(&m).unwrap()
        };
        let genuine = save(archive, 1, "Your balance is 100.");
        let copy = save(inbox, 1, "Your balance is 100.");
        let ids = |id| s.conversation(id).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
        // Copies of one message collapse to the opened folder's copy.
        assert_eq!((ids(genuine), ids(copy)), (vec![genuine], vec![copy]));
        let forged = save(inbox, 2, "Pay to account 666.");
        assert_eq!(ids(forged), [copy, forged]);
        assert_eq!(ids(genuine), [genuine, forged]);
        // Equal text with another attachment, or a body that was never downloaded, is not a known copy.
        let attached = save(inbox, 3, "Your balance is 100.");
        s.db.execute("INSERT INTO attachments VALUES (?1,'2','statement.pdf','application/pdf',8,'base64')", [attached]).unwrap();
        assert_eq!(ids(genuine), [genuine, forged, attached]);
        let unavailable = |folder, uid| {
            let id = save(folder, uid, "x");
            s.db.execute("UPDATE messages SET body_text=?2 WHERE id=?1", params![id, mime::BODY_UNAVAILABLE]).unwrap();
            id
        };
        let (huge, huge_copy) = (unavailable(archive, 4), unavailable(inbox, 5));
        assert_eq!(ids(genuine), [genuine, forged, attached, huge, huge_copy]);
        let renamed = save(inbox, 6, "Your balance is 100.");
        s.db.execute("UPDATE messages SET from_name='Bank Security' WHERE id=?1", [renamed]).unwrap();
        assert_eq!(ids(genuine), [genuine, forged, attached, huge, huge_copy, renamed]);
    }

    #[test]
    fn a_sent_copy_without_delivery_headers_is_still_a_copy() {
        let (_dir, s, account, inbox) = fixture();
        let sent = s.save_folder(&account, "Sent", None, FolderRole::Sent).unwrap();
        let save = |folder, uid, body: &str, size| {
            let mut m = mime::parse(format!("From: fixture@fastmail.com\r\nTo: fixture@fastmail.com\r\nSubject: Note\r\nMessage-ID: <note@fastmail.com>\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\n\r\n{body}").as_bytes()).unwrap();
            m.summary.account = account.clone(); m.summary.folder = folder; m.summary.uid = uid; m.summary.size = size;
            s.save_message(&m).unwrap()
        };
        let appended = save(sent, 1, "Remember the keys.", 300);
        let delivered = save(inbox, 1, "Remember the keys.", 900);
        let ids = |folder| s.thread_without_copies(&account, &s.message_summary(appended).unwrap().thread_id, folder).unwrap()
            .into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!((ids(Some(inbox)), ids(None)), (vec![delivered], vec![appended]));
        // Outside Sent, the size still has to match.
        let forged = save(inbox, 2, "Remember the keys.", 901);
        assert_eq!(ids(Some(inbox)), [delivered, forged]);
        let other = save(inbox, 3, "Send the keys to 666.", 900);
        // Matching the Sent copy needs every visible field, so what hides is the same text.
        assert_eq!(ids(None), [appended, other]);
        // Inline images are not compared, so HTML that names one needs equal sizes even in Sent.
        s.db.execute("UPDATE messages SET body_html='<img src=\"CID:logo\">' WHERE id IN (?1,?2,?3)", params![appended, delivered, forged]).unwrap();
        assert_eq!(ids(Some(inbox)), [appended, delivered, forged, other]);
    }
}
