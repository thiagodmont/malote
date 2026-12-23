//! The search language, modelled on Datadog's log search:
//!
//!   from:amazon invoice -label:promotions (has:attachment OR size:>5mb) "exact phrase"
//!
//! Text becomes a tree (`Node`), and the tree becomes SQL. Values typed by the user are always
//! passed as parameters, never pasted into the SQL.

use crate::error::{usage, Result};
use rusqlite::types::Value;

/// Stands for `*` inside a pattern, so that a quoted "*" can still mean a real star.
const ANY: char = '\u{1}';
const MAX_TERMS: usize = 200;
const MAX_DEPTH: usize = 50;

pub struct Field {
    pub name: &'static str,
    pub kind: &'static str,
    pub help: &'static str,
    pub examples: &'static [&'static str],
}

pub const FIELDS: &[Field] = &[
    Field { name: "from", kind: "text", help: "Sender name or address", examples: &["from:amazon", "from:*@github.com"] },
    Field { name: "to", kind: "text", help: "Any recipient, including Cc and Bcc", examples: &["to:ana"] },
    Field { name: "subject", kind: "text", help: "Subject line", examples: &["subject:\"weekly report\""] },
    Field { name: "label", kind: "label", help: "Whole Gmail label name. System labels: Inbox, Unread, Starred, Sent, Important, Draft", examples: &["label:work", "-label:*"] },
    Field { name: "has", kind: "keyword", help: "Only 'attachment'", examples: &["has:attachment"] },
    Field { name: "filename", kind: "text", help: "Attachment file name", examples: &["filename:*.pdf"] },
    Field { name: "size", kind: "size", help: "Message size in b, kb, mb or gb (1 mb = 1,000,000 bytes)", examples: &["size:>5mb", "size:[1mb TO 5mb]"] },
    Field { name: "date", kind: "date", help: "Date received, in your time zone: a day, month or year. Ranges include both ends", examples: &["date:2026-03", "date:>=2026-01-15", "date:[2026-01-01 TO 2026-03-31]"] },
    Field { name: "thread", kind: "id", help: "All messages of one conversation", examples: &["thread:1850000000000000001"] },
    Field { name: "id", kind: "id", help: "One message", examples: &["id:1850000000000000001"] },
];

#[derive(Debug, PartialEq)]
pub enum Node {
    All,
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    /// Words found anywhere in the message, in this order. `prefix` is a trailing `*`.
    Text { words: String, prefix: bool },
    /// A folded pattern compared with a text field.
    Match { field: &'static str, pattern: String },
    HasAttachment,
    Id { column: &'static str, id: i64 },
    /// Bytes: at least / less than.
    Size { min: Option<i64>, max: Option<i64> },
    /// Dates: from the start of / before the end of. `None` is open-ended.
    Date { min: Option<Day>, max: Option<Day> },
}

/// A local date and an SQLite modifier such as "+1 month" that is added to it.
#[derive(Debug, PartialEq, Clone)]
pub struct Day {
    date: String,
    plus: &'static str,
}

/// Lower-case and remove common Latin accents, so "joao" finds "João". An accent can also be a
/// character of its own after the letter, as in file names from a Mac.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
        .map(|c| match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ì'..='ï' | 'ī' | 'į' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'ś' | 'š' => 's',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        })
        .collect()
}

/// Does `text` match a folded pattern? Takes linear-ish time, whatever the pattern.
pub fn matches(text: &str, pattern: &str) -> bool {
    let (t, p): (Vec<char>, Vec<char>) = (fold(text).chars().collect(), pattern.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while i < t.len() {
        if j < p.len() && p[j] == ANY {
            star = Some((j, i));
            j += 1;
        } else if j < p.len() && p[j] == t[i] {
            i += 1;
            j += 1;
        } else if let Some((sj, si)) = star {
            star = Some((sj, si + 1));
            i = si + 1;
            j = sj + 1;
        } else {
            return false;
        }
    }
    p[j..].iter().all(|c| *c == ANY)
}

pub fn parse(input: &str) -> Result<Node> {
    if input.starts_with("--") {
        let flag = input.split_whitespace().next().unwrap_or(input);
        return Err(usage(format!("unknown option {}", flag.chars().take(40).collect::<String>())));
    }
    let chars = input.chars().map(|c| if matches!(c, '“' | '”') { '"' } else { c }).collect();
    let mut p = Parser { c: chars, i: 0, terms: 0, depth: 0 };
    p.space();
    if p.i == p.c.len() {
        return Ok(Node::All);
    }
    let node = p.any()?;
    match p.c.get(p.i) {
        None => Ok(node),
        Some(_) => Err(usage("there is a ')' without a matching '('")),
    }
}

/// A run of characters where `*` may have been turned into ANY.
struct Token {
    text: String,
    quoted: bool,
}

struct Parser {
    c: Vec<char>,
    i: usize,
    terms: usize,
    depth: usize,
}

impl Parser {
    fn space(&mut self) {
        while self.c.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    /// Consume an upper-case operator word, if it is next.
    fn keyword(&mut self, word: &str) -> bool {
        self.space();
        let end = self.i + word.len();
        let here = self.c.get(self.i..end).is_some_and(|s| s.iter().copied().eq(word.chars()));
        let ends = self.c.get(end).is_none_or(|c| c.is_whitespace() || matches!(c, '(' | ')'));
        if here && ends {
            self.i = end;
        }
        here && ends
    }

    fn done(&mut self) -> bool {
        self.space();
        matches!(self.c.get(self.i), None | Some(')'))
    }

    fn any(&mut self) -> Result<Node> {
        let mut v = vec![self.all()?];
        while self.keyword("OR") {
            v.push(self.all()?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { Node::Or(v) })
    }

    fn all(&mut self) -> Result<Node> {
        let mut v = vec![self.one()?];
        loop {
            let and = self.keyword("AND");
            let save = self.i;
            if !and && (self.done() || self.keyword("OR")) {
                self.i = save;
                return Ok(if v.len() == 1 { v.remove(0) } else { Node::And(v) });
            }
            v.push(self.one()?);
        }
    }

    fn one(&mut self) -> Result<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(usage("the query is nested too deeply"));
        }
        let node = self.one_inner();
        self.depth -= 1;
        node
    }

    fn one_inner(&mut self) -> Result<Node> {
        if self.done() || self.keyword("OR") || self.keyword("AND") {
            return Err(usage("something is missing next to AND, OR, NOT or inside ()"));
        }
        let next = self.c.get(self.i + 1);
        if self.c[self.i] == '-' && next.is_some_and(|c| !c.is_whitespace()) {
            self.i += 1;
            return Ok(Node::Not(Box::new(self.one()?)));
        }
        if self.keyword("NOT") {
            return Ok(Node::Not(Box::new(self.one()?)));
        }
        if self.c[self.i] == '(' {
            self.i += 1;
            let n = self.any()?;
            self.space();
            if self.c.get(self.i) != Some(&')') {
                return Err(usage("there is a '(' without a matching ')'"));
            }
            self.i += 1;
            return Ok(n);
        }
        self.terms += 1;
        if self.terms > MAX_TERMS {
            return Err(usage(format!("a query can have at most {MAX_TERMS} terms")));
        }
        let name: String =
            self.c[self.i..].iter().take_while(|c| c.is_ascii_alphabetic() || **c == '_').collect();
        if !name.is_empty() && self.c.get(self.i + name.len()) == Some(&':') {
            let field = find_field(&name)?;
            self.i += name.len() + 1;
            return self.field(field);
        }
        let t = self.token()?;
        text(t)
    }

    /// A quoted phrase, or characters up to a space or bracket. `\` keeps the next one as is.
    fn token(&mut self) -> Result<Token> {
        let quoted = self.c.get(self.i) == Some(&'"');
        if quoted {
            self.i += 1;
        }
        let mut text = String::new();
        while let Some(&c) = self.c.get(self.i) {
            match c {
                '"' if quoted => {
                    self.i += 1;
                    return Ok(Token { text, quoted });
                }
                '\\' if self.c.get(self.i + 1).is_some() => {
                    self.i += 1;
                    text.push(self.c[self.i]);
                }
                '*' if !quoted => text.push(ANY),
                c if !quoted && (c.is_whitespace() || matches!(c, '(' | ')')) => break,
                c if c.is_control() => text.push(' '),
                c => text.push(c),
            }
            self.i += 1;
        }
        if quoted {
            return Err(usage("a quote (\") is not closed"));
        }
        Ok(Token { text, quoted })
    }

    fn field(&mut self, f: &'static Field) -> Result<Node> {
        let missing = || usage(format!("{}: needs a value, for example {}", f.name, f.examples[0]));
        if matches!(f.kind, "size" | "date") {
            return self.range(f);
        }
        let t = self.token()?;
        if t.text.is_empty() {
            return Err(missing());
        }
        match f.kind {
            "keyword" => match fold(&t.text).as_str() {
                "attachment" | "attachments" => Ok(Node::HasAttachment),
                v => Err(usage(format!("has:{v} is not supported, only has:attachment"))),
            },
            "id" => match t.text.parse() {
                Ok(id) => Ok(Node::Id { column: if f.name == "id" { "id" } else { "thread_id" }, id }),
                Err(_) => Err(usage(format!("{}: takes a number", f.name))),
            },
            kind => {
                let mut pattern = fold(&t.text);
                // Without a star, text means "contains". Labels are always whole names.
                if kind == "text" && !pattern.contains(ANY) {
                    pattern = format!("{ANY}{pattern}{ANY}");
                }
                Ok(Node::Match { field: f.name, pattern })
            }
        }
    }

    fn range(&mut self, f: &'static Field) -> Result<Node> {
        let node = |min: Option<String>, max: Option<String>, after: bool, through: bool| {
            // `after`: start past the end of min. `through`: include all of max.
            if f.kind == "size" {
                let min = min.map(|s| size(&s)).transpose()?.map(|n| if after { n + 1 } else { n });
                let max = max.map(|s| size(&s)).transpose()?.map(|n| if through { n + 1 } else { n });
                Ok(Node::Size { min, max })
            } else {
                let min = min.map(|s| day(&s, after)).transpose()?;
                let max = max.map(|s| day(&s, through)).transpose()?;
                Ok(Node::Date { min, max })
            }
        };
        if self.c.get(self.i) == Some(&'[') {
            let help = || usage(format!("write a range as {}:[A TO B]", f.name));
            let len = self.c[self.i..].iter().position(|c| *c == ']').ok_or_else(help)?;
            let inner: String = self.c[self.i + 1..self.i + len].iter().collect();
            self.i += len + 1;
            let (a, b) = inner.split_once(" TO ").ok_or_else(help)?;
            let open = |s: &str| Some(s.trim().to_string()).filter(|s| s != "*");
            return node(open(a), open(b), false, true);
        }
        let v = self.token()?.text;
        for (op, is_min, flag) in [(">=", true, false), ("<=", false, true), (">", true, true), ("<", false, false)] {
            if let Some(rest) = v.strip_prefix(op) {
                let rest = Some(rest.to_string());
                return if is_min { node(rest, None, flag, false) } else { node(None, rest, false, flag) };
            }
        }
        if f.kind == "size" {
            return Err(usage("size: needs a comparison, for example size:>5mb"));
        }
        node(Some(v.clone()), Some(v), false, true)
    }
}

fn text(t: Token) -> Result<Node> {
    let prefix = t.text.ends_with(ANY);
    let words = t.text.trim_end_matches(ANY).to_string();
    if words.contains(ANY) {
        return Err(usage(
            "in free text, * only works at the end of a word (invoic*). Fields accept it anywhere, \
             for example subject:*voice",
        ));
    }
    if !words.chars().any(char::is_alphanumeric) {
        return Err(usage(format!("nothing to search for in '{}'", if t.quoted { "\"\"" } else { "*" })));
    }
    Ok(Node::Text { words, prefix })
}

fn find_field(name: &str) -> Result<&'static Field> {
    if let Some(f) = FIELDS.iter().find(|f| f.name.eq_ignore_ascii_case(name)) {
        return Ok(f);
    }
    let near = FIELDS.iter().map(|f| (distance(&name.to_lowercase(), f.name), f.name)).min();
    let hint = match near {
        Some((d, n)) if d <= 2 && d < name.len() => format!("did you mean {n}:?"),
        _ => "see 'malote fields'.".into(),
    };
    Err(usage(format!(
        "unknown field \"{name}\", {hint} To search for text with a colon, put it in quotes."
    )))
}

/// Edit distance, counting a swap of two neighbours (form/from) as one step.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let same = usize::from(a[i - 1] != b[j - 1]);
                let mut best = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + same);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(d[i - 2][j - 2] + 1);
                }
                best
            };
        }
    }
    d[a.len()][b.len()]
}

fn size(s: &str) -> Result<i64> {
    let bad = || usage(format!("'{s}' is not a size. Try 500kb, 5mb or 1gb"));
    let lower = s.to_lowercase();
    let digits = lower.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &lower[digits.len()..] {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        _ => return Err(bad()),
    };
    let n: f64 = digits.parse().map_err(|_| bad())?;
    if !(0.0..=1e9).contains(&n) {
        return Err(bad());
    }
    Ok((n * unit) as i64)
}

/// "2026", "2026-03" or "2026-03-31". With `end`, the first moment after it.
fn day(s: &str, end: bool) -> Result<Day> {
    let bad = || usage(format!("'{s}' is not a date. Try 2026-03-31, 2026-03 or 2026"));
    let parts: Vec<&str> = s.split('-').collect();
    let widths: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    let n: Vec<u32> = parts
        .iter()
        .map(|p| if p.bytes().all(|b| b.is_ascii_digit()) { p.parse().map_err(|_| bad()) } else { Err(bad()) })
        .collect::<Result<_>>()?;
    let plus = match widths.as_slice() {
        [4] => "+1 year",
        [4, 2] => "+1 month",
        [4, 2, 2] => "+1 day",
        _ => return Err(bad()),
    };
    let (y, m, d) = (n[0], *n.get(1).unwrap_or(&1), *n.get(2).unwrap_or(&1));
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match m {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return Err(bad()),
    };
    if d == 0 || d > last {
        return Err(bad());
    }
    Ok(Day { date: format!("{y:04}-{m:02}-{d:02}"), plus: if end { plus } else { "+0 days" } })
}

/// "30d", "12h", "2w", "3m" or "1y" in seconds. Months are 30 days and years 365.
pub fn age(s: &str) -> std::result::Result<i64, String> {
    let bad = || format!("'{s}' is not an age. Try 12h, 30d, 2w, 3m or 1y");
    let unit = match s.chars().last() {
        Some('h') => 3600,
        Some('d') => 86400,
        Some('w') => 7 * 86400,
        Some('m') => 30 * 86400,
        Some('y') => 365 * 86400,
        _ => return Err(bad()),
    };
    let n: u32 = s[..s.len() - 1].parse().map_err(|_| bad())?;
    Ok(i64::from(n) * unit)
}

impl Node {
    /// An SQL condition on the table `messages m`, adding its values to `args`.
    pub fn sql(&self, args: &mut Vec<Value>) -> String {
        let join = |v: &[Node], op: &str, args: &mut Vec<Value>| {
            let all: Vec<String> = v.iter().map(|n| n.sql(args)).collect();
            format!("({})", all.join(op))
        };
        match self {
            Node::All => "1".into(),
            Node::And(v) => join(v, " AND ", args),
            Node::Or(v) => join(v, " OR ", args),
            Node::Not(n) => format!("NOT {}", n.sql(args)),
            Node::Text { words, prefix } => {
                let star = if *prefix { "*" } else { "" };
                args.push(format!("\"{}\"{star}", words.replace('"', "\"\"")).into());
                "(m.id IN (SELECT rowid FROM search WHERE search MATCH ?))".into()
            }
            Node::Match { field, pattern } => {
                let mut arg = || args.push(pattern.clone().into());
                arg();
                match *field {
                    "from" => {
                        arg();
                        "(fold_match(m.from_name, ?) OR fold_match(m.from_email, ?))".into()
                    }
                    "to" => {
                        arg();
                        "(m.id IN (SELECT message_id FROM recipients WHERE fold_match(name, ?) OR fold_match(email, ?)))".into()
                    }
                    "subject" => "(fold_match(m.subject, ?))".into(),
                    "label" => "(m.id IN (SELECT message_id FROM labels WHERE fold_match(label, ?)))".into(),
                    _ => "(m.id IN (SELECT message_id FROM attachments WHERE fold_match(filename, ?)))".into(),
                }
            }
            Node::HasAttachment => "(m.id IN (SELECT message_id FROM attachments))".into(),
            Node::Id { column, id } => {
                args.push((*id).into());
                format!("(m.{column} IS ?)")
            }
            Node::Size { min, max } => {
                let mut v = vec!["1".to_string()];
                for (n, op) in [(min, ">="), (max, "<")] {
                    if let Some(n) = n {
                        args.push((*n).into());
                        v.push(format!("m.size {op} ?"));
                    }
                }
                format!("({})", v.join(" AND "))
            }
            Node::Date { min, max } => {
                let mut v = vec!["1".to_string()];
                for (d, op) in [(min, ">="), (max, "<")] {
                    if let Some(d) = d {
                        args.push(d.date.clone().into());
                        args.push(d.plus.to_string().into());
                        v.push(format!("m.date {op} CAST(strftime('%s', ?, ?, 'utc') AS INTEGER)"));
                    }
                }
                format!("({})", v.join(" AND "))
            }
        }
    }

    /// How the query was understood, in words.
    pub fn explain(&self) -> String {
        let join = |v: &[Node], op: &str| {
            format!("({})", v.iter().map(Node::explain).collect::<Vec<_>>().join(op))
        };
        match self {
            Node::All => "every message".into(),
            Node::And(v) => join(v, " AND "),
            Node::Or(v) => join(v, " OR "),
            Node::Not(n) => format!("NOT {}", n.explain()),
            Node::Text { words, prefix } => {
                format!("anywhere \"{words}{}\"", if *prefix { "*" } else { "" })
            }
            Node::Match { field, pattern } => {
                let inner = pattern.trim_matches(ANY);
                let contains = *field != "label" && *pattern == format!("{ANY}{inner}{ANY}");
                if contains && !inner.contains(ANY) {
                    format!("{field} contains \"{inner}\"")
                } else {
                    format!("{field} is \"{}\"", pattern.replace(ANY, "*"))
                }
            }
            Node::HasAttachment => "has an attachment".into(),
            Node::Id { column, id } => format!("{column} is {id}"),
            Node::Size { min, max } => match (min, max) {
                (Some(a), Some(b)) => format!("size from {a} to under {b} bytes"),
                (Some(a), None) => format!("size at least {a} bytes"),
                (None, Some(b)) => format!("size under {b} bytes"),
                (None, None) => "any size".into(),
            },
            Node::Date { min, max } => {
                let show = |d: &Day| match d.plus {
                    "+0 days" => d.date.clone(),
                    p => format!("({} {p})", d.date),
                };
                match (min, max) {
                    (Some(a), Some(b)) => format!("date from {} to before {}", show(a), show(b)),
                    (Some(a), None) => format!("date from {}", show(a)),
                    (None, Some(b)) => format!("date before {}", show(b)),
                    (None, None) => "any date".into(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(q: &str) -> String {
        parse(q).unwrap_or_else(|e| panic!("{q}: {e}")).explain()
    }

    #[test]
    fn operators() {
        assert_eq!(ex(""), "every message");
        assert_eq!(ex("a b"), "(anywhere \"a\" AND anywhere \"b\")");
        assert_eq!(ex("a AND b"), ex("a b"));
        assert_eq!(ex("a b OR c"), "((anywhere \"a\" AND anywhere \"b\") OR anywhere \"c\")");
        assert_eq!(ex("a (b OR c)"), "(anywhere \"a\" AND (anywhere \"b\" OR anywhere \"c\"))");
        assert_eq!(ex("-a"), ex("NOT a"));
        assert_eq!(ex("-(a OR b)"), "NOT (anywhere \"a\" OR anywhere \"b\")");
        assert_eq!(ex("ORDER android NOTE"), "(anywhere \"ORDER\" AND anywhere \"android\" AND anywhere \"NOTE\")");
        assert_eq!(ex("e-mail"), "anywhere \"e-mail\"");
    }

    #[test]
    fn fields() {
        assert_eq!(ex("FROM:Amazon"), "from contains \"amazon\"");
        assert_eq!(ex("from:*@x.com"), "from is \"*@x.com\"");
        assert_eq!(ex("label:Finanças"), "label is \"financas\"");
        assert_eq!(ex("subject:“a b”"), "subject contains \"a b\"");
        assert_eq!(ex("size:>5mb"), "size at least 5000001 bytes");
        assert_eq!(ex("size:[* TO 1.5kb]"), "size under 1501 bytes");
        assert_eq!(ex("date:2026-02"), "date from 2026-02-01 to before (2026-02-01 +1 month)");
        assert_eq!(ex("date:>2026-02-28"), "date from (2026-02-28 +1 day)");
        assert_eq!(ex("date:<2026"), "date before 2026-01-01");
    }

    #[test]
    fn helpful_errors() {
        for (q, want) in [
            ("form:x", "did you mean from:?"), ("lable:x", "did you mean label:?"),
            ("http://x", "in quotes"), ("--explian", "unknown option"), ("(a", "'('"), ("a)", "')'"), ("a OR", "missing"),
            ("OR a", "missing"), ("()", "missing"), ("\"a", "not closed"), ("from:", "needs a value"),
            ("size:5mb", "comparison"), ("size:>huge", "not a size"), ("date:2026-02-30", "not a date"),
            ("date:2026-1", "not a date"), ("date:[2026]", "range"), ("*voice", "end of a word"),
            ("*", "nothing to search"), ("has:cheese", "only has:attachment"), ("id:x", "number"),
        ] {
            let e = parse(q).expect_err(q).message;
            assert!(e.contains(want), "{q} gave: {e}");
        }
    }

    #[test]
    fn hostile_queries_are_errors_not_crashes() {
        assert!(parse(&"(".repeat(100_000)).is_err());
        assert!(parse(&"-".repeat(100_000)).is_err());
        assert!(parse(&"a ".repeat(100_000)).is_err());
        assert!(!matches(&"a".repeat(20_000), &format!("{}b", "a\u{1}".repeat(50))));
    }

    #[test]
    fn patterns() {
        let m = |t: &str, q: &str| match parse(q).unwrap() {
            Node::Match { pattern, .. } => matches(t, &pattern),
            _ => unreachable!(),
        };
        assert!(m("João Silva", "from:joao") && m("JOÃO", "from:João"));
        assert!(m("Relato\u{301}rio.pdf", "filename:relatorio") && m("Relatório", "subject:relato\u{301}rio"));
        assert!(m("no-reply@x.com", "from:*reply*") && !m("no-reply@x.com", "from:reply*"));
        assert!(m("a*b", "from:\"a*b\"") && !m("axb", "from:\"a*b\"") && m("a*b", r"from:a\*b"));
        assert!(m("work", "label:Work") && !m("homework", "label:work") && m("x", "label:*"));
    }
}
