//! Downloads what is missing. It compares Gmail's list with what is really stored, so a message
//! that fails once is simply tried again next time.

use crate::auth;
use crate::error::{Error, Kind, Result};
use crate::imap::{Client, Meta};
use crate::store::{self, Vault};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const META_BATCH: usize = 500;
/// Ask for about this many bytes of mail at a time.
const BODY_BATCH: i64 = 20_000_000;

pub struct Options {
    pub gmail_query: Option<String>,
    pub max_mb: u32,
    pub refresh_labels: bool,
}

#[derive(Default)]
struct Totals {
    saved: usize,
    failed: usize,
    bytes: i64,
    stopped: bool,
}

/// Sync, and remember how it ended for 'malote status'. `say` gets lines for the user.
pub fn run(vault: &Vault, account: &str, o: &Options, say: &dyn Fn(&str)) -> Result<Value> {
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let r = auth::load(account).and_then(|password| download_all(vault, account, &password, o, say));
    if o.gmail_query.is_none() {
        if let Err(e) = vault.record_sync(started, r.as_ref()) {
            say(&format!("malote: could not save the result for 'malote status': {e}"));
        }
    }
    r
}

fn download_all(vault: &Vault, account: &str, password: &str, o: &Options, say: &dyn Fn(&str)) -> Result<Value> {
    let _lock = vault.lock()?;
    let db = vault.write()?;
    let started: i64 = db.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let mut imap = Client::login(account, password)?;

    // Gmail can renumber a mailbox. Then old UIDs mean nothing, and messages are matched by id.
    let validity = imap.open_all_mail()?.to_string();
    let old: Option<String> =
        db.query_row("SELECT max(value) FROM state WHERE key = 'uidvalidity'", [], |r| r.get(0))?;
    if old.as_ref() != Some(&validity) {
        let _writing = store::writing();
        db.execute("UPDATE messages SET uid = NULL", [])?;
        db.execute("INSERT OR REPLACE INTO state VALUES('uidvalidity', ?)", [&validity])?;
    }

    let matching = imap.search(o.gmail_query.as_deref())?;
    let have: HashSet<i64> = db
        .prepare("SELECT uid FROM messages WHERE uid IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut todo: Vec<i64> =
        matching.iter().copied().filter(|u| o.refresh_labels || !have.contains(u)).collect();
    // Mail that is already saved moves out of the inbox, gets a star or is read.
    let state = if o.gmail_query.is_none() { Some(imap.search_state()?) } else { None };
    let follow = |complete: bool| -> Result<()> {
        state.iter().flatten().try_for_each(|(label, uids)| vault.follow_label(&db, label, uids, complete))
    };
    follow(false)?;
    todo.sort_unstable_by(|a, b| b.cmp(a)); // newest first
    todo.dedup();
    let new = todo.iter().filter(|u| !have.contains(u)).count();
    say(&format!("{} messages in Gmail match, {new} not saved yet.", matching.len()));

    let mut t = Totals::default();
    let files = if new > 0 { vault.files()? } else { HashMap::new() };
    for batch in todo.chunks(META_BATCH) {
        let metas = imap.fetch_meta(batch)?;
        t.failed += batch.len().saturating_sub(metas.len());
        let mut wanted: HashMap<i64, (Meta, PathBuf)> = HashMap::new();
        let writing = store::writing();
        let tx = db.unchecked_transaction()?;
        for m in metas {
            let known: Option<String> =
                tx.query_row("SELECT max(path) FROM messages WHERE id = ?", [m.id], |r| r.get(0))?;
            if let Some(path) = known {
                store::update_meta(&tx, &m)?;
                vault.write_meta(&vault.dir.join(path), &m)?;
            } else if let Some((path, raw)) = files.get(&m.id).and_then(|p| Some((p, vault.read_message(p).ok()?))) {
                // Already on disk, for example from an earlier index. A damaged file is downloaded again.
                store::insert(&tx, m.id, Some(&m), &vault.relative(path), &raw, path)?;
                vault.write_meta(path, &m)?;
            } else {
                let path = vault.file_for(m.id, m.date, &tx)?;
                wanted.insert(m.uid, (m, path));
            }
        }
        tx.commit()?;
        drop(writing);
        download(vault, &db, &mut imap, wanted, i64::from(o.max_mb) * 1_000_000, &mut t, say)?;
        if t.stopped {
            break;
        }
    }
    imap.logout();

    let complete = t.failed == 0 && !t.stopped;
    if complete {
        follow(true)?;
    }
    let _writing = store::writing();
    db.execute("INSERT INTO sync_runs VALUES(?,?,?,?,?)",
        params![started, o.gmail_query, t.saved as i64, t.bytes, complete])?;
    let total: i64 = db.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?;
    if t.stopped {
        say(&format!("Reached the {} MB limit for one run. Run sync again tomorrow to continue.", o.max_mb));
    }
    if t.failed > 0 {
        say(&format!("{} messages did not arrive. The next sync tries them again.", t.failed));
    }
    Ok(json!({ "matching": matching.len(), "saved": t.saved, "failed": t.failed, "bytes": t.bytes,
               "complete": complete, "total_in_vault": total }))
}

fn download(vault: &Vault, db: &rusqlite::Connection, imap: &mut Client,
            mut wanted: HashMap<i64, (Meta, PathBuf)>, budget: i64, t: &mut Totals,
            say: &dyn Fn(&str)) -> Result<()> {
    let mut queue: Vec<(i64, i64)> = wanted.iter().map(|(u, (m, _))| (*u, m.size)).collect();
    queue.sort_unstable(); // popped from the end, so newest first
    while let Some((uid, mut size)) = queue.pop() {
        let mut chunk = vec![uid];
        while let Some((u, s)) = queue.pop_if(|(_, s)| size + *s <= BODY_BATCH) {
            chunk.push(u);
            size += s;
        }
        // Always allow one request, so a single huge message cannot block sync forever.
        if t.bytes > 0 && t.bytes + size > budget {
            t.stopped = true;
            return Ok(());
        }
        let bodies = imap.fetch_bodies(&chunk)?;
        let mut got = 0;
        let writing = store::writing();
        let tx = db.unchecked_transaction()?;
        // The text index is much faster when ids only go up.
        let mut arrived: Vec<_> =
            bodies.into_iter().filter_map(|(uid, raw)| Some((wanted.remove(&uid)?, raw))).collect();
        arrived.sort_unstable_by_key(|((meta, _), _)| meta.id);
        for ((meta, path), raw) in &arrived {
            vault.write_message(path, raw)?;
            vault.write_meta(path, meta)?;
            store::insert(&tx, meta.id, Some(meta), &vault.relative(path), raw, path)?;
            got += 1;
            t.bytes += raw.len() as i64;
        }
        store::sync_folders(arrived.iter().map(|((_, path), _)| path))?;
        tx.commit()?;
        drop(writing);
        t.saved += got;
        t.failed += chunk.len() - got;
        say(&format!("  {} saved, {} MB", t.saved, t.bytes / 1_000_000));
    }
    Ok(())
}

pub fn incomplete() -> Error {
    Error::new(Kind::Incomplete, "sync is not complete yet; run it again to continue")
}
