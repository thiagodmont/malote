#![forbid(unsafe_code)]

mod auth;
mod cli;
mod commands;
mod error;
mod imap;
mod parse;
mod query;
mod store;
mod sync;

use clap::Parser;
use cli::{Auth, Cli, Command};
use commands::Output;
use error::{usage, Error, Kind, Result};
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use store::Vault;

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

fn vault_dir(flag: Option<PathBuf>) -> Result<PathBuf> {
    let env = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = match flag.or_else(|| env("MALOTE_DIR")) {
        Some(d) => d,
        None => env("HOME").or_else(|| env("USERPROFILE")).ok_or_else(|| usage("use --vault DIR"))?.join("malote"),
    };
    Ok(std::path::absolute(dir)?)
}

/// The output, and an error to report after it (only for a sync that stopped early).
fn run(cli: Cli) -> Result<(Output, Option<Error>)> {
    let v = Vault::new(vault_dir(cli.vault)?);
    let out = match cli.command {
        Command::Auth(Auth::Login { email, password_stdin }) => login(&v, email, password_stdin)?,
        Command::Auth(Auth::Status { check }) => status(&v, check)?,
        Command::Auth(Auth::Logout) => {
            let account = account(&v)?;
            let removed = auth::keychain::delete(&account)?;
            let text = if removed { "Password removed. Your saved mail is still here." } else { "There was no saved password." };
            Output { text: format!("{text}\n"), json: json!({ "account": account, "removed": removed }) }
        }
        Command::Sync { gmail_query, max_mb, refresh_labels } => {
            let account = account(&v)?;
            let password = auth::load(&account)?;
            let r = sync::run(&v, &account, &password, &sync::Options { gmail_query, max_mb, refresh_labels })?;
            let after = (r["complete"] == false).then(sync::incomplete);
            let text = format!("{} new messages, {} in the vault.\n", r["saved"], r["total_in_vault"]);
            return Ok((Output { text, json: r }, after));
        }
        Command::Search { query, last, limit, offset, explain } => {
            commands::search(&v, &query, last.last, limit, offset, explain)?
        }
        Command::Show { id, max_chars, save_attachments } => {
            commands::show(&v, id, max_chars, save_attachments.as_deref())?
        }
        Command::Stats { query, last, by, over, top } => commands::stats(&v, &query, last.last, by, over, top)?,
        Command::Query { sql, limit, timeout } => commands::sql(&v, &sql, limit, timeout)?,
        Command::Schema => commands::schema(),
        Command::Fields => commands::fields(),
        Command::Export { file, query, last } => commands::export(&v, &file, &query, last.last)?,
        Command::Backup { folder } => commands::backup(&v, &folder)?,
        Command::Reindex => {
            let _lock = v.lock()?;
            let count = v.reindex(|n, all| eprintln!("  {n} of {all}"))?;
            Output { text: format!("Indexed {count} messages.\n"), json: json!({ "count": count }) }
        }
        Command::Help { command } => commands::help(&command)?,
    };
    Ok((out, None))
}

fn account(v: &Vault) -> Result<String> {
    v.account().ok_or_else(|| Error::new(Kind::Auth, "not logged in. Run 'malote auth login'."))
}

fn login(v: &Vault, email: Option<String>, stdin: bool) -> Result<Output> {
    let env = auth::from_env();
    if !auth::keychain::AVAILABLE && env.is_none() {
        let m = format!("saving passwords needs macOS for now. Set {} instead and run this again.", auth::ENV_PASSWORD);
        return Err(Error::new(Kind::Auth, m));
    }
    let line = || -> Result<String> {
        let mut s = String::new();
        std::io::stdin().lock().read_line(&mut s)?;
        Ok(s.trim().to_string())
    };
    let email = match email {
        Some(e) => e.trim().to_string(),
        None => {
            eprint!("Gmail address: ");
            line()?
        }
    };
    if !email.contains('@') {
        return Err(usage("that is not an email address"));
    }
    if v.account().is_some_and(|a| !a.eq_ignore_ascii_case(&email)) {
        v.set_account(&email)?; // explains that the vault belongs to someone else
    }
    let password = match env {
        Some(p) => p,
        None if stdin => line()?,
        None => rpassword::prompt_password("App password (hidden): ")
            .map_err(|e| usage(format!("cannot ask for the password here ({e}). Use --password-stdin.")))?,
    };
    let password = auth::normalize(&password)?;
    imap::Client::login(&email, &password)?.logout();
    v.set_account(&email)?;
    let place = if auth::from_env().is_some() {
        auth::ENV_PASSWORD
    } else {
        auth::keychain::save(&email, &password)?;
        auth::keychain::NAME
    };
    let text = format!("Logged in as {email}. Password in: {place}.\nNext: malote sync\n");
    Ok(Output { text, json: json!({ "account": email, "stored_in": place }) })
}

fn status(v: &Vault, check: bool) -> Result<Output> {
    let account = account(v)?;
    let place = if auth::from_env().is_some() { auth::ENV_PASSWORD } else { auth::keychain::NAME };
    let password = auth::load(&account)?;
    if check {
        imap::Client::login(&account, &password)?.logout();
    }
    let note = if check { "Gmail accepts it." } else { "Not checked with Gmail; use --check." };
    Ok(Output {
        text: format!("Account:  {account}\nPassword: {place}. {note}\nVault:    {}\n", v.dir.display()),
        json: json!({ "account": account, "password_in": place, "checked": check, "vault": v.dir }),
    })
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
