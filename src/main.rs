#![deny(unsafe_code)] // one exception, in touch.rs

mod auth;
mod cli;
mod commands;
mod crypt;
mod error;
mod imap;
mod parse;
mod query;
mod screen;
mod settings;
mod store;
mod sync;
mod touch;

use clap::Parser;
use cli::{Auth, Cli, Command, ConfigCommand, Mailbox, OnOff, Setting, VaultCommand};
use commands::Output;
use error::{usage, Error, Kind, Result};
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use store::{KeyPlace, Vault};

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            if e.use_stderr() && std::env::args().any(|a| a == "--json") {
                let text = e.render().to_string();
                let text = text.trim().trim_start_matches("error: ");
                return report(&usage(text), true);
            }
            let _ = e.print();
            return ExitCode::from(e.exit_code() as u8);
        }
    };
    let json = cli.json;
    match run(cli) {
        Ok((out, after)) => {
            let text = if json { format!("{:#}\n", out.json) } else { out.text };
            // Ignore errors: the reader may have closed the pipe, as in `malote search | head`.
            let mut o = std::io::stdout().lock();
            let _ = o.write_all(text.as_bytes()).and_then(|_| o.flush());
            after.map_or(ExitCode::SUCCESS, |e| report(&e, json))
        }
        Err(e) => report(&e, json),
    }
}

fn report(e: &Error, as_json: bool) -> ExitCode {
    if as_json {
        eprintln!("{}", json!({ "error": { "code": e.name(), "message": e.message } }));
    } else {
        eprintln!("malote: {e}");
    }
    ExitCode::from(e.kind as u8)
}

/// The output, and an error to report after it, for work that was done only in part.
fn run(cli: Cli) -> Result<(Output, Option<Error>)> {
    // These must work without the folder: they only explain, or replace the choice.
    match cli.command {
        Command::Help { command } => return Ok((commands::help(&command)?, None)),
        Command::Schema => return Ok((commands::schema(), None)),
        Command::Fields => return Ok((commands::fields(), None)),
        Command::Config { change: None } => return Ok((settings::show(cli.vault)?, None)),
        Command::Config { change: Some(ConfigCommand::Set { name: Setting::StorageDir, value }) } => {
            return Ok((set_storage_dir(cli.vault, &value)?, None));
        }
        _ => {}
    }
    let (dir, from) = settings::folder(cli.vault)?;
    if from == settings::From::Config {
        settings::check_connected(&dir)?;
    }
    let v = Vault::new(dir);
    let out = match cli.command {
        Command::Auth(Auth::Login { email, password_stdin }) => login(&v, email, password_stdin)?,
        Command::Auth(Auth::Status { check }) => status(&v, check)?,
        Command::Auth(Auth::Logout) => {
            let account = account(&v)?;
            let removed = auth::keychain::delete(auth::keychain::GMAIL, &account)?;
            let text = if removed { "Password removed. Your saved mail is still here." } else { "There was no saved password." };
            Output { text: format!("{text}\n"), json: json!({ "account": account, "removed": removed }) }
        }
        Command::Vault(c) => vault(&v, c)?,
        Command::Sync { gmail_query, max_mb, refresh_labels } => {
            let account = account(&v)?;
            let r = sync::run(&v, &account, &sync::Options { gmail_query, max_mb, refresh_labels }, &|m| eprintln!("{m}"))?;
            let after = (r["complete"] == false).then(sync::incomplete);
            let text = format!("{} new messages, {} in the vault.\n", r["saved"], r["total_in_vault"]);
            return Ok((Output { text, json: r }, after));
        }
        Command::Status => commands::status(&v, &account(&v)?, place(&v)?)?,
        Command::Inbox(m) => mailbox(&v, screen::View::Inbox, m, cli.json)?,
        Command::Favorite(m) => mailbox(&v, screen::View::Favorites, m, cli.json)?,
        Command::Search { query, last, limit, offset, explain } => {
            commands::search(&v, &query, last.last, limit, offset, explain)?
        }
        Command::Show { id, max_chars, save_attachments } => {
            commands::show(&v, id, max_chars, save_attachments.as_deref())?
        }
        Command::Stats { query, last, by, over, top } => commands::stats(&v, &query, last.last, by, over, top)?,
        Command::Query { sql, limit, timeout } => commands::sql(&v, &sql, limit, timeout)?,
        Command::Export { file, query, last, eml } => return commands::export(&v, &file, &query, last.last, eml),
        Command::Backup { folder } => commands::backup(&v, &folder)?,
        Command::Reindex => return commands::reindex(&v),
        Command::Schema | Command::Fields | Command::Help { .. } | Command::Config { .. } => unreachable!("done above"),
    };
    Ok((out, None))
}

/// The screen for a person, or a list for a script.
fn mailbox(v: &Vault, view: screen::View, m: Mailbox, as_json: bool) -> Result<Output> {
    query::parse(&m.query)?;
    if !as_json && screen::wanted() {
        return Ok(Output { text: screen::run(v, &account(v)?, view, &m.query)?, json: json!(null) });
    }
    let label = format!("label:{}", view.label().to_lowercase());
    let query = if m.query.trim().is_empty() { label } else { format!("{label} ({})", m.query) };
    commands::search(v, &query, None, m.limit, m.offset, false)
}

fn account(v: &Vault) -> Result<String> {
    v.account()?.ok_or_else(|| Error::new(Kind::Auth, "not logged in. Run 'malote auth login'."))
}

/// One line of standard input, without the line break.
fn line() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().lock().read_line(&mut s)?;
    Ok(s.trim_end_matches(['\r', '\n']).to_string())
}

/// Ask for a secret without showing it.
fn secret(question: &str, stdin: bool) -> Result<String> {
    if stdin {
        return line();
    }
    rpassword::prompt_password(question)
        .map_err(|e| usage(format!("cannot ask for a password here ({e}). Use --password-stdin.")))
}

fn new_vault_password(stdin: bool) -> Result<String> {
    if stdin {
        return line();
    }
    eprintln!("Choose a vault password. It encrypts the saved mail and opens your backups.\n\
               Nobody can recover it, so keep it in a safe place, such as a password manager.");
    for _ in 0..3 {
        let p = secret("New vault password (hidden): ", false)?;
        if let Err(e) = crypt::check_new_password(&p) {
            eprintln!("{e}");
        } else if secret("The same again: ", false)? != p {
            eprintln!("They are not the same.");
        } else {
            return Ok(p);
        }
    }
    Err(usage("no vault password was chosen"))
}

fn place(v: &Vault) -> Result<&'static str> {
    Ok(match v.key_place()? {
        KeyPlace::Env => auth::ENV_VAULT_PASSWORD,
        KeyPlace::Keychain => auth::keychain::NAME,
        KeyPlace::TouchId => "Touch ID",
        KeyPlace::Locked => "locked",
    })
}

fn login(v: &Vault, email: Option<String>, stdin: bool) -> Result<Output> {
    let env = auth::from_env();
    if !auth::keychain::available() && (env.is_none() || auth::vault_password_from_env().is_none()) {
        let m = format!("saving passwords needs macOS for now. Set {} and {} instead and run this again.",
            auth::ENV_PASSWORD, auth::ENV_VAULT_PASSWORD);
        return Err(Error::new(Kind::Auth, m));
    }
    let email = match email {
        Some(e) => e,
        None => {
            eprint!("Gmail address: ");
            line()?
        }
    };
    let email = email.trim().to_string();
    if !email.contains('@') {
        return Err(usage("that is not an email address"));
    }
    v.check_account(&email)?;
    let password = match env {
        Some(p) => p,
        None => secret("App password (hidden): ", stdin)?,
    };
    let password = auth::normalize(&password)?;
    imap::Client::login(&email, &password)?.logout();
    if v.account()?.is_none() {
        match auth::vault_password_from_env() {
            Some(p) => v.create(&email, &p)?,
            None => {
                v.create(&email, &new_vault_password(stdin)?)?;
                v.remember_key()?;
            }
        }
    }
    let stored = if auth::from_env().is_some() {
        auth::ENV_PASSWORD
    } else {
        auth::keychain::save(auth::keychain::GMAIL, &email, &password)?;
        auth::keychain::NAME
    };
    let key = place(v)?;
    let next = if key == "locked" { "malote vault unlock" } else { "malote sync" };
    let text = format!("Logged in as {email}. Password in: {stored}.\nNext: {next}\n");
    Ok(Output { text, json: json!({ "account": email, "stored_in": stored, "vault_key_in": key }) })
}

fn status(v: &Vault, check: bool) -> Result<Output> {
    let account = account(v)?;
    let stored = if auth::from_env().is_some() { auth::ENV_PASSWORD } else { auth::keychain::NAME };
    let password = auth::load(&account)?;
    if check {
        imap::Client::login(&account, &password)?.logout();
    }
    let key = place(v)?;
    let note = if check { "Gmail accepts it." } else { "Not checked with Gmail; use --check." };
    Ok(Output {
        text: format!("Account:   {account}\nPassword:  {stored}. {note}\nVault:     {}\nVault key: {key}\n", v.dir.display()),
        json: json!({ "account": account, "password_in": stored, "vault_key_in": key, "checked": check, "vault": v.dir }),
    })
}

/// Switch to a folder that holds the mail already, or to an empty one before the first login.
fn set_storage_dir(flag: Option<PathBuf>, folder: &Path) -> Result<Output> {
    let new = Vault::new(settings::destination(folder)?);
    let account = new.account()?;
    if account.is_none() {
        // A setting that cannot be read, or a drive that is away, says nothing about other mail.
        if let Some(old) = settings::folder(flag).ok().map(|(dir, _)| Vault::new(dir)).filter(|v| v.dir != new.dir && v.account().ok().flatten().is_some()) {
            let m = format!("there is no mail in {}. To take your mail there from {}, run 'malote vault move FOLDER'.", new.dir.display(), old.dir.display());
            return Err(usage(m));
        }
        store::make_dir(&new.dir)?;
    }
    settings::choose(&new.dir)?;
    let next = match account {
        None => "Next: malote auth login",
        Some(_) if place(&new)? == "locked" => "Next: malote vault unlock",
        Some(_) => "Your mail is there already.",
    };
    Ok(Output { text: format!("malote now uses {}. {next}\n", new.dir.display()), json: json!({ "storage_dir": new.dir, "account": account }) })
}

fn vault(v: &Vault, c: VaultCommand) -> Result<Output> {
    let dir = v.dir.display();
    match c {
        VaultCommand::Move { folder } => {
            account(v)?;
            let new = Vault::new(settings::destination(&folder)?);
            eprintln!("Copying the mail to {}. This can take a while.", new.dir.display());
            let copied = commands::backup(v, &new.dir)?.json["copied"].clone();
            commands::check_copy(v, &new.dir)?;
            settings::choose(&new.dir)?;
            let text = format!("Your mail is now in {}, and malote uses it from now on.\n\
                The old copy is still in {dir}. Delete that folder once you have seen that everything works.\n", new.dir.display());
            Ok(Output { text, json: json!({ "vault": new.dir, "copied": copied, "old_folder": v.dir }) })
        }
        VaultCommand::Unlock { password_stdin } => {
            if !auth::keychain::available() {
                let m = format!("there is no keychain to keep the key in. Set {} instead.", auth::ENV_VAULT_PASSWORD);
                return Err(Error::new(Kind::Auth, m));
            }
            account(v)?;
            v.unlock(&secret("Vault password (hidden): ", password_stdin)?)?;
            v.remember_key()?;
            let text = if v.uses_touch_id()? {
                format!("Unlocked {dir} for 15 minutes. After that, Touch ID opens it.\n")
            } else {
                format!("Unlocked {dir}. The key is in the {}.\n", auth::keychain::NAME)
            };
            Ok(Output { text, json: json!({ "vault": v.dir, "vault_key_in": place(v)? }) })
        }
        VaultCommand::Lock => {
            let removed = v.forget_key()?;
            let text = match (removed, v.uses_touch_id()?) {
                (false, _) => "It was locked already.",
                (true, true) => "Locked. The next command asks for a touch.",
                (true, false) => "Locked. Run 'malote vault unlock' to read the mail again.",
            };
            Ok(Output { text: format!("{text}\n"), json: json!({ "vault": v.dir, "removed": removed }) })
        }
        VaultCommand::TouchId { state, password_stdin } => {
            account(v)?;
            let on = v.uses_touch_id()?;
            let text = match state {
                OnOff::On if on => "Touch ID is on already.",
                OnOff::On => {
                    v.touch_id_on()?;
                    "Touch ID is on. One touch opens the mail for 15 minutes.\n\
                     Daily sync with 'brew services' does not work with it: run 'malote sync' yourself."
                }
                OnOff::Off if !on => "Touch ID is off already.",
                OnOff::Off => {
                    v.need_new_touch();
                    // Without a working sensor the password must be enough.
                    if password_stdin {
                        v.unlock(&line()?)?;
                    } else if let Err(e) = v.check_key() {
                        eprintln!("{e}");
                        v.unlock(&secret("Vault password (hidden): ", false)?)?;
                    }
                    v.touch_id_off()?;
                    "Touch ID is off. The key is in the macOS Keychain."
                }
            };
            Ok(Output { text: format!("{text}\n"), json: json!({ "vault": v.dir, "vault_key_in": place(v)? }) })
        }
        VaultCommand::Password { password_stdin } => {
            v.need_new_touch();
            v.check_key()?;
            let _lock = v.lock()?;
            v.set_password(&new_vault_password(password_stdin)?)?;
            Ok(Output {
                text: "Password changed. Backups keep the old one until the next 'malote backup'.\n".into(),
                json: json!({ "vault": v.dir, "changed": true }),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn split(s: &str) -> Vec<String> {
        let (mut out, mut cur, mut q) = (vec![], String::new(), None);
        for c in s.chars() {
            match (q, c) {
                (None, '\'' | '"') => q = Some(c),
                (Some(x), c) if x == c => q = None,
                (None, ' ') => out.push(std::mem::take(&mut cur)),
                (_, c) => cur.push(c),
            }
        }
        out.push(cur);
        out
    }

    fn check(c: &clap::Command, seen: &mut usize) {
        if c.has_subcommands() {
            return c.get_subcommands().for_each(|s| check(s, seen));
        }
        let name = c.get_bin_name().unwrap().to_string();
        let examples = commands::examples(c);
        assert!(!examples.is_empty(), "{name} has no examples");
        assert!(c.get_after_help().unwrap().to_string().contains("JSON: {"), "{name} does not describe its JSON");
        for a in c.get_arguments() {
            assert!(a.get_help().is_some(), "{name}: {} has no help", a.get_id());
        }
        for e in examples {
            assert!(e.starts_with(&name), "{e} is not an example of {name}");
            let parsed = Cli::try_parse_from(split(&e)).unwrap_or_else(|x| panic!("{e}\n{x}"));
            if let Command::Search { query, .. } | Command::Stats { query, .. } | Command::Export { query, .. } = parsed.command {
                query::parse(&query).unwrap_or_else(|x| panic!("{e}\n{x}"));
            }
            *seen += 1;
        }
    }

    /// People copy what the README shows.
    #[test]
    fn the_readme_is_true() {
        let mut commands = 0;
        for block in include_str!("../README.md").split("```sh\n").skip(1) {
            for line in block.split("```").next().unwrap().lines().filter(|l| l.starts_with("malote ")) {
                let line = line.split("  #").next().unwrap().trim_end();
                Cli::try_parse_from(split(line)).unwrap_or_else(|x| panic!("{line}\n{x}"));
                commands += 1;
            }
        }
        assert!(commands >= 20, "only {commands} commands");
    }

    /// Agents copy what the skills show, so their commands and queries must work.
    #[test]
    fn the_skills_are_true() {
        let skill = include_str!("../skills/malote/SKILL.md");
        let act = include_str!("../skills/malote-act/SKILL.md");
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(store::SCHEMA).unwrap();
        for (text, at_least) in [(skill, 6), (act, 3)] {
            let mut commands = 0;
            for block in text.split("```sh\n").skip(1) {
                for line in block.split("```").next().unwrap().lines() {
                    let line = line.split("  #").next().unwrap().trim_end();
                    let parsed = Cli::try_parse_from(split(line)).unwrap_or_else(|x| panic!("{line}\n{x}"));
                    assert!(parsed.json, "{line} must show --json");
                    match parsed.command {
                        Command::Search { query, .. } | Command::Stats { query, .. } => {
                            query::parse(&query).unwrap_or_else(|x| panic!("{line}\n{x}"));
                        }
                        Command::Query { sql, .. } => {
                            db.prepare(&sql).unwrap_or_else(|x| panic!("{line}\n{x}"));
                        }
                        _ => {}
                    }
                    commands += 1;
                }
            }
            assert!(commands >= at_least, "only {commands} commands");
        }
        let table = skill.split("| Query | Finds |").nth(1).unwrap().split("\n\n").next().unwrap();
        let cells = table.lines().filter_map(|l| l.strip_prefix("| `")?.split(" | ").next());
        let queries: Vec<&str> = cells.flat_map(|c| c.trim_end_matches('`').split("`, `")).collect();
        for q in &queries {
            query::parse(q).unwrap_or_else(|x| panic!("{q}\n{x}"));
        }
        assert!(queries.len() >= 18, "only {} queries", queries.len());
        let version = env!("CARGO_PKG_VERSION");
        assert!(skill.contains(&format!("covers {version};")), "check the skill against {version}, then change its version");
    }

    /// Fails if a command is added without help, or if an example stops working.
    #[test]
    fn help_is_complete_and_true() {
        let mut root = Cli::command();
        root.build();
        root.clone().debug_assert();
        let mut seen = 0;
        check(&root, &mut seen);
        assert!(seen >= 20, "only {seen} examples");
        for f in query::FIELDS {
            for e in f.examples {
                query::parse(e).unwrap_or_else(|x| panic!("{e}: {x}"));
            }
        }
    }
}
