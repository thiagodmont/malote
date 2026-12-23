//! What is on disk.
//!
//!   vault.json               which account this vault belongs to
//!   mail/YYYY/MM/<id>.eml    the original message, byte for byte
//!   mail/YYYY/MM/<id>.json   its Gmail labels, conversation and date
//!   vault.db                 SQLite index, which can always be rebuilt from the files

use crate::error::{failed, Error, Kind, Result};
use crate::imap::Meta;
use crate::parse;
use rusqlite::{functions::FunctionFlags, params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const VERSION: i64 = 1;

pub const SCHEMA: &str = "\
-- One row per email. id is Gmail's message id. date is Unix time in UTC.
CREATE TABLE messages(
  id INTEGER PRIMARY KEY, thread_id INTEGER, uid INTEGER, date INTEGER NOT NULL,
  from_name TEXT NOT NULL, from_email TEXT NOT NULL, subject TEXT NOT NULL,
  size INTEGER NOT NULL, message_id TEXT, path TEXT NOT NULL, body_text TEXT NOT NULL);
CREATE INDEX messages_date ON messages(date);
CREATE INDEX messages_thread ON messages(thread_id);
-- role is 'to', 'cc' or 'bcc'.
CREATE TABLE recipients(message_id INTEGER NOT NULL, role TEXT NOT NULL, name TEXT NOT NULL, email TEXT NOT NULL);
CREATE INDEX recipients_message ON recipients(message_id);
CREATE TABLE labels(message_id INTEGER NOT NULL, label TEXT NOT NULL, PRIMARY KEY(message_id, label)) WITHOUT ROWID;
CREATE TABLE attachments(message_id INTEGER NOT NULL, filename TEXT NOT NULL, mime TEXT NOT NULL, size INTEGER NOT NULL);
CREATE INDEX attachments_message ON attachments(message_id);
CREATE TABLE sync_runs(started INTEGER NOT NULL, gmail_query TEXT, saved INTEGER NOT NULL, bytes INTEGER NOT NULL, complete INTEGER NOT NULL);
CREATE TABLE state(key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- Full-text index. Use: id IN (SELECT rowid FROM search WHERE search MATCH 'invoice')
CREATE VIRTUAL TABLE search USING fts5(subject, sender, recipients, body, content='', tokenize='unicode61 remove_diacritics 2');
-- The easy way in: readable dates, labels joined with ', '.
CREATE VIEW emails AS SELECT m.id, m.thread_id,
  datetime(m.date, 'unixepoch', 'localtime') AS date, m.from_name, m.from_email, m.subject, m.size,
  (SELECT group_concat(label, ', ') FROM labels WHERE message_id = m.id) AS labels,
  (SELECT count(*) FROM attachments WHERE message_id = m.id) AS attachments,
  m.path, m.body_text FROM messages m;
";

pub struct Vault {
    pub dir: PathBuf,
}

fn private(o: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(o, 0o600);
    o
}

fn make_dir(p: &Path) -> Result<()> {
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.recursive(true).create(p).map_err(|e| failed(format!("cannot create {}: {e}", p.display())))
}

/// Write through a temporary file, so a crash never leaves half a message behind.
pub fn write_atomic(path: &Path, data: &[u8], durable: bool) -> Result<()> {
    if let Some(dir) = path.parent() {
        make_dir(dir)?;
    }
    let tmp = path.with_extension("part");
    let mut f = private(fs::OpenOptions::new().write(true).create(true).truncate(true)).open(&tmp)?;
    f.write_all(data)?;
    if durable {
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn configure(db: &Connection) -> Result<()> {
    db.busy_timeout(Duration::from_secs(30))?;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    db.create_scalar_function("fold_match", 2, flags, |c| {
        let (text, pattern) = (c.get_raw(0).as_str().unwrap_or(""), c.get_raw(1).as_str().unwrap_or(""));
        Ok(crate::query::matches(text, pattern))
    })?;
    Ok(())
}

fn check_version(db: &Connection) -> Result<()> {
    match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
        VERSION => Ok(()),
        v if v > VERSION => Err(failed("this vault was made by a newer malote. Please update malote.")),
        _ => Err(failed("this vault's index is from an older malote. Run 'malote reindex'.")),
    }
}

impl Vault {
    pub fn new(dir: PathBuf) -> Vault {
        Vault { dir }
    }
    fn db_path(&self) -> PathBuf {
        self.dir.join("vault.db")
    }

    pub fn account(&self) -> Option<String> {
        let v: Value = serde_json::from_slice(&fs::read(self.dir.join("vault.json")).ok()?).ok()?;
        v["account"].as_str().map(str::to_string)
    }

    pub fn set_account(&self, account: &str) -> Result<()> {
        match self.account() {
            Some(a) if a.eq_ignore_ascii_case(account) => Ok(()),
            Some(a) => Err(Error::new(
                Kind::Usage,
                format!("{} already holds mail for {a}. Use --vault for a second account.", self.dir.display()),
            )),
            None => {
                let text = format!("{:#}\n", json!({ "account": account }));
                write_atomic(&self.dir.join("vault.json"), text.as_bytes(), true)
            }
        }
    }

    /// For commands that only read. The connection cannot change the database.
    pub fn read(&self) -> Result<Connection> {
        let path = self.db_path();
        if !path.exists() {
            let m = format!("no mail in {} yet. Run 'malote auth login', then 'malote sync'.", self.dir.display());
            return Err(Error::new(Kind::NotFound, m));
        }
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        configure(&db)?;
        check_version(&db)?;
        Ok(db)
    }

    pub fn write(&self) -> Result<Connection> {
        make_dir(&self.dir)?;
        self.create_or_open(&self.db_path())
    }

    fn create_or_open(&self, path: &Path) -> Result<Connection> {
        let new = !path.exists();
        if new {
            private(fs::OpenOptions::new().write(true).create(true).truncate(false)).open(path)?;
        }
        let db = Connection::open(path)?;
        configure(&db)?;
        if new {
            db.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = {VERSION}; COMMIT;"))?;
        }
        check_version(&db)?;
        Ok(db)
    }

    /// Only one sync, reindex or backup at a time. Released when the file is dropped.
    pub fn lock(&self) -> Result<fs::File> {
        make_dir(&self.dir)?;
        let f = private(fs::OpenOptions::new().write(true).create(true).truncate(false))
            .open(self.dir.join(".lock"))?;
        f.try_lock().map_err(|_| failed("another malote command is already working on this vault"))?;
        Ok(f)
    }

    pub fn file_for(&self, id: i64, date: i64, db: &Connection) -> Result<PathBuf> {
        let sql = "SELECT strftime('%Y/%m', ?, 'unixepoch')";
        let month: String = db.query_row(sql, [date], |r| r.get(0))?;
        Ok(self.dir.join("mail").join(month).join(format!("{id}.eml")))
    }

    /// Every message file on disk, by Gmail id.
    pub fn files(&self) -> Result<HashMap<i64, PathBuf>> {
        let mut out = HashMap::new();
        let mut dirs = vec![self.dir.join("mail")];
        while let Some(d) = dirs.pop() {
            let Ok(entries) = fs::read_dir(&d) else { continue };
            for e in entries {
                let (e, p) = { let e = e?; let p = e.path(); (e, p) };
                if e.file_type()?.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "eml") {
                    if let Some(id) = p.file_stem().and_then(|s| s.to_str()?.parse().ok()) {
                        out.insert(id, p);
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn relative(&self, p: &Path) -> String {
        p.strip_prefix(&self.dir).unwrap_or(p).to_string_lossy().into_owned()
    }

    /// Rebuild the index from the files alone. The old index stays in place until it is done.
    pub fn reindex(&self, progress: impl Fn(usize, usize)) -> Result<usize> {
        let tmp = self.dir.join("vault.db.new");
        let _ = fs::remove_file(&tmp);
        let db = self.create_or_open(&tmp)?;
        let files = self.files()?;
        for (n, (id, path)) in files.iter().enumerate() {
            if n % 500 == 0 {
                db.execute_batch(if n == 0 { "BEGIN" } else { "COMMIT; BEGIN" })?;
                progress(n, files.len());
            }
            let raw = fs::read(path)?;
            let meta = read_sidecar(path);
            insert(&db, *id, meta.as_ref(), &self.relative(path), &raw, path)?;
        }
        if !files.is_empty() {
            db.execute_batch("COMMIT")?;
        }
        db.execute_batch("INSERT INTO search(search) VALUES('optimize')")?;
        db.close().map_err(|(_, e)| e)?;
        fs::rename(&tmp, self.db_path())?;
        Ok(files.len())
    }
}

/// The small JSON file beside each message keeps what the message itself does not contain.
pub fn write_sidecar(eml: &Path, m: &Meta) -> Result<()> {
    let v = json!({ "id": m.id.to_string(), "thread_id": m.thread_id.map(|t| t.to_string()),
                    "date": m.date, "labels": m.labels });
    let text = format!("{v}\n");
    let path = eml.with_extension("json");
    if fs::read(&path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    write_atomic(&path, text.as_bytes(), false)
}

fn read_sidecar(eml: &Path) -> Option<Meta> {
    let v: Value = serde_json::from_slice(&fs::read(eml.with_extension("json")).ok()?).ok()?;
    let id = |k: &str| v[k].as_str()?.parse().ok();
    Some(Meta {
        id: id("id")?,
        thread_id: id("thread_id"),
        uid: 0,
        size: 0,
        date: v["date"].as_i64()?,
        labels: v["labels"].as_array()?.iter().filter_map(|l| Some(l.as_str()?.to_string())).collect(),
    })
}

fn set_labels(db: &Connection, id: i64, labels: &[String]) -> Result<()> {
    db.prepare_cached("DELETE FROM labels WHERE message_id = ?")?.execute([id])?;
    let mut s = db.prepare_cached("INSERT OR IGNORE INTO labels VALUES(?, ?)")?;
    for l in labels {
        s.execute(params![id, parse::one_line(l)])?;
    }
    Ok(())
}

/// Update what Gmail told us about a message that is already indexed.
pub fn update_meta(db: &Connection, m: &Meta) -> Result<()> {
    db.prepare_cached("UPDATE messages SET uid = ?, thread_id = ?, date = ? WHERE id = ?")?
        .execute(params![m.uid, m.thread_id, m.date, m.id])?;
    set_labels(db, m.id, &m.labels)
}

pub fn insert(db: &Connection, id: i64, meta: Option<&Meta>, path: &str, raw: &[u8], file: &Path) -> Result<()> {
    let p = parse::parse(raw);
    let date = meta.map(|m| m.date).or(p.date).unwrap_or_else(|| {
        let t = fs::metadata(file).and_then(|m| m.modified()).ok();
        t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
    });
    let uid = meta.map(|m| m.uid).filter(|u| *u > 0);
    db.prepare_cached("INSERT INTO messages VALUES(?,?,?,?,?,?,?,?,?,?,?)")?.execute(params![
        id, meta.and_then(|m| m.thread_id), uid, date, p.from.name, p.from.email, p.subject,
        raw.len() as i64, p.message_id, path, p.body
    ])?;
    let mut to = String::new();
    for (role, r) in &p.recipients {
        db.prepare_cached("INSERT INTO recipients VALUES(?,?,?,?)")?
            .execute(params![id, role, r.name, r.email])?;
        to += &format!("{} {} ", r.name, r.email);
    }
    let mut names = String::new();
    for a in &p.attachments {
        db.prepare_cached("INSERT INTO attachments VALUES(?,?,?,?)")?
            .execute(params![id, a.filename, a.mime, a.content.len() as i64])?;
        names += &format!("\n{}", a.filename);
    }
    let sender = format!("{} {}", p.from.name, p.from.email);
    db.prepare_cached("INSERT INTO search(rowid, subject, sender, recipients, body) VALUES(?,?,?,?,?)")?
        .execute(params![id, p.subject, sender, to, p.body + &names])?;
    set_labels(db, id, meta.map_or(&[], |m| m.labels.as_slice()))
}
