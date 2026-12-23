//! How saved mail is encrypted.
//!
//! Each vault has one random key. Two keys are derived from it: one for the files and one for the
//! search index. The vault key is itself saved in vault.json, locked with the user's password, so
//! that a backup can be opened on any computer.
//!
//! A file is MAGIC, a random nonce (12 bytes), then AES-256-GCM of the content with its tag (16
//! bytes). The file's own name is authenticated too, so a file that was changed, or swapped with
//! another one, does not open.

use crate::error::{failed, Error, Kind, Result};
use aws_lc_rs::aead::{Aad, Nonce, RandomizedNonceKey, AES_256_GCM, NONCE_LEN};
use aws_lc_rs::{hmac, rand};
use serde_json::{json, Value};

const MAGIC: &[u8] = b"malote1\n";
const LOCK_NAME: &str = "vault key";
pub const MIN_PASSWORD: usize = 10;

/// What one guess of the password costs: 256 MB of memory and about half a second.
const MEMORY_KB: u32 = 256 * 1024;
const PASSES: u32 = 3;

pub struct Key {
    secret: [u8; 32],
    files: RandomizedNonceKey,
}

fn derive(secret: &[u8; 32], purpose: &str) -> [u8; 32] {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), purpose.as_bytes());
    let mut out = [0; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

fn cipher(key: &[u8; 32]) -> RandomizedNonceKey {
    RandomizedNonceKey::new(&AES_256_GCM, key).expect("the key has the right length")
}

fn seal(cipher: &RandomizedNonceKey, name: &str, data: &[u8]) -> Result<Vec<u8>> {
    let mut sealed = data.to_vec();
    let nonce = cipher
        .seal_in_place_append_tag(Aad::from(name.as_bytes()), &mut sealed)
        .map_err(|_| failed("encryption failed"))?;
    Ok([MAGIC, nonce.as_ref(), &sealed].concat())
}

fn open(cipher: &RandomizedNonceKey, name: &str, file: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = file.strip_prefix(MAGIC)?.split_at_checked(NONCE_LEN)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut data = sealed.to_vec();
    let len = cipher.open_in_place(nonce, Aad::from(name.as_bytes()), &mut data).ok()?.len();
    data.truncate(len);
    Some(data)
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    rand::fill(&mut out).map_err(|_| failed("this system gave no random numbers"))?;
    Ok(out)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

impl Key {
    fn new(secret: [u8; 32]) -> Key {
        Key { files: cipher(&derive(&secret, "malote files")), secret }
    }

    pub fn generate() -> Result<Key> {
        Ok(Key::new(random()?))
    }

    /// For the Keychain only.
    pub fn to_hex(&self) -> String {
        hex(&self.secret)
    }

    pub fn from_hex(s: &str) -> Option<Key> {
        Some(Key::new(unhex(s)?.try_into().ok()?))
    }

    /// Names the key without revealing it. Two vaults with the same id are copies of each other.
    pub fn id(&self) -> String {
        hex(&derive(&self.secret, "malote id")[..16])
    }

    /// The index key in the form SQLCipher expects for a ready-made key.
    pub fn index(&self) -> String {
        format!("x'{}'", hex(&derive(&self.secret, "malote index")))
    }

    pub fn seal(&self, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        seal(&self.files, name, data)
    }

    /// `None` if the file was damaged, changed or renamed, or belongs to another vault.
    pub fn open(&self, name: &str, file: &[u8]) -> Option<Vec<u8>> {
        open(&self.files, name, file)
    }

    /// The key locked with a password, for vault.json.
    pub fn lock(&self, password: &str) -> Result<Value> {
        let (memory, passes) = cost();
        let salt: [u8; 16] = random()?;
        let key = stretch(password, &salt, memory, passes)?;
        let locked = seal(&cipher(&key), LOCK_NAME, &self.secret)?;
        Ok(json!({ "method": "argon2id", "memory_kb": memory, "passes": passes,
                   "salt": hex(&salt), "locked_key": hex(&locked) }))
    }

    pub fn unlock(v: &Value, password: &str) -> Result<Key> {
        let number = |k: &str, max: u32| {
            v[k].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| (1..=max).contains(n))
        };
        let bytes = |k: &str| v[k].as_str().and_then(unhex);
        let (Some("argon2id"), Some(memory), Some(passes), Some(salt), Some(locked)) =
            (v["method"].as_str(), number("memory_kb", 1 << 21), number("passes", 100), bytes("salt"), bytes("locked_key"))
        else {
            return Err(failed("vault.json is damaged. Restore it from a backup."));
        };
        let key = stretch(password, &salt, memory, passes)?;
        open(&cipher(&key), LOCK_NAME, &locked)
            .and_then(|s| Some(Key::new(s.try_into().ok()?)))
            .ok_or_else(|| Error::new(Kind::Auth, "that is not the password of this vault"))
    }
}

fn cost() -> (u32, u32) {
    // The tests run hundreds of commands. Release builds do not contain this code.
    #[cfg(debug_assertions)]
    if std::env::var_os("MALOTE_TEST_SERVER").is_some() {
        return (64, 1);
    }
    (MEMORY_KB, PASSES)
}

fn stretch(password: &str, salt: &[u8], memory_kb: u32, passes: u32) -> Result<[u8; 32]> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let bad = |e| failed(format!("could not use the password: {e}"));
    let params = Params::new(memory_kb, passes, 1, None).map_err(bad)?;
    let mut out = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(bad)?;
    Ok(out)
}

pub fn check_new_password(p: &str) -> Result<()> {
    if p.chars().count() < MIN_PASSWORD {
        let m = format!("the vault password needs at least {MIN_PASSWORD} characters. A few random words work well.");
        return Err(crate::error::usage(m));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_file_opens() {
        let k = Key::generate().unwrap();
        let file = k.seal("1.mail", b"secret text").unwrap();
        assert!(!file.windows(6).any(|w| w == b"secret"));
        assert_eq!(k.open("1.mail", &file).unwrap(), b"secret text");
        assert_ne!(k.seal("1.mail", b"secret text").unwrap(), file, "a nonce is never reused");
        assert!(k.open("2.mail", &file).is_none(), "swapped with another file");
        assert!(Key::generate().unwrap().open("1.mail", &file).is_none(), "another vault");
        for i in 0..file.len() {
            let mut bad = file.clone();
            bad[i] ^= 1;
            assert!(k.open("1.mail", &bad).is_none(), "byte {i} changed");
            assert!(k.open("1.mail", &file[..i]).is_none(), "cut at {i}");
        }
        assert_eq!(k.open("e", &k.seal("e", b"").unwrap()).unwrap(), b"");
    }

    /// Uses the real cost, unlike the tests that run the program.
    #[test]
    fn password_opens_the_key() {
        let k = Key::generate().unwrap();
        let v = k.lock("correct horse battery").unwrap();
        assert_eq!(v["memory_kb"], 262144);
        assert!(!v.to_string().contains(&k.to_hex()));
        let same = Key::unlock(&v, "correct horse battery").unwrap();
        assert!(same.to_hex() == k.to_hex() && same.id() == k.id());
        assert_eq!(Key::unlock(&v, "correct horse batterY").err().unwrap().kind, Kind::Auth);
    }

    #[test]
    fn damaged_vault_files_are_errors_not_crashes() {
        let good = json!({ "method": "argon2id", "memory_kb": 64, "passes": 1, "salt": "00".repeat(16), "locked_key": "00" });
        assert!(Key::unlock(&good, "x").is_err());
        for (k, bad) in [("method", json!("none")), ("memory_kb", json!(0)), ("memory_kb", json!(u64::MAX)), ("passes", json!(-1)),
                         ("salt", json!("zz")), ("salt", json!("")), ("salt", json!("é")), ("locked_key", Value::Null)] {
            let mut v = good.clone();
            v[k] = bad;
            assert_eq!(Key::unlock(&v, "x").err().unwrap().kind, Kind::Failed, "{v}");
        }
        assert!(Key::from_hex("00").is_none() && Key::from_hex(&"0".repeat(64)).is_some());
    }
}
