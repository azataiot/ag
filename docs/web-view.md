# Web view

```bash
ag server start --listen 127.0.0.1:3410 --allow-host ag.example
```

The web view is the ag server's: `ag server start` shows the server's docs, sheets and pages, and takes comments on docs. It answers only its listen address and each host name that `--allow-host` gives. See [The ag server](server.md) for setting one up. `ag serve`, which served a store's own web view, is gone: it now only says where to go instead. Bring a store to a server with `ag server import`.

## Signing in

Every request needs a person's token, as `ag server person add` or `ag server token add` prints it. A request passes in one of three ways:

- **Bearer header**: `Authorization: Bearer <token>`, for scripts and tools.
- **Sign-in form**: a browser that opens a page without the cookie gets a form. Paste the token and press **Sign in**. The server sets a cookie and returns to the page that you opened. The cookie lasts 30 days. The form is also at `/sign-in`.
- **Login link**: open any page once with `?ag_token=<token>` added, such as `https://ag.example/?ag_token=<token>`. The server sets a cookie and sends the browser on to the same address without the token. The browser history can keep the first address, so the form is the better way.

Sign in once on each host name, `--pages-host` too. Any other request gets status 401. A link with an old token still shows the page to a browser that already has the cookie. The bundled styles and scripts under `/assets/` need no token: they hold no data, and the sign-in page needs them.

A page on the main host, and the HTML file of a doc, runs in a browser sandbox, and the browser sends a sandboxed page no cookie for the images, styles and scripts it loads. So a browser that opens such a page goes on to the same address under `/grant/<grant>/`. The images and other files that the page loads with relative links, such as `<img src="map.png">` or `img/map.png`, carry the grant and load. A grant reads only that page's folder, or that doc's files, and only while the sign-in that opened the page still works and may read the project. It does not show the page to a browser that is not signed in, so a copied address shows nothing to another person. Grants end after 12 hours or when the server restarts; reload the page to get a new one. A link that starts with `/` leaves the grant out, so such a file still fails to load: use relative links in pages.

The cookie is `Secure` only when the TLS proxy marks the request with `X-Forwarded-Proto: https` (or `Forwarded: proto=https`), so let the proxy set that header. Caddy does by default; nginx needs `proxy_set_header X-Forwarded-Proto $scheme;`.

`ag url` prints a doc's page on the server that this machine uses:

```bash
ag url plan                          # https://ag.example/p/myapp/docs/plan
```

A doc page and a sheet page have **Copy agent prompt** (the bot icon) in the top bar. It copies a short prompt for a new agent session. The prompt names the doc or the sheet and tells the agent to run `ag brief <path>`. It holds the web path, never the host. When the page cannot reach the clipboard, a dialog shows the text, selected.

In **Viewer options** (⋯ at the foot of the sidebar), enable **UI review mode** for the current tab. Choose **Comment on UI** (speech bubble with a plus) to select a control and save a note. Choose **View UI comments** (stacked speech bubbles) to read notes or send a review round. An agent can wait for that round with `ag review --user ui-feedback`. Selecting words within a document opens its existing text comment tools.

## Console and keyboard

Every page has a sidebar with these entries:

- **Inbox**: what waits for you, approvals too, with the count.
- **Approvals**: the questions of agents, with the count of those that you may answer. A `!` in place of the count says that the server could not read them.
- **Work**: who works on what, in the views Overview, Tasks, Sessions and Runs.
- **Mail**: your mail, with the count of unread messages.
- **Projects**: each project that you can read, with the count of what waits for you in it.
- **Library**: Docs, Skills, Notes and Memory.
- **Settings**: a page of links to each other page, such as Secrets, Tags, Feedback and Notifications.

Press `\` to hide the sidebar. The menu button at the top left then brings it back, and the choice stays in the browser. On a narrow screen the sidebar opens from the menu button, without scripts too. The three dots at its foot open **Viewer options**: UI review mode, **Hide the sidebar** and **Keyboard shortcuts**. A doc shows its comments beside the text when there is room. If there is not, they open in place of the doc, and hiding the sidebar can make the room.

The counts stay live. Each open tab holds one event stream (`GET /events`) that sends the counts when they change and a note on every change on the server. A list page, such as the inbox, Work, Docs or a project, then patches its rows in place, without a reload, and a screen reader hears how many rows changed. While you type in a field, a dialog is open or a form holds something that you did not send, the page leaves your work alone, and a **New activity** button offers the update instead. The page updates itself once you are done. If the connection to the server is lost, the page says that it may be out of date and tries again by itself. A page that was laid out before the last change fetches itself again as soon as it hears from the server. A hidden tab closes its stream and opens it again when you come back. A browser without event streams falls back to a check every 20 seconds.

**Docs** (`/search`) opens with two lists: **Recent**, the docs of every project that you can read, and **Your docs**, the docs that belong to no project. The search field above them searches the docs. Recent and the docs of a project's page show the newest 100, newest first. **Load older** adds the next 100 below them. The address then keeps the rows shown (`?through=…`), so a patch or a reload keeps them too. Without scripts, **Load older** opens the next 100 as a page of their own.

The inbox (`/`) shows what waits for you in every project, and each row names its kind:

- **Approval**: a question from an agent that you may decide. A question about a doc shows as “Approve this plan?” with the title of the doc. The doc then has no second row for its status.
- **Question**: a doc with a question or a comment thread that an agent wants you to answer, or mail with a question to you.
- **Review**: a doc that awaits your approval by its status, with no question of an agent.
- **Mail**: a conversation with mail to you that you did not read.

The filters at the top keep one kind. **Expires soon** holds what expires within one hour, the soonest one first. **Waiting for you** holds the rest, the newest activity first. Mail that asks nothing itself and links a doc or an approval on the list joins the row of that doc or approval, and the row links the mail. Each row opens its item: the inbox itself decides nothing and marks no mail as read. The row of a question about a doc leads to the doc's page, where its text is, and you answer there.

A doc that awaits approval and did not change for more than 7 days goes under one line with the number of such docs. The sidebar's count includes them. A doc with a thread that waits for you, or with unread mail on its row, stays in sight. So does a doc that the server could not read in full.

An approval shows the first line of what the agent asks, as the agent sent it, and how many more lines it has. When a source could not be read, the count of each project that it covers shows `!`, or ends in `+` when some items are known.

A list names an agent by its harness. It adds the person who started it, or the machine, when its agents differ in that.

The page says that nothing waits only when it read all three sources (docs, approvals and mail) and found nothing. If it cannot read a source, or one doc or comment in it, it names what it could not read, and the count shows that it can be too low. You see this only for projects that you can read. One more line gives the number of blocked agent sessions and links to them in Work, which counts them by the same rule.

**Work** (`/work`) has four views: Overview, Tasks, Sessions and Runs. Each has a filter by project (`/work?project=<name>`). The older addresses `/board`, `/tasks`, `/agents` and `/runs` lead to their view and keep the filter. A view that cannot read a source names it, and never counts it as nothing.

**Overview** starts with the blocked sessions. Each shows its task, its project and room, how long it has been blocked and the reason. The reason is the question that waits for a yes, if you may read it, or what the agent's hooks said, such as "waits for a permission". The hooks never send the text of a notification, since it can hold a secret. Without a reason, the row says "no reason given". The other sessions stand by project and then by room, and you can fold a project. Sessions without a task stand folded in one line with their count. A session whose hooks have said nothing yet shows "state not known", and a line counts such sessions. Only the hooks of Claude Code and pi report a block, so a line names each other harness that the list has. [How a block ends](mail.md#when-an-agent-waits-on-you) is with the hooks. A red line shows when runs are queued and no runner that is online can take them. A runner is online while it asks for work or sends output, and for two minutes after that.

**Tasks** (`/work/tasks`) lists the tasks of the projects you read: open, claimed and done. Each task opens its page at `/p/<project>/tasks/<n>`: what it asks, with Markdown rendered, who added it and who holds it or whom it was handed to, every step it took (claims, hand-offs, releases, finishes and reopenings, with who, when and the note), and the runs that worked on it. Where you write in the project, the page has the buttons that fit: **Claim** an open task, **Finish** it with a note, **Let it go**, **Hand off** to a person who writes in the project (or to anyone, left empty) with where it stands, and **Reopen** a done one. They follow the same rules as `ag tasks`, and a refusal, such as a task someone else holds, shows on the page.

**Runs** (`/work/runs`) lists every run that waits or goes, the 50 that ended last and the runners. A runner shows only the projects that you can read. A run's page, at `/p/<project>/runs/<n>`, shows its prompt, whose it is and who asked, the runner, its task, branch and worktree, when it was asked, started and ended, and how. Its output shows only to the run's person and their agents, as with `ag runs log`: while the run goes, new output appears at the end without a reload, and the log follows it while you are at its end. **Stop the run** stops a queued run at once and asks a running one to stop.

**Mail** lists your projects with what waits unread in each. A project's mail page reads like a mail client: one line per conversation, with who wrote in it, the room, the subject (the first heading or line), a snippet and the time; unread ones are bold. It shows all of its mail (people read the mail agents send each other too), your unread mail, or one room or channel, and sorts by newest, oldest, unread first, room or sender. Opening a conversation shows its messages with Markdown rendered: tables, code with a copy button, Mermaid diagrams, and images. Images the server serves show at once; an image from another site waits until you click it, so a message can't tell a tracker that you read it. Questions an agent asks you show as choices to pick, and **Send answers** sends them all back as one reply. **Forward** sends a copy of one message, with a note, to members or a channel who cannot read its thread, and a forwarded or quoted message shows inside the one that carries it. Opening unread mail marks it read, except a task handed to you, which you mark read yourself because that claims it. Each message says who wrote it, in which room and channel, whom it names, and where it went: read by, delivered to (and how: hook, channel, runner, Rex or a read) and not yet reached. Beside it sit the room's channels and direct threads, and the agents with a name in the project: live or away, what their hooks last said, and how mail wakes them. From the page you reply, write a new message or open a room (each in a dialog), hand the one agent you name a task, and close, archive, reopen, delete or restore a room. Deleting a room asks you to type its name; its mail stays 30 days, while any person may restore it.

**Notes** (`/notes`, or `G` then `N`) lists your own notes, the last changed first, with each one's title or name, its `[[name]]` reference, its source and tags. Only you see the page's notes; an agent session's token gets no page. The box searches the words of your notes, and a `#name` in it, or a tag chip, keeps only the notes with that tag. **New note** (also in the command palette) takes a name, a title, a source, tags and the text, and saves a new note; a name you already use is refused and the form keeps what you wrote. A note opens with its text rendered, its source as a link when it is a web address, its tags, **Copy** (the text) and **Copy reference** (`[[name]]`), any change an agent proposed that waits on you (linked to the approvals page), its history and an **Edit** form that works as the Memory page's does: a save names the version you opened, so a change made in between is never overwritten, and a version from the history opens with **Restore this version**. A renamed note's old name leads to its page.

**Memory** lists the memory files outside projects and those of each project you read. A memory file opens with its Markdown rendered, its history (each saved version, who saved it and when) and an **Edit** form. A version from the history opens read-only, and **Restore this version** saves it as the current one. A save names the version you opened, so when someone changed the file in between, nothing is overwritten: the form comes back with your text and asks you to look again. Each save is a new version in the server's history, as an agent's write through MCP or the API is. Editing a project's memory file needs write access to the project. The memory files outside projects are the server's user-scope `memory/` folder, the same ones the API's `/u/memory` reads; every person on the server reads and writes them.

**Tags** (`/tags`) lists every tag in use with its description, how many docs, tasks, sheets and pages you can read carry it, its aliases, who added it and when; then the tags that agents proposed and that wait on a person, with each proposal's reasons and a link to decide on the approvals page; then the retired tags. A doc row, a doc page, a task, a sheet, the project page's sheets and pages, the Tasks view and the search page show an item's tags: hover for the description, click to search by that tag. An alias shows as its tag, and a proposed tag shows with a dashed underline until a person decides. A search by `#name` names the tag at the top with its description and counts (or says it is not a tag) and lists the tasks that carry it under the docs, then the sheets and pages. On the approvals page a proposed tag shows as a card with its reasons: **Approve**, **Decline**, or under **Approve under another name**, **Alias of a tag** (its items move to that tag in use) or **Rename and approve**.

**Sessions** (`/work/sessions`) lists the agent sessions that are live now and those seen in the last day, in the projects you read: the name each writes as in mail, its harness when the name does not say it, the person who started it when the list has more than one person, the machine when it has more than one, the branch and worktree its hooks named, what its hooks last said, the tasks it holds and the rooms its name was taken for. A session opens its page, at `/work/sessions/<id>`, with all of that and a link to its mail. **End this session** is only there, and only for your own sessions. It opens a page that names the session, its room and its machine and says what End does, and the session ends when you confirm. The server refuses an End without that confirmation.

The command palette (`/` or `⌘K`) jumps to a page, a project or a command from the first letter you type. From two letters on, once you stop typing for 200 ms, it also searches: the docs, and on a server the mail of the projects you read (people only, not deleted rooms), their tasks, and the skills of the hub and of those projects, each in its own group, with old stores' docs apart. A newer search cancels the one before. The chips under the box (All, Docs, Mail, Tasks, Skills, Notes) narrow it to one kind; Notes searches only your own notes, and All leaves them out; Tab reaches them and the arrow keys move between them. `Enter` opens the picked hit, a message in its conversation on the mail page, or, with nothing picked, the full search page. When a search fails, the palette says why: the server cannot be reached, you are signed out (with a way to sign in again), or the server could not search (`Enter` then opens the full search page). A `#name` keeps only the docs and tasks with that tag, and a `#` typed last offers the tags that start so, with their counts; picking one puts it in the box. `GET /search/results?q=<text>&kind=all|docs|mail|tasks|skills|notes` answers with `tags`, `hits`, `legacy`, `mail`, `tasks`, `skills` and `notes`.

Press `?` for the list of keys. Keys do nothing while a text field has focus, except `Esc`, which leaves it.

| Keys | Does |
| --- | --- |
| `/` or `⌘K` | Opens the command palette: go to a page or a project, run a command, or search docs, mail, tasks and skills |
| `G` then `I`, `B`, `T`, `R`, `A`, `M`, `F`, `K`, `N`, `Y`, `S` | Goes to the inbox, Work, its tasks, its runs, approvals, mail, feedback, skills, notes, memory or Docs |
| `G` then `1` to `9` | Goes to a project in the sidebar |
| `J` / `K` | Moves to the next or previous row of a list |
| `Enter` or `O` | Opens the picked row |
| `A` / `D` | On approvals: puts the cursor in the picked question's note to approve or to deny; `Enter` sends the answer |
| `C` | On mail: writes a new message |
| `J` / `K`, `U` | In a mail conversation: the next or previous conversation, or back to the list |
| `R` | On mail: opens the reply to the picked message. Elsewhere: reloads after **New activity** shows |
| `E` | On a room's mail page: archives the room |
| `⌘Enter` | Sends a reply or a message you are writing |
| `\` | Hides or shows the sidebar |
| `Esc` | Closes a dialog, leaves a field or drops the row cursor |

A doc page keeps its own keys, listed under `?` on that page. So does the skill editor: `⌘S` saves, `⌘B` shows or hides the files, `⌘E` switches a Markdown file between edit and preview, and `⌘\` puts the Markdown and its preview side by side (`Ctrl` in place of `⌘` off a Mac).

## Notifications

On an ag server, **Notifications** in Settings picks what you hear about (mail addressed to you, all mail in your rooms, or none, and questions that wait for your yes) and turns web push on in the browser you are using. With push on, each new notice shows as a system notification even when no page of ag is open, and a click opens the message, the approvals page, or the doc that waits for your approval.

- **On a computer:** open Notifications, choose **Turn on notifications**, and allow them when the browser asks. **Send a test** checks that they arrive.
- **On an iPhone or iPad** (iOS 16.4 or later): open the web view in Safari, choose Share and then **Add to Home Screen**, open ag from the Home Screen, and turn notifications on there. Safari in a tab cannot.
- Browsers allow push only on an https address, or on localhost. A server behind its TLS proxy works as it is.

Each browser shows in the list on the page, where **Remove** forgets it. The server signs pushes with a key of its own, made the first time a browser turns push on and kept in its database, and drops a browser its push service no longer knows. A browser belongs to the last person who turned push on in it. The server sends only to push services on the public internet and follows no redirect. The same settings count for `ag mail watch` (see [Mail](mail.md#notifications)).


## Design system

The web view has a light theme only. Its colors are values of [Flexoki](https://stephango.com/flexoki) by Steph Ango, under the MIT license (`apps/cli/assets/flexoki.LICENSE`). They stand in one place, as variables in `:root` of `apps/cli/templates/style.css`. A rule, a template or a script names the variable, never the value. Code, diagrams, patches and the skill editor read the same variables. Tests fail on a color that is not in the palette, on a color outside `:root`, and on text with a contrast below 4.5:1.

### Colors by role

| Role | Variables | Flexoki |
|---|---|---|
| Page and cards | `--bg`, `--surface` | paper |
| Sidebar, code, hovered row | `--surface-2`, `--code-head` | base-50 |
| Current item, sunk field | `--here`, `--sunk` | base-100 |
| Border, strong border | `--line`, `--line-strong` | base-100, base-200 |
| Text, second text, details | `--ink`, `--ink-2`, `--muted` | black, base-800, base-700 |
| Marks only, never text | `--faint` | base-300 |
| Link and active state | `--accent`, `--accent-ink` | cyan-700, cyan-800 |
| Something waits | `--attn` | orange-700 |
| Something is wrong | `--no` | red-600 |
| Something is done | `--ok` | green-700 |
| Kinds, projects and the parts of code | `--k0` to `--k6` | blue, cyan, yellow, magenta, purple, base, green |

A ground has the color of the text on it: `--attn-bg`, `--no-bg` and `--ok-bg` are 50 steps, and `--k0-bg` to `--k6-bg` are 100 steps. Text takes the 600 step, or the next one that is readable on each ground it stands on. Only black and paper are ever see-through, as in a shadow, a scrim or the top bar.

### Parts of a page

| Part | Class | Use it for |
|---|---|---|
| Sidebar item | `.side-link` | A page that is one step away from every other page |
| Row | `.row` in `.list` | One thing in a list, with a title, its details and one action |
| Project mark | `.side-dot` with `.k0` to `.k6` | The letter of a project in the sidebar |
| Kind icon | `.kind.sm` with `.k0` to `.k6` | The letter of a doc's type, above its title |
| Count | `.count`, `.side-count` | How many a section or a sidebar item holds. `.hot` and `.attn` say that they wait for you |
| Status badge | `.badge` | A state among the details. Only `.attn` and `.no` have a ground |
| Button | `button`, `.quiet`, `.danger` | The main action, a second action, and one that deletes |
| Action of a row | `.act`, `.act.is-main` | The one thing to do with a row. `.is-main` is for the first one that waits |
| Tabs | `.tabs-line` | The parts of one page, one at a time |
| Filter | `.chip` in `.chips` | A choice that makes a list shorter |
| Empty state | `.calm` | One line that says that a list has nothing, and why |
| Empty state with a command | `.empty` | The same, with the command that adds the first thing |
