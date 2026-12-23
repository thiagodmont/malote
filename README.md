# malote

Back up Gmail to your own computer and search it offline.

- **One file to install.** No Python, no Docker, no server, no Google Cloud project.
- **It cannot change your mailbox.** There is no code to send, move, mark or delete mail.
- **Your mail stays yours.** Plain `.eml` files that any mail app can open, plus an SQLite index.
- **Made for scripts and AI agents too.** JSON everywhere, stable exit codes, `malote help --json`.

> Early version. Keep another copy of anything you cannot lose.

## Install

You need [Rust](https://rustup.rs) for now, only to build it:

```
cargo install --path .
```

## Set up

1. Turn on [2-Step Verification](https://myaccount.google.com/security) if it is not on yet.
2. Create an app password at <https://myaccount.google.com/apppasswords>.
3. Log in and download your mail:

```
malote auth login you@gmail.com
malote sync
```

`sync` downloads about 2 GB per run, newest mail first. Run it again each day until it says it is
done, and daily after that.

Two-factor login does not get in the way: Gmail does not ask for a code with an app password. The app
password page is missing if your account uses only security keys for two-factor, has Advanced
Protection, or belongs to a company or school. Those accounts are not supported yet.

## Search

```
malote search 'from:amazon invoice' --last 30d
malote search 'label:work -from:*noreply* has:attachment'
malote search '(from:bank OR from:nubank) "wire transfer"'
malote search 'size:>5mb date:[2026-01-01 TO 2026-03-31]'
malote stats 'label:receipts' --by from
malote stats 'from:github' --over week
malote query "SELECT from_email, count(*) FROM messages GROUP BY 1 ORDER BY 2 DESC"
```

The syntax follows Datadog's log search. `malote fields` lists the fields, `malote help search`
explains the rest, and `--explain` shows how a query was understood.

## Keep a second copy

```
malote backup /Volumes/USB/mail
```

The copy is complete by itself. Even without its index or a Google account,
`malote --vault /Volumes/USB/mail reindex` rebuilds everything, labels included.
To move mail to another app, use `malote export mail.mbox`.

## What it does with your data

| | |
|---|---|
| **Network** | Connects only to `imap.gmail.com`, port 993, encrypted, and refuses untrusted certificates. No telemetry, no update checks. |
| **Gmail commands** | `LOGIN`, `LIST`, `EXAMINE` (read-only open), `UID SEARCH`, `UID FETCH`, `LOGOUT`. All of them are in [`src/imap.rs`](src/imap.rs). |
| **App password** | Kept in the macOS Keychain. Never in a file, a log or a command argument. |
| **Files** | `~/malote`, readable only by you. Change it with `--vault` or `MALOTE_DIR`. |

What it does **not** protect against:

- The mail on disk is not encrypted. Turn on FileVault, and encrypt the drive you back up to.
- An app password gives access to your whole mailbox. malote only reads, but another program running
  as you may be able to get it. You can revoke it at any time in your Google account.
- Email can contain instructions written to trick an AI agent. malote labels message content as
  untrusted, but do not give the same agent the power to send, buy or delete things.

Not included: Spam and Trash, putting mail back into Gmail, and accounts that need OAuth. On Linux it
works with `MALOTE_APP_PASSWORD` instead of a keychain. Windows is untested.

## Dependencies

[`Cargo.toml`](Cargo.toml) lists the direct dependencies and what each one is for: encryption, SQLite,
email parsing, the Keychain, the command line and JSON. Versions are fixed in `Cargo.lock`.

## License

[MIT](LICENSE)
