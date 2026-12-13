# Web view

```bash
ag serve --listen 127.0.0.1:3410 --allow-host ag.example
```

`serve` shows the docs, sheets and pages of the store, and takes comments on docs. It answers only its listen address and each host name that `--allow-host` gives.

## Access token

By default the web view has no login. To require one shared token on every request, set it in the environment of `serve`:

```bash
export A3T_SERVE_TOKEN="$(openssl rand -hex 32)"
ag serve --listen 127.0.0.1:3410 --allow-host ag.example
```

`--token <token>` does the same, but other users of the host can see a command line, so the environment is the better place. A token has at least 16 characters, each a letter, a digit or one of `-._~`. With no token, `serve` answers every request as before.

A request passes in one of three ways:

- **Bearer header**: `Authorization: Bearer <token>`, for scripts and tools.
- **Sign-in form**: a browser that opens a page without the cookie gets a form. Paste the token and press **Sign in**. The server sets a cookie and returns to the page that you opened. The cookie lasts a year. The form is also at `/sign-in`.
- **Login link**: open any page once with `?az_token=<token>` added, such as `https://ag.example/?az_token=<token>`. The server sets a cookie and sends the browser on to the same address without the token. The browser history can keep the first address, so the form is the better way.

Sign in once on each host name, `--pages-host` too. Any other request gets status 401. A link with an old token still shows the page to a browser that already has the cookie. The bundled styles and scripts under `/assets/` need no token: they hold no data of the store, and the sign-in page needs them.

The cookie is `Secure` only when the TLS proxy marks the request with `X-Forwarded-Proto: https` (or `Forwarded: proto=https`), so let the proxy set that header. Caddy does by default; nginx needs `proxy_set_header X-Forwarded-Proto $scheme;`. Without the mark the cookie is not `Secure` and has no `SameSite` value. A browser that treats that as `Lax`, such as Chrome, may then not send it for the files that a sandboxed page or doc file loads.

`ag sync` tells the host with the same token when its machine has `A3T_SERVE_TOKEN` set, the host's own machine too. `serve --token` alone does not give the token to `ag sync`, so set the variable instead. One machine sends one token: a machine that runs its own `serve` with one token cannot tell another host that uses a different one. Without it, the host answers 401, the sync still succeeds, and the host shows the change after its next own sync.

Name the address of the web view one time, on any machine. It goes to the store, so every machine has it after a sync:

```bash
ag setup --web-url https://ag.example
ag url plan                          # https://ag.example/p/myapp/docs/plan
```

A machine that reaches the host by another address sets its own value with `--web-url-here`. `--web-url` removes that own value on the machine where you run it.

After a push, `ag sync` tells the web host, and the host pulls at once. It does not wait for the host. A page that the host does not find yet gets one sync before the answer. Run `ag sync` on a timer on the host as the fallback.

A doc page and a sheet page have **Copy agent prompt** (the bot icon) in the top bar. It copies a short prompt for a new agent session. The prompt names the doc or the sheet and tells the agent to run `ag sync` and `ag brief <path>`. It holds the web path, never the host. When the page cannot reach the clipboard, a dialog shows the text, selected.

In **Viewer options** (⋯), enable **UI review mode** for the current tab. Choose **Comment on UI** (speech bubble with a plus) to select a control and save a note. Choose **View UI comments** (stacked speech bubbles) to read notes or send a review round. An agent can wait for that round with `ag review --user ui-feedback`. Selecting words within a document opens its existing text comment tools.
