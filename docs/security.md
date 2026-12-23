# Security model

## What the vault protects

The vault gives these protections:

- **Encryption**: each secret is encrypted with age on a machine, to the key of each trusted device and to the recovery key. The ag server sees only ciphertext, secret names and device names.
- **Signed versions**: each device signs the versions it writes. A machine checks every signature itself, from its own key and the devices it trusts, and refuses an answer older than the newest it read. A new machine needs `ag devices trust` on the other machines.
- **No value on the screen**: `set` reads the value from stdin. `list`, `history`, `import` and `run --explain` print names, never values.
- **The guard hook**: it refuses an agent tool call that names the key folder or a folder of decrypted file secrets.
- **Signed macOS releases**: the macOS binary of a release has a Developer ID signature, and Apple notarizes it. In CI, only one job can use the certificate, and that job never builds or runs ag. A release is published only after a second job checks the signature.
- **Screens in sync**: sync holds back a doc file with credential-shaped text, and stops on such text in agent memory.

## What the vault does not protect

The vault has these limits:

- A command that you start with `ag secrets run` gets the values. It can print them or send them.
- On macOS the key of a machine is in the login keychain, and macOS asks before another program reads it. After **Always Allow** for a signed `ag`, it trusts each program that the same team signs as `ag-cli`, not only that build. On Linux it is a file in `~/.config/a3t`, and a person or a program with your user account can read it.
- The signing key of a machine is a file in `~/.config/a3t` on every system, because git and `ssh-keygen` read it from a file. A program with your user account can read it and sign versions as this machine, but it cannot open a secret with it.
- The guard hook is a filter on agent tool calls, not a sandbox.
- The ag server's data folder is not encrypted, except the vault. It also holds the names of the secrets of each project, never a value. Keep the server private, behind TLS.

## What the web view protects

The web view is the ag server's (`ag server start`). It gives these protections:

- **Known hosts only**: a request with another `Host` value gets status 421. This stops a foreign domain that points at the address.
- **Same-origin writes**: a comment must come from a page of this server. A named host takes comments only from its `https` origin.
- **Sandboxed files**: each file of a doc folder, and each page on the main host, runs in a browser sandbox. Its scripts cannot act as you on the web view. The files it loads from its own folder carry a grant in the address, which reads only that folder, only while your sign-in works, and never shows the page itself to a browser that is not signed in.
- **Data folder only**: the server refuses a path that leaves its data folder, and no page shows a path outside it.
- **Read-only sheets**: the web view cannot change a sheet.
- **A person's token on every request**: as a bearer header or the cookie that the sign-in form or a login link sets. The form posts the token, so it stays out of the address bar. A sign-in from another site is refused, and the form returns only to a path of the same server. Only the bundled files under `/assets/` answer without a token. See [Signing in](web-view.md#signing-in).

## What the web view does not protect

- **Token over plain HTTP**: on the listen address the token and its cookie cross the network unencrypted. Use a named host behind the TLS proxy, or a loopback address.
- **No TLS**: the server speaks plain HTTP. Use a TLS proxy for a named host.
- **Pages on `--pages-host`** run with no sandbox. Give that host only pages that you trust.

## What the ag server protects

- Every request needs a token. The database keeps only each token's SHA-256 digest, and the file is readable by its owner only.
- A person's token, an agent session's token and the browser's sign-in are three kinds. An agent session cannot start another session, and its token dies when the session ends, when it expires (24 hours by default, 7 days at most) or when its person is removed.
- Writes through the API and MCP take the token from the `Authorization` header only, so a page on another site cannot write through a browser that is signed in.
- An MCP session acts as its agent only for the person who started it, and only while the session's token lives.
- Every write is a git commit in the data folder, authored by the person, or by the agent, the person and the machine, and is listed by `ag server log`.
- The server writes no doc or memory file through a symlink, and a memory file must be markdown inside its memory folder.
- The client saves a person's token in `~/.ag/token` and session tokens in `~/.ag/sessions/`, readable by their owner only, and sends a token only over https or to this machine.

## What the ag server does not protect

- Every person on a server can read and write every project on it. There are no per-project permissions yet.
- Anyone with a token acts as its person until it is revoked. Revoke a lost one with `ag server token revoke`.
- The server holds the vault's ciphertext after `ag server import`, never a key, so it cannot run `ag secrets`.
- TLS is the proxy's job.
