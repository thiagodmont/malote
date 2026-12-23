//! What is on disk.
//!
//!   vault.json               the account, and the vault key locked with the password
//!   mail/YYYY/MM/<id>.mail   the original message, byte for byte
//!   mail/YYYY/MM/<id>.meta   its Gmail labels, conversation and date, as JSON
//!   vault.db                 SQLite index, which can always be rebuilt from the files
//!   sync.json                when the last sync was and how it ended
//!
//! Everything except vault.json and sync.json is encrypted; see crypt.rs.

use crate::auth::{self, keychain};
use crate::crypt::{self, Key};
use crate::error::{failed, Error, Kind, Result};
use crate::imap::Meta;
use crate::{parse, touch};
use rusqlite::{functions::FunctionFlags, params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// The layout of vault.json and of the encrypted files.
const FORMAT: u64 = 1;

pub struct Vault {
    pub dir: PathBuf,
    key: OnceCell<Key>,
    new_touch: Cell<bool>,
}

/// The content of vault.json.
struct Info {
    account: String,
    id: String,
    password: Value,
}

/// Where the key of a vault comes from on this computer.
pub enum KeyPlace {
    Env,
    Keychain,
    TouchId,
    Locked,
}

/// In the Keychain, what follows this is the key locked with Touch ID, not the key itself.
const TOUCH_ID: &str = "touch-id ";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Only the user can read files that hold mail.
pub fn private(o: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(o, 0o600);
    o
}

pub fn make_dir(p: &Path) -> Result<()> {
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

/// A new file survives a power cut only once its folder is on disk too. This is slow, so it is done
/// once for each folder after writing many files.
pub fn sync_folders<'a>(files: impl IntoIterator<Item = &'a PathBuf>) -> Result<()> {
    let folders: std::collections::BTreeSet<_> = files.into_iter().filter_map(|f| f.parent()).collect();
    for _folder in folders {
        #[cfg(unix)]
        fs::File::open(_folder)?.sync_all()?;
    }
    Ok(())
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn configure(db: &Connection, key: &Key) -> Result<()> {
    db.key(None::<&str>, key.index(), false)?; // must come before anything else
    db.busy_timeout(Duration::from_secs(30))?;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    db.create_scalar_function("fold_match", 2, flags, |c| {
        let (text, pattern) = (c.get_raw(0).as_str().unwrap_or(""), c.get_raw(1).as_str().unwrap_or(""));
        Ok(crate::query::matches(text, pattern))
    })?;
    Ok(())
}

fn check_version(db: &Connection) -> Result<()> {
    match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)) {
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::NotADatabase) => {
            Err(failed("the index is damaged. Run 'malote reindex' to rebuild it from the saved mail."))
        }
        Err(e) => Err(e.into()),
        Ok(VERSION) => Ok(()),
        Ok(v) if v > VERSION => Err(failed("this vault was made by a newer malote. Please update malote.")),
        _ => Err(failed("this vault's index is from an older malote. Run 'malote reindex'.")),
    }
}

fn open_key(info: &Info, password: &str) -> Result<Key> {
    let key = Key::unlock(&info.password, password)?;
    if key.id() == info.id { Ok(key) } else { Err(failed("vault.json is damaged. Restore it from a backup.")) }
}

impl Vault {
    pub fn new(dir: PathBuf) -> Vault {
        Vault { dir, key: OnceCell::new(), new_touch: Cell::new(false) }
    }
    fn db_path(&self) -> PathBuf {
        self.dir.join("vault.db")
    }

    fn info_path(&self) -> PathBuf {
        self.dir.join("vault.json")
    }

    /// `None` if there is no vault here yet. A damaged vault.json is an error, never "no vault":
    /// writing a new one over it would lose the key and with it all the mail.
    fn info(&self) -> Result<Option<Info>> {
        let path = self.info_path();
        let text = match fs::read(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(format!("cannot read {}: {e}", path.display()))),
        };
        let v: Value = serde_json::from_slice(&text).unwrap_or_default();
        if v["format"].as_u64().is_some_and(|f| f > FORMAT) {
            return Err(failed("this vault was made by a newer malote. Please update malote."));
        }
        let text = |k: &str| v[k].as_str().map(str::to_string);
        match (text("account"), text("id"), v["password"].is_object()) {
            (Some(account), Some(id), true) => Ok(Some(Info { account, id, password: v["password"].clone() })),
            _ => Err(failed(format!("{} is damaged. Restore it from a backup: it holds the key to your mail.", path.display()))),
        }
    }

    fn need_info(&self) -> Result<Info> {
        self.info()?.ok_or_else(|| {
            let m = format!("there is no vault in {} yet. Run 'malote auth login'.", self.dir.display());
            Error::new(Kind::NotFound, m)
        })
    }

    fn write_info(&self, i: &Info) -> Result<()> {
        let v = json!({ "format": FORMAT, "account": i.account, "id": i.id, "password": i.password });
        let path = self.info_path();
        write_atomic(&path, format!("{v:#}\n").as_bytes(), true)?;
        sync_folders([&path])
    }

    pub fn account(&self) -> Result<Option<String>> {
        Ok(self.info()?.map(|i| i.account))
    }

    /// Check that `account` can use this folder: it is free, or already holds mail for it.
    pub fn check_account(&self, account: &str) -> Result<()> {
        match self.info()? {
            Some(i) if i.account.eq_ignore_ascii_case(account) => Ok(()),
            Some(i) => Err(Error::new(
                Kind::Usage,
                format!("{} already holds mail for {}. Use --vault for a second account.", self.dir.display(), i.account),
            )),
            None if self.files()?.is_empty() => Ok(()),
            None => Err(failed(format!(
                "{} holds saved mail, but its vault.json is missing. Restore that file from a backup: \
                 the mail cannot be opened without it.", self.dir.display()))),
        }
    }

    /// Start a new vault with a new key, locked with this password.
    pub fn create(&self, account: &str, password: &str) -> Result<()> {
        self.check_account(account)?;
        crypt::check_new_password(password)?;
        let key = Key::generate()?;
        let info = Info { account: account.to_string(), id: key.id(), password: key.lock(password)? };
        self.write_info(&info)?;
        let _ = self.key.set(key);
        Ok(())
    }

    /// Lock the same key with another password. The mail itself does not change.
    pub fn set_password(&self, password: &str) -> Result<()> {
        crypt::check_new_password(password)?;
        let info = self.need_info()?;
        self.write_info(&Info { password: self.key()?.lock(password)?, ..info })
    }

    /// Open the vault with its password.
    pub fn unlock(&self, password: &str) -> Result<()> {
        let info = self.need_info()?;
        let _ = self.key.set(open_key(&info, password)?);
        Ok(())
    }

    /// Fails if the vault is locked.
    pub fn check_key(&self) -> Result<()> {
        self.key().map(|_| ())
    }

    /// Keep the key on this computer, so that commands do not need the password. A vault that uses
    /// Touch ID keeps using it.
    pub fn remember_key(&self) -> Result<()> {
        let key = self.key()?;
        if self.uses_touch_id()? {
            return self.lock_with_touch_id(key);
        }
        keychain::save(keychain::VAULT, &key.id(), &key.to_hex())
    }

    /// Lock the vault now. With Touch ID the next command asks for a touch; without it, 'vault
    /// unlock' and the password are needed.
    pub fn forget_key(&self) -> Result<bool> {
        let id = self.need_info()?.id;
        let place = if self.uses_touch_id()? { keychain::SESSION } else { keychain::VAULT };
        keychain::delete(place, &id)
    }

    /// For changes that outlast the 15 minutes: what the last touch opened is not enough. Without this,
    /// any program could use those minutes to turn the protection off for good.
    pub fn need_new_touch(&self) {
        self.new_touch.set(true);
    }

    /// The same open vault, for another thread.
    pub fn another(&self) -> Result<Vault> {
        let v = Vault::new(self.dir.clone());
        let _ = v.key.set(Key::from_hex(&self.key()?.to_hex()).expect("it was a key"));
        Ok(v)
    }

    pub fn uses_touch_id(&self) -> Result<bool> {
        let saved = keychain::load(keychain::VAULT, &self.need_info()?.id)?;
        Ok(saved.is_some_and(|s| s.starts_with(TOUCH_ID)))
    }

    /// Replace the key in the Keychain with one that only a touch opens. It is opened once first,
    /// so a Mac where this does not work changes nothing.
    pub fn touch_id_on(&self) -> Result<()> {
        touch::available()?;
        let key = self.key()?;
        if touch::open(&touch::lock(&key.to_hex())?)? != key.to_hex() {
            return Err(failed("Touch ID did not give the key back, so nothing was changed"));
        }
        self.lock_with_touch_id(key)
    }

    pub fn touch_id_off(&self) -> Result<()> {
        let key = self.key()?;
        keychain::save(keychain::VAULT, &key.id(), &key.to_hex())?;
        keychain::delete(keychain::SESSION, &key.id()).map(|_| ())
    }

    fn lock_with_touch_id(&self, key: &Key) -> Result<()> {
        let locked = touch::lock(&key.to_hex())?;
        keychain::save(keychain::VAULT, &key.id(), &format!("{TOUCH_ID}{locked}"))?;
        self.start_session(key)
    }

    /// After a touch the key is kept for some minutes, in the Keychain, where macOS lets only malote
    /// read it without asking. An old one is deleted by the next command.
    fn start_session(&self, key: &Key) -> Result<()> {
        let until = now() + touch::SECONDS;
        keychain::save(keychain::SESSION, &key.id(), &format!("{until} {}", key.to_hex()))
    }

    fn session(&self, id: &str) -> Result<Option<Key>> {
        let Some(s) = keychain::load(keychain::SESSION, id)? else { return Ok(None) };
        let key = s.split_once(' ').and_then(|(until, hex)| {
            let left = until.parse::<u64>().ok()?.checked_sub(now())?;
            // More than a full period left means that the clock was changed.
            (1..=touch::SECONDS).contains(&left).then(|| Key::from_hex(hex)).flatten()
        });
        if key.is_none() {
            keychain::delete(keychain::SESSION, id)?;
        }
        Ok(key)
    }

    fn touch(&self, id: &str, locked: &str) -> Result<Key> {
        if !self.new_touch.get() {
            if let Some(key) = self.session(id)?.filter(|k| k.id() == id) {
                return Ok(key);
            }
        }
        let hint = |e: Error| Error::new(e.kind, format!("{}\nTo use the vault password instead, run 'malote vault unlock'.", e.message));
        let key = Key::from_hex(&touch::open(locked).map_err(hint)?).filter(|k| k.id() == id)
            .ok_or_else(|| failed("Touch ID gave the key of another vault. Run 'malote vault unlock'."))?;
        self.start_session(&key)?;
        Ok(key)
    }

    fn sync_path(&self) -> PathBuf {
        self.dir.join("sync.json")
    }

    /// How the syncs went. It is readable without the key and holds only times, a count and an error.
    pub fn sync_state(&self) -> Value {
        let text = fs::read(self.sync_path()).unwrap_or_default();
        serde_json::from_slice::<Value>(&text).ok().filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    /// Remember how a full sync ended. `Ok` holds its report.
    pub fn record_sync(&self, started: u64, result: std::result::Result<&Value, &Error>) -> Result<()> {
        let mut s = self.sync_state();
        s["last_attempt"] = started.into();
        s["error"] = Value::Null;
        match result {
            Ok(r) => {
                let complete = r["complete"] == true;
                s["last_result"] = if complete { "complete" } else { "incomplete" }.into();
                s["messages"] = r["total_in_vault"].clone();
                if complete {
                    s["last_complete"] = started.into();
                }
            }
            Err(e) => {
                s["last_result"] = "failed".into();
                s["error"] = json!({ "code": e.name(), "message": e.message });
            }
        }
        write_atomic(&self.sync_path(), format!("{s:#}\n").as_bytes(), false)
    }

    /// A copy knows how fresh it is.
    pub fn copy_sync_state_to(&self, dest: &Vault) -> Result<()> {
        match fs::read(self.sync_path()) {
            Ok(text) => write_atomic(&dest.sync_path(), &text, false),
            Err(_) => Ok(()),
        }
    }

    pub fn key_place(&self) -> Result<KeyPlace> {
        Ok(if auth::vault_password_from_env().is_some() {
            KeyPlace::Env
        } else {
            match keychain::load(keychain::VAULT, &self.need_info()?.id)? {
                Some(s) if s.starts_with(TOUCH_ID) => KeyPlace::TouchId,
                Some(_) => KeyPlace::Keychain,
                None => KeyPlace::Locked,
            }
        })
    }

    fn key(&self) -> Result<&Key> {
        if self.key.get().is_none() {
            let info = self.need_info()?;
            let key = if let Some(p) = auth::vault_password_from_env() {
                open_key(&info, &p)?
            } else {
                let saved = keychain::load(keychain::VAULT, &info.id)?;
                if let Some(locked) = saved.as_ref().and_then(|s| s.strip_prefix(TOUCH_ID)) {
                    let _ = self.key.set(self.touch(&info.id, locked)?);
                    return Ok(self.key.get().expect("set above"));
                }
                saved.and_then(|s| Key::from_hex(&s)).filter(|k| k.id() == info.id).ok_or_else(|| {
                    let how = if keychain::available() {
                        "Run 'malote vault unlock' and type its password.".to_string()
                    } else {
                        format!("Set {} to its password.", auth::ENV_VAULT_PASSWORD)
                    };
                    Error::new(Kind::Auth, format!("the vault in {} is locked. {how}", self.dir.display()))
                })?
            };
            let _ = self.key.set(key);
        }
        Ok(self.key.get().expect("set above"))
    }

    /// Make `dest` a copy of this vault, or refuse if it holds something else.
    pub fn copy_info_to(&self, dest: &Vault) -> Result<()> {
        let info = self.need_info()?;
        match dest.info()? {
            Some(other) if other.id != info.id => Err(Error::new(
                Kind::Usage,
                format!("{} holds a different vault, of {}. Choose another folder.", dest.dir.display(), other.account),
            )),
            // The same vault: copy the file again, because the password may have changed.
            _ => dest.write_info(&info),
        }
    }

    /// For commands that only read. The connection cannot change the database.
    pub fn read(&self) -> Result<Connection> {
        let path = self.db_path();
        if !path.exists() {
            let m = format!("no mail in {} yet. Run 'malote auth login', then 'malote sync'.", self.dir.display());
            return Err(Error::new(Kind::NotFound, m));
        }
        let open = || -> Result<Connection> {
            let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure(&db, self.key()?)?;
            Ok(db)
        };
        let mut db = open()?;
        // A sync that was stopped in the middle of a write left its journal. Only a connection that can
        // write is able to undo that write.
        if db.query_row("PRAGMA user_version", [], |_| Ok(())).is_err_and(|e| e.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly)) {
            drop(db);
            drop(self.write()?);
            db = open()?;
        }
        check_version(&db)?;
        Ok(db)
    }

    /// Make an empty index if there is none, so that the first sync can be watched.
    pub fn prepare(&self) -> Result<()> {
        if !self.db_path().exists() {
            self.write()?;
        }
        Ok(())
    }

    pub fn write(&self) -> Result<Connection> {
        self.key()?;
        self.create_or_open(&self.db_path())
    }

    fn create_or_open(&self, path: &Path) -> Result<Connection> {
        let new = !path.exists();
        if new {
            private(fs::OpenOptions::new().write(true).create(true).truncate(false)).open(path)?;
        }
        let db = Connection::open(path)?;
        configure(&db, self.key()?)?;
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
        Ok(self.dir.join("mail").join(month).join(format!("{id}.mail")))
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
                } else if p.extension().is_some_and(|x| x == "mail") {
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

    /// The original message, byte for byte.
    pub fn read_message(&self, path: &Path) -> Result<Vec<u8>> {
        self.open_file(path)?.ok_or_else(|| {
            failed(format!("{} is damaged or was changed. If Gmail still has the message, run 'malote \
                reindex' and then 'malote sync' to download it again.", path.display()))
        })
    }

    /// `None` if the content is not what malote wrote.
    fn open_file(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        let file = fs::read(path).map_err(|e| failed(format!("cannot read {}: {e}", path.display())))?;
        Ok(self.key()?.open(&file_name(path), &file))
    }

    pub fn write_message(&self, path: &Path, raw: &[u8]) -> Result<()> {
        write_atomic(path, &self.key()?.seal(&file_name(path), raw)?, true)
    }

    /// The small file beside each message keeps what the message itself does not contain.
    pub fn write_meta(&self, message: &Path, m: &Meta) -> Result<()> {
        let v = json!({ "id": m.id.to_string(), "thread_id": m.thread_id.map(|t| t.to_string()),
                        "date": m.date, "labels": m.labels });
        let text = format!("{v}\n").into_bytes();
        let path = message.with_extension("meta");
        if path.exists() && self.open_file(&path)?.as_ref() == Some(&text) {
            return Ok(());
        }
        write_atomic(&path, &self.key()?.seal(&file_name(&path), &text)?, false)
    }

    /// Make a label that Gmail changes often true again: exactly the messages in `uids` have it. Mail that
    /// Gmail did not list in this sync (it has no uid) loses it only when `complete`.
    pub fn follow_label(&self, db: &Connection, label: &str, uids: &HashSet<i64>, complete: bool) -> Result<()> {
        let pairs = |sql: &str| -> Result<Vec<(i64, Option<i64>)>> {
            let v = db.prepare(sql)?.query_map([label], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(v)
        };
        let gone = pairs("SELECT id, uid FROM messages WHERE id IN (SELECT message_id FROM labels WHERE label = ?)")?;
        let new = pairs("SELECT id, uid FROM messages WHERE uid IS NOT NULL AND id NOT IN (SELECT message_id FROM labels WHERE label = ?)")?;
        let gone = gone.into_iter().filter(|(_, uid)| uid.map_or(complete, |u| !uids.contains(&u)));
        let new = new.into_iter().filter(|(_, uid)| uid.is_some_and(|u| uids.contains(&u)));
        let mut changes: Vec<(i64, bool)> = gone.map(|(id, _)| (id, false)).chain(new.map(|(id, _)| (id, true))).collect();
        changes.sort_unstable_by(|a, b| b.cmp(a)); // newest first
        for some in changes.chunks(200) {
            let tx = db.unchecked_transaction()?;
            for (id, add) in some {
                let sql = if *add { "INSERT INTO labels VALUES(?, ?)" } else { "DELETE FROM labels WHERE message_id = ? AND label = ?" };
                tx.prepare_cached(sql)?.execute(params![id, label])?;
                let labels = tx.prepare_cached("SELECT label FROM labels WHERE message_id = ? ORDER BY label")?
                    .query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                let (path, meta) = tx.prepare_cached("SELECT path, thread_id, date FROM messages WHERE id = ?")?
                    .query_row([id], |r| Ok((r.get::<_, String>(0)?, Meta { id: *id, thread_id: r.get(1)?, uid: 0, size: 0, date: r.get(2)?, labels })))?;
                self.write_meta(&self.dir.join(path), &meta)?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    fn read_meta(&self, message: &Path) -> Option<Meta> {
        let v: Value = serde_json::from_slice(&self.open_file(&message.with_extension("meta")).ok()??).ok()?;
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

    /// Rebuild the index from the files alone. The old index stays in place until it is done.
    /// Returns how many messages were indexed, and the files that could not be opened.
    pub fn reindex(&self, progress: impl Fn(usize, usize)) -> Result<(usize, Vec<PathBuf>)> {
        self.key()?;
        let tmp = self.dir.join("vault.db.new");
        let _ = fs::remove_file(&tmp);
        let db = self.create_or_open(&tmp)?;
        let mut files: Vec<_> = self.files()?.into_iter().collect();
        files.sort_unstable(); // the text index is much faster when ids only go up
        let mut damaged = vec![];
        for (n, (id, path)) in files.iter().enumerate() {
            if n % 500 == 0 {
                db.execute_batch(if n == 0 { "BEGIN" } else { "COMMIT; BEGIN" })?;
                progress(n, files.len());
            }
            let Some(raw) = self.open_file(path)? else {
                damaged.push(path.clone());
                continue;
            };
            let meta = self.read_meta(path);
            insert(&db, *id, meta.as_ref(), &self.relative(path), &raw, path)?;
        }
        if !files.is_empty() {
            db.execute_batch("COMMIT")?;
        }
        db.execute_batch("INSERT INTO search(search) VALUES('optimize')")?;
        db.close().map_err(|(_, e)| e)?;
        fs::rename(&tmp, self.db_path())?;
        Ok((files.len() - damaged.len(), damaged))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_cut_in_half_is_undone() {
        let dir = std::env::temp_dir().join(format!("malote-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let v = Vault::new(dir.join("a"));
        v.create("me@gmail.com", "correct horse battery").unwrap();
        let db = v.write().unwrap();
        db.execute_batch("INSERT INTO state VALUES('x', 'before')").unwrap();
        // Without 'synchronous' the journal counts from the start, as it does while a real write ends.
        db.execute_batch("PRAGMA synchronous = OFF; PRAGMA cache_size = 5; BEGIN; UPDATE state SET value = 'after'").unwrap();
        for i in 0..3000 {
            db.execute("INSERT INTO labels VALUES(?, ?)", params![i, "x".repeat(200)]).unwrap();
        }
        // What is on disk now is what is left when the program is killed here.
        make_dir(&dir.join("b")).unwrap();
        for f in ["vault.json", "vault.db", "vault.db-journal"] {
            fs::copy(dir.join("a").join(f), dir.join("b").join(f)).unwrap();
        }
        let left = Vault::new(dir.join("b"));
        left.key.set(Key::from_hex(&v.key().unwrap().to_hex()).unwrap()).ok().unwrap();
        let get = |sql: &str| left.read().unwrap().query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(get("SELECT value FROM state"), "before");
        assert_eq!(get("SELECT CAST(count(*) AS TEXT) FROM labels"), "0");
        fs::remove_dir_all(&dir).unwrap();
    }
}
