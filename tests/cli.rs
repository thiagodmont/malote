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
const VAULT_PASSWORD: &str = "correct horse battery";

struct Mail {
    date: &'static str,
    labels: String,
    unread: bool,
    thread: i64,
    raw: Vec<u8>,
}

#[derive(Default)]
struct State {
    mail: BTreeMap<i64, Mail>, // by uid
    uid_shift: i64,
    drop: HashSet<i64>,
    commands: Vec<String>,
    gmail_query: String,
    login_reply: Option<&'static str>,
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
            if let Some(reply) = st.login_reply {
                write!(w, "{}\r\n", reply.replace("TAG", tag))?;
                return Ok(());
            }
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
            let which = |f: &dyn Fn(&Mail) -> bool| -> Vec<i64> { st.mail.iter().filter(|(_, m)| f(m)).map(|(u, _)| u + shift).collect() };
            let mut uids = match cmd.strip_prefix("UID SEARCH ").unwrap() {
                "FLAGGED" => which(&|m| m.labels.contains("Starred")),
                "UNSEEN" => which(&|m| m.unread),
                "ALL" => which(&|_| true),
                literal => {
                    assert!(literal.starts_with("CHARSET UTF-8 X-GM-RAW {"), "{literal}");
                    which(&|m| m.labels.contains("Inbox"))
                }
            };
            if let Some((_, n)) = cmd.split_once('{') {
                w.write_all(b"+ go ahead\r\n")?;
                let mut q = vec![0; n.trim_end_matches('}').parse().unwrap()];
                r.read_exact(&mut q)?;
                r.read_line(&mut String::new())?;
                let q = String::from_utf8(q).unwrap();
                if q != "in:inbox" {
                    st.gmail_query = q;
                    uids = vec![1 + shift];
                }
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
                    write!(o, "* 1 FETCH (X-GM-THRID {} X-GM-MSGID {id} X-GM-LABELS ({}) UID {uid} RFC822.SIZE {} INTERNALDATE \"{}\" FLAGS ({}))\r\n",
                        BASE + m.thread, m.labels, m.raw.len(), m.date, if m.unread { "" } else { "\\Seen" })?;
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
        std::fs::create_dir_all(dir.join("keychain")).unwrap();
        let mut mail = BTreeMap::new();
        let mut add = |uid, date, labels: &str, raw| mail.insert(uid, Mail { date, labels: labels.into(), unread: false, thread: 1, raw });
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

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_malote"));
        c.args(args)
            .env("MALOTE_DIR", self.dir.join("vault"))
            .env("MALOTE_TEST_SERVER", format!("127.0.0.1:{}", self.port))
            .env("MALOTE_TEST_KEYCHAIN", self.dir.join("keychain")) // never the real one
            .env_remove("MALOTE_APP_PASSWORD")
            .env_remove("MALOTE_VAULT_PASSWORD")
            .env_remove("MALOTE_NO_TOUCH_ID")
            .env_remove("MALOTE_TEST_SCREEN")
            .env("HOME", &self.dir)
            .env("MALOTE_TEST_TOUCHID", self.dir.join("no-touch-id"))
            .env("TZ", "America/New_York");
        c
    }
    fn finish(mut c: Command, input: &str) -> Run {
        use std::process::Stdio;
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes()); // it may exit without reading
        let o = child.wait_with_output().unwrap();
        Run {
            code: o.status.code().expect("crashed"),
            out: String::from_utf8(o.stdout).unwrap(),
            err: String::from_utf8(o.stderr).unwrap(),
        }
    }
    fn with(&self, password: &str, args: &[&str]) -> Run {
        let mut c = self.command(args);
        c.env("MALOTE_APP_PASSWORD", password).env("MALOTE_VAULT_PASSWORD", VAULT_PASSWORD);
        World::finish(c, "")
    }
    /// Without passwords in the environment, as on a Mac where the Keychain holds them.
    fn keychain(&self, args: &[&str], input: &str) -> Run {
        World::finish(self.command(args), input)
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
    /// Press keys in 'malote inbox' or 'malote favorite' and return the last screen. See src/screen.rs.
    fn screen(&self, args: &[&str], keys: &str) -> String {
        let mut c = self.command(args);
        c.env("MALOTE_APP_PASSWORD", PASSWORD).env("MALOTE_VAULT_PASSWORD", VAULT_PASSWORD).env("MALOTE_TEST_SCREEN", keys);
        let r = World::finish(c, "");
        assert_eq!(r.code, 0, "{keys}\n{}{}", r.out, r.err);
        r.out
    }
    fn deliver(&self, uid: i64, thread: i64, date: &'static str, labels: &str, unread: bool, raw: &str) {
        let labels = labels.split(' ').filter(|l| !l.is_empty()).map(|l| format!("\"\\\\{l}\"")).collect::<Vec<_>>().join(" ");
        self.s.lock().unwrap().mail.insert(uid, Mail { date, labels, unread, thread, raw: crlf(raw) });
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

/// Stands in for the Secure Enclave: it notes every touch, and refuses when told to. Its "locked" form
/// is only the digits swapped, enough to see that the key itself is not saved.
#[cfg(unix)]
fn fake_touch_id(w: &World) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let (f, d) = (w.dir.join("fake-touch-id"), w.dir.display());
    std::fs::write(&f, format!("#!/bin/sh\n\
        swap() {{ tr 0123456789abcdef fedcba9876543210; }}\n\
        case $1 in\n\
        available) [ ! -e '{d}/no-sensor' ] || {{ echo 'this Mac has no Secure Enclave'; exit 1; }} ;;\n\
        lock) swap ;;\n\
        open) echo touch >> '{d}/touches'; [ ! -e '{d}/refuse' ] || {{ echo 'Touch ID was cancelled'; exit 3; }}; swap ;;\n\
        esac\n")).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o700)).unwrap();
    f
}

#[cfg(unix)]
fn ok_after_touch(w: &World, run: &dyn Fn(&[&str], &str) -> Run) {
    std::fs::remove_file(w.dir.join("refuse")).unwrap();
    assert_eq!(run(&["search", "invoice"], "").code, 0);
}

fn copy_folder(from: &Path, to: &Path) {
    for f in all_files(from) {
        let to = to.join(f.strip_prefix(from).unwrap());
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(&f, to).unwrap();
    }
}

fn assert_private(f: &Path) {
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&f.metadata().unwrap().permissions()) & 0o777, 0o600, "{}", f.display());
}

fn all_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).unwrap().flatten().flat_map(|e| {
        let p = e.path();
        if p.is_dir() { all_files(&p) } else { vec![p] }
    }).collect()
}

fn flip_last_byte(f: &Path) {
    let mut b = std::fs::read(f).unwrap();
    *b.last_mut().unwrap() ^= 1;
    std::fs::write(f, b).unwrap();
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
        let text = String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).into_owned();
        assert!(!text.contains(PASSWORD) && !text.contains(VAULT_PASSWORD));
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

    let out = w.dir.join("plain");
    assert_eq!(w.ok(&["export", out.to_str().unwrap(), "--eml", "--json"]).json()["count"], 4);
    assert_eq!(w.run(&["export", out.to_str().unwrap(), "--eml"]).code, 1, "never overwrites");
    for (uid, m) in &w.s.lock().unwrap().mail {
        let f = find(&out, &format!("{}.eml", id(*uid))).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), m.raw, "saved mail must be byte for byte the same");
        assert_private(&f);
        assert_private(&find(&w.vault(), &format!("{}.mail", id(*uid))).unwrap());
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

/// Asking for a new app password when Gmail is only busy sends people the wrong way.
#[test]
fn the_inbox_follows_gmail() {
    let w = World::ready("inbox");
    let change = |uid: i64, labels: &str, unread: bool| {
        let mut s = w.s.lock().unwrap();
        let m = s.mail.get_mut(&uid).unwrap();
        (m.labels, m.unread) = (labels.into(), unread);
    };
    let now = || ["inbox", "starred", "unread", "work"].map(|l| w.ids(&[&format!("label:{l}")]));
    assert_eq!(now(), [vec![1], vec![], vec![], vec![1]]);
    let n = w.downloads();

    // Archived, starred, unread: a plain sync notices, without fetching anything.
    change(1, "Work", false);
    change(2, "\"\\\\Inbox\" \"\\\\Starred\"", true);
    change(4, "\"\\\\Inbox\"", true);
    w.ok(&["sync", "--gmail-query", "from:x"]);
    assert_eq!(now()[0], [1], "a limited sync looks at nothing else");
    w.ok(&["sync"]);
    let new = [vec![4, 2], vec![2], vec![4, 2], vec![1]];
    assert_eq!(now(), new);
    assert_eq!(w.downloads(), n, "nothing had to be fetched for this");
    w.ok(&["reindex"]);
    assert_eq!(now(), new, "the files know it too");
    w.ok(&["sync"]);
    assert_eq!(now(), new);

    // Mail deleted in Gmail is kept but leaves the inbox, also when Gmail renumbers the mailbox.
    w.s.lock().unwrap().mail.remove(&4);
    w.ok(&["sync"]);
    assert_eq!(now(), [vec![2], vec![2], vec![2], vec![1]]);
    w.s.lock().unwrap().mail.remove(&2);
    w.s.lock().unwrap().uid_shift = 100;
    w.ok(&["sync"]);
    assert_eq!(now(), [vec![], vec![], vec![], vec![1]]);
    assert_eq!(w.ids(&[]), [4, 3, 2, 1]);

    // New mail arrives with its state, also in a limited sync (the fake one finds uid 1).
    let limited = World::new("inbox-limited");
    limited.s.lock().unwrap().mail.get_mut(&1).unwrap().unread = true;
    limited.ok(&["auth", "login", "me@gmail.com"]);
    limited.ok(&["sync", "--gmail-query", "from:x"]);
    assert_eq!(limited.ids(&["label:unread label:inbox"]), [1]);
    w.s.lock().unwrap().mail.insert(5, Mail { date: "22-Dec-2026 10:00:00 +0000", labels: "\"\\\\Inbox\"".into(), unread: true, thread: 1, raw: b"Subject: new\r\n\r\nx".to_vec() });
    w.ok(&["sync"]);
    assert_eq!(now(), [vec![5], vec![], vec![5], vec![1]]);
}

/// An inbox to look at. Today is not known here, so all dates are old.
fn mailbox(name: &str) -> World {
    let w = World::new(name);
    w.s.lock().unwrap().mail.clear();
    let link = format!("https://click.example.com/{}", "x".repeat(80));
    w.deliver(1, 1, "01-Feb-2025 15:00:00 +0000", "Sent", false, "From: Me <me@gmail.com>\nTo: Ana <ana@x.com>\nSubject: Contract\n\nCan you send it?\n");
    w.deliver(2, 1, "02-Feb-2025 15:04:00 +0000", "Inbox Starred", false, &format!(
        "From: Ana <ana@x.com>\nTo: me@gmail.com, Bruno <b@x.com>\nSubject: Contract\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=B\n\n--B\n\nHere it is: <{link}>\n\n\n> Can you\n> send\n> it?\n--B\nContent-Type: application/pdf\nContent-Disposition: attachment; filename=\"contract.pdf\"\n\nPDF!\n--B--\n"));
    w.deliver(3, 3, "03-Feb-2025 15:00:00 +0000", "Inbox", true, "From: Evil\u{1b}[31m <e@x.com>\nSubject: \u{1b}]0;title\u{7} \u{202e}hidden \u{9b}2J\n\n\u{1b}[2Jbody \u{1b}[?1049l end\n");
    w.deliver(4, 4, "04-Feb-2025 15:00:00 +0000", "Inbox", true, &format!("From: 日本 <j@x.com>\nSubject: 👩‍💻 日本語\n\n{}", "A long line of text 日本語 👍🏽. ".repeat(200)));
    w.deliver(5, 5, "05-Feb-2025 15:00:00 +0000", "", false, "From: old@x.com\nSubject: archived\n\nx\n");
    w.ok(&["auth", "login", "me@gmail.com"]);
    w
}

#[test]
fn reading_mail_on_the_screen() {
    let w = mailbox("screen");
    let line = |screen: &str, n: usize| screen.lines().nth(n).unwrap_or_default().to_string();
    // It opens before there is any mail, and fills when the sync brings some.
    assert!(w.screen(&["inbox"], "90x20").contains("Checking Gmail"));
    let s = w.screen(&["inbox"], "90x20 sync");
    assert!(line(&s, 0).contains("[Inbox]") && line(&s, 0).contains("1 of 3 · synced just now"), "{s}");
    assert!(line(&s, 2).starts_with("▌ ● ☆ 日本") && line(&s, 2).ends_with("2/4/25"), "{s}");
    assert!(line(&s, 3).contains("● ☆ Evil") && line(&s, 3).contains("hidden"), "{s}");
    assert!(line(&s, 4).contains("  ★ me, Ana  2") && line(&s, 4).contains("Contract - Here it is") && line(&s, 4).contains("[1 file]"), "{s}");
    assert!(!s.contains("archived"));

    // An open email, next to the list or alone.
    for size in ["120x40", "60x40"] {
        let s = w.screen(&["inbox"], &format!("{size} down down enter"));
        for part in ["← back", "2 emails", "Contract  ★", "Ana <ana@x.com>", "to me, Bruno · Sun, Feb 2, 2025, 10:04 AM", "Files: contract.pdf (1 KB)",
                     "Here it is: [link: click.example.com]", "… 3 quoted lines", "Can you send it?"] {
            assert!(s.contains(part), "{part}\n{s}");
        }
        assert_eq!(s.contains("Evil"), size == "120x40", "{s}");
    }
    assert!(w.screen(&["inbox"], "120x40 down down enter t").contains("> send"));
    assert!(w.screen(&["inbox"], "120x40 down down enter left").contains("Contract - Here"));
    assert!(w.screen(&["inbox"], "120x40 enter n n p").contains("Evil[31m <e@x.com>"));
    let (top, end) = (w.screen(&["inbox"], "60x20 enter"), w.screen(&["inbox"], "60x20 enter end down"));
    assert!(top.contains("· 0%") && end.contains("· 100%") && !end.contains("j@x.com"), "{top}{end}");

    // Opening removes the dot here. Gmail still says unread, and so does the next sync.
    assert!(line(&w.screen(&["inbox"], "90x20 enter esc"), 2).starts_with("▌   ☆ 日本"));
    assert!(line(&w.screen(&["inbox"], "90x20 enter esc r sync"), 2).starts_with("▌ ● ☆ 日本"));
    assert_eq!(w.ids(&["label:unread"]), [4, 3]);

    // Mouse, the other view, and searching.
    assert!(w.screen(&["inbox"], "90x20 30,4").contains("contract.pdf"));
    assert!(w.screen(&["inbox"], "120x20 30,4 60,2").contains("Contract - Here"));
    for (args, keys) in [("inbox", "tab"), ("inbox", "12,0"), ("favorite", ""), ("starred", "tab tab")] {
        let s = w.screen(&[args], &format!("90x20 {keys}"));
        assert!(line(&s, 0).contains("[Favorites]") && line(&s, 0).contains("1 of 1") && line(&s, 2).contains("Contract"), "{s}");
    }
    let s = w.screen(&["inbox"], "90x20 / from:evil enter");
    assert!(line(&s, 0).contains("1 of 1 for \"from:evil\"") && line(&s, 2).contains("Evil"), "{s}");
    assert!(w.screen(&["inbox", "from:ana"], "90x20").contains("1 of 1 for"));
    assert!(w.screen(&["inbox"], "90x20 / nothing enter").contains("Nothing matches"));
    assert!(w.screen(&["inbox"], "90x20 / nothing enter esc").contains("1 of 3"));
    let s = w.screen(&["inbox"], "90x20 / color:red enter");
    assert!(line(&s, 0).contains("1 of 3") && line(&s, 19).contains("color"), "a mistake is explained: {s}");

    // Files, and Gmail's own page.
    assert!(w.screen(&["inbox"], "120x40 down down enter a").contains("Saved 1 file in"));
    let file = w.dir.join("contract.pdf");
    assert_eq!(std::fs::read(&file).unwrap(), b"PDF!");
    #[cfg(target_os = "macos")]
    assert!(Command::new("/usr/bin/xattr").args(["-p", "com.apple.quarantine"]).arg(&file).output().unwrap().status.success());
    assert!(w.screen(&["inbox"], "150x20 down down o").contains(&format!("authuser=me@gmail.com#all/{:x}", BASE + 1)));

    // Any size works, and no control character ever comes through.
    let mut sizes = String::from("90x20");
    for width in (0..130).step_by(3) {
        sizes += &format!(" {width}x{} down", 1 + width * 7 % 31);
    }
    for keys in ["enter", "end enter t end", "tab enter", "?", "/ x"] {
        let s = w.screen(&["inbox"], &sizes.replacen(' ', &format!(" {keys} "), 1));
        assert!(!s.chars().any(|c| c != '\n' && (c.is_control() || c == '\u{202e}')), "{s:?}");
    }
}

#[test]
fn the_screen_works_without_gmail() {
    let w = mailbox("offline");
    w.ok(&["sync"]);
    let old = w.vault().join("sync.json");
    std::fs::write(&old, std::fs::read_to_string(&old).unwrap().replace("\"last_complete\": 1", "\"last_complete\": ")).unwrap();
    w.s.lock().unwrap().login_reply = Some("TAG NO [UNAVAILABLE] Temporary System Error");
    let s = w.screen(&["inbox"], "120x20 sync");
    assert!(s.contains("1 of 3") && s.contains("days") && s.contains("Could not check Gmail: ") && s.contains("Temporary"), "{s}");
    w.s.lock().unwrap().login_reply = None;

    // What changes in Gmail shows up without losing the place.
    let s = w.screen(&["inbox"], "120x20 sync down");
    assert!(s.lines().nth(3).unwrap().starts_with("▌ ● ☆ Evil"), "{s}");
    w.deliver(6, 6, "06-Feb-2025 15:00:00 +0000", "Inbox", true, "From: new@x.com\nSubject: just arrived\n\nx\n");
    let s = w.screen(&["inbox"], "120x20 down r sync");
    assert!(s.contains("2 of 4") || s.contains("3 of 4"), "{s}");
    assert!(s.lines().find(|l| l.starts_with('▌')).unwrap().contains("Evil") && s.contains("just arrived"), "{s}");
}

#[test]
fn scripts_get_a_list_of_the_inbox() {
    let w = mailbox("list");
    w.ok(&["sync"]);
    let ids = |args: &[&str]| -> Vec<i64> {
        w.ok(&[args, &["--json"]].concat()).json()["messages"].as_array().unwrap().iter()
            .map(|m| m["id"].as_str().unwrap().parse::<i64>().unwrap() - BASE).collect()
    };
    assert_eq!(ids(&["inbox"]), [4, 3, 2]);
    assert_eq!(ids(&["inbox", "from:evil OR from:ana"]), [3, 2]);
    assert_eq!(ids(&["inbox", "-label:unread"]), [2]);
    assert_eq!(ids(&["inbox", "--limit", "1", "--offset", "1"]), [3]);
    assert_eq!(ids(&["favorite"]), [2]);
    // Not a terminal, so it does not wait for keys even without --json, and does not use the network.
    let n = w.s.lock().unwrap().commands.len();
    assert_eq!(w.ok(&["inbox"]).out.lines().count(), 3);
    assert_eq!(w.s.lock().unwrap().commands.len(), n);
    assert_eq!(w.run(&["inbox", "a) OR (b"]).code, 2);
}

#[test]
fn only_a_refused_password_is_a_password_problem() {
    let w = World::new("refused");
    for (reply, code, says) in [
        ("TAG NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)", 3, "apppasswords"),
        ("TAG NO [ALERT] Application-specific password required", 3, "apppasswords"),
        ("TAG NO [UNAVAILABLE] Temporary System Error", 1, "Temporary System Error"),
        ("TAG NO [ALERT] Too many simultaneous connections. (Failure)", 1, "Too many"),
        ("* BYE Account exceeded command or bandwidth limits", 1, "bandwidth limits"),
    ] {
        w.s.lock().unwrap().login_reply = Some(reply);
        let r = w.run(&["auth", "login", "me@gmail.com"]);
        assert!(r.code == code && r.err.contains(says), "{reply}: {} {}", r.code, r.err);
        assert_eq!(r.err.contains("apppasswords"), code == 3, "{}", r.err);
    }
}

/// This once stopped every later sync: the message was saved, then crashed the program each time.
#[test]
fn a_hostile_message_does_not_stop_sync() {
    let w = World::new("hostile");
    w.s.lock().unwrap().mail.get_mut(&4).unwrap().raw =
        format!("Subject: bomb\r\n{}x", "Content-Type: message/rfc822\r\n\r\n".repeat(200_000)).into_bytes();
    w.ok(&["auth", "login", "me@gmail.com"]);
    assert_eq!(w.ok(&["sync", "--json"]).json()["saved"], 4);
    assert_eq!(w.ok(&["reindex", "--json"]).json()["count"], 4);
    assert_eq!(w.ids(&["subject:bomb"]), [4]);
}

#[test]
fn nothing_readable_is_left_on_disk() {
    let w = World::ready("sealed");
    let copy = w.dir.join("usb");
    std::fs::create_dir(&copy).unwrap(); // made by someone else, so readable by others
    w.ok(&["backup", copy.to_str().unwrap()]);
    let mut seen = 0;
    for f in all_files(&w.vault()).into_iter().chain(all_files(&copy)) {
        let bytes = std::fs::read(&f).unwrap().to_ascii_lowercase();
        for secret in ["invoice", "amazon", "dollars", "evil.pdf", "ueri", "inbox", "work", "mundo", "joao", "noreply", "sqlite", PASSWORD, "correct horse"] {
            assert!(!bytes.windows(secret.len()).any(|b| b == secret.as_bytes()), "{secret} is readable in {}", f.display());
        }
        assert_private(&f);
        seen += 1;
    }
    assert!(seen >= 20, "only {seen} files");
    let out = w.dir.join("private.mbox");
    w.ok(&["export", out.to_str().unwrap()]);
    assert_private(&out);
}

#[test]
fn the_vault_opens_only_with_its_password() {
    let w = World::new("password");
    let login = ["auth", "login", "me@gmail.com", "--password-stdin"];
    let r = w.keychain(&login, &format!("{PASSWORD}\nshort\n"));
    assert!(r.code == 2 && r.err.contains("10 characters") && !w.vault().join("vault.json").exists());
    assert_eq!(w.keychain(&login, &format!("{PASSWORD}\n{VAULT_PASSWORD}\n")).code, 0);
    assert_eq!(w.keychain(&["sync"], "").code, 0);
    let copy = w.dir.join("usb");
    let c = copy.to_str().unwrap();
    assert_eq!(w.keychain(&["backup", c], "").code, 0);

    let r = w.keychain(&["vault", "lock"], "");
    assert!(r.code == 0 && w.keychain(&["auth", "status", "--json"], "").json()["vault_key_in"] == "locked");
    for args in [vec!["search", "invoice"], vec!["sync"], vec!["reindex"], vec!["backup", c], vec!["query", "SELECT 1"]] {
        let r = w.keychain(&args, "");
        assert!(r.code == 3 && r.err.contains("vault unlock") && r.out.is_empty(), "{args:?} {} {}", r.code, r.err);
    }
    let unlock = ["vault", "unlock", "--password-stdin"];
    let r = w.keychain(&unlock, "correct horse batterY\n");
    assert!(r.code == 3 && r.err.contains("not the password"));
    assert_eq!(w.keychain(&["search", "invoice"], "").code, 3);
    assert_eq!(w.keychain(&unlock, &format!("{VAULT_PASSWORD}\n")).code, 0);
    assert_eq!(w.keychain(&["search", "invoice"], "").code, 0);

    // A new password. The mail files do not change, and a backup follows at its next run.
    let mail = find(&w.vault(), &format!("{}.mail", id(1))).unwrap();
    let before = std::fs::read(&mail).unwrap();
    assert_eq!(w.keychain(&["vault", "password", "--password-stdin"], "a much newer one\n").code, 0);
    assert_eq!(std::fs::read(&mail).unwrap(), before);
    assert_eq!(w.keychain(&["search", "invoice"], "").code, 0);
    assert_eq!(w.keychain(&unlock, &format!("{VAULT_PASSWORD}\n")).code, 3);

    // The backup on another computer: an empty Keychain and no Google.
    let other = |args: &[&str], input: &str| {
        let mut cmd = w.command(&[&["--vault", c], args].concat());
        let k = w.dir.join("other-keychain");
        std::fs::create_dir_all(&k).unwrap();
        World::finish({ cmd.env("MALOTE_TEST_KEYCHAIN", k); cmd }, input)
    };
    assert_eq!(other(&["search", "invoice"], "").code, 3);
    assert_eq!(other(&unlock, "a much newer one\n").code, 3, "this copy still has the old password");
    assert_eq!(w.keychain(&["backup", c], "").code, 0);
    assert_eq!(other(&unlock, &format!("{VAULT_PASSWORD}\n")).code, 3);
    assert_eq!(other(&unlock, "a much newer one\n").code, 0);
    assert!(other(&["search", "invoice"], "").out.contains("Your invoice"));
}

#[cfg(unix)]
#[test]
fn touch_id_guards_the_key() {
    let w = World::new("touch");
    let helper = fake_touch_id(&w);
    let run = |args: &[&str], input: &str| {
        let mut c = w.command(args);
        c.env("MALOTE_TEST_TOUCHID", &helper);
        World::finish(c, input)
    };
    let ok = |args: &[&str]| { let r = run(args, ""); assert_eq!(r.code, 0, "{args:?} {}", r.err); r };
    let touches = || std::fs::read_to_string(w.dir.join("touches")).unwrap_or_default().lines().count();
    let keychain = w.dir.join("keychain");
    let entry = |kind: &str| all_files(&keychain).into_iter().find(|f| f.file_name().unwrap().to_str().unwrap().starts_with(kind));
    let session = "malote vault session";
    let status = || ok(&["status", "--json"]).json()["vault_key_in"].as_str().unwrap().to_string();

    assert_eq!(run(&["auth", "login", "me@gmail.com", "--password-stdin"], &format!("{PASSWORD}\n{VAULT_PASSWORD}\n")).code, 0);
    ok(&["sync"]);
    let secret = std::fs::read_to_string(entry("malote vault key").unwrap()).unwrap();
    assert_eq!(secret.len(), 64);

    // A Mac that cannot do it, or a refused touch, changes nothing.
    std::fs::write(w.dir.join("no-sensor"), "").unwrap();
    assert_eq!(run(&["vault", "touch-id", "on"], "").code, 1);
    std::fs::remove_file(w.dir.join("no-sensor")).unwrap();
    std::fs::write(w.dir.join("refuse"), "").unwrap();
    assert_eq!(run(&["vault", "touch-id", "on"], "").code, 3);
    assert_eq!(status(), "macOS Keychain");
    std::fs::remove_file(w.dir.join("refuse")).unwrap();

    ok(&["vault", "touch-id", "on"]);
    assert!(status() == "Touch ID" && !std::fs::read_to_string(entry("malote vault key").unwrap()).unwrap().contains(&secret));

    // One touch is enough for a while. Locking ends that, and then nothing works without a new one.
    let before = touches();
    for _ in 0..3 { ok(&["search", "invoice"]); }
    assert_eq!(touches(), before);
    ok(&["vault", "lock"]);
    assert!(entry(session).is_none() && !all_files(&keychain).iter().any(|f| std::fs::read_to_string(f).unwrap().contains(&secret)));
    std::fs::write(w.dir.join("refuse"), "").unwrap();
    for args in [vec!["search", "invoice"], vec!["show", &id(1)], vec!["sync"], vec!["query", "SELECT 1"], vec!["export", "x.mbox"],
                 vec!["vault", "password", "--password-stdin"]] {
        let r = run(&args, "another password\n");
        assert!(r.code == 3 && r.out.is_empty() && r.err.contains("cancelled"), "{args:?} {} {}", r.code, r.err);
    }
    std::fs::remove_file(w.dir.join("refuse")).unwrap();
    let before = touches();
    assert!(ok(&["search", "invoice"]).out.contains("Your invoice"));
    ok(&["search", "invoice"]);
    assert_eq!(touches(), before + 1);

    // What would outlast those minutes needs a new touch, even now.
    std::fs::write(w.dir.join("refuse"), "").unwrap();
    assert_eq!(run(&["vault", "password", "--password-stdin"], "another password\n").code, 3);
    ok_after_touch(&w, &run);
    std::fs::write(w.dir.join("refuse"), "").unwrap();
    assert_eq!(run(&["vault", "touch-id", "off"], "").code, 2, "refused, and no terminal for the password");
    assert_eq!(status(), "Touch ID");
    ok_after_touch(&w, &run);

    // An old session, or one from a clock that was changed, does not count.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    for until in [0, now - 1, now + 3600] {
        std::fs::write(entry(session).unwrap(), format!("{until} {secret}")).unwrap();
        let before = touches();
        ok(&["search", "invoice"]);
        assert_eq!(touches(), before + 1, "until {until}");
    }

    // The daily sync never shows a window, and says why it did nothing.
    ok(&["vault", "lock"]);
    let before = touches();
    let mut c = w.command(&["sync"]);
    c.env("MALOTE_TEST_TOUCHID", &helper).env("MALOTE_NO_TOUCH_ID", "1");
    assert_eq!(World::finish(c, "").code, 3);
    let s = ok(&["status", "--json"]).json();
    assert!(touches() == before && s["last_result"] == "failed" && s["last_error"]["code"] == "auth", "{s}");

    // The password still opens it, keeps the mode, and is all a backup needs on another computer.
    assert_eq!(run(&["vault", "unlock", "--password-stdin"], "wrong password\n").code, 3);
    assert_eq!(run(&["vault", "unlock", "--password-stdin"], &format!("{VAULT_PASSWORD}\n")).code, 0);
    assert!(status() == "Touch ID" && touches() == before);
    let copy = w.dir.join("usb");
    ok(&["backup", copy.to_str().unwrap()]);
    assert!(!std::fs::read_to_string(copy.join("vault.json")).unwrap().contains("touch"));
    let other = w.dir.join("other-keychain");
    std::fs::create_dir(&other).unwrap();
    for (args, input) in [(vec!["vault", "unlock", "--password-stdin"], VAULT_PASSWORD), (vec!["search", "invoice"], "")] {
        let mut c = w.command(&[&["--vault", copy.to_str().unwrap()], &args[..]].concat());
        c.env("MALOTE_TEST_KEYCHAIN", &other);
        assert_eq!(World::finish(c, input).code, 0, "{args:?}");
    }

    // Off again, also without a sensor.
    ok(&["vault", "lock"]);
    std::fs::write(w.dir.join("refuse"), "").unwrap();
    assert_eq!(run(&["vault", "touch-id", "off"], "").code, 2, "it asks for the password, and there is no terminal");
    assert_eq!(run(&["vault", "touch-id", "off", "--password-stdin"], "wrong password\n").code, 3);
    assert_eq!(status(), "Touch ID");
    assert_eq!(run(&["vault", "touch-id", "off", "--password-stdin"], &format!("{VAULT_PASSWORD}\n")).code, 0);
    assert!(status() == "macOS Keychain" && entry(session).is_none());
    ok(&["search", "invoice"]);
}

#[test]
fn status_tells_the_truth_about_the_last_sync() {
    let w = World::new("status");
    assert_eq!(w.run(&["status"]).code, 3);
    w.ok(&["auth", "login", "me@gmail.com"]);
    let status = || w.ok(&["status", "--json"]).json();
    let s = status();
    assert!(s["last_complete_sync"].is_null() && s["last_result"].is_null() && s["messages"].is_null(), "{s}");
    w.ok(&["sync", "--gmail-query", "from:joão"]);
    assert!(status()["last_complete_sync"].is_null(), "a limited sync is not a full one");

    w.ok(&["sync"]);
    let good = status();
    assert!(good["last_result"] == "complete" && good["messages"] == 4 && good["last_complete_sync"].as_str().unwrap().ends_with('Z'));

    // Later problems show, and the last good sync stays.
    w.s.lock().unwrap().login_reply = Some("TAG NO [UNAVAILABLE] Temporary System Error");
    assert_eq!(w.run(&["sync"]).code, 1);
    let s = status();
    assert!(s["last_result"] == "failed" && s["last_error"]["message"].as_str().unwrap().contains("Temporary"));
    assert_eq!(s["last_complete_sync"], good["last_complete_sync"]);
    assert!(w.ok(&["status"]).out.contains("Temporary System Error"));
    w.s.lock().unwrap().login_reply = None;
    w.s.lock().unwrap().mail.insert(5, Mail { date: "22-Dec-2026 10:00:00 +0000", labels: "".into(), unread: false, thread: 1, raw: b"Subject: new\r\n\r\nx".to_vec() });
    w.s.lock().unwrap().drop.insert(5);
    assert_eq!(w.run(&["sync"]).code, 5);
    let s = status();
    assert!(s["last_result"] == "incomplete" && s["last_error"].is_null() && s["last_complete_sync"] == good["last_complete_sync"]);

    // It needs no key, and survives a rebuilt index, a backup and damage.
    let r = w.keychain(&["status", "--json"], "");
    assert!(r.code == 0 && r.json()["vault_key_in"] == "locked" && r.json()["messages"] == 4);
    w.ok(&["reindex"]);
    assert_eq!(status()["last_complete_sync"], good["last_complete_sync"]);
    let copy = w.dir.join("usb");
    w.ok(&["backup", copy.to_str().unwrap()]);
    assert_eq!(w.ok(&["--vault", copy.to_str().unwrap(), "status", "--json"]).json()["messages"], 4);
    for bad in ["", "[1]", "{\"last_complete\": \"x\", \"messages\": {}}"] {
        std::fs::write(w.vault().join("sync.json"), bad).unwrap();
        assert!(status()["last_complete_sync"].is_null());
    }
}

/// tests/vault-0.1.0 was made by the released 0.1.0. Every later version must open it as it is.
#[test]
fn a_vault_from_0_1_0_still_works() {
    let w = World::new("upgrade");
    copy_folder(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vault-0.1.0"), &w.vault());
    assert!(w.ok(&["status"]).out.contains("not known yet"));
    assert_eq!(w.ids(&["invoice label:work"]), [1]);
    assert_eq!(w.ids(&["ola mundo"]), [2]);
    assert_eq!(w.ok(&["sync", "--json"]).json()["saved"], 2, "only what is new");
    assert_eq!(w.ids(&[]), [4, 3, 2, 1]);
    assert_eq!(w.ok(&["reindex", "--json"]).json()["count"], 4);
}

#[test]
fn the_mail_can_live_on_another_drive() {
    let w = World::ready("drive");
    let free = |args: &[&str], keys: Option<&str>| {
        let mut c = w.command(args);
        c.env_remove("MALOTE_DIR").env("MALOTE_APP_PASSWORD", PASSWORD).env("MALOTE_VAULT_PASSWORD", VAULT_PASSWORD);
        if let Some(k) = keys {
            c.env("MALOTE_TEST_SCREEN", k);
        }
        World::finish(c, "")
    };
    let run = |args: &[&str]| free(args, None);
    let used = || run(&["status", "--json"]).json()["vault"].as_str().unwrap().to_string();
    // The usual place is ~/malote, and HOME is w.dir here.
    std::fs::rename(w.vault(), w.dir.join("malote")).unwrap();
    assert!(used().ends_with("/malote"));
    let drive = w.dir.join("T7");
    let mail = drive.join("mail");
    let to = mail.to_str().unwrap();

    // Nothing changes when the move cannot work.
    assert_eq!(run(&["vault", "move", to]).code, 4, "the drive is not connected");
    std::fs::create_dir_all(&mail).unwrap();
    let r = run(&["config", "set", "storage_dir", to]);
    assert!(r.code == 2 && r.err.contains("vault move"), "{}", r.err);
    std::fs::write(mail.join("photo.jpg"), "x").unwrap();
    let r = run(&["vault", "move", to]);
    assert!(r.code == 2 && r.err.contains("holds other files"), "{}", r.err);
    assert_eq!(run(&["config", "set", "storage_dir", to]).code, 2);
    std::fs::remove_file(mail.join("photo.jpg")).unwrap();
    assert!(used().ends_with("/malote"));

    // One command, and everything uses the new folder from then on.
    let r = run(&["vault", "move", to, "--json"]);
    assert!(r.code == 0 && r.json()["copied"] == 4, "{}{}", r.out, r.err);
    assert!(used().ends_with("/T7/mail"));
    std::fs::remove_dir_all(w.dir.join("malote")).unwrap();
    assert_eq!(run(&["search", "", "--json"]).json()["count"], 4);
    w.deliver(5, 5, "22-Dec-2026 10:00:00 +0000", "Inbox", true, "Subject: new\n\nx\n");
    assert_eq!(run(&["sync", "--json"]).json()["saved"], 1);
    assert!(find(&mail, &format!("{}.mail", id(5))).is_some());
    assert!(free(&["inbox"], Some("90x20 sync")).out.contains("1 of 2"));

    // A drive that is away is not a new user: nothing asks to log in or starts another vault.
    let away = w.dir.join("unplugged");
    std::fs::rename(&drive, &away).unwrap();
    for args in [&["sync"][..], &["search", "x"], &["status"], &["inbox"], &["auth", "login", "me@gmail.com"], &["reindex"], &["vault", "move", "/tmp/x"]] {
        let r = run(args);
        assert!(r.code == 4 && r.err.contains("Connect the drive"), "{args:?} {}", r.err);
    }
    assert!(!w.dir.join("malote").exists() && !drive.exists());
    let r = run(&["config"]);
    assert!(r.code == 0 && r.out.contains("/T7/mail") && r.out.contains("is the drive connected?"), "{}", r.out);
    assert_eq!(run(&["fields"]).code + run(&["schema"]).code + run(&["help"]).code, 0);
    std::fs::rename(&away, &drive).unwrap();
    assert_eq!(run(&["stats", "--json"]).json()["count"], 5);

    let c = run(&["config", "--json"]).json();
    assert!(c["storage_dir"]["from"] == "config" && c["storage_dir"]["exists"] == true, "{c}");
    assert_eq!(w.ok(&["configs", "--json"]).json()["storage_dir"]["from"], "environment");
    // A flag and MALOTE_DIR win, and a vault can be used where it is.
    let copy = w.dir.join("copy");
    assert_eq!(run(&["backup", copy.to_str().unwrap()]).code, 0);
    assert!(run(&["status", "--json", "--vault", copy.to_str().unwrap()]).out.contains("/copy"));
    assert_eq!(w.run(&["status"]).code, 3, "MALOTE_DIR is an empty folder");
    let r = w.run(&["config", "set", "storage_dir", copy.to_str().unwrap()]);
    assert!(r.code == 0 && r.err.contains("MALOTE_DIR is set"), "{}", r.err);
    assert!(used().ends_with("/copy"));

    // A damaged setting stops everything, and can be replaced.
    let file = w.dir.join(".config/malote/settings.json");
    for bad in ["", "{}", "{\"storage_dir\": \"mail\"}"] {
        std::fs::write(&file, bad).unwrap();
        let r = run(&["sync"]);
        assert!(r.code == 1 && r.err.contains("settings.json is damaged"), "{}", r.err);
    }
    assert_eq!(run(&["config", "set", "storage_dir", to]).code, 0);
    assert!(used().ends_with("/T7/mail"));
}

#[test]
fn a_new_user_can_start_on_another_drive() {
    let w = World::new("drive-first");
    let run = |args: &[&str]| {
        let mut c = w.command(args);
        c.env_remove("MALOTE_DIR").env("MALOTE_APP_PASSWORD", PASSWORD).env("MALOTE_VAULT_PASSWORD", VAULT_PASSWORD);
        World::finish(c, "")
    };
    let r = run(&["config", "set", "storage_dir", w.dir.join("mail").to_str().unwrap()]);
    assert!(r.code == 0 && r.out.contains("auth login"), "{}{}", r.out, r.err);
    assert_eq!(run(&["auth", "login", "me@gmail.com"]).code, 0);
    assert_eq!(run(&["sync"]).code, 0);
    assert!(w.dir.join("mail/vault.json").exists() && !w.dir.join("malote").exists());
}

#[test]
fn damaged_files_are_reported_and_downloaded_again() {
    let w = World::ready("damaged");
    let mail = |n| find(&w.vault(), &format!("{}.mail", id(n))).unwrap();
    flip_last_byte(&mail(1));
    std::fs::copy(mail(3), mail(4)).unwrap(); // one message pretending to be another
    let files = w.dir.join("files");
    let r = w.run(&["show", &id(1), "--save-attachments", files.to_str().unwrap()]);
    assert!(r.code == 1 && r.err.contains("damaged") && !files.exists());
    let out = w.dir.join("o.mbox");
    let r = w.run(&["export", out.to_str().unwrap(), "--json"]);
    assert!(r.code == 1 && r.json()["count"] == 2 && r.json()["skipped"] == 2, "{}{}", r.out, r.err);
    let r = w.run(&["reindex", "--json"]);
    assert!(r.code == 1 && r.json()["count"] == 2 && r.json()["damaged"].as_array().unwrap().len() == 2);
    assert_eq!(w.ids(&[]), [3, 2]);
    assert_eq!(w.ok(&["sync", "--json"]).json()["saved"], 2);
    assert_eq!(w.ids(&["invoice"]), [1]);
    assert_eq!(w.ok(&["reindex", "--json"]).json()["count"], 4);

    // Labels that were changed on disk are not believed, and come back from Gmail.
    flip_last_byte(&mail(1).with_extension("meta"));
    w.ok(&["reindex"]);
    assert!(w.ids(&["label:work"]).is_empty());
    w.ok(&["sync"]);
    assert_eq!(w.ids(&["label:work"]), [1]);

    std::fs::write(w.vault().join("vault.db"), "not a database, but long enough to be read as one".repeat(100)).unwrap();
    let r = w.run(&["search", "invoice"]);
    assert!(r.code == 1 && r.err.contains("malote reindex"), "{}", r.err);
    w.ok(&["reindex"]);
    assert_eq!(w.ids(&["invoice"]), [1]);
}

/// vault.json holds the only copy of the locked key, so nothing may write a new one over it.
#[test]
fn the_key_is_never_overwritten() {
    let w = World::ready("key");
    let file = w.vault().join("vault.json");
    let good = std::fs::read(&file).unwrap();
    for bad in ["", "{}", "{\"account\": \"me@gmail.com\"}", "{\"format\": 2}"] {
        std::fs::write(&file, bad).unwrap();
        for args in [vec!["auth", "login", "me@gmail.com"], vec!["sync"], vec!["search", "x"], vec!["vault", "password", "--password-stdin"]] {
            assert_eq!(w.run(&args).code, 1, "{bad} {args:?}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bad);
    }
    std::fs::remove_file(&file).unwrap();
    let r = w.run(&["auth", "login", "me@gmail.com"]);
    assert!(r.code == 1 && r.err.contains("vault.json is missing") && !file.exists());
    std::fs::write(&file, good).unwrap();
    assert_eq!(w.ids(&["invoice"]), [1]);

    // Another vault of the same person has another key, so the two are never mixed.
    let second = w.dir.join("second");
    let s = second.to_str().unwrap();
    w.ok(&["--vault", s, "auth", "login", "me@gmail.com"]);
    let before = std::fs::read(second.join("vault.json")).unwrap();
    let r = w.run(&["backup", s]);
    assert!(r.code == 2 && r.err.contains("different vault"), "{}", r.err);
    assert_eq!(std::fs::read(second.join("vault.json")).unwrap(), before);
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
        &format!("-- SELECT\nVACUUM INTO '{path}'"), "SELECT load_extension('x')", "SELECT sqlcipher_export('main')", "SELECT sqlcipher_export('e')", "PRAGMA rekey='x'", "SELECT nope", "", "SELECT",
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
    std::fs::remove_file(find(&copy, &format!("{}.meta", id(1))).unwrap()).unwrap();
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
