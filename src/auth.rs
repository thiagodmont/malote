//! The app password lives in the macOS Keychain. It is never written to a file, printed,
//! logged or accepted as a command argument.

use crate::error::{failed, Error, Kind, Result};

pub const ENV_PASSWORD: &str = "MALOTE_APP_PASSWORD";

pub fn from_env() -> Option<String> {
    std::env::var(ENV_PASSWORD).ok().filter(|p| !p.is_empty())
}

/// App passwords are 16 letters, usually shown in groups of four. Checking this first means a
/// normal Google password typed by mistake is never sent anywhere.
pub fn normalize(input: &str) -> Result<String> {
    let p: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if p.len() == 16 && p.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(p);
    }
    Err(Error::new(
        Kind::Auth,
        "that is not an app password, so it was not sent. App passwords have 16 letters. Create \
         one at https://myaccount.google.com/apppasswords (2-Step Verification must be on).",
    ))
}

pub fn load(account: &str) -> Result<String> {
    if let Some(p) = from_env() {
        return normalize(&p);
    }
    keychain::load(account)?.ok_or_else(|| {
        Error::new(Kind::Auth, format!("no password saved for {account}. Run 'malote auth login'."))
    })
}

#[cfg(target_os = "macos")]
pub mod keychain {
    use super::*;
    use security_framework::passwords as kc;

    const SERVICE: &str = "malote";
    const NOT_FOUND: i32 = -25300; // errSecItemNotFound
    pub const NAME: &str = "macOS Keychain";
    pub const AVAILABLE: bool = true;

    pub fn save(account: &str, password: &str) -> Result<()> {
        kc::set_generic_password(SERVICE, account, password.as_bytes())
            .map_err(|e| failed(format!("could not save to the Keychain: {e}")))
    }
    pub fn load(account: &str) -> Result<Option<String>> {
        match kc::get_generic_password(SERVICE, account) {
            Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(failed(format!("could not read the Keychain: {e}"))),
        }
    }
    pub fn delete(account: &str) -> Result<bool> {
        match kc::delete_generic_password(SERVICE, account) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == NOT_FOUND => Ok(false),
            Err(e) => Err(failed(format!("could not change the Keychain: {e}"))),
        }
    }

    /// Uses the real Keychain, so it runs only when asked: cargo test -- --ignored
    #[test]
    #[ignore]
    fn round_trip() {
        let account = "malote-test@example.com";
        save(account, "one").unwrap();
        save(account, "two").unwrap();
        assert_eq!(load(account).unwrap().as_deref(), Some("two"));
        assert!(delete(account).unwrap());
        assert_eq!(load(account).unwrap(), None);
        assert!(!delete(account).unwrap());
    }
}

#[cfg(not(target_os = "macos"))]
pub mod keychain {
    use super::*;

    pub const NAME: &str = "none";
    pub const AVAILABLE: bool = false;

    pub fn save(_: &str, _: &str) -> Result<()> {
        Err(failed(format!("no keychain support on this system yet; set {ENV_PASSWORD}")))
    }
    pub fn load(_: &str) -> Result<Option<String>> {
        Ok(None)
    }
    pub fn delete(_: &str) -> Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_app_passwords_pass() {
        assert_eq!(normalize("abcd efgh\u{a0}ijkl mnop\n").unwrap(), "abcdefghijklmnop");
        for bad in ["", "hunter2", "MyRealPassw0rd!!", "abcdefghijklmnopq"] {
            assert!(normalize(bad).is_err());
        }
    }
}
