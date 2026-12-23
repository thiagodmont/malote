# Security

Please report a security problem privately: open the
[Security tab](https://github.com/thiagodmont/malote/security) and choose "Report a vulnerability".
Do not open a public issue for it. Never send your app password, your vault password, `vault.json` or
real mail.

Only the latest release gets fixes. What malote protects against, and what it does not, is in the
[README](README.md#what-it-does-with-your-data).

Each release archive has a signed record of the commit and workflow that built it. To check one:

```
gh attestation verify malote-VERSION-TARGET.tar.gz --repo thiagodmont/malote
```
