# Security model

## What the vault protects

The vault gives these protections:

- **Encryption**: each secret is an age file, encrypted to the key of each machine and to the recovery key. The git host of the vault sees only ciphertext, secret names and machine names.
- **Signed history**: each machine signs its vault commits. A sync refuses a commit with no trusted signature, and it refuses a rewritten history. A new machine needs `ag key approve` on the other machines.
- **No value on the screen**: `set` reads the value from stdin. `list`, `history`, `import` and `run --explain` print names, never values.
- **The guard hook**: it refuses an agent tool call that names the key folder or a folder of decrypted file secrets.
- **Screens in sync**: sync holds back a doc file with credential-shaped text, and stops on such text in agent memory.

## What the vault does not protect

The vault has these limits:

- A command that you start with `ag secrets run` gets the values. It can print them or send them.
- On macOS the key of a machine is in the login keychain, and macOS asks before another program reads it. On Linux it is a file in `~/.config/a3t`, and a person or a program with your user account can read it.
- The signing key of a machine is a file in `~/.config/a3t` on every system, because git and `ssh-keygen` read it from a file. A program with your user account can read it and sign vault commits as this machine, but it cannot open a secret with it.
- The guard hook is a filter on agent tool calls, not a sandbox.
- The store is not encrypted. The store also holds the names of the secrets of each project, never a value. Keep the store remote private.

## What `serve` protects

`serve` gives these protections:

- **Known hosts only**: a request with another `Host` value gets status 421. This stops a foreign domain that points at the address.
- **Same-origin writes**: a comment must come from a page of this server. A named host takes comments only from its `https` origin.
- **Sandboxed files**: each file of a doc folder, and each page on the main host, runs in a browser sandbox. Its scripts cannot act as you on the web view.
- **Store only**: the server refuses a path that leaves the store, sync keeps symlinks out of the store, and no page shows a path outside the store.
- **Read-only sheets**: the web view cannot change a sheet.
- **Access token, if you set one**: with `--token` or `A3T_SERVE_TOKEN`, every request needs the token, as a bearer header or the cookie that the sign-in form or a login link sets. The form posts the token, so it stays out of the address bar. A sign-in from another site is refused, and the form returns only to a path of the same server. Only the bundled files under `/assets/` answer without a token. The server compares it in constant time. See [Access token](web-view.md#access-token).

## What `serve` does not protect

`serve` has these limits:

- **No login by default**: with no access token, every person who reaches the address can read every doc, sheet and page, and can write comments. Set a token, or put it behind a private network or a proxy that you trust.
- **One shared token**: the token is the same for every person. It names no user and has no roles. Change it to shut everyone out, and restart `serve`.
- **Token over plain HTTP**: on the listen address the token and its cookie cross the network unencrypted. Use the token on a named host behind the TLS proxy, or on a loopback address.
- **No TLS**: `serve` speaks plain HTTP. Use a TLS proxy for a named host.
- **No secrets, if you set it up so**: run it on a host set up with `--no-vault`, so no secret is on that host.
- **Pages on `--pages-host`** run with no sandbox. Give that host only pages that you trust.

## What the ag server protects

- Every request needs a token. The database keeps only each token's SHA-256 digest, and the file is readable by its owner only.
- A person's token, an agent session's token and the browser's sign-in are three kinds. An agent session cannot start another session, and its token dies when the session ends, when it expires (24 hours by default, 7 days at most) or when its person is removed.
- Writes through the API and MCP take the token from the `Authorization` header only, so a page on another site cannot write through a browser that is signed in.
- An MCP session acts as its agent only for the person who started it, and only while the session's token lives.
- Every write is a git commit in the data folder, authored by the person, or by the agent, the person and the machine, and is listed by `ag server log`.
- The server writes no doc or note through a symlink, and a memory note must be markdown inside its memory folder.
- The client saves a person's token in `~/.ag/token` and session tokens in `~/.ag/sessions/`, readable by their owner only, and sends a token only over https or to this machine.

## What the ag server does not protect

- Every person on a server can read and write every project on it. There are no per-project permissions yet.
- Anyone with a token acts as its person until it is revoked. Revoke a lost one with `ag server token revoke`.
- The server holds the vault's ciphertext after `ag server import`, never a key, so it cannot run `ag secrets`.
- TLS is the proxy's job, as for `serve`.
