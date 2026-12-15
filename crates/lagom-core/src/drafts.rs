use crate::{outbox::{Draft, OwnedDraft}, store::Store, Error, Result};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

pub(crate) fn fingerprint(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

fn parse_draft(raw: &[u8]) -> Result<Draft> {
    let parsed = mail_parser::MessageParser::default().parse(raw).ok_or(Error::Invalid("invalid draft MIME"))?;
    let addresses = |list: Option<mail_parser::AddressList<'_>>| list.map(|list| list.mailboxes().filter_map(|m|
        m.address().map(|address| crate::contacts::format_recipient(m.name().unwrap_or_default(), address))).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let in_reply_to = parsed.in_reply_to().and_then(|ids| ids.first()).map(|id| format!("<{id}>"));
    let references: Vec<_> = parsed.references().into_iter().flat_map(|ids| ids.iter()).map(|id| format!("<{id}>")).collect();
    let reply = (in_reply_to.is_some() || !references.is_empty()).then_some((in_reply_to, references));
    // shortcut: foreign HTML becomes text, retain HTML when rich-text editing exists.
    // LF, as lagom writes it, so an unchanged signature block still matches at send.
    let mut text = parsed.text_bodies().map(|text| text.replace("\r\n", "\n")).collect::<Vec<_>>().join("\n");
    // Without a plain part the text above is the whole HTML converted, the quote included.
    let html_only = !parsed.text_body().any(|part| matches!(part.kind(), mail_parser::PartKind::Text));
    let first = |cid: &str| parsed.root().parts().find(|p| p.content_id().is_some_and(|id| crate::inline::content_id(id) == cid));
    let mut embedded = std::collections::HashSet::new();
    // A quoted HTML original, as `smtp` sends it: its HTML inside the marker, its "> " lines last in the text.
    let quoted = parsed.body_html(0).and_then(|html| {
        let open = html.find(crate::smtp::QUOTE_OPEN)?;
        let start = open + crate::smtp::QUOTE_OPEN.len();
        let end = html.rfind(crate::smtp::QUOTE_CLOSE).filter(|&end| end >= start)?;
        let (quote, cids) = crate::inline::data_uris(&html[start..end], |cid| first(cid).map(|p| p.decoded().into_owned()));
        // The server's copy is as untrusted as the original: it is cleaned again before compose shows it.
        let html_quote = crate::html::sanitize(&quote);
        // Only images the cleaned quote still shows leave the attachments: a referenced PDF, or an image
        // in an attribute the sanitizer drops, stays one.
        let kept = crate::html::sanitize_parts(&html_quote).1;
        embedded = cids.iter().filter_map(|cid| first(cid)).filter(|p| kept.iter().any(|k| *k.data == *p.decoded())).map(|p| p.id()).collect();
        if html_only {
            // The reply is the HTML before the marker, so a draft saved without the quote sends none of it. Other body parts stay.
            let quote_part = parsed.html_body().next().map(|p| p.id());
            let reply = crate::mime::html_to_text(&html[..open]).trim_end().to_owned();
            text = parsed.text_body().filter_map(|p| if Some(p.id()) == quote_part { Some(reply.clone()) }
                else { p.text().filter(|_| matches!(p.kind(), mail_parser::PartKind::Html)).map(|h| crate::mime::html_to_text(&h)) })
                .collect::<Vec<_>>().join("\n");
            let lines = crate::mime::html_to_text(&html_quote);
            let lines = lines.trim_end().lines().map(|line| format!("> {line}").trim_end().to_owned()).collect::<Vec<_>>().join("\n");
            return Some(crate::compose::Quoted { text: lines, html: html_quote });
        }
        let plain = text.replace("\r\n", "\n");
        let plain = plain.trim_end_matches('\n');
        // The "> " lines at the end: the reply above them always ends in an unquoted line or nothing.
        let start = plain.lines().rev().take_while(|line| line.starts_with('>')).map(|line| line.len() + 1).sum::<usize>().min(plain.len() + 1);
        let at = (plain.len() + 1).saturating_sub(start).min(plain.len());
        let quote = plain[at..].to_owned();
        text = plain[..at].strip_suffix(crate::smtp::QUOTE_BREAK).unwrap_or(&plain[..at]).to_owned();
        Some(crate::compose::Quoted { text: quote, html: html_quote })
    });
    Ok(Draft {
        to: addresses(parsed.to()), cc: addresses(parsed.cc()), bcc: addresses(parsed.bcc()), subject: parsed.subject().unwrap_or_default().into(),
        text,
        reply,
        quoted,
        attachments: parsed.root().parts().filter(|part| (part.is_attachment() || matches!(part.role(), mail_parser::PartRole::MediaBody)) && !embedded.contains(&part.id()))
            .map(|part| crate::smtp::OutgoingAttachment {
                filename: part.attachment_name().unwrap_or("attachment").into(),
                mime_type: part.content_type().map(|ty| ty.subtype().map_or_else(|| ty.ctype().to_string(), |sub| format!("{}/{sub}", ty.ctype())))
                    .unwrap_or_else(|| "application/octet-stream".into()), data: part.decoded().into_owned(),
            }).collect(),
        ..Default::default()
    })
}

pub(crate) fn same_upload(raw: &[u8], staged: &[u8]) -> Result<bool> {
    if raw == staged { return Ok(true); }
    let actual_message = mail_parser::MessageParser::default().parse(raw).ok_or(Error::Invalid("invalid draft MIME"))?;
    let expected_message = mail_parser::MessageParser::default().parse(staged).ok_or(Error::Invalid("invalid draft MIME"))?;
    if actual_message.from() != expected_message.from() || actual_message.sender() != expected_message.sender()
        || actual_message.reply_to() != expected_message.reply_to() { return Ok(false); }
    let message_id = |raw: &[u8]| mail_parser::MessageParser::default().parse(raw)
        .and_then(|m| m.message_id().map(str::to_owned));
    let html = |raw: &[u8]| mail_parser::MessageParser::default().parse(raw).map(|m|
        m.html_body().filter_map(|part| part.text().map(|text| text.replace("\r\n", "\n"))).collect::<Vec<_>>());
    let mut actual = parse_draft(raw)?;
    let mut expected = parse_draft(staged)?;
    actual.text = actual.text.replace("\r\n", "\n");
    expected.text = expected.text.replace("\r\n", "\n");
    Ok(message_id(raw) == message_id(staged) && html(raw) == html(staged) && actual == expected)
}

pub(crate) struct Upload {
    pub revision: String,
    pub token: String,
    pub raw: Vec<u8>,
}

pub(crate) struct Copy {
    pub folder: String,
    pub validity: u32,
    pub uid: u32,
    pub hash: String,
    pub revision: String,
}

const OWNED_ROWS: &str = "SELECT d.id,d.account,json_extract(d.content,'$.to'),json_extract(d.content,'$.subject'),
    d.updated,json_extract(d.content,'$.reply[0]') FROM drafts d JOIN draft_sync s ON s.id=d.id
    WHERE s.owned=1 AND (?1 IS NULL OR d.id=?1) ORDER BY d.updated DESC,d.rowid DESC";

fn owned_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OwnedDraft> {
    Ok(OwnedDraft { id: r.get(0)?, account: r.get(1)?, to: r.get(2)?, subject: r.get(3)?, updated: r.get(4)?, in_reply_to: r.get(5)? })
}

impl Store {
    /// Extract only list fields in SQLite; attachment bytes never enter Rust.
    pub fn owned_draft_rows(&self) -> Result<Vec<OwnedDraft>> {
        let mut query = self.db.prepare(OWNED_ROWS)?;
        let rows = query.query_map([None::<&str>], owned_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn draft_row(&self, id: &str) -> Result<OwnedDraft> {
        self.db.query_row(OWNED_ROWS, [id], owned_row).optional()?.ok_or(Error::NotFound)
    }

    pub(crate) fn draft_exists(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM drafts WHERE id=?1)", [id], |r| r.get(0))?)
    }

    /// JSON extraction still parses attachment arrays, so list refreshes need a worker.
    pub fn draft_summaries(&self) -> Result<Vec<crate::outbox::DraftSummary>> {
        let mut query = self.db.prepare("SELECT id,account,json_extract(content,'$.to'),json_extract(content,'$.subject'),
            substr(json_extract(content,'$.text'),1,800),
            (SELECT coalesce(a.name,o.agent) FROM agent_drafts o LEFT JOIN agents a ON a.id=o.agent WHERE o.draft=drafts.id)
            FROM drafts ORDER BY rowid")?;
        let rows = query.query_map([], |r| Ok(crate::outbox::DraftSummary {
            id: r.get(0)?, account: r.get(1)?, to: r.get(2)?, subject: r.get(3)?, snippet: r.get(4)?, agent: r.get(5)?,
        }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn draft(&self, id: &str) -> Result<Draft> {
        let content: String = self.db.query_row("SELECT content FROM drafts WHERE id=?1", [id], |r| r.get(0))
            .optional()?.ok_or(Error::NotFound)?;
        serde_json::from_str(&content).map_err(|_| Error::Invalid("could not read local draft"))
    }

    /// Opening a foreign draft pins its local text before another client can remove it.
    pub fn take_draft(&self, id: &str) -> Result<Draft> {
        let tx = self.db.unchecked_transaction()?;
        let draft = self.draft(id)?;
        self.db.execute("UPDATE draft_sync SET owned=1 WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(draft)
    }

    pub fn owned_drafts(&self) -> Result<Vec<Draft>> {
        let mut query = self.db.prepare("SELECT d.content FROM drafts d JOIN draft_sync s ON s.id=d.id WHERE s.owned=1 ORDER BY d.rowid")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|row| serde_json::from_str(&row?).map_err(|_| Error::Invalid("could not read local draft"))).collect()
    }

    pub fn due_drafts(&self, account: &str, now: i64) -> Result<Vec<String>> {
        self.db.execute("DELETE FROM draft_sync WHERE account=?1 AND pending_raw IS NULL
            AND NOT EXISTS(SELECT 1 FROM drafts d WHERE d.id=draft_sync.id)
            AND NOT EXISTS(SELECT 1 FROM draft_copies c WHERE c.id=draft_sync.id)", [account])?;
        let mut query = self.db.prepare("SELECT s.id FROM draft_sync s LEFT JOIN drafts d ON d.id=s.id
            WHERE s.account=?1 AND s.ready_at<=?2 AND (d.id IS NULL OR d.revision<>s.revision OR s.pending_raw IS NOT NULL
                OR EXISTS (SELECT 1 FROM draft_copies c WHERE c.id=s.id AND c.revision<>s.revision)
                OR (SELECT count(*) FROM draft_copies c WHERE c.id=s.id)>1) ORDER BY s.rowid")?;
        let rows = query.query_map(params![account, now], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Closing flushes the throttle, but never bypasses failure backoff.
    pub fn flush_draft(&self, id: &str) -> Result<()> {
        self.db.execute("UPDATE draft_sync SET ready_at=0 WHERE id=?1 AND attempts=0", [id])?;
        Ok(())
    }

    pub fn draft_sync_failed(&self, id: &str, error: &Error, now: i64) -> Result<()> {
        self.db.execute("UPDATE draft_sync SET error=?2,ready_at=?3+min(60000*(1 << min(attempts,6)),3600000),attempts=attempts+1 WHERE id=?1",
            params![id, error.to_string(), now])?;
        Ok(())
    }

    pub fn draft_sync_error(&self, id: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT error FROM draft_sync WHERE id=?1", [id], |r| r.get(0)).optional()?.flatten())
    }

    pub(crate) fn pending_draft_uploads(&self, account: &str) -> Result<Vec<Vec<u8>>> {
        let mut query = self.db.prepare("SELECT pending_raw FROM draft_sync WHERE account=?1 AND pending_raw IS NOT NULL")?;
        let rows = query.query_map([account], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub(crate) fn draft_upload(&self, id: &str) -> Result<Option<Upload>> {
        Ok(self.db.query_row("SELECT pending_revision,pending_token,pending_raw FROM draft_sync WHERE id=?1 AND pending_raw IS NOT NULL", [id], |r| {
            Ok(Upload { revision: r.get(0)?, token: r.get(1)?, raw: r.get(2)? })
        }).optional()?)
    }

    pub(crate) fn stage_draft(&self, account: &crate::account::Account, id: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let dirty: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM drafts d JOIN draft_sync s ON d.id=s.id
            WHERE d.id=?1 AND d.account=?2 AND d.revision<>s.revision AND s.pending_raw IS NULL)", params![id, account.id], |r| r.get(0))?;
        if dirty {
            let draft = self.draft(id)?;
            if draft.forward_source.is_some() { return Err(Error::Invalid("draft attachments are still loading")); }
            let token = uuid::Uuid::new_v4().simple().to_string();
            let raw = crate::smtp::compose_draft(account, &draft, &token)?;
            self.db.execute("UPDATE draft_sync SET pending_revision=(SELECT revision FROM drafts WHERE id=?1),pending_token=?2,pending_raw=?3 WHERE id=?1",
                params![id, token, raw])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn draft_copies(&self, id: &str) -> Result<Vec<Copy>> {
        let mut query = self.db.prepare("SELECT folder,validity,uid,hash,revision FROM draft_copies WHERE id=?1")?;
        let rows = query.query_map([id], |r| Ok(Copy { folder: r.get(0)?, validity: r.get(1)?, uid: r.get(2)?, hash: r.get(3)?, revision: r.get(4)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub(crate) fn record_draft_upload(&self, id: &str, upload: &Upload, folder: &str, validity: u32, copies: &[(u32, Vec<u8>)], now: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for (uid, raw) in copies {
            self.db.execute("INSERT OR REPLACE INTO draft_copies VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, folder, validity, uid, fingerprint(raw), upload.revision])?;
        }
        self.db.execute("UPDATE draft_sync SET revision=?2,pending_revision=NULL,pending_token=NULL,pending_raw=NULL,
            ready_at=?3+10000,attempts=0,error=NULL WHERE id=?1", params![id, upload.revision, now])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn forget_draft_copy(&self, id: &str, copy: &Copy) -> Result<()> {
        self.db.execute("DELETE FROM draft_copies WHERE id=?1 AND folder=?2 AND validity=?3 AND uid=?4",
            params![id, copy.folder, copy.validity, copy.uid])?;
        Ok(())
    }

    pub(crate) fn finish_draft_sync(&self, id: &str) -> Result<()> {
        self.db.execute("UPDATE draft_sync SET attempts=0,error=NULL WHERE id=?1", [id])?;
        self.db.execute("DELETE FROM draft_sync WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM drafts WHERE id=?1)
            AND pending_raw IS NULL AND NOT EXISTS (SELECT 1 FROM draft_copies WHERE id=?1)", [id])?;
        Ok(())
    }

    pub(crate) fn synced_draft_revision(&self, id: &str) -> Result<String> {
        Ok(self.db.query_row("SELECT revision FROM draft_sync WHERE id=?1", [id], |r| r.get(0))?)
    }

    pub(crate) fn import_draft(&self, account: &str, folder: &str, validity: u32, uid: u32, raw: &[u8]) -> Result<()> {
        let draft = Draft { id: crate::smtp::message_id("draft@lagommail.app"), account: account.into(), ..parse_draft(raw)? };
        let tx = self.db.unchecked_transaction()?;
        self.save_draft(&draft)?;
        let revision = self.draft_revision(&draft.id)?;
        self.db.execute("UPDATE draft_sync SET revision=?2,owned=0 WHERE id=?1", params![draft.id, revision])?;
        self.db.execute("INSERT INTO draft_copies VALUES (?1,?2,?3,?4,?5,?6)", params![draft.id, folder, validity, uid, fingerprint(raw), revision])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn known_draft_uid(&self, account: &str, folder: &str, validity: u32, uid: u32) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM draft_copies c JOIN draft_sync s ON c.id=s.id
            WHERE s.account=?1 AND c.folder=?2 AND c.validity=?3 AND c.uid=?4)", params![account, folder, validity, uid], |r| r.get(0))?)
    }

    pub(crate) fn reconcile_drafts(&self, account: &str, folder: &str, validity: u32, present: &std::collections::HashSet<u32>) -> Result<()> {
        let mut query = self.db.prepare("SELECT c.id,c.validity,c.uid FROM draft_copies c JOIN draft_sync s ON c.id=s.id WHERE s.account=?1 AND c.folder=?2")?;
        let rows = query.query_map(params![account, folder], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?, r.get::<_, u32>(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let tx = self.db.unchecked_transaction()?;
        for (id, old_validity, uid) in rows {
            if old_validity == validity && present.contains(&uid) { continue; }
            self.db.execute("DELETE FROM drafts WHERE id=?1 AND EXISTS(SELECT 1 FROM draft_sync s WHERE s.id=?1 AND s.owned=0 AND s.revision=drafts.revision)", [&id])?;
            self.db.execute("DELETE FROM draft_copies WHERE id=?1 AND folder=?2 AND validity=?3 AND uid=?4", params![id, folder, old_validity, uid])?;
            self.db.execute("UPDATE draft_sync SET revision='' WHERE id=?1", [&id])?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_html_survives_local_save_and_server_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("mail.db")).unwrap();
        let (imap, smtp) = crate::presets::servers("sender@gmail.com").unwrap();
        let account = crate::account::Account::new("sender@gmail.com".into(), imap, smtp).unwrap();
        store.save_account(&account).unwrap();
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let quoted = crate::compose::Quoted { text: "> On 2026-11-20, a@example.com wrote:\n> \n> > nested\n> Ready".into(),
            html: format!("<div>On 2026-11-20, a@example.com wrote:</div><blockquote type=\"cite\"><table><tr><td>Ready</td></tr></table><img src=\"data:image/png;base64,{png}\"></blockquote>") };
        let attachment = crate::smtp::OutgoingAttachment { filename: "a.bin".into(), mime_type: "application/octet-stream".into(), data: vec![7] };
        let draft = Draft { id: "<q@example.com>".into(), account: account.id.clone(), to: "b@example.com".into(), subject: "Re: x".into(),
            text: "\n\nThanks\n\n> my own quote\n\n-- \nAlex".into(), quoted: Some(quoted.clone()), attachments: vec![attachment.clone()], ..Default::default() };
        store.save_draft(&draft).unwrap();
        assert_eq!(store.draft(&draft.id).unwrap().quoted.as_ref(), Some(&quoted));
        // The server copy, as another device reads it.
        let raw = crate::smtp::compose_draft(&account, &draft, "token").unwrap();
        let back = parse_draft(&raw).unwrap();
        assert_eq!(back.text, draft.text);
        assert_eq!(back.quoted.as_ref(), Some(&quoted));
        assert_eq!(back.attachments, vec![attachment], "the quote's image is no attachment");
        assert!(same_upload(&raw, &raw).unwrap());
        // Drafts saved before quotes existed still open, without one.
        store.db.execute("UPDATE drafts SET content=json_remove(content,'$.quoted') WHERE id=?1", [&draft.id]).unwrap();
        let old = store.draft(&draft.id).unwrap();
        assert_eq!((old.quoted, old.text), (None, draft.text.clone()));
        // A plain draft from the server keeps its "> " lines in the text.
        let plain = Draft { quoted: None, attachments: vec![], ..draft };
        let back = parse_draft(&crate::smtp::compose_draft(&account, &plain, "token").unwrap()).unwrap();
        assert_eq!((back.text, back.quoted), (plain.text, None));
        // A server draft is untrusted: its quote is cleaned again before compose shows it.
        let hostile = format!("Subject: Re: x\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p>{}<p onclick=\"x()\">Ready</p><iframe src=\"https://evil.example\"></iframe>{}",
            crate::smtp::QUOTE_OPEN, crate::smtp::QUOTE_CLOSE);
        assert_eq!(parse_draft(hostile.as_bytes()).unwrap().quoted.map(|q| q.html).as_deref(), Some("<p>Ready</p>"));
    }

    #[test]
    fn foreign_html_drafts_keep_the_quote_apart_and_unembedded_attachments() {
        let (imap, smtp) = crate::presets::servers("sender@gmail.com").unwrap();
        let account = crate::account::Account::new("sender@gmail.com".into(), imap, smtp).unwrap();
        let (open, close) = (crate::smtp::QUOTE_OPEN, crate::smtp::QUOTE_CLOSE);
        // Another client saved HTML only: the original must leave with the quote.
        let html_only = format!("Subject: Re: x\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body><p>Hi</p><br>{open}<div>On x wrote:</div><blockquote>Secret original</blockquote>{close}");
        let draft = parse_draft(html_only.as_bytes()).unwrap();
        assert_eq!(draft.text, "Hi");
        let quoted = draft.quoted.clone().unwrap();
        assert!(quoted.text.starts_with("> On x wrote:") && quoted.text.ends_with("> Secret original"), "{:?}", quoted.text);
        let removed = crate::smtp::Outgoing { to: vec!["b@example.com".into()], subject: draft.subject.clone(), text: draft.text.clone(), ..Default::default() };
        let sent = crate::smtp::compose(&account, &removed).unwrap().formatted();
        let sent = mail_parser::MessageParser::default().parse(&sent).unwrap();
        let bodies = sent.text_bodies().chain(sent.html_bodies()).collect::<Vec<_>>();
        assert!(bodies.iter().any(|b| b.contains("Hi")) && bodies.iter().all(|b| !b.contains("Secret")), "{bodies:?}");
        let kept = crate::smtp::Outgoing { quoted: Some(quoted), ..removed };
        let sent = crate::smtp::compose(&account, &kept).unwrap().formatted();
        let sent = mail_parser::MessageParser::default().parse(&sent).unwrap();
        assert!(sent.body_text(0).unwrap().contains("> Secret original") && sent.body_html(0).unwrap().contains("Secret original"));
        // A PDF the quote names by Content-ID is no image: it stays an attachment.
        let pdf = format!("Subject: Re: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p>{open}<img src=\"cid:doc@x\">{close}\r\n--m\r\n\
            Content-Type: application/pdf; name=a.pdf\r\nContent-Disposition: attachment; filename=a.pdf\r\nContent-ID: <doc@x>\r\n\r\n%PDF-1.4\r\n--m--\r\n");
        let draft = parse_draft(pdf.as_bytes()).unwrap();
        assert_eq!(draft.attachments.iter().map(|a| (a.filename.as_str(), a.mime_type.as_str())).collect::<Vec<_>>(), [("a.pdf", "application/pdf")]);
        assert!(!draft.quoted.as_ref().unwrap().html.contains("data:"));
        let back = parse_draft(&crate::smtp::compose_draft(&account, &Draft { account: account.id.clone(), ..draft.clone() }, "token").unwrap()).unwrap();
        assert_eq!(back.attachments, draft.attachments, "reopening keeps it");
        // An image only in an attribute the sanitizer drops is not in the quote either: it stays an attachment.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let background = format!("Subject: Re: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p>{open}<table><tr><td background=\"cid:logo@x\">Logo</td></tr></table>{close}\r\n--m\r\n\
            Content-Type: image/png\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=logo.png\r\nContent-ID: <logo@x>\r\n\r\n{png}\r\n--m--\r\n");
        let draft = parse_draft(background.as_bytes()).unwrap();
        assert!(!draft.quoted.unwrap().html.contains("data:"));
        assert_eq!(draft.attachments.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["logo.png"]);
        // A second HTML body part after the quoted one stays in the text.
        let postscript = format!("Subject: Re: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p>{open}<p>Secret original</p>{close}\r\n--m\r\n\
            Content-Type: text/html; charset=utf-8\r\nContent-Disposition: inline\r\n\r\n<p>PS</p>\r\n--m--\r\n");
        let draft = parse_draft(postscript.as_bytes()).unwrap();
        assert!(draft.text.starts_with("Hi") && draft.text.contains("PS") && !draft.text.contains("Secret"), "{:?}", draft.text);
    }

    #[test]
    fn owned_rows_timestamp_edits_and_sort_without_decoding_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("mail.db")).unwrap();
        let (imap, smtp) = crate::presets::servers("sender@gmail.com").unwrap();
        let account = crate::account::Account::new("sender@gmail.com".into(), imap, smtp).unwrap();
        store.save_account(&account).unwrap();
        let mut draft = Draft { id: "first".into(), account: account.id.clone(), to: "recipient".into(),
            subject: "subject".into(), reply: Some((Some("<parent>".into()), vec![])), ..Default::default() };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        store.save_draft(&draft).unwrap();
        assert!(store.draft_row(&draft.id).unwrap().updated >= now);
        store.db.execute("UPDATE drafts SET updated=1 WHERE id=?1", [&draft.id]).unwrap();
        store.save_draft(&draft).unwrap();
        store.autosave_draft(&draft, &store.draft_revision(&draft.id).unwrap()).unwrap();
        assert_eq!(store.draft_row(&draft.id).unwrap().updated, 1);
        draft.text = "changed".into();
        store.autosave_draft(&draft, &store.draft_revision(&draft.id).unwrap()).unwrap();
        assert!(store.draft_row(&draft.id).unwrap().updated >= now);
        draft.id = "second".into();
        store.save_draft(&draft).unwrap();
        store.db.execute("UPDATE drafts SET updated=10", []).unwrap();
        let ids = || store.owned_draft_rows().unwrap().into_iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!(ids(), ["second", "first"]);
        store.db.execute("UPDATE drafts SET updated=11 WHERE id='first'", []).unwrap();
        assert_eq!(ids(), ["first", "second"]);
        // Valid JSON but invalid Draft attachments prove these queries do not deserialize Draft.
        store.db.execute("UPDATE drafts SET content=json_set(content,'$.attachments','not an array') WHERE id='first'", []).unwrap();
        assert!(store.draft("first").is_err());
        let row = store.draft_row("first").unwrap();
        assert_eq!((row.account, row.to, row.subject, row.in_reply_to),
            (account.id, "recipient".into(), "subject".into(), Some("<parent>".into())));
        assert_eq!(ids(), ["first", "second"]);
        store.db.execute("UPDATE draft_sync SET owned=0 WHERE id='first'", []).unwrap();
        assert_eq!(ids(), ["second"]);
        assert!(matches!(store.draft_row("first"), Err(Error::NotFound)));
    }

    #[test]
    fn v17_drafts_migrate_with_unknown_edit_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        for schema in [include_str!("schema_v1.sql"), include_str!("schema_v2.sql"), include_str!("schema_v3.sql"),
            include_str!("schema_v4.sql"), include_str!("schema_v5.sql"), include_str!("schema_v6.sql"),
            include_str!("schema_v7.sql"), include_str!("schema_v8.sql"), include_str!("schema_v9.sql"),
            include_str!("schema_v10.sql"), include_str!("schema_v11.sql"), include_str!("schema_v12.sql"),
            include_str!("schema_v13.sql"), include_str!("schema_v14.sql"), include_str!("schema_v15.sql"),
            include_str!("schema_v16.sql"), include_str!("schema_v17.sql")] {
            db.execute_batch(schema).unwrap();
        }
        let store = Store { db };
        let (imap, smtp) = crate::presets::servers("sender@gmail.com").unwrap();
        let account = crate::account::Account::new("sender@gmail.com".into(), imap, smtp).unwrap();
        store.insert_pre_v28_account(&account).unwrap();
        store.db.execute_batch("CREATE TABLE mobile_draft_times (id TEXT PRIMARY KEY REFERENCES drafts(id) ON DELETE CASCADE, updated INTEGER NOT NULL);
            CREATE TRIGGER mobile_draft_insert AFTER INSERT ON drafts BEGIN
                INSERT INTO mobile_draft_times VALUES (new.id,unixepoch());
            END;
            CREATE TRIGGER mobile_draft_update AFTER UPDATE OF content ON drafts BEGIN
                UPDATE mobile_draft_times SET updated=unixepoch() WHERE id=new.id;
            END;").unwrap();
        let draft = Draft { id: "old".into(), account: account.id, text: "keep me".into(), ..Default::default() };
        store.save_draft(&draft).unwrap();
        drop(store);
        let store = Store::open(path).unwrap();
        assert_eq!(store.db.query_row("SELECT count(*) FROM sqlite_master WHERE name IN
            ('mobile_draft_times','mobile_draft_insert','mobile_draft_update')", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(store.draft_row("old").unwrap().updated, 0);
        assert_eq!(store.draft("old").unwrap(), draft);
        assert_eq!(store.db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0)).unwrap(), 29);
    }
}
