//! A deliberately tiny IMAP client.
//!
//! It can send exactly these commands: LOGIN, LIST, EXAMINE, UID SEARCH, UID FETCH and LOGOUT.
//! EXAMINE opens a mailbox read-only and BODY.PEEK does not mark mail as read, so there is no
//! code here that can change, move, send or delete anything in the mailbox.

use crate::error::{failed, Error, Kind, Result};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "imap.gmail.com";
const PORT: u16 = 993;
const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_LINE: u64 = 64 << 20;
const MAX_LITERAL: usize = 256 << 20;
const MAX_DEPTH: usize = 16;

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

/// A parsed piece of a server response.
#[derive(Debug, PartialEq)]
pub enum Value {
    Atom(String),
    Str(Vec<u8>),
    List(Vec<Value>),
}

impl Value {
    fn text(&self) -> String {
        match self {
            Value::Atom(s) => s.clone(),
            Value::Str(b) => String::from_utf8_lossy(b).into_owned(),
            Value::List(_) => String::new(),
        }
    }
    fn number(&self) -> Option<i64> {
        self.text().parse().ok()
    }
}

/// Raw response: text, optionally followed by a literal (exact bytes), and so on.
enum Piece {
    Text(Vec<u8>),
    Literal(Vec<u8>),
}

/// Gmail has no label for unread mail in IMAP. malote saves it as one, like Gmail's own API does.
pub const UNREAD: &str = "Unread";

/// What Gmail tells us about a message besides its content.
#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    pub id: i64,
    pub thread_id: Option<i64>,
    pub uid: i64,
    pub size: i64,
    pub date: i64,
    pub labels: Vec<String>,
}

pub struct Client {
    io: BufReader<Box<dyn Stream>>,
    tag: u32,
}

fn tcp(host: &str, port: u16) -> Result<TcpStream> {
    let mut last = failed(format!("cannot find {host}"));
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| failed(format!("cannot look up {host}: {e}. Are you online?")))?;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(20)) {
            Ok(s) => {
                s.set_read_timeout(Some(TIMEOUT))?;
                s.set_write_timeout(Some(TIMEOUT))?;
                return Ok(s);
            }
            Err(e) => last = failed(format!("cannot connect to {host}: {e}")),
        }
    }
    Err(last)
}

/// Wrap a connection in TLS. The server must prove it is `name` with a trusted certificate.
fn tls(tcp: TcpStream, name: &'static str) -> Result<impl Stream> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| failed(e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let server = name.try_into().map_err(|_| failed("bad server name"))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), server)
        .map_err(|e| failed(e.to_string()))?;
    let mut stream = rustls::StreamOwned::new(conn, tcp);
    // Finish the handshake now, so a bad certificate fails before anything is sent.
    while stream.conn.is_handshaking() {
        stream
            .conn
            .complete_io(&mut stream.sock)
            .map_err(|e| failed(format!("secure connection to {name} failed: {e}")))?;
    }
    Ok(stream)
}

fn open_stream() -> Result<Box<dyn Stream>> {
    // Tests talk to a fake server on this machine. Release builds do not contain this code.
    #[cfg(debug_assertions)]
    if let Ok(addr) = std::env::var("MALOTE_TEST_SERVER") {
        let addr: std::net::SocketAddr = addr.parse().map_err(|_| failed("bad test address"))?;
        assert!(addr.ip().is_loopback());
        return Ok(Box::new(TcpStream::connect(addr)?));
    }
    Ok(Box::new(tls(tcp(HOST, PORT)?, HOST)?))
}

fn quote(s: &str) -> Result<String> {
    if !s.is_ascii() || s.chars().any(|c| c.is_control()) {
        return Err(Error::new(Kind::Auth, "the address and app password must be plain ASCII"));
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

impl Client {
    pub fn login(user: &str, password: &str) -> Result<Client> {
        let mut c = Client { io: BufReader::new(open_stream()?), tag: 0 };
        if let Some(Piece::Text(t)) = c.read_response()?.first() {
            if t.starts_with(b"* BYE") {
                return Err(hung_up(&t[5..]));
            }
        }
        let cmd = format!("LOGIN {} {}", quote(user)?, quote(password)?);
        c.command(&cmd, None).map_err(|e| {
            if refused_password(&e.message) {
                Error::new(
                    Kind::Auth,
                    format!(
                        "{}\nCheck the address, and use an app password, not your normal one. \
                         App passwords stop working when you change your Google password: create \
                         a new one at https://myaccount.google.com/apppasswords and run \
                         'malote auth login'.",
                        e.message
                    ),
                )
            } else {
                e
            }
        })?;
        Ok(c)
    }

    pub fn logout(mut self) {
        let _ = self.command("LOGOUT", None);
    }

    /// Open All Mail read-only and return its UIDVALIDITY. The folder is found by its \All
    /// flag because its name is translated ("Todos os e-mails", "Tous les messages"...).
    pub fn open_all_mail(&mut self) -> Result<i64> {
        for line in self.command("LIST \"\" \"*\"", None)? {
            let v = parse(line)?;
            let [Value::Atom(kind), Value::List(flags), _, name] = v.as_slice() else { continue };
            if !kind.eq_ignore_ascii_case("LIST")
                || !flags.iter().any(|f| f.text().eq_ignore_ascii_case("\\All"))
            {
                continue;
            }
            let cmd = format!("EXAMINE {}", quote(&name.text())?);
            for line in self.command(&cmd, None)? {
                if let Some(Piece::Text(t)) = line.first() {
                    let t = String::from_utf8_lossy(t);
                    if let Some((_, rest)) = t.split_once("[UIDVALIDITY ") {
                        if let Some(n) = rest.split(']').next().and_then(|n| n.parse().ok()) {
                            return Ok(n);
                        }
                    }
                }
            }
            return Err(failed("Gmail did not report UIDVALIDITY"));
        }
        Err(failed(
            "All Mail is hidden from mail apps. In Gmail open Settings > Labels and tick \
             'Show in IMAP' next to All Mail.",
        ))
    }

    /// UIDs of all messages, or of those matching a Gmail search.
    pub fn search(&mut self, gmail_query: Option<&str>) -> Result<Vec<i64>> {
        let lines = match gmail_query {
            None => self.command("UID SEARCH ALL", None)?,
            Some(q) => {
                self.command("UID SEARCH CHARSET UTF-8 X-GM-RAW", Some(q.as_bytes()))?
            }
        };
        uids(lines)
    }

    /// Which messages are in the inbox, starred and unread now, by label. These searches change nothing.
    pub fn search_state(&mut self) -> Result<[(&'static str, HashSet<i64>); 3]> {
        let inbox = self.search(Some("in:inbox"))?.into_iter().collect();
        let [starred, unread] = ["FLAGGED", "UNSEEN"].map(|k| self.command(&format!("UID SEARCH {k}"), None).and_then(uids));
        Ok([("Inbox", inbox), ("Starred", starred?.into_iter().collect()), (UNREAD, unread?.into_iter().collect())])
    }

    pub fn fetch_meta(&mut self, uids: &[i64]) -> Result<Vec<Meta>> {
        let items = "(UID X-GM-MSGID X-GM-THRID INTERNALDATE RFC822.SIZE X-GM-LABELS FLAGS)";
        let mut out = vec![];
        for f in self.fetch(uids, items)? {
            let num = |k: &str| get(&f, k).and_then(Value::number);
            let (Some(id), Some(uid)) = (num("X-GM-MSGID"), num("UID")) else { continue };
            let Some(date) = get(&f, "INTERNALDATE").and_then(|d| parse_date(&d.text())) else {
                continue;
            };
            let mut labels = match get(&f, "X-GM-LABELS") {
                Some(Value::List(l)) => l.iter().map(|x| label_name(&x.text())).collect(),
                _ => vec![],
            };
            if matches!(get(&f, "FLAGS"), Some(Value::List(l)) if !l.iter().any(|x| x.text().eq_ignore_ascii_case("\\Seen"))) {
                labels.push(UNREAD.into());
            }
            let (thread_id, size) = (num("X-GM-THRID"), num("RFC822.SIZE").unwrap_or(0));
            out.push(Meta { id, thread_id, uid, size, date, labels });
        }
        Ok(out)
    }

    /// The original bytes of each message, as (uid, content).
    pub fn fetch_bodies(&mut self, uids: &[i64]) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut out = vec![];
        for f in self.fetch(uids, "(UID BODY.PEEK[])")? {
            let uid = get(&f, "UID").and_then(Value::number);
            let body = f.into_iter().find(|(k, _)| k.eq_ignore_ascii_case("BODY[]"));
            if let (Some(uid), Some((_, Value::Str(b)))) = (uid, body) {
                out.push((uid, b));
            }
        }
        Ok(out)
    }

    fn fetch(&mut self, uids: &[i64], items: &str) -> Result<Vec<Vec<(String, Value)>>> {
        let set: Vec<String> = uids.iter().map(|u| u.to_string()).collect();
        let mut out = vec![];
        for line in self.command(&format!("UID FETCH {} {items}", set.join(",")), None)? {
            let mut v = parse(line)?;
            if v.len() != 3 || !v[1].text().eq_ignore_ascii_case("FETCH") {
                continue;
            }
            if let Some(Value::List(items)) = v.pop() {
                let mut fields = vec![];
                let mut it = items.into_iter();
                while let (Some(k), Some(val)) = (it.next(), it.next()) {
                    fields.push((k.text(), val));
                }
                out.push(fields);
            }
        }
        Ok(out)
    }

    /// Send a command and return the data lines the server answered with.
    fn command(&mut self, cmd: &str, literal: Option<&[u8]>) -> Result<Vec<Vec<Piece>>> {
        self.tag += 1;
        let tag = format!("A{:04} ", self.tag);
        let mut line = format!("{tag}{cmd}");
        if let Some(l) = literal {
            line += &format!(" {{{}}}", l.len());
        }
        self.send(format!("{line}\r\n").as_bytes())?;
        let mut data = vec![];
        let mut bye = None;
        loop {
            let mut r = self.read_response().map_err(|e| bye.take().unwrap_or(e))?;
            let Some(Piece::Text(t)) = r.first_mut() else { continue };
            if t.starts_with(b"+") {
                match literal {
                    Some(l) => self.send(&[l, b"\r\n"].concat())?,
                    None => return Err(failed("unexpected reply from Gmail")),
                }
            } else if t.starts_with(b"* ") {
                t.drain(..2);
                let word: Vec<u8> = t.iter().take_while(|c| **c != b' ').copied().collect();
                let status = matches!(
                    word.to_ascii_uppercase().as_slice(),
                    b"NO" | b"BAD" | b"BYE" | b"FLAGS" | b"CAPABILITY" | b"PREAUTH"
                );
                if word.eq_ignore_ascii_case(b"BYE") {
                    bye = Some(hung_up(&t[3..]));
                }
                // Status lines are free text. Only "OK [...]" is kept, for UIDVALIDITY.
                if !status {
                    data.push(r);
                }
            } else if t.starts_with(tag.as_bytes()) {
                let rest = String::from_utf8_lossy(&t[tag.len()..]).into_owned();
                if rest.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("OK")) {
                    return Ok(data);
                }
                return Err(failed(format!("Gmail said no: {}", crate::parse::one_line(&rest))));
            }
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let w = self.io.get_mut();
        w.write_all(bytes)?;
        Ok(w.flush()?)
    }

    fn read_response(&mut self) -> Result<Vec<Piece>> {
        let mut out = vec![];
        loop {
            let mut line = vec![];
            let lost = |e: std::io::Error| failed(format!("lost the connection to Gmail: {e}"));
            (&mut self.io).take(MAX_LINE).read_until(b'\n', &mut line).map_err(lost)?;
            if !line.ends_with(b"\n") {
                return Err(failed("Gmail closed the connection"));
            }
            while matches!(line.last(), Some(b'\r' | b'\n')) {
                line.pop();
            }
            let Some((start, len)) = literal_length(&line) else {
                out.push(Piece::Text(line));
                return Ok(out);
            };
            if len > MAX_LITERAL {
                return Err(failed("Gmail sent a message larger than 256 MB"));
            }
            line.truncate(start);
            out.push(Piece::Text(line));
            let mut lit = vec![0; len];
            self.io.read_exact(&mut lit).map_err(lost)?;
            out.push(Piece::Literal(lit));
        }
    }
}

/// Gmail says why before it hangs up, for example when the daily limit is reached.
fn hung_up(reason: &[u8]) -> Error {
    let reason = crate::parse::one_line(&String::from_utf8_lossy(reason));
    failed(format!("Gmail closed the connection: {reason}"))
}

/// Tells a wrong password from a problem that only needs waiting. Gmail's own words decide, because
/// asking for a new app password when Gmail is just busy sends people the wrong way.
fn refused_password(message: &str) -> bool {
    let m = message.to_lowercase();
    m.starts_with("gmail said no")
        && ["authenticationfailed", "authorizationfailed", "credentials", "password", "web login required"]
            .iter().any(|w| m.contains(w))
}

fn get<'a>(fields: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

/// "...{123}" at the end of a line announces 123 raw bytes.
fn literal_length(line: &[u8]) -> Option<(usize, usize)> {
    let inner = line.strip_suffix(b"}")?;
    let start = inner.iter().rposition(|c| *c == b'{')?;
    let n = std::str::from_utf8(&inner[start + 1..]).ok()?.parse().ok()?;
    Some((start, n))
}

fn parse(pieces: Vec<Piece>) -> Result<Vec<Value>> {
    let bad = || failed("could not understand Gmail's reply");
    let mut stack: Vec<Vec<Value>> = vec![vec![]];
    for piece in pieces {
        let t = match piece {
            Piece::Literal(l) => {
                stack.last_mut().ok_or_else(bad)?.push(Value::Str(l));
                continue;
            }
            Piece::Text(t) => t,
        };
        if t.starts_with(b"OK ") {
            return Ok(vec![]); // free text, not data
        }
        let mut i = 0;
        while i < t.len() {
            match t[i] {
                b' ' => i += 1,
                b'(' => {
                    if stack.len() > MAX_DEPTH {
                        return Err(bad());
                    }
                    stack.push(vec![]);
                    i += 1;
                }
                b')' => {
                    let list = stack.pop().ok_or_else(bad)?;
                    stack.last_mut().ok_or_else(bad)?.push(Value::List(list));
                    i += 1;
                }
                b'"' => {
                    let mut s = vec![];
                    i += 1;
                    loop {
                        match *t.get(i).ok_or_else(bad)? {
                            b'"' => break,
                            b'\\' => {
                                i += 1;
                                s.push(*t.get(i).ok_or_else(bad)?);
                            }
                            c => s.push(c),
                        }
                        i += 1;
                    }
                    i += 1;
                    stack.last_mut().ok_or_else(bad)?.push(Value::Str(s));
                }
                _ => {
                    let start = i;
                    while i < t.len() && !matches!(t[i], b' ' | b'(' | b')' | b'"') {
                        i += 1;
                    }
                    let atom = String::from_utf8_lossy(&t[start..i]).into_owned();
                    stack.last_mut().ok_or_else(bad)?.push(Value::Atom(atom));
                }
            }
        }
    }
    let top = stack.pop().ok_or_else(bad)?;
    if stack.is_empty() { Ok(top) } else { Err(bad()) }
}

/// "17-Jul-2024 02:44:25 -0700" to Unix time.
fn parse_date(s: &str) -> Option<i64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    let [date, time, zone] = p.as_slice() else { return None };
    let d: Vec<&str> = date.split('-').collect();
    let t: Vec<i64> = time.split(':').filter_map(|x| x.parse().ok()).collect();
    let ([day, mon, year], [h, m, s]) = (d.as_slice(), t.as_slice()) else { return None };
    const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
    let month = MONTHS.find(&mon.to_ascii_lowercase()).filter(|_| mon.len() == 3)? as i64 / 3 + 1;
    let (y, day): (i64, i64) = (year.parse().ok()?, day.parse().ok()?);
    let z: i64 = zone.parse().ok()?;
    let offset = (z.abs() / 100 * 3600 + z.abs() % 100 * 60) * z.signum();
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(days * 86400 + h * 3600 + m * 60 + s - offset)
}

/// Gmail marks system labels with a backslash ("\Inbox") and encodes others in UTF-7.
/// The answer to a search.
fn uids(lines: Vec<Vec<Piece>>) -> Result<Vec<i64>> {
    let mut out = vec![];
    for line in lines {
        let v = parse(line)?;
        if v.first().is_some_and(|k| k.text().eq_ignore_ascii_case("SEARCH")) {
            out.extend(v[1..].iter().filter_map(Value::number));
        }
    }
    Ok(out)
}

fn label_name(s: &str) -> String {
    utf7(s.strip_prefix('\\').unwrap_or(s))
}

/// IMAP's modified UTF-7: "Finan&AOc-as" is "Finanças".
fn utf7(s: &str) -> String {
    const B64: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('&') {
        out += before;
        let Some((code, tail)) = after.split_once('-') else {
            return out + "&" + after;
        };
        if code.is_empty() {
            out.push('&');
        } else {
            let (mut bits, mut n, mut units) = (0u32, 0, vec![]);
            for v in code.chars().filter_map(|c| B64.find(c)) {
                bits = bits << 6 | v as u32;
                n += 6;
                if n >= 16 {
                    n -= 16;
                    units.push((bits >> n) as u16);
                    bits &= (1 << n) - 1;
                }
            }
            out += &String::from_utf16_lossy(&units);
        }
        rest = tail;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(parse_date("01-Jan-1970 00:00:00 +0000"), Some(0));
        assert_eq!(parse_date("17-Jul-2024 02:44:25 -0700"), Some(1721209465));
        assert_eq!(parse_date(" 9-Feb-2024 05:30:00 +0530"), Some(1707436800));
        assert_eq!(parse_date("29-Feb-2000 23:59:59 +0000"), Some(951868799));
        assert_eq!(parse_date("nonsense"), None);
    }

    #[test]
    fn labels() {
        assert_eq!(label_name("\\Inbox"), "Inbox");
        assert_eq!(label_name("Finan&AOc-as"), "Finanças");
        assert_eq!(label_name("R&-D"), "R&D");
        assert_eq!(label_name("&2Dzfiw-"), "🎋");
        assert_eq!(label_name("broken&x"), "broken&x");
    }

    #[test]
    fn hostile_replies_are_errors_not_crashes() {
        for t in ["(((", ")))", "\"abc", "\"abc\\", &"(".repeat(100_000)] {
            assert!(parse(vec![Piece::Text(t.as_bytes().to_vec())]).is_err());
        }
    }

    /// Anyone can present a certificate; only a trusted one for the right name may pass.
    #[test]
    fn untrusted_certificate_is_refused() {
        let dir = std::env::temp_dir().join(format!("malote-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (key, cert) = (dir.join("k.pem"), dir.join("c.pem"));
        let made = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2"])
            .args(["-subj", "/CN=imap.gmail.com", "-addext", "subjectAltName=DNS:imap.gmail.com"])
            .arg("-keyout").arg(&key).arg("-out").arg(&cert)
            .output().expect("this test needs the openssl command");
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut server = std::process::Command::new("openssl")
            .args(["s_server", "-quiet", "-accept", &port.to_string()])
            .arg("-key").arg(&key).arg("-cert").arg(&cert)
            .stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
            .spawn().unwrap();
        let conn = (0..50).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            TcpStream::connect(("127.0.0.1", port)).ok()
        });
        let result = tls(conn.expect("server did not start"), HOST).map(|_| ());
        server.kill().unwrap();
        server.wait().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let message = result.unwrap_err().message;
        assert!(message.contains("certificate"), "{message}");
    }
}
