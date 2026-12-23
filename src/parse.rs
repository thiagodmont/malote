//! Turns raw email into searchable text. Email is untrusted: nothing here may fail or run it.

use mail_parser::{AddressList, Message, MessageParser, MessagePart, PartKind};

#[derive(Default)]
pub struct Parsed {
    pub from: Person,
    pub recipients: Vec<(&'static str, Person)>,
    pub subject: String,
    pub message_id: Option<String>,
    pub date: Option<i64>,
    pub body: String,
    pub attachments: Vec<Attachment>,
}

#[derive(Default, Clone)]
pub struct Person {
    pub name: String,
    pub email: String,
}

pub struct Attachment {
    pub filename: String,
    pub mime: String,
    pub content: Vec<u8>,
}

/// Remove characters that could control a terminal or disguise text direction.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| {
            matches!(c, '\n' | '\t')
                || !(c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
        .collect()
}

pub fn one_line(s: &str) -> String {
    clean(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn people(a: Option<AddressList>) -> Vec<Person> {
    let person = |m: mail_parser::Mailbox| Person {
        name: one_line(m.name().unwrap_or("")),
        email: one_line(m.address().unwrap_or("")),
    };
    let all = a.into_iter().flat_map(|a| a.mailboxes()).map(person);
    all.filter(|p| !(p.name.is_empty() && p.email.is_empty())).collect()
}

/// Real attachments, leaving out images that are only part of the message's design.
fn is_attachment(p: &MessagePart) -> bool {
    let marked = p.content_disposition().is_some_and(|d| d.is_attachment());
    marked || is_message(p) || (p.attachment_name().is_some() && p.content_id().is_none())
}

/// A forwarded message. Those nested too deeply to be read are `Binary`.
fn is_message(p: &MessagePart) -> bool {
    matches!(p.kind(), PartKind::Message(_)) || p.is_content_type("message", "rfc822")
}

fn attachment(p: MessagePart) -> Attachment {
    let mime = p.content_type().map_or("application/octet-stream".into(), |t| {
        format!("{}/{}", t.ctype(), t.subtype().unwrap_or("*")).to_lowercase()
    });
    let fallback = if is_message(&p) { "message.eml" } else { "attachment" };
    let name = one_line(p.attachment_name().unwrap_or(""));
    Attachment {
        filename: if name.is_empty() { fallback.into() } else { name },
        mime: one_line(&mime),
        content: p.decoded().into_owned(),
    }
}

fn body(msg: &Message) -> String {
    let all: Vec<_> = msg.text_bodies().collect();
    clean(all.join("\n").replace("\r\n", "\n").trim())
}

/// A message that cannot be parsed is still saved and listed, only without its text. One bad
/// message must never stop the others, so a panic inside the parser is contained.
pub fn parse(raw: &[u8]) -> Parsed {
    std::panic::catch_unwind(|| read(raw)).unwrap_or_default()
}

fn read(raw: &[u8]) -> Parsed {
    // The parser limits how deep it follows nested messages (64 levels by default).
    let Some(msg) = MessageParser::default().parse(raw) else { return Parsed::default() };
    let mut recipients = vec![];
    for (role, list) in [("to", msg.to()), ("cc", msg.cc()), ("bcc", msg.bcc())] {
        recipients.extend(people(list).into_iter().map(|p| (role, p)));
    }
    Parsed {
        from: people(msg.from()).into_iter().next().unwrap_or_default(),
        recipients,
        subject: one_line(msg.subject().unwrap_or("")),
        message_id: msg.message_id().map(one_line),
        date: msg.date().map(|d| d.to_timestamp()),
        body: body(&msg),
        attachments: msg.attachments().filter(is_attachment).map(attachment).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deeply_nested_mail_is_read_not_fatal() {
        for part in ["Content-Type: message/rfc822\n\n", "Content-Type: multipart/mixed; boundary=b\n\n--b\n"] {
            let p = parse(format!("Subject: outer\n{}x", part.repeat(200_000)).as_bytes());
            assert_eq!(p.subject, "outer");
        }
        let p = parse(format!("Content-Type: text/html\n\n{}deep", "<div>".repeat(200_000)).as_bytes());
        assert_eq!(p.body, "deep");
    }

    #[test]
    fn forwarded_mail_is_an_attachment() {
        let p = parse(b"Content-Type: multipart/mixed; boundary=B\n\n--B\n\nsee below\n--B\nContent-Type: message/rfc822\n\nSubject: inner\n\nhi\n--B--\n");
        assert_eq!((p.body.as_str(), p.attachments.len()), ("see below", 1));
        assert_eq!(p.attachments[0].filename, "message.eml");
        assert_eq!(p.attachments[0].content, b"Subject: inner\n\nhi");
    }
}
