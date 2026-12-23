//! 'malote config': which folder holds the mail. The choice is saved on this computer, so that every command finds it, also the
//! daily sync, which does not see the settings of a terminal.

use crate::commands::Output;
use crate::error::{failed, usage, Error, Kind, Result};
use crate::store::{make_dir, write_atomic};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> Option<PathBuf> {
    env("HOME").or_else(|| env("USERPROFILE"))
}

fn file() -> Result<PathBuf> {
    Ok(home().ok_or_else(|| usage("there is no home folder to save the setting in"))?.join(".config/malote/settings.json"))
}

fn chosen() -> Result<Option<PathBuf>> {
    let Ok(file) = file() else { return Ok(None) };
    let text = match fs::read(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(format!("cannot read {}: {e}", file.display()))),
    };
    // Falling back to another folder here could start a second vault.
    let bad = || failed(format!("{} is damaged. Choose the folder again with 'malote config set storage_dir FOLDER'.", file.display()));
    let v: Value = serde_json::from_slice(&text).map_err(|_| bad())?;
    let folder = v["storage_dir"].as_str().map(PathBuf::from).filter(|f| f.is_absolute()).ok_or_else(bad)?;
    Ok(Some(folder))
}

/// Who decided which folder it is.
#[derive(Clone, Copy, PartialEq)]
pub enum From {
    Flag,
    Env,
    Config,
    Default,
}

/// The folder for this command.
pub fn folder(flag: Option<PathBuf>) -> Result<(PathBuf, From)> {
    let (dir, from) = if let Some(dir) = flag {
        (dir, From::Flag)
    } else if let Some(dir) = env("MALOTE_DIR") {
        (dir, From::Env)
    } else if let Some(dir) = chosen()? {
        (dir, From::Config)
    } else {
        (home().ok_or_else(|| usage("use --vault DIR"))?.join("malote"), From::Default)
    };
    Ok((std::path::absolute(dir)?, from))
}

pub fn show(flag: Option<PathBuf>) -> Result<Output> {
    let (dir, from) = folder(flag)?;
    let (from, why) = match from {
        From::Flag => ("flag", "from --vault"),
        From::Env => ("environment", "from MALOTE_DIR"),
        From::Config => ("config", "set with 'malote config'"),
        From::Default => ("default", "the default"),
    };
    let there = dir.is_dir();
    let away = if there || from == "default" { "" } else { ". It is not there now: is the drive connected?" };
    Ok(Output {
        text: format!("storage_dir  {}  ({why}{away})\n", dir.display()),
        json: json!({ "storage_dir": { "value": dir, "from": from, "exists": there }, "file": file()? }),
    })
}

/// A chosen folder that is gone is a drive that is not connected, not a new user.
pub fn check_connected(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    Err(Error::new(Kind::NotFound, format!(
        "your mail is in {}, and that folder is not there now. Connect the drive, or run 'malote config set storage_dir FOLDER' if the mail is somewhere else.",
        dir.display())))
}

/// Use this folder from now on.
pub fn choose(dir: &Path) -> Result<()> {
    let name = dir.to_str().ok_or_else(|| usage("the folder name must be valid UTF-8"))?;
    let file = file()?;
    if let Some(parent) = file.parent() {
        make_dir(parent)?;
    }
    write_atomic(&file, format!("{:#}\n", json!({ "storage_dir": name })).as_bytes(), true)?;
    if env("MALOTE_DIR").is_some() {
        eprintln!("MALOTE_DIR is set here, and it wins over this choice. Remove it from your shell's settings.");
    }
    Ok(())
}

/// The full path of a folder that may not exist yet. It must be new, empty or hold a vault.
pub fn destination(dir: &Path) -> Result<PathBuf> {
    let dir = std::path::absolute(dir)?;
    let parent = dir.parent().ok_or_else(|| usage("choose a folder, not the root of a drive"))?;
    let parent = parent.canonicalize()
        .map_err(|_| Error::new(Kind::NotFound, format!("{} does not exist. Is the drive connected?", parent.display())))?;
    let dir = parent.join(dir.file_name().ok_or_else(|| usage("choose a named folder"))?);
    let dir = dir.canonicalize().unwrap_or(dir);
    let hidden = |e: &fs::DirEntry| e.file_name().to_string_lossy().starts_with('.');
    let used = match fs::read_dir(&dir) {
        Ok(all) => all.flatten().any(|e| !hidden(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(failed(format!("cannot open {}: {e}", dir.display()))),
    };
    if used && !dir.join("vault.json").exists() {
        return Err(usage(format!("{} holds other files. Choose a folder of its own, such as {}", dir.display(), dir.join("malote").display())));
    }
    Ok(dir)
}
