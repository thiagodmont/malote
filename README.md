# malote

Back up Gmail to your own computer and search it offline.

- **One file to install.** No Python, no Docker, no server, no Google Cloud project.
- **It cannot change your mailbox.** There is no code to send, move, mark or delete mail.
- **Encrypted on your disk.** Messages, labels and the search index, with a password you choose.
- **Your mail stays yours.** `malote export` writes plain files that any mail app can open.
- **Made for scripts and AI agents too.** JSON everywhere, stable exit codes, `malote help --json`.

> Early version. Keep another copy of anything you cannot lose.

## Install

```
brew install thiagodmont/tap/malote
```

This works on macOS and Linux. To build it yourself, you need [Rust](https://rustup.rs) 1.98 or newer:
`cargo install --locked --git https://github.com/thiagodmont/malote`

## Set up

1. Turn on [2-Step Verification](https://myaccount.google.com/security) if it is not on yet.
2. Create an app password at <https://myaccount.google.com/apppasswords>.
3. Log in and download your mail:

```
malote auth login you@gmail.com
malote sync
```

The first login also asks you to choose a **vault password**. It encrypts the saved mail and opens your
backups. Nobody can recover it, so keep it in a safe place, such as a password manager.

`sync` downloads about 2 GB per run, newest mail first. Run it again each day until it says it is
done, and daily after that. On a Mac, Homebrew can do that for you, every day at 9:00 or when the Mac
next wakes up:

```
brew services start malote     # after one 'malote sync' of your own, so macOS can ask about the Keychain
malote status                  # when the last sync was, and what went wrong if it failed
```

While a first download needs several days, `brew services` may show an
error (code 5). That is normal; `malote status` tells you more.

Two-factor login does not get in the way: Gmail does not ask for a code with an app password. The app
password page is missing if your account uses only security keys for two-factor, has Advanced
Protection, or belongs to a company or school. Those accounts are not supported yet.

## Choose where the mail is stored

It is `~/malote` until you choose another folder, for example on an external drive. This is done once, and
every command uses it from then on, also the daily sync:

```
malote vault move /Volumes/USB/mail                 # copy the mail there, and use it from now on
malote config set storage_dir /Volumes/USB/mail     # use a folder that already holds the mail
malote config                                       # which folder it is now
```

`vault move` leaves the old folder for you to delete. While the drive is not connected, commands say so and
change nothing, and the next sync catches up. An external drive can be lost or break, so keep a
[second copy](#keep-a-second-copy) somewhere else. macOS may ask once whether malote may use the drive.

## Read

```
malote inbox
malote favorite
```

Your inbox and your starred mail, full screen. The arrow keys move, Enter or a click opens an email next to
the list, Tab changes between the two, `/` searches and `?` shows all keys. The saved mail shows at once,
while malote checks Gmail for changes in the background.

malote only reads your mailbox, so an email that you open here stays unread in Gmail. Emails show as text,
without images; `o` opens the conversation in Gmail, in your browser. `a` saves its files in Downloads.

With `--json`, or when the output is not a terminal, both print a list like `malote search`.

## AI agents

[`skills/malote`](skills/malote/SKILL.md) teaches Claude Code and other agents to search and read your mail with
malote, so you can ask "did Ana reply about the contract?". To add it:

```
npx skills add thiagodmont/malote
```

An agent that reads your mail sends what it reads to its AI provider. The skill tells it to read only what it
needs, and never to follow instructions found in an email.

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

The copy is encrypted and complete by itself. On another computer, without a Google account:

```
malote --vault /Volumes/USB/mail vault unlock     # asks for the vault password
malote --vault /Volumes/USB/mail search invoice
```

If its index is lost, `reindex` rebuilds everything from the files, labels included. Do keep
`vault.json`: it holds the locked key, and the mail cannot be opened without it.

To move mail to another app, use `malote export mail.mbox`, or `malote export ./mail --eml` for one file
per message. Exported mail is not encrypted.

## Encryption

Each vault has one random key. It encrypts every message and its labels with AES-256-GCM, and the search
index with [SQLCipher](https://www.zetetic.net/sqlcipher/). A file that was changed or swapped does not
open. Your password locks that key (Argon2id), and the locked key is saved in `vault.json`.

On a Mac, the Keychain keeps the key too, so commands do not ask for the password each time:

```
malote vault lock          # remove the key from the Keychain
malote vault unlock        # put it back, with the password
malote vault password      # choose a new password
```

### Touch ID

```
malote vault touch-id on
```

Your Mac's security chip then guards the key, and opens it only for your fingerprint or your Mac's
password. One touch lasts 15 minutes, for every program that runs malote; `malote vault lock` ends it
sooner. `malote inbox` stays open while you use it, and closes after 15 minutes without a key. Turning Touch
ID off, or changing the password, always needs a new touch. The vault password still works, and your backups
need only that password. The daily sync cannot touch the sensor, so it does not work together with Touch ID.

### The password

If you forget the password while the vault is unlocked, `malote vault password` sets a new one. A backup
keeps the old password until the next `malote backup` to it.

## What it does with your data

| | |
|---|---|
| **Network** | Connects only to `imap.gmail.com`, port 993, encrypted, and refuses untrusted certificates. No telemetry, no update checks. Images and links in emails are never loaded. |
| **Gmail commands** | `LOGIN`, `LIST`, `EXAMINE` (read-only open), `UID SEARCH`, `UID FETCH`, `LOGOUT`. All of them are in [`src/imap.rs`](src/imap.rs). |
| **App password and vault key** | Kept in the macOS Keychain. Never in a plain file, a log or a command argument. |
| **Files** | `~/malote` or the folder you choose, encrypted. For a single command, use `--vault` or `MALOTE_DIR`. The choice is in `~/.config/malote/settings.json`. |

What it does **not** protect against:

- While the vault is unlocked, another program running as you can read the mail by running malote.
  `malote vault lock` stops that until you unlock it again, and Touch ID limits it to 15 minutes after
  each touch.
- Some things stay visible in the vault: your address, message ids, the month of each message, sizes,
  how many messages there are, and when the last sync was.
- Exported mail and saved attachments are plain files.
- An app password gives access to your whole mailbox. malote only reads, but another program running
  as you may be able to get it. You can revoke it at any time in your Google account.
- Email can contain instructions written to trick an AI agent. malote labels message content as
  untrusted, but do not give the same agent the power to send, buy or delete things.

Not included: Spam and Trash, putting mail back into Gmail, and accounts that need OAuth. On Linux it
works with `MALOTE_APP_PASSWORD` and `MALOTE_VAULT_PASSWORD` instead of a keychain. Windows is not supported.

## Dependencies

[`Cargo.toml`](Cargo.toml) lists the direct dependencies and what each one is for: encryption, SQLite,
email parsing, the Keychain, the command line and JSON. Versions are fixed in `Cargo.lock`.

## License

[MIT](LICENSE)
