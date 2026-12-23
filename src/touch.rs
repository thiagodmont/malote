//! Touch ID. The work is done by touchid/touchid.swift, which build.rs compiles into malote, so the
//! vault key never leaves this program.

use crate::error::{failed, Error, Kind, Result};

/// One touch is enough for this long, so that a series of commands asks once.
pub const SECONDS: u64 = 15 * 60;
/// Set by the daily sync: fail instead of showing a window that nobody may see.
pub const ENV_NO_TOUCH: &str = "MALOTE_NO_TOUCH_ID";

#[derive(Clone, Copy)]
enum Command {
    Available = 0,
    Lock = 1,
    Open = 2,
}

fn run(command: Command, input: &str) -> Result<String> {
    // Tests use a stand-in. Release builds do not contain this code.
    #[cfg(debug_assertions)]
    let (code, answer) = match std::env::var_os("MALOTE_TEST_TOUCHID") {
        Some(program) => stand_in(&program, command, input)?,
        None => chip::call(command, input),
    };
    #[cfg(not(debug_assertions))]
    let (code, answer) = chip::call(command, input);
    let kind = match code {
        0 => return String::from_utf8(answer).map_err(|_| failed("unexpected answer from Touch ID")),
        3 => Kind::Auth,
        _ => Kind::Failed,
    };
    let why = crate::parse::one_line(&String::from_utf8_lossy(&answer));
    Err(Error::new(kind, if kind == Kind::Failed { format!("Touch ID does not work here: {why}") } else { why }))
}

#[cfg(debug_assertions)]
fn stand_in(program: &std::ffi::OsStr, command: Command, input: &str) -> Result<(i32, Vec<u8>)> {
    use std::io::Write;
    use std::process::Stdio;
    let name = ["available", "lock", "open"][command as usize];
    let mut child = std::process::Command::new(program).arg(name)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let _ = child.stdin.take().map(|mut i| i.write_all(input.as_bytes()));
    let o = child.wait_with_output()?;
    Ok((o.status.code().unwrap_or(1), o.stdout))
}

/// The only unsafe code in malote: one call into the Swift part.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod chip {
    unsafe extern "C" {
        fn malote_touch_id(command: i32, input: *const u8, input_length: isize, output: *mut u8, capacity: isize, length: *mut isize) -> i32;
    }

    pub fn call(command: super::Command, input: &str) -> (i32, Vec<u8>) {
        let mut out = vec![0; 4096];
        let mut length = 0;
        // SAFETY: both buffers live through the call and are passed with their own lengths. The other
        // side only reads the input and writes at most `capacity` bytes to the output.
        let code = unsafe {
            malote_touch_id(command as i32, input.as_ptr(), input.len() as isize, out.as_mut_ptr(), out.len() as isize, &mut length)
        };
        out.truncate(usize::try_from(length).unwrap_or(0));
        (code, out)
    }
}

#[cfg(not(target_os = "macos"))]
mod chip {
    pub fn call(_: super::Command, _: &str) -> (i32, Vec<u8>) {
        (1, b"it needs a Mac".to_vec())
    }
}

pub fn available() -> Result<()> {
    run(Command::Available, "").map(|_| ())
}

/// Lock a secret to this Mac. Asks nothing.
pub fn lock(secret: &str) -> Result<String> {
    run(Command::Lock, secret)
}

/// Shows the Touch ID window and waits for the answer.
pub fn open(locked: &str) -> Result<String> {
    if std::env::var_os(ENV_NO_TOUCH).is_some_and(|v| !v.is_empty()) {
        return Err(Error::new(Kind::Auth, format!("this vault opens with Touch ID, but {ENV_NO_TOUCH} is set. Run a malote command yourself first.")));
    }
    run(Command::Open, locked)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// What can be tested without a finger. Macs without the chip, as in CI, must fail cleanly.
    #[test]
    fn the_real_chip_answers() {
        match lock("a secret") {
            Ok(locked) => assert!(locked.contains("handle") && !locked.contains("a secret")),
            Err(e) => assert!(e.kind == Kind::Failed && e.message.len() > 30, "{e}"),
        }
        for bad in ["", "{}", "junk", "{\"handle\":\"AAAA\",\"sender\":\"AAAA\",\"sealed\":\"AAAA\"}"] {
            assert_eq!(run(Command::Open, bad).unwrap_err().kind, Kind::Failed, "{bad}");
        }
    }
}
