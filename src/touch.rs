//! Touch ID, through the small program in touchid/main.swift. The key travels only through pipes.

use crate::error::{failed, Error, Kind, Result};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One touch is enough for this long, so that a series of commands asks once.
pub const SECONDS: u64 = 15 * 60;
/// Set by the daily sync: fail instead of showing a window that nobody may see.
pub const ENV_NO_TOUCH: &str = "MALOTE_NO_TOUCH_ID";

/// The helper is found only next to malote itself, never through PATH. Its file is called malote too,
/// because macOS shows that name in the Touch ID window.
fn helper() -> Option<PathBuf> {
    // Tests use a stand-in. Release builds do not contain this code.
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var_os("MALOTE_TEST_TOUCHID") {
        return Some(f.into());
    }
    let bin = std::env::current_exe().ok()?.canonicalize().ok()?.parent()?.to_path_buf();
    [bin.join("../libexec/malote"), bin.join("libexec/malote")].into_iter().find(|f| f.is_file())
}

/// The release workflow sets this while it builds. Such a malote gives the key only to the helper that
/// was signed with it. Otherwise any program that can write to Homebrew's folder could put its own there.
#[cfg(target_os = "macos")]
const SIGNED_ONLY: bool = option_env!("MALOTE_SIGNED_HELPER_ONLY").is_some();
#[cfg(target_os = "macos")]
const HELPER_SIGNATURE: &str = "identifier \"dev.thiagodmont.malote.touchid\" and anchor apple generic \
    and certificate leaf[subject.OU] = \"VHDMJ4JHED\"";

/// Checks the program that is running, not its file, which could change in between.
#[cfg(target_os = "macos")]
fn check_signature(pid: u32) -> Result<()> {
    use security_framework::os::macos::code_signing::{Flags, GuestAttributes, SecCode};
    if !SIGNED_ONLY {
        return Ok(());
    }
    let mut process = GuestAttributes::new();
    process.set_pid(pid as i32);
    let requirement = HELPER_SIGNATURE.parse().map_err(|e| failed(format!("signature check: {e}")))?;
    SecCode::copy_guest_with_attribues(None, &process, Flags::NONE)
        .and_then(|code| code.check_validity(Flags::NONE, &requirement))
        .map_err(|_| failed("the Touch ID helper does not have malote's signature, so it did not get the key. \
                             Install malote again: brew reinstall thiagodmont/tap/malote"))
}
#[cfg(not(target_os = "macos"))]
fn check_signature(_: u32) -> Result<()> {
    Ok(())
}

fn run(command: &str, input: &str) -> Result<String> {
    let helper = helper().ok_or_else(|| {
        failed("Touch ID needs a Mac and the malote that Homebrew installs: brew install thiagodmont/tap/malote")
    })?;
    let mut child = Command::new(helper)
        .arg(command)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| failed(format!("cannot start the Touch ID helper: {e}")))?;
    if let Err(e) = check_signature(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes()); // it reports its own problems
    }
    let o = child.wait_with_output()?;
    if o.status.success() {
        return String::from_utf8(o.stdout).map_err(|_| failed("unexpected answer from the Touch ID helper"));
    }
    let why = crate::parse::one_line(&String::from_utf8_lossy(&o.stderr));
    let kind = if o.status.code() == Some(3) { Kind::Auth } else { Kind::Failed };
    Err(Error::new(kind, if why.is_empty() { "the Touch ID helper failed".into() } else { why }))
}

pub fn available() -> Result<()> {
    run("available", "").map(|_| ())
}

/// Lock a secret to this Mac. Asks nothing.
pub fn lock(secret: &str) -> Result<String> {
    run("lock", secret)
}

/// Shows the Touch ID window and waits for the answer.
pub fn open(locked: &str) -> Result<String> {
    if std::env::var_os(ENV_NO_TOUCH).is_some_and(|v| !v.is_empty()) {
        return Err(Error::new(Kind::Auth, format!("this vault opens with Touch ID, but {ENV_NO_TOUCH} is set. Run a malote command yourself first.")));
    }
    run("open", locked)
}
