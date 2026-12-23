//! 'malote inbox' and 'malote favorite' in a terminal. `App` holds what is shown: keys and clicks change
//! it, and `App::draw` turns it into rows of text. Only `Terminal` writes to the terminal.
//!
//! Email is untrusted: all text goes through `Row::put`, which drops what could control the terminal.

use crate::error::{failed, usage, Result};
use crate::parse::{clean, one_line};
use crate::store::{KeyPlace, Vault};
use crate::{commands, sync, touch};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use crossterm::style::{Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor};
use crossterm::{cursor, execute, queue, terminal};
use rusqlite::{params_from_iter, Connection};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unicode_width::UnicodeWidthChar;

/// From this width on, an open email leaves room for the list.
const SPLIT: u16 = 90;
/// Lists narrower than this use two lines for each conversation.
const ONE_LINE: u16 = 70;
/// Longer lines are hard to read.
const LINE: usize = 100;
/// Most of one email to show. 'malote show' prints all of it.
const BODY: usize = 100_000;

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Inbox,
    Favorites,
}
impl View {
    pub fn label(self) -> &'static str {
        match self {
            View::Inbox => "Inbox",
            View::Favorites => "Starred",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Style {
    fg: Option<u8>,
    bg: Option<u8>,
    bold: bool,
}
impl Style {
    fn fg(self, c: u8) -> Style {
        Style { fg: Some(c), ..self }
    }
    fn bold(self, bold: bool) -> Style {
        Style { bold, ..self }
    }
}
const PLAIN: Style = Style { fg: None, bg: None, bold: false };
const SELECTED: Style = Style { fg: Some(255), bg: Some(237), bold: false };
const PAPER: Style = Style { fg: Some(252), bg: Some(235), bold: false };
const GRAY: u8 = 246;
const YELLOW: u8 = 220;
const BLUE: u8 = 75;

/// One row of the screen: pieces of text, each with its column. Later pieces cover earlier ones.
#[derive(Clone, Default, PartialEq)]
struct Row(Vec<(u16, String, Style)>);
impl Row {
    /// Write text at column `x`, cut or filled up to `w` columns.
    fn put(&mut self, x: u16, w: u16, text: &str, style: Style) {
        if w > 0 {
            self.0.push((x, fit(text, w as usize), style));
        }
    }
}

/// Characters without a width of their own. Senders hide text with them, and terminals disagree about them.
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180e}'
        | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{20e3}' | '\u{3164}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0000}'..='\u{e0fff}')
}

fn width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Cut or fill to exactly this many columns, without anything that could control the terminal.
fn fit(s: &str, columns: usize) -> String {
    let s: String = s.chars().filter(|c| !invisible(*c) && !c.is_control()).collect();
    let mut out = String::new();
    let mut used = 0;
    let too_long = width(&s) > columns;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > columns - usize::from(too_long) {
            break;
        }
        out.push(c);
        used += w;
    }
    if too_long {
        out.push('…');
        used += 1;
    }
    out + &" ".repeat(columns - used)
}

/// The site a link really goes to: "https://bank.com@evil.com/" goes to evil.com.
fn site(link: &str) -> String {
    let rest = link.split_once("://").map_or(link, |(_, r)| r);
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("");
    let long = host.chars().count().saturating_sub(50); // the end says who owns it
    if long > 0 { format!("…{}", host.chars().skip(long).collect::<String>()) } else { host.into() }
}

/// Long links, mostly for tracking, become "[link: site]".
fn shorten_links(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min() {
        let (before, from) = rest.split_at(at);
        out += before;
        let end = from.find(|c: char| c.is_whitespace() || "<>\"')]".contains(c)).unwrap_or(from.len());
        let (link, after) = from.split_at(end);
        rest = after;
        if link.chars().count() <= 50 {
            out += link;
            continue;
        }
        let pair = [('<', '>'), ('(', ')'), ('[', ']')].into_iter().find(|(a, b)| out.ends_with(*a) && rest.starts_with(*b));
        if pair.is_some() {
            out.pop();
            rest = &rest[1..];
        }
        out += &format!("[link: {}]", site(link));
    }
    out + rest
}

/// The text of an email as lines to read: links shortened, and never more than one empty line in a row.
fn tidy(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in shorten_links(&clean(text)).split('\n') {
        let line: String = line.chars().filter(|c| !invisible(*c)).map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
        let line = line.trim_end();
        if !line.is_empty() || out.last().is_some_and(|l| !l.is_empty()) {
            out.push(line.into());
        }
    }
    if out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// Break a line between words. What fits stays as it is, with its spaces.
fn wrap(line: &str, columns: usize, out: &mut Vec<String>) {
    if width(line) <= columns {
        return out.push(line.into());
    }
    let (mut current, mut used) = (String::new(), 0);
    for word in line.split_whitespace() {
        let w = width(word);
        if used > 0 && used + 1 + w > columns {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        if used > 0 {
            current.push(' ');
            used += 1;
        }
        if w <= columns {
            current += word;
            used += w;
            continue;
        }
        for c in word.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > columns {
                out.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(c);
            used += w;
        }
    }
    out.push(current);
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn seconds_since(t: SystemTime) -> u64 {
    t.elapsed().map_or(0, |d| d.as_secs())
}

/// A point in time as (short, long): "8:30 AM" and "Wed, Dec 23, 8:30 AM".
fn time(db: &Connection, unix: i64) -> Result<(String, String)> {
    let mut s = db.prepare_cached(
        "WITH t AS (SELECT datetime(?, 'unixepoch', 'localtime') AS t, datetime('now', 'localtime') AS now) \
         SELECT CAST(strftime('%Y', t) AS INT), CAST(strftime('%m', t) AS INT), CAST(strftime('%d', t) AS INT), \
         CAST(strftime('%H', t) AS INT), strftime('%M', t), CAST(strftime('%w', t) AS INT), \
         date(t) = date(now), strftime('%Y', t) = strftime('%Y', now) FROM t WHERE t IS NOT NULL")?;
    let mut rows = s.query([unix])?;
    let Some(r) = rows.next()? else { return Ok(Default::default()) };
    let n = |i: usize| r.get::<_, i64>(i);
    let (year, month, day, hour, minute): (_, _, _, _, String) = (n(0)?, n(1)?, n(2)?, n(3)?, r.get(4)?);
    let name = |all: &'static str, i: i64| all.split(' ').nth(i as usize).unwrap_or("");
    let month_name = name("Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec", month - 1);
    let clock = format!("{}:{minute} {}", (hour + 11) % 12 + 1, if hour < 12 { "AM" } else { "PM" });
    let (today, this_year): (bool, bool) = (r.get(6)?, r.get(7)?);
    let long = format!("{}, {month_name} {day}, {}{clock}", name("Sun Mon Tue Wed Thu Fri Sat", n(5)?),
        if this_year { String::new() } else { format!("{year}, ") });
    let short = match (today, this_year) {
        (true, _) => clock,
        (_, true) => format!("{month_name} {day}"),
        _ => format!("{month}/{day}/{:02}", year % 100),
    };
    Ok((short, long))
}

/// The messages of a conversation. One without a conversation stands alone.
const IN_THREAD: &str = "(m.thread_id = ?1 OR (m.thread_id IS NULL AND m.id = ?1)) ORDER BY m.date DESC, m.id DESC LIMIT 100";

/// A conversation in the list.
struct Thread {
    who: String,
    count: usize,
    subject: String,
    preview: String,
    when: String,
    files: usize,
    unread: bool,
    starred: bool,
}

struct Mail {
    from: String,
    to: String,
    when: String,
    files: Vec<String>,
    body: String,
    cut: bool,
    id: i64,
    path: String,
}

/// An open conversation, and its text broken into lines for one width.
struct Reader {
    thread: i64,
    title: String,
    mails: Vec<Mail>,
    scroll: usize,
    lines: Vec<(String, Style)>,
    made_for: Option<(usize, bool)>,
}
impl Reader {
    fn layout(&mut self, columns: usize, quotes: bool) {
        if self.made_for == Some((columns, quotes)) {
            return;
        }
        self.made_for = Some((columns, quotes));
        let columns = columns.min(LINE);
        let mut lines = vec![];
        let mut add = |text: &str, style: Style| {
            let mut out = vec![];
            wrap(text, columns, &mut out);
            lines.extend(out.into_iter().map(|l| (l, style)));
        };
        add(&self.title, PAPER.fg(255).bold(true));
        for m in &self.mails {
            add("", PAPER);
            add(&m.from, PAPER.fg(255).bold(true));
            add(&format!("{}{}", if m.to.is_empty() { String::new() } else { format!("to {} · ", m.to) }, m.when), PAPER.fg(GRAY));
            if !m.files.is_empty() {
                add(&format!("Files: {}", m.files.join(", ")), PAPER.fg(BLUE));
            }
            add(&"─".repeat(columns), PAPER.fg(240));
            let body = tidy(&m.body);
            let mut at = 0;
            while at < body.len() {
                let quoted = body[at..].iter().take_while(|l| l.starts_with('>')).count();
                if quoted > 2 && !quotes {
                    add(&format!("  … {quoted} quoted lines (t to show)"), PAPER.fg(GRAY));
                    at += quoted;
                } else {
                    add(&body[at], if quoted > 0 { PAPER.fg(GRAY) } else { PAPER });
                    at += 1;
                }
            }
            if m.cut {
                add(&format!("[cut here; 'malote show {}' prints all of it]", m.id), PAPER.fg(GRAY));
            }
            add("", PAPER);
        }
        self.lines = lines;
    }
}

/// News from the thread that checks Gmail.
enum News {
    Progress(String),
    Done(Result<Value>),
}

struct App<'a> {
    vault: &'a Vault,
    db: Connection,
    me: String,
    size: (u16, u16),
    view: View,
    filter: String,
    /// Conversations, with the date of their newest message in this view.
    list: Vec<(i64, i64)>,
    selected: usize,
    top: usize,
    threads: HashMap<i64, Thread>,
    reader: Option<Reader>,
    quotes: bool,
    help: bool,
    /// What is typed after "/".
    typing: Option<String>,
    message: Option<String>,
    /// Opened here, so shown as read. Gmail is not told, and the next sync shows what Gmail says.
    opened: HashSet<i64>,
    check: Option<Receiver<News>>,
    progress: String,
    quit: bool,
}

struct Layout {
    /// Width of the list, 0 when an open email covers it.
    list: u16,
    /// Column and width of the open email.
    reader: Option<(u16, u16)>,
    rows: usize,
    /// Lines for each conversation.
    tall: usize,
}

impl<'a> App<'a> {
    fn new(vault: &'a Vault, me: &str, view: View, filter: &str, size: (u16, u16)) -> Result<App<'a>> {
        vault.prepare()?;
        let mut app = App {
            vault, db: vault.read()?, me: me.into(), size, view, filter: filter.into(), list: vec![], selected: 0, top: 0,
            threads: HashMap::new(), reader: None, quotes: false, help: false, typing: None, message: None,
            opened: HashSet::new(), check: None, progress: String::new(), quit: false,
        };
        app.load()?;
        if app.last_sync().is_none_or(|t| seconds_since(t) >= 60) {
            app.check_gmail();
        }
        Ok(app)
    }

    // ---- What is in the vault

    fn load(&mut self) -> Result<()> {
        let (_, condition, args) = commands::filter(&self.filter, None)?;
        let sql = format!(
            "SELECT coalesce(m.thread_id, m.id), max(m.date) FROM messages m \
             WHERE m.id IN (SELECT message_id FROM labels WHERE label = '{}') AND {condition} \
             GROUP BY 1 ORDER BY 2 DESC, 1 DESC", self.view.label());
        // Read everything at once: an open query would keep a sync from saving.
        self.list = self.db.prepare(&sql)?.query_map(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        self.threads.clear();
        Ok(())
    }

    /// Show what a sync changed, with the same conversation selected in the same place.
    fn reload(&mut self) -> Result<()> {
        let before = self.list.get(self.selected).map(|t| t.0);
        let from_top = self.selected.saturating_sub(self.top);
        self.db = self.vault.read()?; // a reindex replaces the file
        self.load()?;
        self.selected = before.and_then(|t| self.list.iter().position(|l| l.0 == t))
            .unwrap_or(self.selected).min(self.list.len().saturating_sub(1));
        if self.top > 0 {
            self.top = self.selected.saturating_sub(from_top);
        }
        self.show_selected();
        Ok(())
    }

    fn name(&self, name: &str, email: &str) -> String {
        if email.eq_ignore_ascii_case(&self.me) {
            "me".into()
        } else {
            one_line(if name.is_empty() { email } else { name })
        }
    }

    fn thread(&self, id: i64, date: i64) -> Result<Thread> {
        let mut s = self.db.prepare_cached(&format!(
            "SELECT m.from_name, m.from_email, m.subject, substr(m.body_text, 1, 1000), \
             EXISTS (SELECT 1 FROM labels WHERE message_id = m.id AND label = 'Unread'), \
             EXISTS (SELECT 1 FROM labels WHERE message_id = m.id AND label = 'Starred'), \
             (SELECT count(*) FROM attachments WHERE message_id = m.id) FROM messages m WHERE {IN_THREAD}"))?;
        let mut rows = s.query([id])?;
        let mut t = Thread { who: String::new(), count: 0, subject: String::new(), preview: String::new(),
            when: time(&self.db, date)?.0, files: 0, unread: false, starred: false };
        let mut names: Vec<String> = vec![];
        while let Some(r) = rows.next()? {
            if t.count == 0 {
                t.subject = r.get(2)?;
                t.preview = one_line(&tidy(&r.get::<_, String>(3)?).join(" "));
            }
            let name = self.name(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
            if !name.is_empty() && !names.contains(&name) {
                names.insert(0, name); // oldest first, like Gmail
            }
            t.count += 1;
            t.unread |= r.get::<_, bool>(4)?;
            t.starred |= r.get::<_, bool>(5)?;
            t.files += r.get::<_, u32>(6)? as usize;
        }
        t.who = if names.is_empty() { "(unknown)".into() } else { names.join(", ") };
        if t.subject.is_empty() {
            t.subject = "(no subject)".into();
        }
        t.unread &= !self.opened.contains(&id);
        Ok(t)
    }

    fn mails(&self, thread: i64) -> Result<Vec<Mail>> {
        let mut s = self.db.prepare_cached(&format!(
            "SELECT m.id, m.from_name, m.from_email, m.date, substr(m.body_text, 1, {BODY}), length(m.body_text) > {BODY}, m.path \
             FROM messages m WHERE {IN_THREAD}"))?;
        let mut rows = s.query([thread])?;
        let mut out = vec![];
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let to: Vec<String> = self.db.prepare_cached("SELECT name, email FROM recipients WHERE message_id = ? AND role IN ('to', 'cc') ORDER BY rowid")?
                .query_map([id], |r| Ok(self.name(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let more = to.len().saturating_sub(5);
            let files = self.db.prepare_cached("SELECT filename, size FROM attachments WHERE message_id = ? ORDER BY rowid")?
                .query_map([id], |r| Ok(format!("{} ({})", r.get::<_, String>(0)?, commands::human(r.get(1)?))))?.collect::<rusqlite::Result<_>>()?;
            out.push(Mail {
                // The address is always shown: anyone can choose any name.
                from: commands::person(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
                to: to.iter().take(5).cloned().collect::<Vec<_>>().join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() },
                when: time(&self.db, r.get(3)?)?.1,
                files, body: r.get(4)?, cut: r.get(5)?, id, path: r.get(6)?,
            });
        }
        Ok(out)
    }

    // ---- What the user can do

    fn layout(&self) -> Layout {
        let (w, h) = self.size;
        let (list, reader) = match self.reader {
            None => (w, None),
            Some(_) if w >= SPLIT => {
                let list = (w * 2 / 5).clamp(32, 52);
                (list, Some((list + 1, w - list - 1)))
            }
            Some(_) => (0, Some((0, w))),
        };
        Layout { list, reader, rows: h.saturating_sub(4) as usize, tall: if list < ONE_LINE { 3 } else { 1 } }
    }

    /// How many conversations fit.
    fn page(&self) -> usize {
        let l = self.layout();
        ((l.rows + l.tall / 2) / l.tall).max(1)
    }

    fn show_selected(&mut self) {
        let page = self.page();
        self.top = self.top.clamp((self.selected + 1).saturating_sub(page), self.selected);
    }

    fn select(&mut self, by: isize) {
        self.selected = self.selected.saturating_add_signed(by).min(self.list.len().saturating_sub(1));
        self.show_selected();
    }

    fn open(&mut self) -> Result<()> {
        let Some((thread, _)) = self.list.get(self.selected).copied() else { return Ok(()) };
        self.opened.insert(thread);
        self.threads.remove(&thread);
        let (starred, subject) = { let t = self.thread(thread, 0)?; (t.starred, t.subject) };
        let title = format!("{subject}{}", if starred { "  ★" } else { "" });
        self.reader = Some(Reader { thread, title, mails: self.mails(thread)?, scroll: 0, lines: vec![], made_for: None });
        self.quotes = false;
        self.show_selected();
        Ok(())
    }

    fn close(&mut self) {
        self.reader = None;
        self.show_selected();
    }

    fn switch(&mut self, view: View) -> Result<()> {
        (self.view, self.selected, self.top) = (view, 0, 0);
        self.filter.clear();
        self.reader = None;
        self.load()
    }

    fn search(&mut self, words: String) -> Result<()> {
        commands::filter(&words, None)?; // a mistake leaves everything as it was
        self.filter = words;
        (self.selected, self.top, self.reader) = (0, 0, None);
        self.load()
    }

    fn scroll(&mut self, by: isize) {
        let rows = self.layout().rows;
        if let Some(r) = &mut self.reader {
            r.scroll = r.scroll.saturating_add_signed(by).min(r.lines.len().saturating_sub(rows.saturating_sub(2)));
        }
    }

    /// Save the files of the whole conversation, where the browser puts them too.
    fn save_files(&mut self) -> Result<()> {
        let Some(r) = &self.reader else { return Ok(()) };
        let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| usage("there is no home folder to save in"))?);
        let dir = Some(home.join("Downloads")).filter(|d| d.is_dir()).unwrap_or(home);
        let mut saved = 0;
        for m in r.mails.iter().filter(|m| !m.files.is_empty()) {
            saved += commands::save_attachments(&self.vault.read_message(&self.vault.dir.join(&m.path))?, &dir)?.len();
        }
        self.message = Some(match saved {
            0 => "This email has no files.".into(),
            n => format!("Saved {} in {}", count(n, "file"), dir.display()),
        });
        Ok(())
    }

    fn open_in_gmail(&mut self) -> Result<()> {
        let Some(thread) = self.reader.as_ref().map(|r| r.thread).or(self.list.get(self.selected).map(|t| t.0)) else { return Ok(()) };
        let url = gmail_url(&self.me, thread);
        #[cfg(debug_assertions)]
        if std::env::var_os(TEST_KEYS).is_some() {
            self.message = Some(url);
            return Ok(());
        }
        let program = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
        use std::process::{Command, Stdio};
        let done = Command::new(program).arg(&url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        if !done.is_ok_and(|s| s.success()) {
            return Err(failed("could not open the browser"));
        }
        self.message = Some("Opened in your browser.".into());
        Ok(())
    }

    // ---- Checking Gmail

    fn last_sync(&self) -> Option<SystemTime> {
        Some(UNIX_EPOCH + Duration::from_secs(self.vault.sync_state()["last_complete"].as_u64()?))
    }

    /// Sync in the background. The saved mail can be read meanwhile, and also when this fails. Quitting ends
    /// it at once, which is as safe as Ctrl-C is for 'malote sync': the next one continues.
    fn check_gmail(&mut self) {
        if self.check.is_some() {
            return;
        }
        let vault = match self.vault.another(&self.vault.dir) {
            Ok(v) => v,
            Err(e) => return self.message = Some(e.message),
        };
        let (to, news) = channel();
        let me = self.me.clone();
        std::thread::spawn(move || {
            let options = sync::Options { gmail_query: None, max_mb: sync::MAX_MB, refresh_labels: false };
            let progress = to.clone();
            let r = sync::run(&vault, &me, &options, &|line| { let _ = progress.send(News::Progress(line.trim().into())); });
            let _ = to.send(News::Done(r));
        });
        self.progress = "checking Gmail…".into();
        self.check = Some(news);
    }

    /// Returns whether anything changed.
    fn hear(&mut self) -> Result<bool> {
        let mut changed = false;
        while let Some(news) = &self.check {
            match news.try_recv() {
                Err(TryRecvError::Empty) => break,
                Ok(News::Progress(line)) => {
                    if line.contains(" saved, ") {
                        self.progress = format!("downloading: {line}");
                    }
                }
                Ok(News::Done(Ok(r))) => {
                    self.check = None;
                    if r["complete"] != true {
                        self.message = Some("Not everything is downloaded yet. Press r to continue.".into());
                    }
                    let open = self.reader.as_ref().map(|r| r.thread);
                    self.opened.retain(|t| Some(*t) == open);
                }
                Ok(News::Done(Err(e))) => {
                    self.check = None;
                    self.message = Some(format!("Could not check Gmail: {}", e.message));
                }
                Err(TryRecvError::Disconnected) => {
                    self.check = None;
                    self.message = Some("Checking Gmail stopped unexpectedly. Press r to try again.".into());
                }
            }
            changed = true;
        }
        if changed {
            self.reload()?;
        }
        Ok(changed)
    }

    // ---- Keys and clicks

    fn handle(&mut self, e: Event) {
        let r = match e {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Mouse(m) => self.mouse(m),
            Event::Resize(w, h) => {
                self.size = (w, h);
                self.show_selected();
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            self.message = Some(e.message);
        }
    }

    fn key(&mut self, k: KeyEvent) -> Result<()> {
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit |= k.code == KeyCode::Char('c');
            return Ok(());
        }
        self.message = None;
        if std::mem::take(&mut self.help) {
            self.quit = k.code == KeyCode::Char('q');
            return Ok(());
        }
        if let Some(words) = &mut self.typing {
            match k.code {
                KeyCode::Char(c) => words.push(c),
                KeyCode::Backspace => {
                    words.pop();
                }
                KeyCode::Esc => self.typing = None,
                KeyCode::Enter => {
                    let words = words.trim().to_string();
                    self.search(words)?;
                    self.typing = None;
                }
                _ => {}
            }
            return Ok(());
        }
        let reading = self.reader.is_some();
        let page = if reading { self.layout().rows.saturating_sub(4) } else { self.page() }.max(1) as isize;
        let step = match k.code {
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::PageDown | KeyCode::Char(' ') => page,
            KeyCode::PageUp => -page,
            KeyCode::Home | KeyCode::Char('g') => isize::MIN,
            KeyCode::End | KeyCode::Char('G') => isize::MAX,
            _ => 0,
        };
        match k.code {
            _ if step != 0 && reading => self.scroll(step),
            _ if step != 0 => self.select(step),
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('/') => self.typing = Some(self.filter.clone()),
            KeyCode::Char('r') => self.check_gmail(),
            KeyCode::Char('o') => self.open_in_gmail()?,
            KeyCode::Tab | KeyCode::BackTab => self.switch(if self.view == View::Inbox { View::Favorites } else { View::Inbox })?,
            KeyCode::Char('n' | 'p') if reading => {
                let before = self.selected;
                self.select(if k.code == KeyCode::Char('n') { 1 } else { -1 });
                if self.selected != before {
                    self.open()?;
                }
            }
            KeyCode::Char('a') if reading => self.save_files()?,
            KeyCode::Char('t') if reading => self.quotes = !self.quotes,
            KeyCode::Left | KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('h') if reading => self.close(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if !reading => self.open()?,
            KeyCode::Esc if !self.filter.is_empty() => self.search(String::new())?,
            _ => {}
        }
        Ok(())
    }

    fn mouse(&mut self, m: MouseEvent) -> Result<()> {
        let l = self.layout();
        let on_reader = l.reader.is_some_and(|(x, _)| m.column >= x);
        let by = match m.kind {
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::Down(MouseButton::Left) => 0,
            _ => return Ok(()),
        };
        if by != 0 {
            if on_reader {
                self.scroll(by * 3);
            } else {
                let last = self.list.len().saturating_sub(self.page());
                self.top = self.top.saturating_add_signed(if l.tall == 1 { by * 3 } else { by }).min(last);
            }
            return Ok(());
        }
        self.message = None;
        if std::mem::take(&mut self.help) || self.typing.is_some() {
            return Ok(());
        }
        match m.row {
            0 if (1..8).contains(&m.column) => self.switch(View::Inbox),
            0 if (10..22).contains(&m.column) => self.switch(View::Favorites),
            2 if on_reader => {
                self.close();
                Ok(())
            }
            y if y >= 2 && !on_reader && usize::from(y) < l.rows + 2 => {
                let n = self.top + usize::from(y - 2) / l.tall;
                if n < self.list.len() {
                    self.selected = n;
                    self.open()?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // ---- What it looks like

    fn draw(&mut self) -> Result<Vec<Row>> {
        let (w, h) = self.size;
        let mut rows = vec![Row::default(); h as usize];
        for r in &mut rows {
            r.put(0, w, "", PLAIN);
        }
        if w < 40 || h < 8 {
            if let Some(r) = rows.first_mut() {
                r.put(0, w, "Please make this window larger.", PLAIN);
            }
            return Ok(rows);
        }
        self.draw_header(&mut rows[0]);
        let l = self.layout();
        for y in [1, h - 2] {
            rows[y as usize].put(0, w, &"─".repeat(w as usize), PLAIN.fg(240));
            if let Some((x, _)) = l.reader.filter(|(x, _)| *x > 0) {
                rows[y as usize].put(x - 1, 1, if y == 1 { "┬" } else { "┴" }, PLAIN.fg(240));
            }
        }
        if self.help {
            for (r, line) in rows[2..].iter_mut().zip(HELP.lines()).take(l.rows) {
                r.put(2, w - 2, line, PLAIN);
            }
        } else {
            if l.list > 0 {
                self.draw_list(&mut rows[2..2 + l.rows], &l)?;
            }
            if let Some((x, width)) = l.reader {
                self.draw_reader(&mut rows[2..2 + l.rows], x, width);
            }
        }
        self.draw_footer(&mut rows[h as usize - 1]);
        Ok(rows)
    }

    fn draw_header(&self, row: &mut Row) {
        let w = self.size.0;
        let inbox = self.view == View::Inbox;
        let tab = |on: bool| if on { PLAIN.fg(BLUE).bold(true) } else { PLAIN.fg(GRAY) };
        row.put(1, 7, if inbox { "[Inbox]" } else { " Inbox " }, tab(inbox));
        row.put(11, 11, if inbox { " Favorites " } else { "[Favorites]" }, tab(!inbox));
        let mut text = match self.list.len() {
            0 => String::new(),
            n => format!("{} of {n}", self.selected + 1),
        };
        if !self.filter.is_empty() {
            text += &format!(" for \"{}\"", fit(&self.filter, 20).trim_end());
        }
        let fresh = if self.check.is_some() {
            self.progress.clone()
        } else {
            match self.last_sync().map(seconds_since) {
                None => "not synced yet".into(),
                Some(s) if s < 60 => "synced just now".into(),
                Some(s) if s < 3600 => format!("synced {} min ago", s / 60),
                Some(s) if s < 86400 => format!("synced {} h ago", s / 3600),
                Some(s) => format!("synced {} ago", count(s as usize / 86400, "day")),
            }
        };
        if !text.is_empty() {
            text += " · ";
        }
        text += &fresh;
        let space = w.saturating_sub(24);
        let used = (width(&text) as u16).min(space);
        row.put(w - used - 1, used, &text, PLAIN.fg(GRAY));
    }

    fn draw_list(&mut self, rows: &mut [Row], l: &Layout) -> Result<()> {
        if self.list.is_empty() {
            let text = match self.view {
                _ if !self.filter.is_empty() => "Nothing matches. Press Esc to see everything.",
                View::Inbox if self.check.is_some() => "Nothing here yet. Checking Gmail…",
                View::Inbox => "Your inbox is empty.",
                View::Favorites => "No starred emails. Star one in Gmail, then press r here.",
            };
            rows[1].put(2, l.list - 2, text, PLAIN.fg(GRAY));
            return Ok(());
        }
        for (n, &(id, date)) in self.list.iter().enumerate().skip(self.top).take(rows.len().div_ceil(l.tall)) {
            if !self.threads.contains_key(&id) {
                let t = self.thread(id, date)?;
                self.threads.insert(id, t);
            }
            let t = &self.threads[&id];
            let y = (n - self.top) * l.tall;
            let chosen = n == self.selected;
            let style = if chosen { SELECTED } else { PLAIN };
            let gray = style.fg(if chosen { 250 } else { GRAY });
            let bold = style.bold(t.unread);
            let star = |r: &mut Row, x| r.put(x, 1, if t.starred { "★" } else { "☆" }, if t.starred { style.fg(YELLOW) } else { gray });
            let bar = |r: &mut Row| {
                r.put(0, l.list, "", style);
                r.put(0, 1, if chosen { "▌" } else { "" }, style.fg(BLUE));
            };
            // The number of emails stays visible when the names are cut.
            let who = |r: &mut Row, x: u16, w: u16| {
                let n = if t.count > 1 { format!("  {}", t.count) } else { String::new() };
                let name = (width(fit(&t.who, 200).trim_end()) as u16).min(w - n.len() as u16);
                r.put(x, name, &t.who, bold);
                r.put(x + name, n.len() as u16, &n, gray);
            };
            let when = width(&t.when) as u16;
            let r = &mut rows[y];
            bar(r);
            if l.tall > 1 {
                r.put(1, 1, if t.unread { "●" } else { "" }, style.fg(BLUE));
                who(r, 3, l.list - 3 - when - 2);
                r.put(l.list - when - 1, when, &t.when, bold);
                if let Some(r) = rows.get_mut(y + 1) {
                    bar(r);
                    if t.starred {
                        star(r, 1);
                    }
                    r.put(3, l.list - 4, &t.subject, bold);
                }
                continue;
            }
            r.put(2, 1, if t.unread { "●" } else { "" }, style.fg(BLUE));
            star(r, 4);
            let names = (l.list / 4).clamp(16, 28);
            who(r, 6, names);
            r.put(l.list - when - 1, when, &t.when, bold);
            let files = if t.files > 0 { format!("  [{}]", count(t.files, "file")) } else { String::new() };
            let (x, end) = (6 + names + 2, l.list - 11 - files.len() as u16);
            let subject = (width(&t.subject) as u16).min(end - x);
            r.put(x, subject, &t.subject, bold);
            let mut x = x + subject;
            if !t.preview.is_empty() && x + 6 < end {
                let text = format!(" - {}", t.preview);
                let w = (width(&text) as u16).min(end - x);
                r.put(x, w, &text, gray);
                x += w;
            }
            r.put(x, files.len() as u16, &files, gray);
        }
        Ok(())
    }

    fn draw_reader(&mut self, rows: &mut [Row], x: u16, w: u16) {
        let Some(r) = &mut self.reader else { return };
        r.layout(w as usize - 3, self.quotes);
        for row in rows.iter_mut() {
            if x > 0 {
                row.put(x - 1, 1, "│", PLAIN.fg(240));
            }
            row.put(x, w, "", PAPER);
        }
        let space = rows.len() - 2;
        let last = r.lines.len().saturating_sub(space);
        r.scroll = r.scroll.min(last);
        let mut info = count(r.mails.len(), "email");
        if let Some(percent) = (r.scroll * 100).checked_div(last) {
            info += &format!(" · {percent}%");
        }
        rows[0].put(x + 1, 6, "← back", PAPER.fg(GRAY));
        rows[0].put(x + w - 2 - info.len().min(20) as u16, info.len().min(20) as u16, &info, PAPER.fg(GRAY));
        for (row, (text, style)) in rows[2..].iter_mut().zip(&r.lines[r.scroll..]) {
            row.put(x + 1, w - 2, text, *style);
        }
    }

    fn draw_footer(&self, row: &mut Row) {
        let w = self.size.0 - 2;
        if let Some(m) = &self.message {
            return row.put(1, w, &one_line(m), PLAIN.bold(true));
        }
        if let Some(words) = &self.typing {
            // Keep the end in sight while typing.
            let skip = words.chars().count().saturating_sub(w as usize / 2);
            let words: String = words.chars().skip(skip).collect();
            let hint = if words.is_empty() { "  from:ana invoice   Enter search   Esc cancel" } else { "" };
            return row.put(1, w, &format!("/ {words}▏{hint}"), PLAIN);
        }
        let other = if self.view == View::Inbox { "Tab favorites" } else { "Tab inbox" };
        let hints: &[&str] = if self.reader.is_some() {
            &["↑↓ scroll", "← back", "n p next, previous", "a save files", "o open in Gmail", "t quotes"]
        } else {
            &["↑↓ move", "Enter open", other, "/ search", "r check Gmail", "q quit"]
        };
        // What does not fit is on the help page.
        let mut text = String::new();
        for h in hints {
            if width(&text) + width(h) + 3 + 6 <= w as usize {
                text += h;
                text += "   ";
            }
        }
        row.put(1, w, &(text + "? help"), PLAIN.fg(GRAY));
    }
}

const HELP: &str = "\
In the list
  ↑ ↓           move, also j k, Page Up, Page Down, Home, End
  Enter →       open the conversation, or click it
  Tab           change between the inbox and favorites
  /             search here, for example: from:ana invoice
  Esc           end the search

In an open email
  ↑ ↓ Space     scroll
  n  p          next and previous conversation
  ← Esc         back to the list
  a             save the files in Downloads, not encrypted
  t             show or hide quoted text

Everywhere
  o             open the conversation in Gmail, in your browser
  r             check Gmail for changes
  q             quit

malote never changes your mailbox: an email that you open here stays
unread in Gmail. To select text with the mouse, hold Option or Shift.";

/// Gmail's own page for a conversation.
fn gmail_url(account: &str, thread: i64) -> String {
    let account: String = account.bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'@' => (b as char).to_string(),
        b => format!("%{b:02X}"),
    }).collect();
    format!("https://mail.google.com/mail/u/?authuser={account}#all/{thread:x}")
}

/// The terminal in full-screen mode. Dropping it puts everything back.
struct Terminal {
    shown: Vec<Row>,
}
/// Clicks and the wheel, without a report for every movement of the mouse.
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1000l";
impl Terminal {
    fn enter() -> Result<Terminal> {
        terminal::enable_raw_mode()?;
        let t = Terminal { shown: vec![] };
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, terminal::DisableLineWrap, cursor::Hide, Print(MOUSE_ON))?;
        Ok(t)
    }

    fn show(&mut self, rows: Vec<Row>) -> Result<()> {
        let mut o = std::io::BufWriter::new(std::io::stdout().lock());
        queue!(o, terminal::BeginSynchronizedUpdate)?;
        if self.shown.len() != rows.len() {
            self.shown.clear();
        }
        for (y, row) in rows.iter().enumerate().filter(|(y, row)| self.shown.get(*y) != Some(row)) {
            for (x, text, s) in &row.0 {
                // Each piece starts at its own column, so a character that this terminal draws wider or
                // narrower than expected cannot move the rest.
                queue!(o, cursor::MoveTo(*x, y as u16), ResetColor, SetAttribute(Attribute::Reset))?;
                if let Some(c) = s.fg {
                    queue!(o, SetForegroundColor(Color::AnsiValue(c)))?;
                }
                if let Some(c) = s.bg {
                    queue!(o, SetBackgroundColor(Color::AnsiValue(c)))?;
                }
                if s.bold {
                    queue!(o, SetAttribute(Attribute::Bold))?;
                }
                queue!(o, Print(text))?;
            }
        }
        queue!(o, ResetColor, SetAttribute(Attribute::Reset), terminal::EndSynchronizedUpdate)?;
        o.flush()?;
        self.shown = rows;
        Ok(())
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), Print(MOUSE_OFF), ResetColor, SetAttribute(Attribute::Reset),
            cursor::Show, terminal::EnableLineWrap, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// Whether to show the screen, and not print a list for a script.
pub fn wanted() -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os(TEST_KEYS).is_some() {
        return true;
    }
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal() && std::env::var_os("TERM").is_none_or(|t| t != "dumb")
}

/// Show the mail until the user quits. Returns what to say afterwards.
pub fn run(vault: &Vault, me: &str, view: View, filter: &str) -> Result<String> {
    #[cfg(debug_assertions)]
    if let Ok(keys) = std::env::var(TEST_KEYS) {
        return scripted(vault, me, view, filter, &keys);
    }
    // One touch opens the mail, so it must not stay open on a computer that nobody uses.
    let closes = matches!(vault.key_place()?, KeyPlace::TouchId).then_some(touch::SECONDS);
    let mut app = App::new(vault, me, view, filter, terminal::size()?)?;
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    // A panic must not write over the screen, or leave the terminal unusable. The parser's are caught and harmless.
    let place = Arc::new(Mutex::new(String::new()));
    let noted = place.clone();
    std::panic::set_hook(Box::new(move |p| {
        if let (Ok(mut n), Some(l)) = (noted.lock(), p.location()) {
            *n = l.to_string();
        }
    }));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| until_quit(&mut app, &stop, closes)));
    let _ = std::panic::take_hook();
    r.unwrap_or_else(|_| Err(failed(format!("the screen stopped working, at {}", place.lock().map_or(String::new(), |p| p.clone())))))
}

fn until_quit(app: &mut App, stop: &AtomicBool, closes: Option<u64>) -> Result<String> {
    let mut t = Terminal::enter()?;
    // The first clock stands still while a Mac sleeps, and the other one can be changed.
    let mut used = (Instant::now(), SystemTime::now());
    let mut changed = true;
    let mut minute = 0;
    while !app.quit && !stop.load(Ordering::Relaxed) {
        if closes.is_some_and(|s| used.0.elapsed().as_secs().max(seconds_since(used.1)) >= s) {
            return Ok("Closed after 15 minutes without a key, because this vault opens with Touch ID.\n".into());
        }
        // "synced 4 min ago" must not stand still.
        let now = used.0.elapsed().as_secs() / 30;
        if changed || now != minute {
            minute = now;
            let rows = app.draw()?;
            t.show(rows)?;
        }
        changed = false;
        let mut wait = Duration::from_millis(if app.check.is_some() { 100 } else { 500 });
        while event::poll(wait)? {
            let e = event::read()?;
            if matches!(e, Event::Resize(..)) {
                t.shown.clear();
            } else {
                used = (Instant::now(), SystemTime::now());
            }
            app.handle(e);
            changed = true;
            wait = Duration::ZERO; // take all that is waiting before drawing again
            if app.quit {
                break;
            }
        }
        match app.hear() {
            Ok(news) => changed |= news,
            Err(e) => (app.message, changed) = (Some(e.message), true),
        }
    }
    Ok(String::new())
}

/// For tests: "WIDTHxHEIGHT key key ..." instead of a terminal. The last screen is printed as text. The
/// "key" sync waits for the check of Gmail, "X,Y" is a click, and "/" is followed by what to type.
#[cfg(debug_assertions)]
const TEST_KEYS: &str = "MALOTE_TEST_SCREEN";
#[cfg(debug_assertions)]
fn scripted(vault: &Vault, me: &str, view: View, filter: &str, script: &str) -> Result<String> {
    let mut words = script.split(' ');
    let pair = |s: &str, by: char| s.split_once(by).and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    let size = words.next().and_then(|s| pair(s, 'x')).ok_or_else(|| usage("bad size"))?;
    let mut app = App::new(vault, me, view, filter, size)?;
    app.draw()?;
    for word in words.filter(|w| !w.is_empty()) {
        let code = match word {
            "sync" => {
                while app.check.is_some() {
                    std::thread::sleep(Duration::from_millis(5));
                    app.hear()?;
                }
                app.draw()?;
                continue;
            }
            "down" => KeyCode::Down,
            "up" => KeyCode::Up,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "enter" => KeyCode::Enter,
            "esc" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "space" => KeyCode::Char(' '),
            "end" => KeyCode::End,
            "home" => KeyCode::Home,
            _ => {
                if let Some((column, row)) = pair(word, ',') {
                    app.handle(Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column, row, modifiers: KeyModifiers::NONE }));
                } else if let Some((w, h)) = pair(word, 'x') {
                    app.handle(Event::Resize(w, h));
                } else {
                    word.chars().for_each(|c| app.handle(Event::Key(KeyCode::Char(c).into())));
                }
                app.draw()?;
                continue;
            }
        };
        app.handle(Event::Key(code.into()));
        app.draw()?;
    }
    let mut out = String::new();
    for row in app.draw()? {
        let mut cells: Vec<String> = vec![" ".into(); size.0.max(app.size.0) as usize + 2];
        for (x, text, _) in row.0 {
            let mut x = x as usize;
            for c in text.chars() {
                match c.width().unwrap_or(0) {
                    0 => cells[x.max(1) - 1].push(c),
                    w => {
                        cells[x] = c.into();
                        if w == 2 {
                            cells[x + 1].clear();
                        }
                        x += w;
                    }
                }
            }
        }
        out += cells.concat().trim_end();
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_fits_its_place() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 5), "abcd…");
        assert_eq!(fit("日本語", 5), "日本…");
        assert_eq!(fit("日本語", 4), "日… ");
        assert_eq!(fit("a\x1b[31m\u{202e}b\r\n\u{200b}c\u{9b}", 9), "a[31mbc  ");
        assert_eq!(fit("👩\u{200d}💻❤\u{fe0f}", 6), "👩💻❤ ");
        for w in 0..12 {
            for s in ["", "é👍🏽 日本 x", "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}", "\t\t"] {
                if w > 0 {
                    assert_eq!(width(&fit(s, w)), w, "{s:?} in {w}");
                }
                if w > 1 {
                    let mut out = vec![];
                    wrap(&s.repeat(9), w, &mut out);
                    assert!(out.iter().all(|l| width(l) <= w), "{out:?}");
                }
            }
        }
    }

    #[test]
    fn links_show_where_they_go() {
        let long = "x".repeat(80);
        assert_eq!(shorten_links(&format!("a <https://ana.com/{long}> b https://ok.com/x.")), "a [link: ana.com] b https://ok.com/x.");
        assert_eq!(shorten_links(&format!("(http://bank.com@evil.com\\{long})")), "[link: evil.com]");
        let host = format!("bank.com.{long}.evil.com");
        assert!(shorten_links(&format!("https://{host}/")).ends_with("xxx.evil.com]"));
        assert_eq!(shorten_links("https:// http://"), "https:// http://");
    }

    #[test]
    fn text_is_easy_to_read() {
        assert_eq!(tidy("\n\na\u{a0}b  \n \u{200c}\n\n\u{34f}\nc\n\n"), ["a b", "", "c"]);
        let mut out = vec![];
        wrap("one two  three", 9, &mut out);
        wrap("  a  b", 9, &mut out);
        assert_eq!(out, ["one two", "three", "  a  b"]);
    }

    #[test]
    fn gmail_address() {
        assert_eq!(gmail_url("a+b&c@x.com", 255), "https://mail.google.com/mail/u/?authuser=a%2Bb%26c@x.com#all/ff");
    }
}
