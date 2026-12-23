//! Secrets: the Gmail app password and the key that opens the vault. They live in the macOS
//! Keychain, and are never printed, logged or accepted as a command argument.

use crate::error::{failed, Error, Kind, Result};

pub const ENV_PASSWORD: &str = "MALOTE_APP_PASSWORD";
pub const ENV_VAULT_PASSWORD: &str = "MALOTE_VAULT_PASSWORD";

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|p| !p.is_empty())
}
pub fn from_env() -> Option<String> {
    env(ENV_PASSWORD)
}
pub fn vault_password_from_env() -> Option<String> {
    env(ENV_VAULT_PASSWORD)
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
    keychain::load(keychain::GMAIL, account)?.ok_or_else(|| {
        Error::new(Kind::Auth, format!("no password saved for {account}. Run 'malote auth login'."))
    })
}

pub mod keychain {
    use super::*;

    /// The app password, by Gmail address.
    pub const GMAIL: &str = "malote";
    /// The key of a vault, by vault id.
    pub const VAULT: &str = "malote vault key";
    /// The key for some minutes after a touch, by vault id. See `Vault::touch`.
    pub const SESSION: &str = "malote vault session";
    pub const NAME: &str = "macOS Keychain";

    /// Tests keep their secrets in a folder instead. Release builds do not contain this code.
    #[cfg(debug_assertions)]
    fn test_file(service: &str, account: &str) -> Option<std::path::PathBuf> {
        let dir = std::env::var_os("MALOTE_TEST_KEYCHAIN")?;
        Some(std::path::Path::new(&dir).join(format!("{service}-{account}")))
    }

    pub fn available() -> bool {
        #[cfg(debug_assertions)]
        if test_file("", "").is_some() {
            return true;
        }
        cfg!(target_os = "macos")
    }
    pub fn save(service: &str, account: &str, secret: &str) -> Result<()> {
        #[cfg(debug_assertions)]
        if let Some(f) = test_file(service, account) {
            return Ok(std::fs::write(f, secret)?);
        }
        system::save(service, account, secret)
    }
    pub fn load(service: &str, account: &str) -> Result<Option<String>> {
        #[cfg(debug_assertions)]
        if let Some(f) = test_file(service, account) {
            return Ok(std::fs::read_to_string(f).ok());
        }
        system::load(service, account)
    }
    pub fn delete(service: &str, account: &str) -> Result<bool> {
        #[cfg(debug_assertions)]
        if let Some(f) = test_file(service, account) {
            return Ok(std::fs::remove_file(f).is_ok());
        }
        system::delete(service, account)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use security_framework::passwords as kc;

    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    pub fn save(service: &str, account: &str, secret: &str) -> Result<()> {
        kc::set_generic_password(service, account, secret.as_bytes())
            .map_err(|e| failed(format!("could not save to the Keychain: {e}")))
    }
    pub fn load(service: &str, account: &str) -> Result<Option<String>> {
        match kc::get_generic_password(service, account) {
            Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(failed(format!("could not read the Keychain: {e}"))),
        }
    }
    pub fn delete(service: &str, account: &str) -> Result<bool> {
        match kc::delete_generic_password(service, account) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == NOT_FOUND => Ok(false),
            Err(e) => Err(failed(format!("could not change the Keychain: {e}"))),
        }
    }

    /// Uses the real Keychain, so it runs only when asked: cargo test -- --ignored
    #[test]
    #[ignore]
    fn round_trip() {
        let (service, account) = ("malote test", "malote-test@example.com");
        save(service, account, "one").unwrap();
        save(service, account, "two").unwrap();
        assert_eq!(load(service, account).unwrap().as_deref(), Some("two"));
        assert!(delete(service, account).unwrap());
        assert_eq!(load(service, account).unwrap(), None);
        assert!(!delete(service, account).unwrap());
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use super::*;

    pub fn save(_: &str, _: &str, _: &str) -> Result<()> {
        Err(failed(format!("no keychain support on this system yet; set {ENV_PASSWORD} and {ENV_VAULT_PASSWORD}")))
    }
    pub fn load(_: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    pub fn delete(_: &str, _: &str) -> Result<bool> {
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
