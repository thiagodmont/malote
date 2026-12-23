//! One error type. Its kind decides the exit code, which scripts and agents rely on.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Network, disk or database problem.
    Failed = 1,
    /// Bad arguments or a query that cannot be understood.
    Usage = 2,
    /// Not logged in, Gmail refused the password, the vault is locked, or Touch ID was refused.
    Auth = 3,
    /// The message or vault does not exist.
    NotFound = 4,
    /// Sync stopped early. What was saved is kept; run it again to continue.
    Incomplete = 5,
}

/// (exit code, short name, meaning) - shown by `malote help --json`.
pub const EXIT_CODES: &[(i32, &str, &str)] = &[
    (0, "ok", "Success. A search with no matches is also a success."),
    (1, "failed", "Network, disk or database problem."),
    (2, "usage", "Bad arguments, or a query that could not be understood."),
    (3, "auth", "Not logged in, Gmail refused the password, the vault is locked, or nobody answered the Touch ID window. The message says what to do."),
    (4, "not_found", "The message or vault does not exist."),
    (5, "incomplete", "Sync stopped early. Nothing is lost; run it again to continue."),
];

#[derive(Debug)]
pub struct Error {
    pub kind: Kind,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Error { kind, message: message.into() }
    }
    pub fn name(&self) -> &'static str {
        EXIT_CODES[self.kind as usize].1
    }
}

pub fn failed(m: impl Into<String>) -> Error {
    Error::new(Kind::Failed, m)
}
pub fn usage(m: impl Into<String>) -> Error {
    Error::new(Kind::Usage, m)
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        failed(e.to_string())
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        failed(format!("database: {e}"))
    }
}
