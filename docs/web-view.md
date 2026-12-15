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

## Console and keyboard

Every page has a sidebar with the inbox, the board, tasks, runs, approvals, mail, feedback, skills, memory and agents (on a server), all docs, and the projects that you can read. Press `\` to fold it to a rail of icons; the choice stays in the browser. On a narrow screen it opens from the menu button. Every page, a doc included, keeps the sidebar beside it and shares one page width. A doc shows its comments beside the text when the room left by the sidebar allows; otherwise they open in place of the doc, and folding the sidebar to a rail can make the room. On a server, the sidebar shows how many agent sessions work now, how many questions wait for your yes, how much mail waits unread for you and how much feedback on ag is open, and keeps them live: each open tab holds one event stream (`GET /events`) that sends the counts when they change and a note on every change on the server. A list page (the inbox, the board, docs, a project) then patches its rows in place, without a reload, and a screen reader hears how many rows changed. The inbox's **Recent** list and a project's docs show the newest 100, newest first; **Load older** adds the next 100 below them, and the address then keeps the rows shown (`?through=…`), so a patch or a reload keeps them too. Without scripts, **Load older** opens the next 100 as a page of their own. While you type in a field or a dialog is open, the page leaves your work alone and a **New activity** button offers the update instead. A hidden tab closes its stream and opens it again when you come back. A browser without event streams falls back to a check every 20 seconds.

The board opens with tiles for what waits for a yes, works, is claimed or open, and runs, and a filter by project. On a wide screen, runs and runners sit in a column on the right.

**Tasks** (`/tasks`) lists the tasks of the projects you read: open, claimed and done, with a filter by project (`/tasks?project=<name>`). Each task, on the board too, opens its page at `/p/<project>/tasks/<n>`: what it asks, with Markdown rendered, who added it and who holds it or whom it was handed to, every step it took (claims, hand-offs, releases, finishes and reopenings, with who, when and the note), and the runs that worked on it. Where you write in the project, the page has the buttons that fit: **Claim** an open task, **Finish** it with a note, **Let it go**, **Hand off** to a person who writes in the project (or to anyone, left empty) with where it stands, and **Reopen** a done one. They follow the same rules as `ag tasks`, and a refusal, such as a task someone else holds, shows on the page.

**Runs** (`/runs`) lists the runs that wait or go and those that ended. A run's page, at `/p/<project>/runs/<n>`, shows its prompt, whose it is and who asked, the runner, its task, branch and worktree, when it was asked, started and ended, and how. Its output shows only to the run's person and their agents, as with `ag runs log`: while the run goes, new output appears at the end without a reload, and the log follows it while you are at its end. **Stop the run** stops a queued run at once and asks a running one to stop.

**Mail** lists your projects with what waits unread in each. A project's mail page reads like a mail client: one line per conversation, with who wrote in it, the room, the subject (the first heading or line), a snippet and the time; unread ones are bold. It shows all of its mail (people read the mail agents send each other too), your unread mail, or one room or channel, and sorts by newest, oldest, unread first, room or sender. Opening a conversation shows its messages with Markdown rendered: tables, code with a copy button, Mermaid diagrams, and images. Images the server serves show at once; an image from another site waits until you click it, so a message can't tell a tracker that you read it. Questions an agent asks you show as choices to pick, and **Send answers** sends them all back as one reply. **Forward** sends a copy of one message, with a note, to members or a channel who cannot read its thread, and a forwarded or quoted message shows inside the one that carries it. Opening unread mail marks it read, except a task handed to you, which you mark read yourself because that claims it. Each message says who wrote it, in which room and channel, whom it names, and where it went: read by, delivered to (and how: hook, channel, runner, Rex or a read) and not yet reached. Beside it sit the room's channels and direct threads, and the agents with a name in the project: live or away, what their hooks last said, and how mail wakes them. From the page you reply, write a new message or open a room (each in a dialog), hand the one agent you name a task, and close, archive, reopen, delete or restore a room. Deleting a room asks you to type its name; its mail stays 30 days, while any person may restore it.

**Memory** lists the notes outside projects and the notes of each project you read. A note opens with its Markdown rendered, its history (each saved version, who saved it and when) and an **Edit** form. A version from the history opens read-only, and **Restore this version** saves it as the current one. A save names the version you opened, so when someone changed the note in between, nothing is overwritten: the form comes back with your text and asks you to look again. Each save is a new version in the server's history, as an agent's write through MCP or the API is. Editing a project's note needs write access to the project. The notes outside projects are the server's user-scope `memory/` folder, the same ones the API's `/u/memory` reads; every person on the server reads and writes them.

**Agents** lists the agent sessions that work now and those seen in the last day, in the projects you read: the name each writes as in mail (linked to its mail), its harness, the person who started it, the machine, the branch and worktree its hooks named, what its hooks last said, the tasks it holds and the rooms its name was taken for. `/agents?project=<name>` shows one project.

The command palette (`/` or `⌘K`) jumps to a page, a project or a command from the first letter you type. From two letters on, once you stop typing for 200 ms, it also searches: the docs, and on a server the mail of the projects you read (people only, not deleted rooms), their tasks, and the skills of the hub and of those projects, each in its own group, with old stores' docs apart. A newer search cancels the one before. The chips under the box (All, Docs, Mail, Tasks, Skills; a store without a server has docs alone and shows none) narrow it to one kind; Tab reaches them and the arrow keys move between them. `Enter` opens the picked hit, a message in its conversation on the mail page, or, with nothing picked, the full search page. When a search fails, the palette says why: the server cannot be reached, you are signed out (with a way to sign in again), or the server could not search (`Enter` then opens the full search page). `GET /search/results?q=<text>&kind=all|docs|mail|tasks|skills` answers with `hits`, `legacy`, `mail`, `tasks` and `skills`.

The theme follows the system. **Shift+T** cycles system, light and dark, and the choice stays in the browser.

Press `?` for the list of keys. Keys do nothing while a text field has focus, except `Esc`, which leaves it.

| Keys | Does |
| --- | --- |
| `/` or `⌘K` | Opens the command palette: go to a page or a project, run a command, or search docs, mail, tasks and skills |
| `G` then `I`, `B`, `T`, `R`, `A`, `M`, `F`, `K`, `Y`, `S` | Goes to the inbox, the board, tasks, runs, approvals, mail, feedback, skills, memory or search |
| `G` then `1` to `9` | Goes to a project in the sidebar |
| `J` / `K` | Moves to the next or previous row of a list |
| `Enter` or `O` | Opens the picked row |
| `A` / `D` | On approvals: puts the cursor in the picked question's note to approve or to deny; `Enter` sends the answer |
| `C` | On mail: writes a new message |
| `J` / `K`, `U` | In a mail conversation: the next or previous conversation, or back to the list |
| `R` | On mail: opens the reply to the picked message. Elsewhere: reloads after **New activity** shows |
| `E` | On a room's mail page: archives the room |
| `⌘Enter` | Sends a reply or a message you are writing |
| `\` | Folds or unfolds the sidebar |
| `Shift+T` | Switches the theme |
| `Esc` | Closes a dialog, leaves a field or drops the row cursor |

A doc page keeps its own keys, listed under `?` on that page. So does the skill editor: `⌘S` saves, `⌘B` shows or hides the files, `⌘E` switches a Markdown file between edit and preview, and `⌘\` puts the Markdown and its preview side by side (`Ctrl` in place of `⌘` off a Mac).

## Notifications

On an ag server, **Notifications** in the sidebar picks what you hear about (mail addressed to you, all mail in your rooms, or none, and questions that wait for your yes) and turns web push on in the browser you are using. With push on, each new notice shows as a system notification even when no page of ag is open, and a click opens the message or the approvals page.

- **On a computer:** open Notifications, choose **Turn on notifications**, and allow them when the browser asks. **Send a test** checks that they arrive.
- **On an iPhone or iPad** (iOS 16.4 or later): open the web view in Safari, choose Share and then **Add to Home Screen**, open ag from the Home Screen, and turn notifications on there. Safari in a tab cannot.
- Browsers allow push only on an https address, or on localhost. A server behind its TLS proxy works as it is.

Each browser shows in the list on the page, where **Remove** forgets it. The server signs pushes with a key of its own, made the first time a browser turns push on and kept in its database, and drops a browser its push service no longer knows. A browser belongs to the last person who turned push on in it. The server sends only to push services on the public internet and follows no redirect. The same settings count for `ag mail watch` (see [Mail](mail.md#notifications)).

