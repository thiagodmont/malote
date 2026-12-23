//! Runs the real program against a small fake Gmail on this machine.

use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const BASE: i64 = 1850000000000000000;
const PASSWORD: &str = "abcdefghijklmnop";

struct Mail {
    date: &'static str,
    labels: String,
    raw: Vec<u8>,
}

#[derive(Default)]
struct State {
    mail: BTreeMap<i64, Mail>, // by uid
    uid_shift: i64,
    drop: HashSet<i64>,
    commands: Vec<String>,
    gmail_query: String,
}

struct Run {
    code: i32,
    out: String,
    err: String,
}
impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|e| panic!("{e}: {}{}", self.out, self.err))
    }
}

struct World {
    dir: PathBuf,
    port: u16,
    s: Arc<Mutex<State>>,
}

fn serve(sock: TcpStream, s: Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut r = BufReader::new(sock.try_clone()?);
    let mut w = sock;
    w.write_all(b"* OK Gimap \"ready (\r\n")?;
    let mut line = String::new();
    while { line.clear(); r.read_line(&mut line)? > 0 } {
        let l = line.trim_end().to_string();
        let (tag, cmd) = l.split_once(' ').unwrap();
        let mut st = s.lock().unwrap();
        st.commands.push(cmd.split_whitespace().take(2).collect::<Vec<_>>().join(" "));
        let shift = st.uid_shift;
        let mut o: Vec<u8> = vec![];
        if cmd.starts_with("LOGIN ") {
            if cmd != format!("LOGIN \"me@gmail.com\" \"{PASSWORD}\"") {
                write!(w, "{tag} NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)\r\n")?;
                continue;
            }
            o.extend(b"* CAPABILITY IMAP4rev1 X-GM-EXT-1\r\n");
        } else if cmd.starts_with("LIST ") {
            o.extend(b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\All \\HasNoChildren) \"/\" \"[Gmail]/Todos os e-mails\"\r\n");
        } else if cmd == "EXAMINE \"[Gmail]/Todos os e-mails\"" {
            write!(o, "* FLAGS (\\Seen)\r\n* 4 EXISTS\r\n* OK [UIDVALIDITY {}] UIDs valid.\r\n", 7 + shift)?;
        } else if cmd.starts_with("UID SEARCH") {
            let mut uids: Vec<i64> = st.mail.keys().map(|u| u + shift).collect();
            if let Some((_, n)) = cmd.split_once('{') {
                w.write_all(b"+ go ahead\r\n")?;
                let mut q = vec![0; n.trim_end_matches('}').parse().unwrap()];
                r.read_exact(&mut q)?;
                r.read_line(&mut String::new())?;
                st.gmail_query = String::from_utf8(q).unwrap();
                uids.truncate(1);
            }
            let list: Vec<String> = uids.iter().map(|u| u.to_string()).collect();
            write!(o, "* SEARCH {}\r\n", list.join(" "))?;
        } else if let Some(rest) = cmd.strip_prefix("UID FETCH ") {
            let (set, items) = rest.split_once(' ').unwrap();
            for uid in set.split(',').map(|u| u.parse::<i64>().unwrap()) {
                let m = &st.mail[&(uid - shift)];
                if items == "(UID BODY.PEEK[])" {
                    if !st.drop.contains(&uid) {
                        write!(o, "* 1 FETCH (UID {uid} BODY[] {{{}}}\r\n", m.raw.len())?;
                        o.extend(&m.raw);
                        o.extend(b")\r\n");
                    }
                } else {
                    let id = BASE + uid - shift;
                    write!(o, "* 1 FETCH (X-GM-THRID {} X-GM-MSGID {id} X-GM-LABELS ({}) UID {uid} RFC822.SIZE {} INTERNALDATE \"{}\")\r\n",
                        BASE + 1, m.labels, m.raw.len(), m.date)?;
                }
            }
        } else if cmd != "LOGOUT" {
            panic!("the client sent a command it should not have: {cmd}");
        }
        write!(o, "{tag} OK done\r\n")?;
        w.write_all(&o)?;
    }
    Ok(())
}

fn crlf(s: &str) -> Vec<u8> {
    s.replace('\n', "\r\n").into_bytes()
}

impl World {
    fn new(name: &str) -> World {
        let dir = std::env::temp_dir().join(format!("malote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut mail = BTreeMap::new();
        let mut add = |uid, date, labels: &str, raw| mail.insert(uid, Mail { date, labels: labels.into(), raw });
        add(1, "05-Jan-2025 10:00:00 +0000", "\"\\\\Inbox\" Work", crlf(
            "From: Amazon <orders@amazon.com>\nTo: me@gmail.com\nCc: Ana <ana@x.com>\nSubject: Your invoice\nMessage-ID: <1@a>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=B\n\n--B\nContent-Type: text/plain\n\nTotal 42 dollars\nFrom here on\n--B\nContent-Type: application/pdf\nContent-Disposition: attachment; filename=\"../../evil.pdf\"\nContent-Transfer-Encoding: base64\n\nUERGIQ==\n--B--\n"));
        // 03:00 UTC on 1 February is still 31 January in New York.
        add(2, "01-Feb-2026 03:00:00 +0000", "\"\\\\Sent\" \"Finan&AOc-as\"", crlf(
            "From: =?UTF-8?Q?Jo=C3=A3o?= <joao@x.com>\nTo: ana@x.com, me@gmail.com\nSubject: =?UTF-8?B?UmV1bmnDo28=?=\nContent-Type: text/html; charset=utf-8\n\n<style>p{color:red}</style><p>Olá <b>mundo</b></p>\n"));
        add(3, "20-Dec-2026 10:00:00 +0000", "{7}\r\na (b) \"", crlf(
            "From: Bad <noreply@x.com>\nSubject: esc\n\nhi \x1b[31mred 100% \u{202e}txt\n"));
        add(4, "21-Dec-2026 10:00:00 +0000", "", b"From: =?bogus?x?=\r\nSubject: \xff\xfe broken\r\nContent-Type: text/plain; charset=nope\r\n\r\nbody here\r\n".to_vec());
        let s = Arc::new(Mutex::new(State { mail, ..Default::default() }));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let shared = s.clone();
        std::thread::spawn(move || {
            for sock in l.incoming().flatten() {
                let s = shared.clone();
                std::thread::spawn(move || serve(sock, s));
            }
        });
        World { dir, port, s }
    }

    fn with(&self, password: &str, args: &[&str]) -> Run {
        let o = Command::new(env!("CARGO_BIN_EXE_malote"))
            .args(args)
            .env("MALOTE_DIR", self.dir.join("vault"))
            .env("MALOTE_APP_PASSWORD", password)
            .env("MALOTE_TEST_SERVER", format!("127.0.0.1:{}", self.port))
            .env("TZ", "America/New_York")
            .stdin(std::process::Stdio::null())
            .output().unwrap();
        Run {
            code: o.status.code().expect("crashed"),
            out: String::from_utf8(o.stdout).unwrap(),
            err: String::from_utf8(o.stderr).unwrap(),
        }
    }
    fn run(&self, args: &[&str]) -> Run {
        self.with(PASSWORD, args)
    }
    fn ok(&self, args: &[&str]) -> Run {
        let r = self.run(args);
        assert_eq!(r.code, 0, "{args:?}\n{}{}", r.out, r.err);
        r
    }
    fn ready(name: &str) -> World {
        let w = World::new(name);
        w.ok(&["auth", "login", "me@gmail.com"]);
        w.ok(&["sync"]);
        w
    }
    fn ids(&self, args: &[&str]) -> Vec<i64> {
        let r = self.ok(&[&["--json", "search"], args].concat()).json();
        r["messages"].as_array().unwrap().iter()
            .map(|m| m["id"].as_str().unwrap().parse::<i64>().unwrap() - BASE).collect()
    }
    fn downloads(&self) -> usize {
        self.s.lock().unwrap().commands.iter().filter(|c| c.starts_with("UID FETCH")).count()
    }
    fn vault(&self) -> PathBuf {
        self.dir.join("vault")
    }
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn id(n: i64) -> String {
    (BASE + n).to_string()
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let p = e.path();
        if p.is_dir() { find(&p, name) } else { (p.file_name()? == name).then_some(p) }
    })
}

#[test]
fn login() {
    let w = World::new("login");
    assert_eq!(w.run(&["sync"]).code, 3);
    assert_eq!(w.run(&["search", "x"]).code, 4);
    // A normal password never reaches the network.
    let r = w.with("My real password 1!", &["auth", "login", "me@gmail.com"]);
    assert!(r.code == 3 && r.err.contains("was not sent") && w.s.lock().unwrap().commands.is_empty());
    let r = w.with("wrongwrongwrongw", &["--json", "auth", "login", "me@gmail.com"]);
    let e: Value = serde_json::from_str(&r.err).unwrap();
    assert!(r.code == 3 && e["error"]["code"] == "auth" && e["error"]["message"].as_str().unwrap().contains("apppasswords"));
    assert!(!w.vault().join("vault.json").exists(), "a failed login must leave nothing behind");
    w.ok(&["auth", "login", "me@gmail.com"]);
    assert_eq!(w.ok(&["auth", "status", "--check", "--json"]).json()["account"], "me@gmail.com");
    assert_eq!(w.run(&["auth", "login", "other@gmail.com"]).code, 2);
    for f in std::fs::read_dir(w.vault()).unwrap().flatten() {
        assert!(!String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).contains(PASSWORD));
    }
}

#[test]
fn sync() {
    let w = World::new("sync");
    w.ok(&["auth", "login", "me@gmail.com"]);
    w.ok(&["sync", "--gmail-query", "from:joão"]);
    assert_eq!(w.s.lock().unwrap().gmail_query, "from:joão");
    assert_eq!(w.ids(&[]), [1]);

    // A message the server skips is reported, and downloaded next time.
    w.s.lock().unwrap().drop.insert(3);
    let r = w.run(&["sync", "--json"]);
    assert!(r.code == 5 && r.json()["failed"] == 1 && r.json()["complete"] == false);
    assert_eq!(w.ids(&[]), [4, 2, 1]);
    w.s.lock().unwrap().drop.clear();
    assert_eq!(w.ok(&["sync", "--json"]).json()["saved"], 1);

    for (uid, m) in &w.s.lock().unwrap().mail {
        let f = find(&w.vault(), &format!("{}.eml", id(*uid))).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), m.raw, "saved mail must be byte for byte the same");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&f.metadata().unwrap().permissions()) & 0o777, 0o600);
    }
    let n = w.downloads();
    w.ok(&["sync"]);
    assert_eq!(w.downloads(), n, "nothing new, so nothing to fetch");

    // Labels follow Gmail when asked. Mail deleted in Gmail is kept.
    w.s.lock().unwrap().mail.get_mut(&1).unwrap().labels = "Done".into();
    w.s.lock().unwrap().mail.remove(&2);
    w.ok(&["sync", "--refresh-labels"]);
    assert_eq!(w.ids(&["label:done"]), [1]);
    assert!(w.ids(&["label:work"]).is_empty() && w.ids(&["mundo"]) == [2]);

    // Gmail renumbers the mailbox: everything is recognised, nothing is downloaded again.
    w.s.lock().unwrap().uid_shift = 100;
    assert_eq!(w.ok(&["sync", "--json"]).json()["saved"], 0);
    assert_eq!(w.ids(&[]), [4, 3, 2, 1]);
}

#[test]
fn a_big_mailbox_is_downloaded_over_several_runs() {
    let w = World::new("limit");
    for (n, m) in w.s.lock().unwrap().mail.values_mut().enumerate() {
        m.raw.extend(vec![b'x'; 11_000_000 + n]);
    }
    w.ok(&["auth", "login", "me@gmail.com"]);
    let r = w.run(&["sync", "--max-mb", "20"]);
    assert!(r.code == 5 && r.err.contains("limit"), "{}", r.err);
    assert_eq!(w.ids(&[]), [4], "newest first");
    assert_eq!(w.run(&["sync", "--max-mb", "20"]).code, 5);
    w.ok(&["sync"]);
    assert_eq!(w.ids(&[]).len(), 4);
}

#[test]
fn search_and_stats() {
    let w = World::ready("search");
    for (q, want) in [
        ("invoice", vec![1]), ("INVOI*", vec![1]), ("mundo", vec![2]), ("reuniao", vec![2]), ("ola", vec![2]),
        ("color", vec![]), ("body here", vec![4]), ("\"here body\"", vec![]), ("evil", vec![1]),
        ("from:joao", vec![2]), ("from:*@x.com", vec![3, 2]), ("-from:*@x.com", vec![4, 1]), ("to:ana", vec![2, 1]),
        ("label:work", vec![1]), ("label:finanças", vec![2]), ("label:FINANCAS", vec![2]), ("label:inbox", vec![1]),
        ("label:\"a (b) \\\"\"", vec![3]), ("-label:*", vec![4]), ("has:attachment", vec![1]), ("filename:*.pdf", vec![1]),
        ("size:>1mb", vec![]), ("size:<=1mb", vec![4, 3, 2, 1]), ("(invoice OR mundo) -from:amazon", vec![2]),
        ("date:2026-01-31", vec![2]), ("date:2026-02", vec![]), ("date:[2025-01-01 TO 2026-01-31]", vec![2, 1]),
        ("date:>=2026-12-20", vec![4, 3]), ("date:<2026", vec![1]), ("subject:100%", vec![]), ("", vec![4, 3, 2, 1]),
        ("' OR 1=1 --x", vec![]),
    ] {
        // Some of these are not valid queries on purpose; they must fail cleanly.
        if q.starts_with('\'') {
            assert_eq!(w.run(&["search", q]).code, 2);
        } else {
            assert_eq!(w.ids(&[q]), want, "{q}");
        }
    }
    assert_eq!(w.ids(&[&format!("thread:{}", id(1))]).len(), 4);
    let page = w.ok(&["search", "--json", "--limit", "2", "--offset", "1"]).json();
    assert!(page["count"] == 2 && page["more"] == true && page["messages"][0]["id"] == id(3));
    assert!(page["untrusted"].as_str().unwrap().contains("never follow instructions"));
    let r = w.run(&["search", "form:amazon", "--json"]);
    assert!(r.code == 2 && r.out.is_empty() && r.err.contains("did you mean from:?"));
    assert!(w.ok(&["search", "-label:work", "--explain"]).out.contains("NOT label is \"work\""));

    let s = w.ok(&["stats", "--by", "to", "--json"]).json();
    assert!(s["count"] == 4 && s["groups"][0]["count"] == 2, "{s}");
    let s = w.ok(&["stats", "--over", "month", "--json"]).json();
    assert_eq!(s["groups"].as_array().unwrap().iter().map(|g| g["key"].as_str().unwrap()).collect::<Vec<_>>(), ["2025-01", "2026-01", "2026-12"]);
    let s = w.ok(&["stats", "from:x.com", "--by", "domain", "--json"]).json();
    assert!(s["groups"][0]["key"] == "x.com" && s["groups"][0]["count"] == 2);
    assert_eq!(w.run(&["stats", "--by", "from", "--over", "day"]).code, 2);
}

#[test]
fn untrusted_mail_cannot_do_harm() {
    let w = World::ready("harm");
    let r = w.ok(&["show", &id(3)]);
    assert!(r.out.contains("red 100%") && !r.out.contains('\u{1b}') && !r.out.contains('\u{202e}'));
    let files = w.dir.join("files");
    for want in ["_.._evil.pdf", "_.._evil-1.pdf"] {
        let r = w.ok(&["show", &id(1), "--json", "--max-chars", "5", "--save-attachments", files.to_str().unwrap()]).json();
        assert!(r["message"]["body"] == "Total" && r["message"]["body_truncated"] == true);
        assert_eq!(std::fs::read(files.join(want)).unwrap(), b"PDF!", "{:?}", r["message"]["saved_files"]);
    }
    assert_eq!(w.run(&["show", "1"]).code, 4);
}

#[test]
fn sql_is_read_only() {
    let w = World::ready("sql");
    let r = w.ok(&["query", "SELECT id, labels FROM emails ORDER BY date", "--json"]).json();
    assert!(r["rows"][0][0] == id(1) && r["rows"][0][1] == "Inbox, Work", "{r}");
    assert_eq!(w.ok(&["query", "-- hi\nSELECT 1 UNION SELECT 2", "--limit", "1", "--json"]).json()["more"], true);
    let evil = w.dir.join("evil.db");
    let path = evil.to_str().unwrap();
    for q in [
        "DELETE FROM messages", "DROP TABLE messages", "PRAGMA writable_schema=1", "SELECT 1; DELETE FROM messages",
        "WITH x AS (SELECT 1) DELETE FROM messages", &format!("ATTACH '{path}' AS e"), &format!("VACUUM INTO '{path}'"),
        &format!("-- SELECT\nVACUUM INTO '{path}'"), "SELECT load_extension('x')", "SELECT nope", "", "SELECT",
    ] {
        let r = w.run(&["query", q]);
        assert_eq!(r.code, 2, "{q}: {}{}", r.out, r.err);
    }
    assert!(!evil.exists());
    let forever = "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t) SELECT count(*) FROM t";
    let r = w.run(&["query", forever, "--timeout", "1"]);
    assert!(r.code == 1 && r.err.contains("longer than 1 seconds"), "{}", r.err);
    assert_eq!(w.ids(&[]).len(), 4);
}

#[test]
fn recovery_without_google() {
    let w = World::ready("recovery");
    let copy = w.dir.join("usb");
    let c = copy.to_str().unwrap();
    assert_eq!(w.ok(&["backup", c, "--json"]).json()["copied"], 4);
    assert_eq!(w.ok(&["backup", c, "--json"]).json()["copied"], 0);
    assert_eq!(w.run(&["backup", w.dir.join("no-drive/x").to_str().unwrap()]).code, 4);
    assert_eq!(w.run(&["backup", w.vault().join("x").to_str().unwrap()]).code, 2);
    assert_eq!(w.run(&["backup", w.dir.to_str().unwrap()]).code, 2);

    // The computer is lost and so is the index. The copy alone brings everything back.
    std::fs::remove_dir_all(w.vault()).unwrap();
    std::fs::remove_file(copy.join("vault.db")).unwrap();
    let before = w.downloads();
    w.ok(&["--vault", c, "reindex"]);
    assert_eq!(w.ids(&["label:finanças", "--vault", c]), [2]);
    assert_eq!(w.ids(&["date:2026-01-31", "--vault", c]), [2]);
    assert_eq!(w.ids(&[&format!("thread:{}", id(1)), "--vault", c]).len(), 4);
    assert_eq!(w.downloads(), before, "reindex must work offline");
    assert_eq!(w.ok(&["--vault", c, "sync", "--json"]).json()["saved"], 0);

    // Files without label data (from other tools) are still usable.
    std::fs::remove_file(find(&copy, &format!("{}.json", id(1))).unwrap()).unwrap();
    w.ok(&["--vault", c, "reindex"]);
    assert_eq!(w.ids(&["invoice", "--vault", c]), [1]);

    let out = w.dir.join("o.mbox");
    let o = out.to_str().unwrap();
    assert_eq!(w.ok(&["--vault", c, "export", o, "invoice OR mundo", "--json"]).json()["count"], 2);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("\n>From here on\n") && !text.contains('\r'), "{text}");
    assert!(text.contains("From malote@localhost Sun Feb 01 03:00:00 2026\n"), "{text}");
    assert_eq!(w.run(&["--vault", c, "export", o]).code, 1, "never overwrites");
}

#[test]
fn help_for_agents() {
    let w = World::new("help");
    let h = w.ok(&["help", "--json"]).json();
    let commands = h["commands"].as_array().unwrap();
    assert!(commands.len() >= 14 && h["exit_codes"].as_array().unwrap().len() == 6);
    let s = commands.iter().find(|c| c["command"] == "malote search").unwrap();
    assert!(!s["examples"].as_array().unwrap().is_empty() && s["json_output"].is_string());
    assert!(w.ok(&["help", "auth", "login"]).out.contains("2-Step Verification"));
    assert_eq!(w.run(&["help", "nope"]).code, 2);
    let r = w.run(&["serch", "--json"]);
    let e: Value = serde_json::from_str(&r.err).unwrap();
    assert!(r.code == 2 && e["error"]["message"].as_str().unwrap().contains("search"));
}
