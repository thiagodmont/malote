<p align="center">
  <img src="assets/malote.svg" width="170" alt="malote mascot: a chubby mailbag with a padlock and a letter in its mouth, pretending it did not eat your inbox">
</p>

<h1 align="center">malote: back up Gmail and search it offline</h1>

<p align="center">
  It eats your inbox. It never chews on it.<br>
  A small command-line tool that keeps an <b>encrypted copy of your Gmail</b> on your own computer,<br>
  so you can <b>read and search your email offline</b>, from the terminal.
</p>

<p align="center">
  <a href="https://github.com/thiagodmont/malote/releases"><img src="https://img.shields.io/github/v/release/thiagodmont/malote" alt="Latest release"></a>
  <a href="https://github.com/thiagodmont/malote/actions/workflows/ci.yml"><img src="https://github.com/thiagodmont/malote/actions/workflows/ci.yml/badge.svg" alt="Tests"></a>
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-supported-blue" alt="Runs on macOS and Linux">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

```sh
brew install thiagodmont/tap/malote
```

```
 [Inbox]   Favorites                                      4 of 667 · synced 4 min ago
──────────────────────────────────────────────────────────────────────────────────────
  ● ☆ GitHub                [prado/site] Build passed - All checks have p…   8:30 AM
  ● ☆ Marcos Teles          Dinner on Saturday? - Hi Lia, we are eight on…   8:24 AM
    ☆ Nimbus Cloud          Your invoice for November - Your card was cha…   8:16 AM
▌   ★ me, Ana Souza  3      Rental contract - Good news: the owner …  [1 file]  Dec 8
──────────────────────────────────────────────────────────────────────────────────────
 ↑↓ move   Enter open   Tab favorites   / search   r check Gmail   ? help   q quit
```

- **Safe for your mailbox.** malote can only read Gmail. It has no code to send, move, mark or delete mail.
- **Private.** Emails, attachments and the search index are encrypted on your disk. No account, no server, no telemetry.
- **Fast.** With 30,000 emails, the inbox opens in about 0.2 seconds.
- **Yours to keep.** Store it on an external drive, make copies, and export to `mbox` or `.eml` for any other mail app.
- **Ready for AI agents.** Ask Claude Code "did Ana reply about the contract?" and it looks it up. [How](#use-it-with-ai-agents)

> malote is young. Keep your mail in Gmail too, or a second copy of anything you cannot lose.

## Install in 3 steps

You need a Gmail account with [2-Step Verification](https://myaccount.google.com/security) turned on, and
[Homebrew](https://brew.sh) on macOS or Linux.

**1. Install malote**

```sh
brew install thiagodmont/tap/malote
```

**2. Create a Google app password**

Open <https://myaccount.google.com/apppasswords>, type any name, such as "malote", and copy the 16 letters. This is a
separate password only for malote. You can cancel it at any time, and your normal password stays secret.

**3. Log in and download your mail**

```sh
malote auth login you@gmail.com
malote sync
```

The login asks for the app password, and then for a new **vault password** that you choose. It encrypts your mail.
Nobody can recover it for you, so save it in a password manager.

That's it. Try `malote inbox`.

**How long does the first download take?** Gmail limits downloads per day, so malote fetches about 2 GB per run,
newest mail first. If you have more, run `malote sync` again tomorrow. You can already read and search what is there.

## Read your email in the terminal

```sh
malote inbox        # your inbox
malote favorite     # your starred emails
```

Use the arrow keys to move, Enter or a click to open an email next to the list, Tab to switch, `/` to search and `?` to
see every key. In an open email, `a` saves its files in Downloads and `o` opens it in Gmail in your browser.

Emails show as text, without images. An email that you open here stays unread in Gmail, because malote never changes
your mailbox.

## Search Gmail offline

```sh
malote search 'from:amazon invoice' --last 30d
malote search 'label:work has:attachment -from:*noreply*'
malote search '(from:bank OR from:nubank) "wire transfer"'
malote search 'size:>5mb date:[2026-01-01 TO 2026-03-31]'
malote show 1850000000000000001     # read one email, by the id from a search
```

Upper and lower case and accents make no difference. `malote fields` lists what you can search, and `malote help search`
explains the rest.

You can count, too:

```sh
malote stats 'label:receipts' --by from      # who sends the most
malote stats 'from:github' --over week       # how it changes over time
malote query "SELECT from_email, count(*) FROM messages GROUP BY 1 ORDER BY 2 DESC"   # your own SQL
```

## Use it with AI agents

[A skill](skills/malote/SKILL.md) teaches Claude Code and other agents to search and read your mail with malote:

```sh
npx skills add thiagodmont/malote
```

Then ask in your own words: "how much did I pay for hosting in November?" or "did Ana answer about the contract?".

[A second skill](skills/malote-act/SKILL.md), `malote-act`, comes with it and helps you do something about an email:
"review the slow queries in the last PlanetScale report", "what should I do about this bill?" or "which unread emails need
an answer?". It checks the email against your code, earlier emails or the service's own tools, asks what only you can
answer, and proposes what to do. It does only what you pick.

An agent that reads your mail sends what it reads to its AI provider, and may keep it unencrypted in its own history.
The skills tell it to read only what it needs, and never to follow instructions found in an email. For scripts, every
command has `--json` and stable exit codes, and `malote help --json` describes them all.

## Common tasks

### Sync every day

```sh
brew services start malote     # on a Mac: every day at 9:00, or when it next wakes up
malote status                  # when the last sync was, and what went wrong if it failed
```

Run `malote sync` once yourself first, so that macOS can ask about the Keychain. While the first download still needs
several days, `brew services` may show error 5. That is normal.

### Back up Gmail to an external drive

```sh
malote vault move /Volumes/USB/mail                 # move your mail there, and use it from now on
malote config set storage_dir /Volumes/USB/mail     # or use a folder that already holds it
malote config                                       # see which folder it is
```

You do this once. `vault move` copies and checks everything, and leaves the old folder for you to delete. While the drive
is not connected, malote says so and changes nothing.

### Keep a second copy

```sh
malote backup /Volumes/USB/copy
```

The copy is encrypted and complete. On another computer, without a Google account:

```sh
malote --vault /Volumes/USB/copy vault unlock     # asks for the vault password
malote --vault /Volumes/USB/copy search invoice
```

Always keep `vault.json` with the mail: nothing can be opened without it. If the index is lost, `malote reindex` rebuilds
it from the files.

### Export Gmail to mbox or eml

```sh
malote export mail.mbox
malote export work.mbox 'label:work'
malote export ./mail --eml     # one file for each email
```

Exported mail is not encrypted, so that other apps can open it.

### Unlock with Touch ID

```sh
malote vault touch-id on
```

Your Mac's security chip then opens the mail only for your fingerprint or your Mac's password. One touch lasts 15 minutes.
The daily sync cannot touch the sensor, so choose one of the two.

## Questions

### Can malote delete or change my email?

No. It opens the mailbox read-only, and has no command that could change it. The tests run it against a fake Gmail that
fails if any other command is sent.

### Do I have to give it my Google password?

No. It uses an app password, which you can cancel in your Google account. Anything that does not look like an app
password is refused without being sent.

### What happens if I delete an email in Gmail?

At the next sync it leaves the inbox in malote too, but the saved copy stays, and you can still find it with `malote search`.

### How is this different from Google Takeout?

Takeout gives you an archive file to download. malote fetches only what is new each time, keeps it encrypted, and lets
you read and search it right away.

### I forgot my vault password. What now?

If malote still opens your mail, run `malote vault password` to choose a new one. If it is locked, the mail cannot be
opened. A backup keeps the old password until the next `malote backup` to it.

### Does it work with Google Workspace accounts?

Only if your company allows app passwords. Accounts that need OAuth, use Advanced Protection, or have only security keys
for 2-Step Verification are not supported yet.

### Does it run on Linux and Windows?

Linux yes, on Intel and ARM. There is no keychain there, so set `MALOTE_APP_PASSWORD` and `MALOTE_VAULT_PASSWORD`
instead. Windows is not supported.

### Are Spam and Trash included?

No. malote saves everything in Gmail's "All Mail", which leaves those two out.

### What does the name mean?

"Malote" is Portuguese for the locked bag that carries mail between offices. Ours just looks guiltier.

## Security

Each vault has one random key. It encrypts every email and its labels with AES-256-GCM, and the search index with
[SQLCipher](https://www.zetetic.net/sqlcipher/). A file that was changed or swapped does not open. Your vault password
locks that key (Argon2id). On a Mac, the Keychain keeps the key as well, so that commands do not ask each time;
`malote vault lock` removes it, and `malote vault unlock` puts it back.

| | |
|---|---|
| **Network** | Connects only to `imap.gmail.com`, port 993, encrypted, and refuses untrusted certificates. No telemetry, no update checks. Images and links in emails are never loaded. |
| **Gmail commands** | `LOGIN`, `LIST`, `EXAMINE` (read-only open), `UID SEARCH`, `UID FETCH`, `LOGOUT`. All of them are in [`src/imap.rs`](src/imap.rs). |
| **App password and vault key** | Kept in the macOS Keychain. Never in a plain file, a log or a command argument. |
| **Files** | `~/malote` or the folder you choose, encrypted. For a single command, use `--vault` or `MALOTE_DIR`. The choice is in `~/.config/malote/settings.json`. |
| **Downloads** | Mac binaries are signed. `gh attestation verify FILE --repo thiagodmont/malote` proves that GitHub built a release file from this code. |

What it does **not** protect against:

- While the vault is unlocked, another program running as you can read the mail by running malote. `malote vault lock`
  stops that until you unlock it again, and Touch ID limits it to 15 minutes after each touch.
- Some things stay visible in the vault: your address, message ids, the month of each message, sizes, how many messages
  there are, and when the last sync was.
- Exported mail and saved attachments are plain files.
- An app password gives access to your whole mailbox. malote only reads, but another program running as you may be able
  to get it. You can cancel it at any time in your Google account.
- Email can contain instructions written to trick an AI agent. malote marks message content as untrusted, but do not give
  the same agent the power to send, buy or delete things.

Found a problem? See [SECURITY.md](SECURITY.md).

## Build it yourself

You need [Rust](https://rustup.rs) 1.98 or newer, and on a Mac Apple's command line tools:

```sh
cargo install --locked --git https://github.com/thiagodmont/malote
```

[`Cargo.toml`](Cargo.toml) says what each dependency is for, [AGENTS.md](AGENTS.md) explains the code, and
[CHANGELOG.md](CHANGELOG.md) lists what changed.

## License

[MIT](LICENSE)
