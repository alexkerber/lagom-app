use tokio::time::timeout;

use crate::{
    account::{Account, Auth, Security},
    imap_sync::ImapSync,
    presets,
    store::Store,
    Error, Result,
};
use lettre::{
    message::{header, Mailbox, MultiPart, SinglePart},
    transport::smtp::{
        authentication::{Credentials, Mechanism, DEFAULT_MECHANISMS},
        client::{AsyncSmtpConnection, Tls, TlsParameters},
    },
    Executor, Message, Tokio1Executor,
};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outgoing {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<OutgoingAttachment>,
    pub subject: String,
    pub text: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Kept by the caller across retries, so clients can spot a duplicate after `MaybeSent`; it
    /// does not prevent one. `None`: a new one from `message_id`.
    pub message_id: Option<String>,
    /// An HTML original, sent after `text`: its "> " quote in the plain part, its HTML in the HTML part.
    #[serde(default)]
    pub quoted: Option<crate::compose::Quoted>,
}
/// A new Message-ID on the sender's domain.
pub fn message_id(email: &str) -> String {
    let domain = email.rsplit_once('@').map_or("localhost", |(_, d)| d);
    format!("<{}@{domain}>", uuid::Uuid::new_v4().simple())
}
fn mailbox(value: &str) -> Result<Mailbox> {
    value
        .parse()
        .map_err(|_| Error::Invalid("invalid email address"))
}
fn header_value(value: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        Err(Error::Invalid("invalid mail header"))
    } else {
        Ok(())
    }
}
pub fn compose(account: &Account, outgoing: &Outgoing) -> Result<Message> {
    compose_message(account, outgoing, None, false, None)
}

pub(crate) fn compose_draft(account: &Account, draft: &crate::outbox::Draft, token: &str) -> Result<Vec<u8>> {
    let (in_reply_to, references) = draft.reply.clone().unwrap_or_default();
    let outgoing = Outgoing { subject: draft.subject.clone(), text: draft.text.clone(),
        attachments: draft.attachments.clone(), in_reply_to, references, message_id: Some(format!("<{token}@draft.lagommail.app>")),
        quoted: draft.quoted.clone(), ..Default::default() };
    Ok(compose_message(account, &outgoing, Some(draft), false, None)?.formatted())
}

/// `signature`: the account's HTML signature (`Store::html_signature`). It replaces its text
/// version in the HTML part while the body still holds that block unedited, on its own lines.
pub(crate) fn compose_message(account: &Account, outgoing: &Outgoing, draft: Option<&crate::outbox::Draft>, plain_only: bool, signature: Option<&str>) -> Result<Message> {
    account.validate()?;
    if draft.is_none() && outgoing.to.is_empty() && outgoing.cc.is_empty() && outgoing.bcc.is_empty() {
        return Err(Error::Invalid("at least one recipient required"));
    }
    header_value(&outgoing.subject)?;
    let from = Mailbox::new(
        Some(account.display_name.clone()),
        account
            .email
            .parse()
            .map_err(|_| Error::Invalid("invalid sender address"))?,
    );
    // Replies, threads and finding a message after a move all key on Message-ID; lettre adds none.
    let id = match &outgoing.message_id {
        Some(id) => {
            header_value(id)?;
            id.clone()
        }
        None => message_id(&account.email),
    };
    // Names this message's signature images.
    let suffix: String = id.trim_matches(['<', '>']).chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '.' }).collect();
    let suffix = format!(".{suffix}");
    let mut message = Message::builder()
        .from(from)
        .subject(&outgoing.subject)
        .message_id(Some(id));
    if let Some(draft) = draft {
        // Drafts can have no recipients or unfinished addresses; the envelope is never submitted.
        message = message.keep_bcc().envelope(lettre::address::Envelope::new(None, vec![account.email.parse()
            .map_err(|_| Error::Invalid("invalid sender address"))?])
            .map_err(|_| Error::Invalid("invalid draft envelope"))?);
        for (name, value) in [("To", &draft.to), ("Cc", &draft.cc), ("Bcc", &draft.bcc)] {
            header_value(value)?;
            if !value.is_empty() {
                message = if let Ok(mailboxes) = value.parse::<lettre::message::Mailboxes>() {
                    match name {
                        "To" => message.header(header::To::from(mailboxes)),
                        "Cc" => message.header(header::Cc::from(mailboxes)),
                        _ => message.header(header::Bcc::from(mailboxes)),
                    }
                } else {
                    // Unfinished input is kept as text, after rejecting header control characters.
                    message.raw_header(header::HeaderValue::new(header::HeaderName::new_from_ascii_str(name), value.clone()))
                };
            }
        }
    }
    for to in &outgoing.to {
        message = message.to(mailbox(to)?);
    }
    for cc in &outgoing.cc {
        message = message.cc(mailbox(cc)?);
    }
    for bcc in &outgoing.bcc {
        message = message.bcc(mailbox(bcc)?);
    }
    if let Some(reply) = &outgoing.in_reply_to {
        header_value(reply)?;
        message = message.in_reply_to(reply.clone());
    }
    for reference in &outgoing.references {
        header_value(reference)?;
    }
    if !outgoing.references.is_empty() {
        message = message.references(outgoing.references.join(" "));
    }
    let mut signature_images = Vec::new();
    let signature = signature.filter(|_| !plain_only).and_then(|html| {
        let shown = crate::compose::signature_text(html);
        if shown.is_empty() { return None; }
        let (body, block) = (&outgoing.text, format!("-- \n{shown}"));
        // The last intact block: a mailto: body or pasted text goes above the signature.
        let at = body.rmatch_indices(&block).map(|(at, _)| at).find(|&at| (at == 0 || body[..at].ends_with('\n'))
            && body[at + block.len()..].chars().next().is_none_or(|c| c == '\n'))?;
        let (html, parts) = crate::html::sanitize_signature(html, &suffix);
        signature_images = parts;
        Some((at..at + block.len(), html))
    });
    // The quote is sanitized again here: a draft from the server's Drafts folder is input too.
    // With signature images, both share the budget a reader fetches by: base64 bytes and line
    // breaks. The signature's images come first in the message and in the budget.
    let encoded = |n: usize| { let b = n.div_ceil(3) * 4; b + b.div_ceil(76) * 2 };
    let used = match signature_images.iter().map(|p| encoded(p.data.len())).sum::<usize>() {
        0 => 0,
        taken => crate::inline::MAX_INLINE_BYTES - crate::inline::MAX_INLINE_BYTES.saturating_sub(taken) / 4 * 3 * 76 / 78,
    };
    let (quote, quote_images) = outgoing.quoted.as_ref().map(|q| crate::html::sanitize_quote(&q.html, used)).unzip();
    let mut images = signature_images;
    images.extend(quote_images.unwrap_or_default());
    let text = match &outgoing.quoted {
        Some(q) => format!("{}{QUOTE_BREAK}{}", outgoing.text, q.text),
        None => outgoing.text.clone(),
    };
    let html = if plain_only { None } else { markdown_html(&outgoing.text, signature, quote.as_deref()) };
    let alternative = || {
        let html = SinglePart::html(html.clone().unwrap_or_default());
        let alternative = MultiPart::alternative().singlepart(SinglePart::plain(text.clone()));
        if images.is_empty() { return alternative.singlepart(html); }
        // Inline images travel with the HTML that names them.
        let related = images.iter().fold(MultiPart::related().singlepart(html), |related, part| related.singlepart(
            lettre::message::Attachment::new_inline(part.cid.clone()).body(part.data.clone(), part.mime_type.parse().unwrap_or(header::ContentType::TEXT_PLAIN))));
        alternative.multipart(related)
    };
    let result = if outgoing.attachments.is_empty() {
        match html {
            Some(_) => message.multipart(alternative()),
            None => message.header(header::ContentType::TEXT_PLAIN).body(text.clone()),
        }
    } else {
        let mut mixed = if html.is_some() { MultiPart::mixed().multipart(alternative()) }
            else { MultiPart::mixed().singlepart(SinglePart::plain(text.clone())) };
        for part in &outgoing.attachments {
            header_value(&part.filename)?;
            let mime = part.mime_type.parse().map_err(|_| Error::Invalid("invalid attachment MIME type"))?;
            mixed = mixed.singlepart(lettre::message::Attachment::new(part.filename.clone()).body(part.data.clone(), mime));
        }
        message.multipart(mixed)
    };
    result.map_err(|_| Error::Invalid("could not construct message"))
}
/// Between the reply and its "> " quote in the plain part.
pub(crate) const QUOTE_BREAK: &str = "\n\n";
/// Around the quoted original in the HTML part; drafts find the quote again by it.
/// Clipped, so no style in the quote can paint over the reply above it in the recipient's mail.
pub(crate) const QUOTE_OPEN: &str = "<div class=\"lagom_quote\" style=\"overflow:hidden\">";
pub(crate) const QUOTE_CLOSE: &str = "</div></body></html>";

/// Render only parser-generated markup; images become their labels so mail loads no resources.
/// `quote`: sanitized HTML to send after the text; then there is always an HTML part.
/// `signature`: sanitized HTML that takes the place of that range of `source`.
fn markdown_html(source: &str, signature: Option<(std::ops::Range<usize>, String)>, quoted: Option<&str>) -> Option<String> {
    let mut formatted = signature.is_some();
    let body = match signature {
        Some((at, html)) => format!("{}<div style=\"overflow:hidden\">{html}</div>{}", markdown_body(&source[..at.start], &mut formatted), markdown_body(&source[at.end..], &mut formatted)),
        None => markdown_body(source, &mut formatted),
    };
    let head = "<!doctype html><html><head><meta charset=\"utf-8\"></head><body style=\"font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;font-size:14px;line-height:1.45\">";
    match quoted {
        Some(quote) => Some(format!("{head}{body}<br>{QUOTE_OPEN}{quote}{QUOTE_CLOSE}")),
        None => formatted.then(|| format!("{head}{body}</body></html>")),
    }
}

/// `formatted` is set when the Markdown has more than plain paragraphs.
fn markdown_body(source: &str, formatted: &mut bool) -> String {
    use pulldown_cmark::{html, Event, LinkType, Parser, Tag, TagEnd};
    let mut links = Vec::new();
    let mut quote = 0usize;
    let events = Parser::new(source).into_offset_iter().flat_map(|(event, range)| {
        if matches!(&event, Event::Start(tag) if !matches!(tag, Tag::Paragraph))
            || matches!(&event, Event::Code(_) | Event::HardBreak | Event::Rule | Event::Html(_) | Event::InlineHtml(_)) {
            *formatted = true;
        }
        match event {
            // Quoted text is someone else's mail: show it as written, never as links or other markup.
            Event::Start(Tag::BlockQuote(_)) => {
                quote += 1;
                if quote > 1 { return Vec::new(); }
                let mut out = vec![event];
                for (i, line) in source[range].lines().enumerate() {
                    if i > 0 { out.push(Event::HardBreak); }
                    let unquoted = line.trim_start().strip_prefix('>').map_or(line, |rest| rest.strip_prefix(' ').unwrap_or(rest));
                    out.push(Event::Text(unquoted.to_owned().into()));
                }
                out
            }
            Event::End(TagEnd::BlockQuote(_)) => { quote -= 1; if quote == 0 { vec![event] } else { Vec::new() } }
            _ if quote > 0 => Vec::new(),
            Event::Html(text) | Event::InlineHtml(text) => vec![Event::Text(text)],
            Event::Start(Tag::HtmlBlock | Tag::Image { .. }) | Event::End(TagEnd::HtmlBlock | TagEnd::Image) => Vec::new(),
            Event::Start(Tag::Link { link_type, ref dest_url, .. }) => {
                // Reference links resolve against definitions anywhere, including quoted mail: inline and autolinks only.
                let allowed = matches!(link_type, LinkType::Inline | LinkType::Autolink | LinkType::Email)
                    && url::Url::parse(dest_url).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto"));
                links.push(allowed);
                if allowed { vec![event] } else { Vec::new() }
            }
            Event::End(TagEnd::Link) => if links.pop().unwrap_or(false) { vec![event] } else { Vec::new() },
            event => vec![event],
        }
    });
    let mut body = String::new();
    html::push_html(&mut body, events);
    body.replace("<blockquote>", "<blockquote style=\"margin:0 0 0 12px;padding-left:12px;border-left:3px solid #ccc\">")
}
/// Whole-step deadlines. lettre's own timeout bounds the TCP connect, not a server that
/// answers and then stalls; without these the worker would hang.
const LOGIN_DEADLINE: Duration = Duration::from_secs(30);
const SUBMIT_DEADLINE: Duration = Duration::from_secs(60);
const SENT_COPY_DEADLINE: Duration = Duration::from_secs(60);

/// SMTP success is irreversible. `SentCopy` means delivery succeeded; retry only
/// saving the copy, never the SMTP submission. This synchronous API leaves no queue entry.
pub async fn send(
    account: &Account,
    password: &str,
    outgoing: &Outgoing,
    store: &mut Store,
) -> Result<()> {
    send_within(account, password, outgoing, store, LOGIN_DEADLINE, SUBMIT_DEADLINE).await
}
async fn send_within(
    account: &Account,
    password: &str,
    outgoing: &Outgoing,
    store: &mut Store,
    login: Duration,
    submit: Duration,
) -> Result<()> {
    let message = compose_message(account, outgoing, None, false, store.html_signature(&account.id)?.as_deref())?;
    let raw = message.formatted();
    submit_within(account, password, &message, &raw, login, submit, || Ok(())).await?;
    save_sent(account, password, &raw, store, None).await
}

async fn submit_within(account: &Account, password: &str, message: &Message, raw: &[u8], login: Duration, submit: Duration, authorize: impl Fn() -> Result<()>) -> Result<()> {
    let oauth = matches!(account.auth, Auth::OAuth(_));
    let mut credential = if oauth { crate::oauth::access_token(account, None).await? } else { zeroize::Zeroizing::new(password.to_owned()) };
    for attempt in 0..2 {
        let (host, tls) = endpoint(account)?;
        let mut connection = match timeout(login, login_smtp(account, host, &tls, &credential)).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(e)) if auth_failure(&e) && oauth && attempt == 0 => {
                credential = crate::oauth::access_token(account, Some(&credential)).await?;
                continue;
            }
            Ok(Err(e)) if auth_failure(&e) => return Err(Error::Authentication),
            Ok(Err(e)) if e.is_permanent() => return Err(Error::Rejected),
            _ => return Err(Error::Network("could not reach your mail provider to send")),
        };
        authorize()?;
        timeout(submit, connection.send(message.envelope(), raw)).await
            .map_err(|_| Error::MaybeSent)?.map_err(submission_error)?;
        return Ok(());
    }
    Err(Error::Authentication)
}

/// Resumes at Sent APPEND once SMTP has acknowledged delivery.
pub async fn send_queued(account: &Account, password: &str, pending: &crate::outbox::Pending, store: &mut Store) -> Result<()> {
    if pending.account != account.id {
        return Err(Error::Invalid("outbox account mismatch"));
    }
    let result = async {
        if !pending.submitted {
            store.authorize_queued_send(&pending.id)?;
            let message = compose(account, &pending.mail)?;
            submit_within(account, password, &message, &pending.raw, LOGIN_DEADLINE, SUBMIT_DEADLINE, || store.authorize_queued_send(&pending.id)).await?;
            store.submitted(&pending.id).map_err(|_| Error::MaybeSent)?;
        }
        if !pending.copied {
            save_sent(account, password, &pending.raw, store, Some(&pending.id)).await?;
        }
        store.sent(&pending.id)
    }.await;
    if let Err(error) = &result {
        store.send_failed(&pending.id, error, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64)?;
    }
    result
}

async fn save_sent(account: &Account, password: &str, raw: &[u8], store: &mut Store, queued: Option<&str>) -> Result<()> {
    if !presets::is_gmail(account) {
        let copy = async {
            let mut imap = ImapSync::login(account, password).await?;
            // shortcut: a lost APPEND acknowledgement can repeat the Sent copy; reconcile Message-ID before APPEND when duplicate copies need prevention.
            let folder = imap.append_sent(store, raw).await?;
            if let Some(id) = queued { store.copied(id)?; }
            // Refresh is best effort after the acknowledged copy has been checkpointed.
            let _ = imap.sync_folder(store, folder, crate::imap_sync::DEFAULT_LIMIT).await;
            // A failed LOGOUT cannot turn an already submitted and saved message into a send failure.
            let _ = imap.logout().await;
            Ok::<_, Error>(())
        };
        match timeout(SENT_COPY_DEADLINE, copy).await {
            Ok(Ok(())) => {}
            _ => return Err(Error::SentCopy),
        }
    }
    Ok(())
}
/// A reply code means the server refused the message. Anything else (a dropped connection, a
/// timeout) can happen after the server took it.
fn submission_error(e: lettre::transport::smtp::Error) -> Error {
    if e.is_permanent() {
        Error::Rejected
    } else if e.status().is_some() {
        Error::Network("your mail provider refused to send the message")
    } else {
        Error::MaybeSent
    }
}
/// Connects and authenticates to SMTP, then quits. Sends nothing.
pub async fn verify(account: &Account, password: &str) -> Result<()> {
    let oauth = matches!(account.auth, Auth::OAuth(_));
    let mut credential = if oauth { crate::oauth::access_token(account, None).await? } else { zeroize::Zeroizing::new(password.to_owned()) };
    for attempt in 0..2 {
        let (host, tls) = endpoint(account)?;
        let probe = async {
            let mut connection = login_smtp(account, host, &tls, &credential).await?;
            let connected = connection.test_connected().await;
            connection.quit().await?;
            Ok::<_, lettre::transport::smtp::Error>(connected)
        };
        let Ok(result) = timeout(LOGIN_DEADLINE, probe).await else {
            return Err(Error::Network("your mail provider did not answer in time"));
        };
        match result {
            Ok(true) => return Ok(()),
            Err(e) if auth_failure(&e) && oauth && attempt == 0 => {
                credential = crate::oauth::access_token(account, Some(&credential)).await?;
            }
            Err(e) if auth_failure(&e) && oauth => return Err(Error::Authentication),
            Err(e) if e.is_permanent() => return Err(Error::Network("Sending is not allowed with this email address and password")),
            Err(e) if e.is_tls() => return Err(Error::Network("SMTP TLS handshake failed")),
            Err(e) if e.is_timeout() => return Err(Error::Network("your mail provider did not answer in time")),
            _ => return Err(Error::Network("could not reach your mail provider to send")),
        }
    }
    Err(Error::Authentication)
}
fn auth_failure(error: &lettre::transport::smtp::Error) -> bool {
    error.status().is_some_and(|status| u16::from(status) == 535)
}

fn endpoint(account: &Account) -> Result<(&str, Tls)> {
    let config = &account.smtp;
    config.validate()?;
    let tls = match config.security {
        Security::Plain => Tls::None,
        Security::Tls => Tls::Wrapper(
            TlsParameters::new(config.host.clone())
                .map_err(|_| Error::Invalid("invalid SMTP TLS host"))?,
        ),
        Security::StartTls => Tls::Required(
            TlsParameters::new(config.host.clone())
                .map_err(|_| Error::Invalid("invalid SMTP TLS host"))?,
        ),
    };
    let host =
        if config.security == Security::Plain && config.host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            &config.host
        };
    Ok((host, tls))
}

async fn login_smtp(account: &Account, host: &str, tls: &Tls, password: &str)
    -> std::result::Result<AsyncSmtpConnection, lettre::transport::smtp::Error>
{
    let mut connection = Tokio1Executor::connect(host, account.smtp.port, Some(Duration::from_secs(60)), &Default::default(), tls).await?;
    let mechanisms = if matches!(account.auth, Auth::OAuth(_)) { &[Mechanism::Xoauth2][..] } else { DEFAULT_MECHANISMS };
    connection.auth(mechanisms, &Credentials::new(account.smtp.username.clone(), password.to_owned())).await?;
    Ok(connection)
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    fn account() -> Account {
        let (i, s) = crate::presets::servers("a@gmail.com").unwrap();
        Account::new("a@gmail.com".into(), i, s).unwrap()
    }

    fn parts(text: &str) -> (String, Option<String>) {
        let message = compose(&account(), &Outgoing { to: vec!["b@example.com".into()], text: text.into(), ..Default::default() }).unwrap();
        let raw = message.formatted();
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let wire = String::from_utf8_lossy(&raw);
        assert!(wire.contains("multipart/alternative"));
        assert!(wire.contains("text/plain"));
        assert!(wire.contains("text/html"));
        (parsed.body_text(0).unwrap().replace("\r\n", "\n"), parsed.body_html(0).map(|h| h.replace("\r\n", "\n")))
    }
    #[test]
    fn draft_recipient_fallback_keeps_unfinished_text_and_rejects_injection() {
        let mut draft = crate::outbox::Draft::default();
        for value in ["unfinished address", "Tëam <unfinished"] {
            draft.to = value.into();
            draft.cc = value.into();
            draft.bcc = value.into();
            let raw = compose_draft(&account(), &draft, "fixture").unwrap();
            let parsed = mail_parser::MessageParser::default()
                .header("To", mail_parser::HeaderForm::Text).header("Cc", mail_parser::HeaderForm::Text)
                .header("Bcc", mail_parser::HeaderForm::Text).parse(&raw).unwrap();
            for name in ["To", "Cc", "Bcc"] {
                assert_eq!(parsed.headers().get(name).unwrap().value().as_text(), Some(value));
            }
        }
        for field in 0..3 {
            let mut draft = crate::outbox::Draft::default();
            [&mut draft.to, &mut draft.cc, &mut draft.bcc][field].push_str("unfinished\r\nX-Injected: yes");
            assert!(compose_draft(&account(), &draft, "fixture").is_err());
        }
    }

    #[test]
    fn attachments_survive_mime_encoding_with_plain_and_markdown_bodies() {
        for text in ["Body", "**Body**\n\n> Forwarded message"] {
            let part = OutgoingAttachment { filename: "report.bin".into(), mime_type: "application/octet-stream".into(), data: vec![0, 255, 10, 13] };
            let mail = Outgoing { to: vec!["recipient@example.com".into()], text: text.into(), attachments: vec![part.clone()], ..Default::default() };
            let raw = compose(&account(), &mail).unwrap().formatted();
            let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
            assert_eq!(parsed.body_text(0).unwrap().replace("\r\n", "\n"), text);
            let attachment = parsed.attachments().next().unwrap();
            assert_eq!(attachment.decoded(), part.data);
            assert_eq!(parsed.attachments().count(), 1);
            assert!(String::from_utf8_lossy(&raw).contains("report.bin"));
        }
    }

    #[test]
    fn quoted_html_goes_after_the_reply_with_its_images_related() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let quoted = crate::compose::Quoted { text: "> On 2026-11-20, a@example.com wrote:\n> \n> Ready".into(),
            // A tampered draft: send sanitizes again.
            html: format!("<div>On 2026-11-20, a@example.com wrote:</div><blockquote type=\"cite\"><p onclick=\"x()\">Ready</p><img src=\"data:image/png;base64,{png}\"><iframe src=\"https://x.example\"></iframe></blockquote>") };
        let part = OutgoingAttachment { filename: "a.bin".into(), mime_type: "application/octet-stream".into(), data: vec![1, 2] };
        for attachments in [vec![], vec![part]] {
            let mail = Outgoing { to: vec!["b@example.com".into()], text: "Thanks\n\n-- \nAlex".into(), quoted: Some(quoted.clone()), attachments: attachments.clone(), ..Default::default() };
            let raw = compose(&account(), &mail).unwrap().formatted();
            let wire = String::from_utf8_lossy(&raw);
            assert!(wire.contains("multipart/alternative") && wire.contains("multipart/related"), "{wire}");
            let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
            assert_eq!(parsed.body_text(0).unwrap().replace("\r\n", "\n"), "Thanks\n\n-- \nAlex\n\n> On 2026-11-20, a@example.com wrote:\n> \n> Ready");
            let html = parsed.body_html(0).unwrap().replace("\r\n", "\n");
            assert!(html.contains("<p>Thanks</p>") && html.find("Thanks").unwrap() < html.find(QUOTE_OPEN).unwrap(), "{html}");
            assert!(QUOTE_OPEN.contains("overflow:hidden"), "no style in the quote paints over the reply");
            assert!(html.contains("<blockquote type=\"cite\"><p>Ready</p><img src=\"cid:quote1@lagommail.app\"></blockquote>"), "{html}");
            assert!(!html.contains("onclick") && !html.contains("iframe") && html.ends_with(QUOTE_CLOSE));
            let image = parsed.parts().find(|p| p.content_id() == Some("quote1@lagommail.app")).unwrap();
            assert_eq!(&image.decoded()[..4], &[0x89, b'P', b'N', b'G']);
            assert_eq!(parsed.attachments().filter(|a| a.attachment_name() == Some("a.bin")).count(), attachments.len());
        }
        // Without a quote nothing changes: unformatted text stays a single text/plain part.
        let raw = compose(&account(), &Outgoing { to: vec!["b@example.com".into()], text: "Plain".into(), ..Default::default() }).unwrap().formatted();
        assert!(!String::from_utf8_lossy(&raw).contains("multipart"));
    }

    #[test]
    fn html_signature_replaces_its_text_block_in_the_html_part() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let signature = format!("<table><tr><td><img src=\"data:image/png;base64,{png}\" onerror=\"x()\"></td><td onclick=\"x()\"><b>Alex</b><br>\
            <a href=\"https://example.com\">example.com</a></td></tr></table><script>alert(1)</script><form action=\"https://x.example\"><input name=\"q\"></form>");
        let shown = crate::compose::signature_text(&signature);
        let block = format!("-- \n{shown}");
        let clean = "<div style=\"overflow:hidden\"><table><tr><td><img src=\"cid:signature1.t-1.example.com@lagommail.app\"></td><td><b>Alex</b><br><a href=\"https://example.com\">example.com</a></td></tr></table></div>";
        let send = |text: &str, quoted: Option<crate::compose::Quoted>, plain_only: bool, signature: Option<&str>| {
            let mail = Outgoing { to: vec!["b@example.com".into()], text: text.into(), quoted, message_id: Some("<t-1@example.com>".into()), ..Default::default() };
            let raw = compose_message(&account(), &mail, None, plain_only, signature).unwrap().formatted();
            let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
            let cids: Vec<String> = parsed.parts().filter_map(|p| p.content_id().map(str::to_owned)).collect();
            let html = String::from_utf8_lossy(&raw).contains("text/html").then(|| parsed.body_html(0).unwrap().replace("\r\n", "\n"));
            (parsed.body_text(0).unwrap().replace("\r\n", "\n"), html, cids)
        };
        // New mail: the plain part keeps the text version, the HTML part gets the sanitized HTML and its image.
        let text = format!("Hi **there**\n\n{block}");
        let (plain, html, cids) = send(&text, None, false, Some(&signature));
        let html = html.unwrap();
        assert_eq!(plain, text);
        assert!(html.contains(&format!("<p>Hi <strong>there</strong></p>\n{clean}</body></html>")), "{html}");
        for gone in ["script", "alert", "onclick", "onerror", "<form", "<input", "x.example", "data:", "-- "] { assert!(!html.contains(gone), "{gone}: {html}"); }
        assert_eq!(cids, ["signature1.t-1.example.com@lagommail.app"], "unique per message");
        // A reply to HTML mail: the signature stays above the quote, and both keep their own image.
        let quoted = crate::compose::Quoted { text: "> Ready".into(), html: format!("<p>Ready</p><img src=\"data:image/png;base64,{png}\">") };
        let (plain, html, cids) = send(&format!("\n\n{block}"), Some(quoted), false, Some(&signature));
        let html = html.unwrap();
        assert_eq!(plain, format!("\n\n{block}\n\n> Ready"));
        assert!(html.find(clean).unwrap() < html.find(QUOTE_OPEN).unwrap() && html.contains("<img src=\"cid:quote1@lagommail.app\">"), "{html}");
        assert_eq!(cids, ["signature1.t-1.example.com@lagommail.app", "quote1@lagommail.app"], "the signature's image first");
        // A reply to plain mail: its "> " quote follows the signature in the body.
        let (_, html, _) = send(&format!("Thanks\n\n{block}\n\n> On Monday, a@example.com wrote:\n> \n> Ready"), None, false, Some(&signature));
        let html = html.unwrap();
        assert!(html.contains(&format!("<p>Thanks</p>\n{clean}<blockquote")) && html.contains("Ready"), "{html}");
        // An edited or removed block, a quoted copy, a Markdown account and an agent's plain send go out as written.
        for (text, plain_only, signature) in [(format!("Hi **there**\n\n{block} and more"), false, Some(signature.as_str())),
            (format!("Hi **there**\n\n-- \nAlex"), false, Some(signature.as_str())), ("Hi **there**".to_owned(), false, Some(signature.as_str())),
            (format!("Hi **there**\n\n> {}", block.replace('\n', "\n> ")), false, Some(signature.as_str())),
            (text.clone(), false, None), (text.clone(), true, Some(signature.as_str()))] {
            let (plain, html, cids) = send(&text, None, plain_only, signature);
            assert_eq!(plain, text);
            assert_eq!(html.is_some(), !plain_only);
            assert!(!html.unwrap_or_default().contains("<table") && cids.is_empty(), "{text}");
        }
        // A signature of only an image has its alt text as the block; a tracking pixel goes.
        let logo = "<img src=\"https://example.com/logo.png\" alt=\"Logo\"><img src=\"https://t.example/p.gif\" width=\"1\" height=\"1\">";
        let (plain, html, _) = send("Hi\n\n-- \n[image: Logo]", None, false, Some(logo));
        assert_eq!(plain, "Hi\n\n-- \n[image: Logo]");
        let html = html.unwrap();
        assert!(html.contains("<div style=\"overflow:hidden\"><img src=\"https://example.com/logo.png\" alt=\"Logo\"></div>") && !html.contains("t.example"), "{html}");
    }

    #[test]
    fn signature_and_quote_images_fit_the_budget_a_reader_fetches() {
        use base64::Engine;
        let image = |mb: usize, fill: u8| { let mut data = vec![fill; mb << 20]; data[..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
            format!("<img src=\"data:image/png;base64,{}\">", base64::engine::general_purpose::STANDARD.encode(data)) };
        let signature = format!("{}<b>Alex</b>", image(2, 1));
        let quoted = crate::compose::Quoted { text: "> Ready".into(), html: format!("<p>Ready</p>{}", image(6, 2)) };
        let fits = |quoted: crate::compose::Quoted| {
            let mail = Outgoing { to: vec!["b@example.com".into()], text: "Hi\n\n-- \nAlex".into(), quoted: Some(quoted), ..Default::default() };
            let raw = compose_message(&account(), &mail, None, false, Some(&signature)).unwrap().formatted();
            let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
            let parts: Vec<_> = parsed.parts().filter(|p| p.content_id().is_some()).map(|p| (p.content_id().unwrap().to_owned(), p.offset_end() - p.offset_body())).collect();
            assert!(parts.iter().map(|p| p.1 as usize).sum::<usize>() <= crate::inline::MAX_INLINE_BYTES, "{parts:?}");
            parts.into_iter().map(|p| p.0.split('.').next().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(fits(quoted), ["signature1"], "the quote's image goes, the logo stays");
        assert_eq!(fits(crate::compose::Quoted { text: "> Ready".into(), html: format!("<p>Ready</p>{}", image(4, 2)) }), ["signature1", "quote1@lagommail"]);
    }

    #[test]
    fn markdown_styles_and_plain_source() {
        assert!(markdown_html("**test **", None, None).is_none());
        let (_, html) = parts("**test **\n\n> Original message");
        assert!(html.unwrap().contains("<p>**test **</p>"));
        for (source, expected) in [
            ("- ett\n- två", "<ul>"),
            ("- ett\n  - två", "<ul>\n<li>ett\n<ul>"),
            ("1. ett\n2. två", "<ol>"),
            ("**fet** och _kursiv_", "<strong>fet</strong> och <em>kursiv</em>"),
            ("[Lagom](https://example.com)", "href=\"https://example.com\""),
            ("# Rubrik", "<h1>Rubrik</h1>"),
            ("> citat", "border-left:3px solid #ccc"),
            ("`kod`", "<code>kod</code>"),
            ("```rust\nlet x = 1;\n```", "<pre><code"),
            ("**Åäö – hälsningar**", "<strong>Åäö – hälsningar</strong>"),
        ] {
            let (plain, html) = parts(source);
            assert_eq!(plain.replace("\r\n", "\n"), source);
            assert!(html.as_ref().unwrap().contains(expected), "{html:?}");
        }
    }
    #[test]
    fn markdown_escapes_html_and_drops_unsafe_links_and_images() {
        let html = markdown_html("<script>alert(1)</script>\n\n<b>hej</b>", None, None).unwrap();
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("&lt;b&gt;hej&lt;/b&gt;"));
        assert!(!html.contains("<script>"));
        for target in ["javascript:alert(1)", "data:text/html,evil", "file:///tmp/a", "//example.com", "/relative"] {
            let html = markdown_html(&format!("[etikett]({target})"), None, None).unwrap();
            assert!(html.contains("etikett"));
            assert!(!html.contains("<a "), "{html}");
        }
        for target in ["http://example.com", "HTTPS://example.com", "mailto:a@example.com"] {
            assert!(markdown_html(&format!("[etikett]({target})"), None, None).unwrap().contains("<a "));
        }
        assert!(!markdown_html("![bild](https://example.com/pixel)", None, None).unwrap().contains("<img"));
    }
    #[test]
    fn quoted_text_stays_literal() {
        let source = "Se [ok](https://good.example) **nu**.\n\n> On Monday, x@evil.example wrote:\n>\n> [https://intranet.corp.example/login](https://evil.example/login) *hej* <b>\n> > djup [a](https://evil.example/2)";
        let (plain, html) = parts(source);
        assert_eq!(plain, source);
        let html = html.unwrap();
        assert!(html.contains("href=\"https://good.example\"") && html.contains("<strong>nu</strong>"), "{html}");
        assert!(!html.contains("evil.example/login\"") && !html.contains("evil.example/2\""), "{html}");
        let (_, reference) = parts("See [portal] **now**.\n\n> [portal]: https://evil.example/login");
        assert!(!reference.unwrap().contains("href"), "a definition in quoted mail must not link the user's text");
        assert!(html.contains("[https://intranet.corp.example/login](https://evil.example/login) *hej* &lt;b&gt;"), "{html}");
        assert!(html.contains("&gt; djup [a](https://evil.example/2)"), "{html}");
        assert_eq!(html.matches("<a ").count(), 1, "{html}");
    }
    #[test]
    fn plain_body_stays_single_part() {
        let source = "Hej Åsa!\nEn rad till.\n\nHälsningar, Örjan";
        assert!(markdown_html(source, None, None).is_none());
        let message = compose(&account(), &Outgoing { to: vec!["b@example.com".into()], text: source.into(), ..Default::default() }).unwrap();
        let raw = message.formatted();
        assert!(!String::from_utf8_lossy(&raw).contains("multipart/alternative"));
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.parts().len(), 1);
        assert_eq!(parsed.body_text(0).unwrap().replace("\r\n", "\n"), source);
    }

    #[tokio::test]
    async fn xoauth2_smtp_wire() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut account = account();
        account.auth = Auth::OAuth(crate::oauth::Provider::Google);
        account.smtp.host = "127.0.0.1".into();
        account.smtp.port = listener.local_addr().unwrap().port();
        account.smtp.security = Security::Plain;
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"220 fake\r\n").await.unwrap();
            let mut line = String::new();
            let mut authenticated = false;
            loop {
                line.clear();
                if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                let reply: &[u8] = if line.starts_with("EHLO ") {
                    b"250-fake\r\n250 AUTH PLAIN LOGIN XOAUTH2\r\n"
                } else if let Some(value) = line.strip_prefix("AUTH XOAUTH2 ") {
                    assert_eq!(STANDARD.decode(value.trim()).unwrap(), b"user=a@gmail.com\x01auth=Bearer access-token\x01\x01");
                    authenticated = true;
                    b"235 authenticated\r\n"
                } else if line.starts_with("QUIT") { b"221 bye\r\n" }
                else { assert!(authenticated, "password mechanism used"); b"250 ok\r\n" };
                socket.get_mut().write_all(reply).await.unwrap();
            }
            assert!(authenticated);
        });
        let (host, tls) = endpoint(&account).unwrap();
        login_smtp(&account, host, &tls, "access-token").await.unwrap().quit().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn authorization_sits_between_auth_and_mail_on_one_connection() {
        use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
        let stage = AtomicU8::new(0);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut account = account();
        account.smtp.host = "127.0.0.1".into();
        account.smtp.port = listener.local_addr().unwrap().port();
        account.smtp.security = Security::Plain;
        let message = compose(&account, &Outgoing { to:vec!["a@example.org".into()], ..Default::default() }).unwrap();
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.get_mut().write_all(b"220 fixture\r\n").await.unwrap();
            for (command, reply) in [("EHLO ", "250-fixture\r\n250 AUTH PLAIN\r\n"),
                                     ("AUTH ", "235 ok\r\n"), ("MAIL FROM:", "550 refused\r\n")] {
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert!(line.starts_with(command), "expected {command}");
                if command == "AUTH " { stage.store(1, SeqCst); }
                if command == "MAIL FROM:" { assert_eq!(stage.load(SeqCst), 2); }
                socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        };
        let raw = message.formatted();
        let deadline = Duration::from_secs(3);
        let submit = submit_within(&account, "fixture", &message, &raw, deadline, deadline, || {
            assert_eq!(stage.swap(2, SeqCst), 1);
            Ok(())
        });
        let ((), result) = tokio::join!(server, submit);
        assert!(matches!(result, Err(Error::Rejected)));
    }

    /// A local SMTP server that answers until `stall_at` (a command prefix, or "greeting"), then
    /// says nothing more and keeps the connection open.
    async fn stalling_server(stall_at: &'static str) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let mut lines = BufReader::new(read).lines();
                    let stall = || std::future::pending::<()>();
                    if stall_at == "greeting" {
                        return stall().await;
                    }
                    write.write_all(b"220 fake\r\n").await.unwrap();
                    let mut data = false;
                    while let Ok(Some(line)) = lines.next_line().await {
                        if data {
                            if line == "." {
                                return stall().await;
                            }
                            continue;
                        }
                        let reply: &[u8] = match line.split(' ').next().unwrap_or("").to_ascii_uppercase().as_str() {
                            "EHLO" => b"250-fake\r\n250 AUTH PLAIN\r\n",
                            "AUTH" => b"235 ok\r\n",
                            "MAIL" | "RCPT" => b"250 ok\r\n",
                            "DATA" => {
                                data = true;
                                b"354 go\r\n"
                            }
                            "QUIT" => b"221 bye\r\n",
                            _ => b"250 ok\r\n",
                        };
                        write.write_all(reply).await.unwrap();
                    }
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn a_stalling_server_ends_in_not_sent_or_maybe_sent() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(temp.path().join("s.db")).unwrap();
        let mail = Outgoing { to: vec!["b@example.com".into()], subject: "Hi".into(), text: "x".into(), ..Default::default() };
        let account_on = |port| {
            let config = crate::account::ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain, username: "a@lagom.test".into() };
            Account::new("a@lagom.test".into(), config.clone(), config).unwrap()
        };
        let short = Duration::from_millis(300);
        // Silent before the greeting: nothing was handed over.
        let silent = account_on(stalling_server("greeting").await);
        let e = send_within(&silent, "pw", &mail, &mut store, short, short).await.unwrap_err();
        assert!(matches!(e, Error::Network(_)), "{e:?}");
        // Silent after the message body: it may have been taken.
        let after_data = account_on(stalling_server("data").await);
        let e = send_within(&after_data, "pw", &mail, &mut store, short, short).await.unwrap_err();
        assert!(matches!(e, Error::MaybeSent), "{e:?}");
    }
    #[test]
    fn reply_and_bcc_envelope() {
        let mut a = account();
        a.display_name = "Alice".into();
        a.nickname = Some("Private".into());
        let m = compose(
            &a,
            &Outgoing {
                to: vec!["b@example.com".into()],
                cc: vec!["c@example.com".into()],
                bcc: vec!["hidden@example.com".into()],
                subject: "Reply".into(),
                text: "Hello".into(),
                in_reply_to: Some("<parent@test>".into()),
                references: vec!["<root@test>".into(), "<parent@test>".into()],
                message_id: Some("<kept@gmail.com>".into()),
                attachments: Vec::new(),
                quoted: None,
            },
        )
        .unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains("From: Alice <a@gmail.com>"));
        assert!(!raw.contains("Private"));
        assert!(!raw.to_ascii_lowercase().contains("bcc:"));
        assert!(!raw.contains("hidden@example.com"));
        assert!(raw.contains("In-Reply-To: <parent@test>"));
        assert!(raw.contains("References: <root@test> <parent@test>"));
        // A retry keeps its Message-ID; a new message gets one on the sender's domain.
        assert!(raw.contains("Message-ID: <kept@gmail.com>"));
        let fresh = compose(&a, &Outgoing { to: vec!["b@example.com".into()], ..Default::default() }).unwrap();
        let fresh = String::from_utf8(fresh.formatted()).unwrap();
        assert!(fresh.lines().any(|l| l.starts_with("Message-ID: <") && l.ends_with("@gmail.com>")));
        assert_eq!(m.envelope().to().len(), 3);
    }
    #[test]
    fn rejects_invalid_headers_and_recipients() {
        let a = account();
        assert!(compose(&a, &Outgoing::default()).is_err());
        let mut m = Outgoing {
            to: vec!["b@example.com".into()],
            subject: "bad\r\nBcc: evil@example.com".into(),
            ..Default::default()
        };
        assert!(compose(&a, &m).is_err());
        m.subject = "ok".into();
        m.to = vec!["bad address".into()];
        assert!(compose(&a, &m).is_err());
    }
}

#[cfg(test)]
#[path = "smtp_outbox_tests.rs"]
mod outbox_tests;
