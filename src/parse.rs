//! Turns raw email into searchable text. Email is untrusted: nothing here may fail or run it.

use mail_parser::decoders::html::html_to_text;
use mail_parser::{Address, Message, MessageParser, MessagePart, MimeHeaders, PartType};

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

fn people(a: Option<&Address>) -> Vec<Person> {
    let person = |a: &mail_parser::Addr| Person {
        name: one_line(a.name().unwrap_or("")),
        email: one_line(a.address().unwrap_or("")),
    };
    a.map(|a| a.iter().map(person).collect()).unwrap_or_default()
}

/// Real attachments, leaving out images that are only part of the message's design.
fn is_attachment(p: &MessagePart) -> bool {
    let marked = p.content_disposition().is_some_and(|d| d.is_attachment());
    marked || p.is_message() || (p.attachment_name().is_some() && p.content_id().is_none())
}

fn attachment(p: &MessagePart) -> Attachment {
    let mime = p.content_type().map_or("application/octet-stream".into(), |t| {
        format!("{}/{}", t.ctype(), t.subtype().unwrap_or("*")).to_lowercase()
    });
    let fallback = if p.is_message() { "message.eml" } else { "attachment" };
    let name = one_line(p.attachment_name().unwrap_or(""));
    Attachment {
        filename: if name.is_empty() { fallback.into() } else { name },
        mime: one_line(&mime),
        content: match &p.body {
            PartType::Message(m) => m.raw_message().to_vec(),
            _ => p.contents().to_vec(),
        },
    }
}

fn body(msg: &Message) -> String {
    let text = |p: &MessagePart| match &p.body {
        PartType::Text(t) => t.to_string(),
        PartType::Html(h) => html_to_text(h),
        _ => String::new(),
    };
    let all: Vec<String> = msg.text_bodies().map(text).collect();
    clean(all.join("\n").replace("\r\n", "\n").trim())
}

pub fn parse(raw: &[u8]) -> Parsed {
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
        attachments: msg.attachments().filter(|p| is_attachment(p)).map(attachment).collect(),
    }
}
