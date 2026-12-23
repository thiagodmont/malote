# Changelog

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
