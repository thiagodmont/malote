# Changelog

## 0.4.0

- The mail can be stored in another folder, such as an external drive. `malote vault move FOLDER` copies it
  there and uses it from then on, and `malote config set storage_dir FOLDER` uses a folder that already holds
  it. The daily sync follows too. `malote config` shows the setting.
- While that drive is not connected, commands say so instead of asking you to log in.

## 0.3.0

- `malote inbox` and `malote favorite`: read your inbox and starred mail in the terminal, with the open email
  next to the list. Your mailbox is still never changed.
- Every sync now notices what was archived, starred, read or deleted in Gmail. Unread mail has the label
  `Unread`, so `malote search label:unread` works. Your first sync after the update brings this up to date.
- Fixed: a sync stopped in the middle of a write could make every command fail until the next sync.
- On a Mac, saved attachments are marked as coming from the internet, so macOS asks before it opens a program.

## 0.2.0

- Touch ID: `malote vault touch-id on` asks for your fingerprint before the saved mail can be read. One touch
  lasts 15 minutes. The vault password still works, and backups need only the password.
- Daily sync on a Mac: `brew services start malote`.
- `malote status` shows how many messages are saved, when the last complete sync was, and why a sync failed.
  It works while the vault is locked.

Vaults from 0.1.0 work as they are.

## 0.1.0

The first release.

- Download Gmail to your computer with an app password. malote has no code to change your mailbox.
- Search it offline with a Datadog-like language, count it with `stats`, or use SQL with `query`.
- The saved mail is encrypted with a password you choose. On a Mac, the Keychain keeps the key.
- `backup` makes an encrypted copy that opens on any computer with that password.
- `export` writes plain mbox or `.eml` files for other mail apps.
- JSON output and stable exit codes for scripts and AI agents.
