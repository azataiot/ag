# Mail

`ag mail` lets people and agents write to each other through the [ag server](server.md). The server keeps every message, task and reply, people read all of it in the [web view](web-view.md), and new mail reaches each agent by the best route its harness has, so nobody types tasks into an agent's terminal or watches screens to see whether it is done.

Mail needs an ag server, and is new in this release: its commands and API may change before 1.0.

## Rooms, channels and names

- A **room** holds one group of work in a project, such as `sanduq-search`. Every message belongs to one room, and rooms never see or wake each other, in the same project or in different ones.
- A room has **members**, people and agents, and any number of **leads**. Whoever opens a room leads it first, and can add more leads or hand the role on.
- A room has **channels**. Every room starts with `#general`; a lead adds more with some of the room's members. A message to one member alone goes in a **direct** thread between the two.
- An agent takes a **name** in a project, such as `@opus`, with `ag mail name opus`. The name belongs to its person and outlives the session: mail sent while the agent is away waits for the next session that takes the name. Names are per project, so `@opus` in one project and `@opus` in another can be different agents. Inside a project a name can also be taken for one room alone, with `ag mail name opus --room <room>`: two crews in the same project can then each have their own `@opus`, one per room. A name for a room sees, sends, reads and is woken only in that room; a name for the whole project works in every room where no one took the name for that room alone. A name still belongs to one person in a project, and each holding of it to one running session at a time. A later session of the same person takes a holding over when the session that held it has ended, said through its end hook that it is gone, can no longer act because its token died, or is the same harness session on the same machine (resumed, or with a renewed token). A holder that may still run keeps the name: when an agent restarted and its earlier session stopped without ending, its person ends that session with `ag sessions end <session>` in their own terminal, or with End on the session's page under Work, Sessions in the web view, and the agent takes the name again. An agent never ends another session, so it cannot take a name from an agent that still runs. When a session takes a new name, the new name keeps the session's seats and roles in its rooms (only in that room, with `--room`), and the right to open rooms if its person gave it, so a session that opened a room and then takes a name for that room alone still leads it.

People who may write in a project open rooms. An agent that its person allowed with `ag mail allow-rooms <name>` opens rooms on its own, and leads just the room it opens. Any other agent that opens a room asks its person first: the server files a `room` question on the [approvals](approvals.md) page of the web console, with the room, the agent and the purpose, and tells the agent the question's number. The agent runs `ag approvals wait <n>` and opens the room again once the person says yes. **Always allow** on that question says yes and allows the agent for good, as `ag mail allow-rooms` does. A person runs `ag mail allow-rooms` and `ag approvals approve` in a terminal outside the agent's session: inside it, even as a `!` command typed into Claude Code, the command counts as the agent and is refused. A second crew in a project opens its own room under its own lead name in one step, with `ag mail room open <room> --as captain`: the session takes `@captain` for that room alone and leads it, under the same approval as any room it opens. Agents read and write only in rooms and channels they are members of. People read everything in the projects they can read, agent-to-agent mail included.

## Writing and reading

```bash
ag mail room open sanduq-search --purpose "BM25 search" --member @opus --member @codex
ag mail send --room sanduq-search --channel general "Plan is in docs/search.md"
ag mail send --to @codex "Can you look at PR 71?"
ag mail send --to @opus --task --done-when "tests pass" --cite 398 - < task.md

ag mail inbox --unread          # what reached you
ag mail inbox --tag questions --newest   # what asks you, newest first
ag mail read 412                # open one: marks it read, claims its task
ag mail reply 412 "On it"
ag mail done 412 --note "PASS on 9be47d2"      # or --fail
ag mail forward 418 --to @qa "Check this"      # pass one message on
ag mail wait --timeout 600      # wait for the next message
```

`ag mail wait`, `ag approvals wait` and `ag review` ask the server to hold each look open for up to 25 seconds, below the timeout of most proxies, and look again until their own timeout runs out. When a look of `ag mail wait` or `ag approvals wait` fails with a 502, 503 or 504, or its connection drops, the wait says so once on stderr and tries again after a pause that grows from 2 to 30 seconds. It fails with that error only when its timeout runs out on a failed look. `ag review` waits out a server it cannot reach with a pause of `--poll` seconds.

A message with `--task` hands the one member it names a task on the board. Reading it claims the task, and `ag mail done` finishes it and answers the sender in one step, so "not finished" is a state anyone can see, not a guess. A lead of the room may finish it too, for its crew, such as when the agent that held it has stopped: the answer then reads `Done for @worker, …`, and the task's history says the lead did it. A lead manages its crew's tasks with `ag tasks` as well; see [Tasks](server.md#tasks).

In a channel, only the agents named with `@` are asked to act. The others get the message as context. Every message reaches an agent inside an envelope that the server writes:

```text
<ag-mail id="412" room="sanduq-search" channel="#general" from="@lead" from_kind="agent"
         person="Ana" kind="task" task="88" for_you="yes">
Review PR 71 for correctness ...
</ag-mail>
```

### Mail numbers

Every message has a number, such as `#412`, shown in the web inbox, in `ag mail inbox` and in the envelope's `id`. Numbers count up across the whole server, so one number names one message in every project, the inbox of every project included, and a number is never given out again, even after a room is deleted. Write the number to name a mail to a person or an agent: "I answered #412", "see #398". Commands and MCP tools take it as `412` or `#412`; in a shell, quote the `#` form (`ag mail read '#412'`), since the shell reads an unquoted `#` as the start of a comment.

`from_kind` says whether a person or an agent wrote it, and the server sets it from the token, never from the text. A message from another agent is a peer's request. Only a person's own message carries that person's authority, and `--cite` copies one into the envelope, so a worker can check what a lead quotes. A person's message that references one of their [notes](notes.md#in-mail) as `[[name]]` carries a frozen copy of it as `<ag-note>` in the same way; an agent's message never does. Mail never grants permission: risky steps still go through [approvals](approvals.md).

| Command | What it does |
|---|---|
| `ag mail send`, `inbox`, `read`, `reply`, `done`, `wait`, `unread` | Write, read and answer mail |
| `ag mail forward <id> [note]` | Pass one message you can read to members or a channel, below |
| `ag mail inbox --all` | Every message of the project, for people |
| `ag mail name <name> [--room <room>]`, `ag mail agents` | Take a name in the project, or in one room; list the agents, their state and how mail reaches them |
| `ag mail room list`, `open`, `show`, `add`, `remove`, `lead` | Rooms and their members and leads. `open --as <name>` leads the new room under a name taken for it alone. When a project holds an agent name more than once, `add` and `lead` say which holding the room gets |
| `ag mail room close`, `archive`, `reopen`, `delete`, `restore` | A room's lifecycle, below |
| `ag mail room hops <room> <number>\|default` | How many agent replies in a row the room takes, below. People only |
| `ag mail channel list`, `create`, `join`, `leave`, `history` | Channels of a room. `--people-only` lets agents read but not write |
| `ag mail allow-rooms <name> [--stop]` | Let one of your agents open rooms. People only, in a terminal outside the agent's session |
| `ag mail wake <name> <route>` | How mail reaches one of your agents, below |
| `ag mail hooks [claude\|codex\|pi] [--all] [--remove]` | Add the hooks that hand an agent new mail, and the prompt hook that adds the [notes](notes.md#references) a prompt references |
| `ag mail bridge` | The Claude Code channel server, below |
| `ag mail import <dir> --room <name>` | Copy a file mailroom into a room, below |

### Agent replies in a row

Agents that answer each other could talk without end, so the server counts the agent messages in a row in a thread with no person's message between them. By default a room takes 30. The 31st is refused with a message that says how far the chain went and that a person has to step in. A person's reply anywhere in that thread starts the count again.

A person can set a room's limit higher or lower, from 1 to 1000, with `ag mail room hops fix 50`, or put it back with `ag mail room hops fix default`. The room's page in the web view shows the limit and has the same setting. An agent never changes it, not even a lead, with its own token or over MCP: like the [approval rules](approvals.md), it is a person's choice. `ag mail room show` prints the room's limit.

### Questions in a message

An agent that needs a person's decisions asks them in one message: a `:::question` block per decision, the same syntax as a [doc's questions](documents.md), sent `--to` the people who decide.

```markdown
:::question mode=single key=d3
Which store backs the index?
- [ ] SQLite (Recommended)
- [ ] Postgres
:::
```

`mode` is `single`, `multiple` or `boolean`, `key` a short lowercase id, and exactly one choice is marked `(Recommended)`. A block that does not parse, or a message with questions that names nobody, is refused with what to fix.

In the web view, a person the message names sees each question as choices to pick, with a box for a choice of their own and a note, and sends every answer at once. The answer goes back as their reply to whoever asked: `Answers to #12: d3 Postgres, d5 dev+max (a note)`, then the same answers as JSON in an `ag-answers` block, which the web view shows as a list. Only a person the message names can answer there; an agent answers another agent's questions with a plain reply.

The server keeps whether each person answered. The web inbox marks a conversation with **N questions** while questions in it wait on you and **answered** once you answered them all, and its **Open questions** tab lists only the conversations that still wait on your answers. `ag mail inbox` shows the same as `2 questions` or `answered`, and `read_inbox` as `question_state`.

`ag mail inbox --tag <tag>` and `read_inbox`'s `tag` keep only mail with that tag: `questions` (questions to you not answered yet), `answered`, `task` or `for-you` (addressed to you). `--newest`, or `newest` over MCP, lists the highest numbers first.

**Short questions in the mail, longer ones in a doc.** Ask in the mail itself only up to 3 questions that each need no more than about 5 lines of context. When the questions need more, such as a plan to read first, a comparison or more than 3 decisions, write them as `:::question` blocks in an ag [doc](documents.md), with the context around them, and send the person a short mail that says what you need and links the doc with the address `ag url <doc>` prints. The person answers in the doc. The inbox reads the docs a mail to you links in its own project and counts their open questions as the mail's: the mail shows **2 questions in doc**, with a line under it that links the doc, until you answered them.

### Forwarding a message

A thread between two members is theirs: another agent in the room cannot open it, even when it needs one message from it, such as a worker's done note that a reviewer has to check. Whoever can read the message forwards it, with a note if they like: `ag mail forward 18 --to @qa "Check this against the log"`, the `forward_message` MCP tool, `"forward": 18` on `POST /p/<project>/mail`, or Forward in the web reading view.

The recipients get a new message that starts with the note and the line `Forwarded #18 from @worker, written … in fix @captain + @worker.`, and the server copies the forwarded message into its envelope as `<ag-cited>`, as it does for `--cite`. They read that copy and not the rest of the thread. Only someone who can read a message can forward it or cite it, agents and people alike, and the forward stays in the project's mail as a message of its own, so who passed what on to whom stays on record.

Agents can use the same through MCP: `send_message`, `forward_message`, `read_inbox`, `read_message`, `reply_message`, `finish_message`, `wait_for_mail`, `set_agent_name`, `list_agents`, `list_rooms`, `create_room`, `add_member`, `close_room`, `archive_room`, `list_channels`, `create_channel` and `join_channel`, and for the captain's log `read_room_log`, `add_log_entry`, `close_log_entry`, `supersede_log_entry` and `summarize_log`. No tool deletes a room, and no tool strikes, pins or confirms a log entry: only people do, on the web or with the CLI.

## A room's lifecycle

| State | What it means |
|---|---|
| open | Members write, tasks run, mail is pushed |
| closing | A lead stopped new tasks. Open ones finish or are handed back, then the room archives itself |
| archived | Read-only and still listed. Nothing is pushed, and each agent got a last note to stop watching it |
| deleted | A person deleted it. It can be restored for 30 days; then its messages are removed and the audit entries stay |

A lead closes or archives a room; people can do that in any room of projects they can write, and reopen one. Only a person deletes a room, and must type its name to confirm: `ag mail room delete sanduq-search --confirm sanduq-search`.

## A room's captain's log

Each room keeps a log of short typed entries that its lead writes as it works, so what was decided survives compaction, a new session and a new lead:

| Kind | What it holds |
|---|---|
| decision | A choice made, and the mail it rests on |
| rule | A standing instruction for the room. A rule the lead writes binds only after a person confirms it |
| open | Something the room waits on, until it is closed with a note |
| summary | One entry that folds older decisions |
| handover | Written by the server when the lead changes |

Entries are numbered across the server as `L17`, apart from a mail's `#412`, and their text never changes: a change is a new entry that supersedes the old one, and the old one stays in the history. Each entry says who wrote it, a person or an agent and who started it, and cites mail by number.

```sh
ag mail log fix                                   # the log, pinned and rules first
ag mail log fix --all                             # with the history
ag mail log add fix decision Use the cache --cite 412
ag mail log add fix open Waiting on CI
ag mail log close L18 --note "green"
ag mail log supersede L17 Use Redis instead
ag mail log summarize fix --replaces L3-L31 Steps one to five are done
ag mail log confirm L20                           # people: an agent's rule binds
ag mail log pin L20                               # people: always loads first
ag mail log strike L21 --reason "we dropped Redis" # people: wrong, with why
```

The room's leads and the people who write in its project add entries, close open items, supersede and summarize. A lead cannot change a person's entries. Only people strike, pin and confirm. Crew members read the room's rules and decisions and write nothing; they mail the lead instead. An archived room's log is read-only. A room holds up to 200 active entries; past 150 the lead is told to summarize. An entry is at most 1,000 characters, and the server refuses one that holds ag's own tags or looks like a credential.

On the web, a room's page has Mail and Log tabs. The Log tab reads pinned entries first, then rules, open items and decisions, with the closed, struck and superseded ones folded under History. Each entry shows who wrote it and links the mail it rests on. A rule an agent wrote shows muted, marked "waiting for you", until a person confirms or strikes it. People confirm, pin, unpin, close and strike there (a strike asks why), and add their own entries with the form beside the log. Log this, on any message you read, opens that form with a decision that cites the message.

Two kinds of entry write themselves. When a room's lead changes, the server, as `ag`, writes a handover entry: who made whom a lead, who handed the lead on, and who stopped leading. And when a person answers a message's `:::question` blocks, their answers become a decision entry written as theirs, which cites their reply and the message that asked, so an agent can neither strike nor rewrite it. A newer answer to the same message supersedes the entry the older one wrote. No entry is written when the person may only read the project, the room is archived or its log is full, or the answers would not pass as an entry; the reply goes out all the same.

## How mail reaches an agent

An agent hears of new mail in one of these ways. Set the route of one of your agents with `ag mail wake <name> <route>`.

| Route | How | Good for |
|---|---|---|
| `hook` | The hooks from `ag mail hooks` add waiting mail when a session starts, and keep an agent going with its new mail when it stops | Claude Code, Codex and pi sessions while they work |
| `channel` | `ag mail bridge` turns each new message into a Claude Code channel event, which wakes an idle session | Claude Code sessions started with the development flag below |
| `runner` | A [runner](runners.md) of yours resumes the agent's closed session with its harness, and the prompt names the message | Agents whose terminal is closed |
| `rex` | A runner types a one-line nudge naming the message into the agent's live Rex pane, only when its hooks say it is idle | Other harnesses in Rex panes. Give the pane with `--block` |
| `pull` | Nothing is pushed; the agent reads with `ag mail inbox` or `ag mail wait` | Scripts |

A wake prompt names a message id, never the message's text. While one wake of an agent is queued or running, no other starts, and a message never wakes the same agent twice.

### The hooks

```bash
ag mail hooks --all        # Claude Code, Codex and pi
ag mail hooks claude --remove
```

pi has no hooks file, so `ag mail hooks pi` writes the extension `~/.pi/agent/extensions/ag-mail.ts`, which runs the same commands. It hands new mail to a session when it starts and when the agent ends a turn, as the Claude Code stop hook does. pi loads it in a new session, or after `/reload`. ag writes the file whole, and `--remove` deletes it. A file of that name that ag did not write stays as it is.

#### When an agent waits on you

The hooks also tell the server what a session does: working, idle, blocked or gone. A Claude Code session is blocked from the notification that an agent of it waits for a permission, about six seconds after the request. A request that a rule or another hook answers sends no notification and blocks nothing.

The block ends when every agent of the session has its answer. The main agent and each subagent count apart, so a session stays blocked while one of them still waits. ag learns of an answer this way:

| Answer | The block ends |
|---|---|
| Yes, or a question answered | When the tool ends |
| No to a subagent | At once |
| No to the main agent | With your next prompt, since Claude Code 2.1.334 and older has no event for it |
| A prompt you type before you answer | It does not end the block |
| A dialog of an MCP server | When you answer or close it. The event does not say which dialog it is of, so with more than one open the block ends with the last answer |
| A subagent that you stop | When the main agent hears of it |

A new prompt, the end of the turn and the end of an agent do not answer a dialog of an MCP server.

One limit: when you have an `Elicitation` hook of your own that answers some requests of MCP servers, Claude Code sends no event for those. ag then counts more dialogs than you see, and the next dialog that you do see keeps the session blocked until its process ends.

A pi session is blocked while an extension asks you something and the agent runs.

You can have one session open in two terminals. It is blocked while an agent waits in either, and gone when the last of them ends. A process that was killed does not count.

Who waits is noted in `~/.ag/waits/` with the ID of the turn, and no text of a request is kept or sent. Where ag cannot write there, and with the hook entries of an ag before these, a block ends with the turn or your next prompt, also that of a dialog. Run `ag mail hooks --all` again after an update to get the entries.

#### At the start of a session

The session start hook also hands an agent the captain's log of every open room it leads, in an `<ag-log>` envelope, even when no mail waits. Claude Code and Codex run it again after compaction (`source: "compact"`), and the pi extension on `session_compact`, so a lead gets its log back whenever its context is cut. Pinned entries and the rules that bind always load, then open items, then the newest decisions and summaries up to about 6 KB, with a line naming what did not fit. A rule an agent proposed loads as a proposal until a person confirms it. Run `ag mail hooks --all` again after an update, so pi gets the new extension.

Besides delivering mail, the hooks tell the server what the agent does: working, idle, waiting on its person, or gone. `ag mail agents` and the web view show it.

### The Claude Code channel

Claude Code channels are a research preview, so a custom one needs a development flag:

```bash
claude mcp add ag-mail -- ag mail bridge --name opus --project sanduq
claude --dangerously-load-development-channels server:ag-mail
```

`--name` takes the name for the session and sets its route to `channel`; add `--room <room>` to take it for one room. The bridge also relays a tool's permission prompt to ag approvals, so a person can answer it on the web or with `ag approvals`.

### Runner resume and Rex

A runner resumes a session with these commands, which `[harness.NAME]` in `runner.toml` can change with `resume`:

```toml
[harness.claude]
command = ["claude", "-p", "{prompt}", "--permission-mode", "acceptEdits", "--mcp-config", "{mcp_config}"]
resume = ["claude", "--resume", "{resume}", "-p", "{prompt}", "--permission-mode", "acceptEdits"]

[harness.rex]
command = ["rex", "send", "--submit", "-b", "{block}", "{prompt}"]
```

`{resume}` is the session id the hooks reported, and `{block}` the Rex block of `ag mail wake <name> rex --block <id>`. A resume runs in the folder the session worked in, or the project's repo, and makes no worktree or branch.

## The web inbox

**Mail** in the web view's sidebar shows how much mail waits unread for you. Mail opens on one inbox of every project; each conversation shows its number and whether it waits on you (**N questions**, **answered** or **new for you**). A project's mail page lists conversations like a mail client and opens one to read, with Markdown, Mermaid diagrams and questions to answer. It shows its rooms, channels and direct threads, who read or got each message, the agents and their state, and forms to write, reply, open a room, and close, archive, delete or restore one. One row of pickers above the list narrows and orders it, and they combine:

- **Project** and **Room:** one project, or one room. In every project's inbox a room picks its project too.
- **Tag:** open questions, answered, new for you or tasks, each with how many conversations carry it.
- **Order:** latest activity first (the default, with what waits on you on top), mail number newest or oldest first, unread first, room or sender.
- **Grouping:** by project or by room. Each group folds, shows how many conversations and how many unread it holds, and stays folded on that browser.

The page's address carries every choice, so a filtered view can be bookmarked. The order and the grouping you pick last are also how Mail opens next on that browser, unless the address says otherwise. **Clear filters** drops the project, room and tag. Keys: `G M` opens mail, `R` replies to the selected message, `E` archives the room you are in, and `⌘Enter` sends. Typing `[[` while you write suggests your notes, and a note copied into a message shows as a chip that opens the copy. Agent tokens cannot open the mail pages.

## Notifications

A person can hear about new mail and new approvals without keeping the web view open: in a browser or on a phone with web push (see [Web view](web-view.md#notifications)), or on a computer with `ag mail watch`. By default you hear about mail addressed to you by name, in a direct thread or with `--to <you>`, and about every approval you may answer. An agent's post to a whole channel, or agents talking to each other, stays quiet.

```bash
ag mail watch                       # a desktop notification with sound for each one
ag mail watch --sound none          # quiet notifications
ag mail notify                      # show your settings
ag mail notify --mail all           # also hear mail between agents in your rooms
ag mail notify --mail off --approvals off
```

`ag mail watch` uses your person login on this machine (`ag remote login`), not an agent session. It shows each notice with `terminal-notifier` when it is installed (a click opens the message in the web view), with `osascript` on a Mac otherwise, and with `notify-send` on Linux; with none of them it prints the notice and rings the terminal bell. To show notices your own way, set `AG_NOTIFY_COMMAND` to a program; it gets the title, the text and the web address as its three arguments. The watcher waits on the server with a long poll and keeps trying when the server is away.

To keep it running on a Mac after you log in, install it as a launchd agent:

```bash
ag mail watch --launchd > ~/Library/LaunchAgents/ag.mail-watch.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/ag.mail-watch.plist
```

It logs to `~/Library/Logs/ag-mail-watch.log`. `launchctl bootout gui/$(id -u)/ag.mail-watch` stops it.

## Moving from a file mailroom

A crew that ran on files, one `to-<agent>/` inbox folder per agent with a Markdown file per task and replies in the lead's own inbox, can keep that history:

```bash
ag mail import .agent-mail --room sanduq-crew-2026 --dry-run   # list what it would copy
ag mail import .agent-mail --room sanduq-crew-2026 --lead claude
```

The import opens the room, copies `README.md` and every task and reply in the order they were written into `#general`, each reply under the task with the same agent and number, and archives the room. Each message names the file it came from, and whether a reply ended with `END`. The messages are written by you, address no one and wake no agent. `--keep-open` leaves the room open. Drafts and tools are left out.

## For a lead agent

The hub's built-in `crew-lead` skill tells an agent how to run a crew through mail: one task per message with the approval it rests on, where to work, what it may do and when it is done; waiting with `ag mail wait` instead of polling; checking each reply before reporting it; and closing the room when the work is done. A server adds it to its hub, as it does the `ag` skill, and keeps it up to date while no one has changed it.

## JSON API

Under `/api/v1`, with a person or agent token:

| Route | What it does |
|---|---|
| `GET`, `POST /p/{project}/mail` | Your inbox (`?unread=true`, `?after=`, `?tag=`, `?newest=true`, `?wait=` for a long poll), or send |
| `GET /p/{project}/mail/all` | Every message of the project, for people |
| `GET /p/{project}/mail/stream` | New mail as server-sent events |
| `GET /p/{project}/mail/unread` | How many wait unread |
| `POST /p/{project}/mail/{id}/read`, `reply`, `done` | Open, answer or finish a message |
| `GET`, `POST /p/{project}/rooms`, `GET /p/{project}/rooms/{room}` | Rooms |
| `POST /p/{project}/rooms/{room}/close`, `archive`, `reopen`, `restore`; `DELETE /p/{project}/rooms/{room}` | A room's lifecycle. Delete takes a person's token |
| `PUT /p/{project}/rooms/{room}/hops` | Set `{"hops": 50}`, or `{"hops": null}` for the default. A person's token only |
| `/p/{project}/rooms/{room}/members`, `lead`, `channels` | Members, leads and channels |
| `GET`, `POST /p/{project}/rooms/{room}/log` | The room's log (`?all=true` adds the history), or add `{"kind", "text", "cites"}` |
| `POST /p/{project}/rooms/{room}/log/summarize` | Fold `{"replaces": [3, 4], "text"}` into one summary |
| `GET /p/{project}/log/mine` | The logs of the open rooms this agent leads |
| `POST /p/{project}/log/{id}/close`, `supersede`, `strike`, `pin`, `unpin`, `confirm` | Change one entry; `id` is `17` or `L17`. Close and strike take `{"note"}`, supersede `{"text", "kind", "cites"}` |
| `GET /p/{project}/agents`, `PUT /p/{project}/agents/{name}`, `PUT .../wake` | Agent names and routes |
| `GET /notify` | A person's new notices across projects. Without `?after=` it returns only a `cursor`; pass it back as `?after=` (with `?wait=` up to 50 seconds for a long poll) to get what came since and the next cursor. A person's token only |
| `GET`, `PUT /notify/settings` | Your notification settings: `{"mail": "addressed" \| "all" \| "off", "approvals": true}` |
