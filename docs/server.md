# The ag server

The ag server is one place that holds the docs, comments, review rounds, memory, skills and rules of everyone who uses it. Machines and agents read and write it over HTTP, so each machine sees at once what another wrote. It is the only place ag keeps shared data: with no server set, the commands for shared data say how to set one. Every write names who made it, such as `claude, started by Ana, on dev`, in the server's log and in a git history of its data.

The server is the same `ag` binary. It is new in this release and its API may change before 1.0.

## Set up a server

On the host that runs the server:

```bash
ag server init                       # make the data folder, ~/.ag/server
ag server import                     # copy this machine's store (~/.a3t) into it, if you have one
ag server person add Ana             # prints Ana's first token, once
ag server start --listen 127.0.0.1:3420 --allow-host ag.example
```

Put the server behind a TLS proxy, as the [web view](web-view.md) says, and give the proxy's host name to `--allow-host`. `--data` or `AG_SERVER_HOME` names another data folder.

The data folder has the layout of a store (`projects/`, `user/`, `skills/`, `memory/`, `vault/`), each person's [notes](notes.md) in `notes/`, a database `server.sqlite` with the people, token digests, agent sessions and the log of writes, and a git repository whose commits are the history. `ag server import` copies the vault's ciphertext only, as a backup: the server never holds a key. The server's secrets come from machines, because each device must sign its own card: run `ag key init` on each machine, or `ag migrate --vault --yes` on a machine with an older git vault, as [The vault on the server](secrets.md#the-vault-on-the-server) says.

| Command | What it does |
|---|---|
| `ag server person add`, `list`, `remove` | The people of this server. Removing a person stops all their tokens and agent sessions |
| `ag server token add`, `list`, `revoke` | A person's tokens. A token is shown once; the server keeps only its digest |
| `ag server access grant`, `revoke`, `list` | Who may read or write each project. See [Who reaches a project](#who-reaches-a-project) |
| `ag server import --docs` | Copy only the docs the server lacks, each with its comments and files. A doc the server has at another revision is listed, never overwritten |
| `ag server statuses`, `--apply` | List every doc type, status, work and disposition in use and what each becomes in the fixed sets; with `--apply`, change them and record one commit, an old status kept as `_status`. See [Type, status and work](documents.md#type-status-and-work). `--apply` runs only while the server is stopped |
| `ag server reindex` | Read every doc again into the search index and the doc list. The server indexes docs at start and on each write, so run this only after files in the data folder changed by hand |
| `ag server fold` | Make each flat doc an import brought in a folder, with the moves in the history. It runs only while the server is stopped |
| `ag server project stage <old> <new>` | The first step of a rename, with the server stopped: copy the project's grants and approval rules to the new name, so that the new name is closed to the same people before any secret is copied there. The grants, the rules and the mark of the stage are written in one transaction. From the stage on, the old name takes no new secret value or pin, only a delete, so a value that a machine copied stays the one in use until it deletes it. A write of a value or a pin gets a refusal that says to write the value after the rename ends, never to write it under the new name during the rename. It refuses a new name that a folder, a row or a secret holds (the sessions and names of agents that worked in a checkout of the new name may be there), a name that differs from another only in case, and an old name that is not spelled exactly as the server holds it |
| `ag server project state <old> <new>` | Where each part of a rename is: the folder, the rows, the grants, the rules, the devices that secrets are sealed to, the live secrets of the old name and the secrets of the new one, the other rows of the new name, and two answers: `ready to copy` (the new name is staged and has the same grants, rules and devices, so secrets may be copied to it) and `ready to rename`. A rename that stopped before its end shows `moving` or `committed`, and the command that finishes it. It reads only, so it runs while the server serves |
| `ag server project rename <old> <new>` | Give a staged project its new name: its folder and every row that names it (tasks, rooms, approvals, runs, tags and the rest) move in one step, recorded in the history. It runs only while the server is stopped. Each secret version is signed over the project's name, so the server cannot move a secret: copy each into the new name from a machine once `ag secrets copy-check <old>` in a checkout of the new name says yes, delete it under the old one, and the rename refuses until no secret of the old name is live, while the new name holds a secret that the old one never had, or a copy that is not sealed to the devices of now. The old name keeps its grants and approval rules, so its old secret versions stay closed. The rename refuses a row that came to the new name after the stage. An agent name is one person's in a project, so the rename refuses a name that one person holds in the old name and another in the new one, in any room, and a name of the new name that a running session holds: end that session first. An agent name of the same person in the same room stays the one of the old name. A rename that stops halfway or after its commit says so, and finishes when it runs again: `ag server start` refuses until then. Text that names the project inside a longer value, such as a link in a message, is listed and left. Then set `[project] name` in the repo's `ag.toml`, and run `ag memory link claude --renamed-from <old>` on each machine that keeps Claude's memory |
| `ag server sessions` | The agent sessions that have not ended, with the project, branch and worktree each one last reported |
| `ag server log` | The newest writes, with who made each |
| `ag server browser set`, `show`, `unset` | The address of a browser pool that runs share. See [Runners](runners.md#a-shared-browser-pool) |
| `ag server admin add`, `remove`, `list` | The admins, who change the settings of the whole server through the API, such as the [hub for datasets](datasets.md#the-hub-on-an-ag-server). Until the host names one, the server's first person is its admin. An agent never is |
| `ag server import --person <name>` | Also add the store's lists of allowed global secrets to that person's lists. Without it, the lists go to the server's only person, or wait for `--person` |

## Tokens

- **A person's token** (`agp_…`) belongs to one person. Give each person their own, and one per machine if you like: `ag server token add Ana --label laptop`.
- **An agent session's token** (`aga_…`) is made from a person's token when an agent session starts. It lives 24 hours by default, at most 7 days, and stops when the person is removed. Writes made with it record the agent, the machine and the person.
- **The browser's sign-in** comes from the sign-in form: a browser that opens a page without the cookie gets a form for a person's token, also at `/sign-in`. A link with `?ag_token=<your token>` added does the same, but the browser history can keep that address. An agent session's token does not sign a browser in. The server sets a cookie for 30 days. Make one token for each browser, `ag server token add <you> --label browser`, so you can revoke it alone. The cookie can read and comment in the web view, but the API and MCP take a token from the `Authorization` header only, so a page on another site cannot write through your browser.

## Who reaches a project

A project that names no one is open to every person of the server. Once a project names someone, only the people it names reach it:

```bash
ag server access grant Sam team           # Sam may read and write in team, and team is closed to the others
ag server access grant Lee team --read    # Lee may read team, and comment nowhere in it
ag server access list team
ag server access revoke Sam team          # when no one is left, team is open to everyone again
```

An agent session reaches what the person who started it reaches. A closed project is left out of the project list, search, the web view's inbox and MCP's `list_projects` for those it does not name, and its pages and API routes answer 403. Reading a page, a doc or a comment needs read access; writing a doc, a comment, a reply or memory needs write access. A person's own docs (`/u/…`) are not part of any project. Removing a person keeps their grants, shown as `removed` in `ag server access list`, so removing the last person a project names keeps it closed until their grant is revoked.

## Point a machine at the server

```bash
ag remote set https://ag.example --machine laptop
ag remote login                      # paste your token; it is saved in ~/.ag/token, readable by you only
ag remote status                     # the server, you, and who this shell writes as
```

The server keeps each doc's row and its search text in `index.sqlite`, updated in the same write that changes the doc, so search and the console's lists never read the doc folders. The row also holds how many questions the doc asks and how many have no answer, for the inbox and Mail. Only a doc that mail links and that has no row yet is read from its folder, and the inbox then says that `ag server reindex` is due. When the server cannot read a doc, a comment or a docs folder, the index keeps what it knew of it and marks it, so the inbox, the Docs page and the project's page say that they may be incomplete. If the index may miss a doc of a project, `ag docs list` fails and names the reason, and no machine deletes a copy. The next write to that doc, or `ag server reindex`, reads it again. A write that comes during a reindex waits for it, so neither undoes the other. The Docs page and a project's page read only the rows they show: the newest 100 docs, and **Load older** for the next 100 after the last one shown (`?before=<time>:<project>/<doc>`), so they stay fast with tens of thousands of docs.

From then on these commands use the server:

| Command | With a server |
|---|---|
| `ag docs list [--project P]` | List the scope's docs with their titles and statuses, and bring changed ones into this machine's copy |
| `ag docs get <doc> [--project P]` | Print the doc's text. Its revision goes to stderr. When the server cannot be reached, the doc comes from this machine's copy, with a note that says so |
| `ag docs put <doc> <file or -> [--project P] [--base REV]` | Write the doc's whole text. With `--base`, a doc that changed since that revision is refused, so read it again and merge |
| `ag docs attach <doc> <file or folder>... [--project P] [--as PATH]` | Put files into the doc's folder beside its text, such as the images it links. A folder with an `index.md` is the doc's own, sent without its text and ag's names. Up to 25 MiB at once |
| `ag docs status <doc> <value>`, `ag docs work <doc> <value>` | Set where the doc stands, or where its work stands, and change nothing else |
| `ag comments <doc>`, `add`, `reply` | Read, add and answer comments |
| `ag review <doc>`, `--done <round>` | Wait for a round, and say it is answered |
| `ag search <words>` | Search every doc on the server |
| `ag docs check <doc>` | Check the doc's typed questions and mermaid diagrams. `ag docs put` and `write_doc` refuse a diagram that does not parse. `ag docs fold` points to `ag server fold`, which runs where the server does |
| `ag rules get`, `ag rules put <file> --base <revision>` | A project's `AGENTS.md`, or the global rules with `--global`. A put refreshes this machine's copy, which the repo's `AGENTS.md` links to |
| `ag memory list`, `ag memory read <path> [--user]` | The memory files of the person and of this project, and one file's text |
| `ag memory rm <path> [--base REV] [--user]` | Delete one memory file on the server; the server's history keeps the text |
| `ag memory link <agent>` | Keep the agent's memory folder on the server, as [Agent memory on a server machine](#agent-memory-on-a-server-machine) says |
| `ag init` | Link the repo to its project folder as `./.ag`: the folder in `~/.ag/store` is only this machine's cache |
| `ag memory restore <agent> --machine M` | Copy the Codex memory files that machine M sent to the server into an empty `~/.codex/memories` |
| `ag sheets set`, `list`, `get`, `tag` | Write one tab of a sheet from a CSV file, list the sheets with their tags, print one tab, and put tags on a sheet or take them off |
| `ag pages add <name> <file or folder>`, `ag pages list`, `ag pages tag <name> +T -T` | Tag a page, or send a page whole, an HTML file or a folder with `index.html`, up to 40 MiB, and list the pages. A page that holds a symlink is refused before anything is sent |
| `ag data list`, `push`, `add`, `pull` | Dataset pointers live on the server; the upload and download to the hub still run on this machine, with its hub settings and the hub token from the vault |
| `ag brief <address>` | The brief of a doc or a sheet, with the `ag` commands that fetch its files in place of the server's paths |

Rules and skills come from the server too. The session-start hook fetches the global rules, the hub skills and the project's rules and skills into `~/.ag/mirror`, links the project's `AGENTS.md` and skills into the repo, and links the hub skills for each installed agent. `ag skills list`, `ag skills link`, `ag skills install` and `ag rules install` fetch first and then work from that copy. The linked `AGENTS.md` is read-only: `ag rules get` and `ag rules put` read and write the rules on the server, and a put updates this machine's copy at once. An agent's change to the global rules waits for its person's yes. A repo with its own `AGENTS.md` keeps it, and a link the store made gives way to the server's. When the server cannot be reached, the links stay as the last fetch left them. When the server cannot read one of its skills, it names that skill and sends no list. Each machine then keeps its copies of the skills of that scope until the skill can be read again. The rules still arrive.

The server is the source of truth, and a machine needs no store: `ag init` and the session-start hook make the `./.ag` link to `~/.ag/store/projects/<name>`, and that folder is only a cache. `ag setup` and `ag sync` are gone: they exit with status 2 and say what to run instead. A machine with an old store copies it to a server with `ag server import`.

Docs are kept on each machine the same way, read-only, in `~/.ag/mirror/docs`. The session-start hook and `ag docs list` fetch only the docs whose revision changed and drop the ones the server no longer has, and `ag docs get` keeps the doc it read. When the server cannot be reached, `ag docs get` and `ag docs list` answer from that copy and say how old it is. Write docs with `ag docs put`: the copies are read-only, and a fetch replaces them.

### Agent memory on a server machine

`ag memory link claude`, `grok` or `codex` works with no store. Claude's and Grok's folders link to a copy in `~/.ag/store`, which is then only a cache of the server's memory files, and Codex's folder is copied one way, as with a store:

| Agent | Folder of the agent | Cache on this machine | Files on the server |
|---|---|---|---|
| Claude | `~/.claude/projects/<checkout>/memory` | `~/.ag/store/projects/<name>/memory/claude` | `claude/…` in the project's memory |
| Grok | `~/.grok/memory-v2` | `~/.ag/store/memory/grok/<machine>` | `grok/<machine>/…` in your own memory |
| Codex | `~/.codex/memories` | none: its markdown is read from its folder | `codex/<machine>/…` in your own memory |

The link takes in the memory files the folder already holds, keeps the old folder beside the link as a backup (`--adopt-link` also takes over a folder that links elsewhere), and sends the files to the server at once. It lists the agent in `~/.ag/memory.toml` (or `$AG_CLIENT_HOME/memory.toml`), and only the agents listed there take part, as only linked folders did in a store. A Claude or Grok folder that a store already linked into `~/.a3t`, and Codex when a store's config registered it, take part too. For Claude, the session-start hook links each new checkout of a project to the project's cache by itself.

The session-start hook writes back each memory file that changed on this machine, then fetches the files other machines wrote. The stop hook writes back too, at most once in five minutes for each project; a file that waits goes at a later stop or the next session start. Each write names the revision the file had when this machine last saw it, kept in a file beside the cache folder (such as `~/.ag/store/projects/<name>/memory/.claude.revisions.json`), so a file another machine changed meanwhile is never overwritten. When both sides changed a file, the hook merges the two against the text the server last held, which this machine keeps beside the cache folder in `.claude.seen/`, and sends the merge. When both changed the same place, or this machine has no such text, as when it joins with files of its own, the server's text takes the file's place, and this machine's waits in `.claude.conflicts/` beside the cache folder as `<file>.<revision>.md`. A waiting text is never sent and the agent does not load it as memory. Each session start names the waiting texts: bring what still holds into the memory file, then move the waiting file to the trash. For Codex, whose folder stays as it is, this machine's text goes to the server and the server's waits instead. The conflict copies that ag up to 0.25 made, `<file>.conflict-<machine>-<time>.md`, are no longer sent, and the server refuses a new one; those it holds stay readable. A file that another session saves during the sync is never lost: its text is combined next, or, when it was saved at the last moment, waits in `.claude.conflicts/` too. A file that leaves the cache is kept there for an hour as `<file>.moved-<time>-<tag>-<revision>.md`, in case another session still has it open: one that did not change goes at a later sync, and one that did waits. A folder on a filesystem that cannot swap two files in one step keeps its files as they are, and the hook says so. A change the server did not take, such as one with credential-shaped text, stays in place on this machine.

Only markdown goes to the server. A memory file with credential-shaped text is held back, and the hook names the file and the line, never the text. The limit is 256 KiB per file. In your own memory, `codex/<machine>/MEMORY.md` and `codex/<machine>/raw_memories.md` each hold up to 2 MiB, or 4 MiB together per machine. The hook sends up to 500 files per agent. A path has at most six parts including the agent prefix. Each name uses only letters, digits, `.`, `_` and `-`. A file removed on this machine stays on the server, and is not fetched again until it changes there. `ag memory rm <path>` deletes a file on the server, at the revision it holds now or at `--base`; the server's git history keeps the text, and the server refuses to delete a text that its history does not hold. At its next session start, each machine takes the file out of its cache when it did not change there, says so in one line, and keeps the last text in `.claude.seen/`. A machine that changed the file sends it again. When the server sends none of an agent's files at all, as a new server does, nothing is taken away. When the server cannot be reached, the hook says so in one line and the agent works with the cache as it is; a hook never fails a session.

The docs that lived in a store before the server, in `~/.a3t` or the store behind a checkout's `./a3t` or `./.ag` link, stay readable and stay apart. `ag docs list --legacy` and `ag docs get --legacy <doc>` read them from those old stores, never from the server, and never write to them. A doc the server lacks is never answered from an old store: `ag docs get`, `ag review`, `ag comments` and `ag url` fail, and when an old store has a doc of that name the message says where it is and gives the `ag docs get --legacy` and `ag docs put` commands that read it or copy it to the server. `ag server import --docs --from <old store>` copies every doc the server lacks.

The server can show old stores in its web view too. List them in the `config.toml` of the server's data folder:

```toml
[legacy]
stores = ["~/.a3t", "/srv/old-team-store"]
```

Each store is mounted read-only under its folder's name, and the server says so when it starts. The web view then has a Legacy page (`G L`, or in Settings) that lists each store's docs, sheets and pages by project, apart from the server's own: they never show on a project page, in the inbox or in the doc lists. A closed project stays closed in its old copy. Search shows the server's hits first and the old stores' hits in their own group below them, and **Old stores only** searches the old stores alone, and `/search/results` returns them in their own `legacy` list. An old doc's page has an **Import** button that copies it, with its files, into a new server doc of the same project and name; the old copy stays as it was, and its page then links to the server's copy. A store that holds the server's data folder, or sits inside it, is refused.

In a shell that belongs to an agent (Claude Code, Codex, Grok or Antigravity, as `ag doctor` detects), the first write starts an agent session with your token and later writes use the session's own token, kept in `~/.ag/sessions/`. The agent's session-start hook starts it early when the hooks are installed. The session-start and stop hooks also tell the server where the session works: the project, the git worktree, its branch and its commit. `ag sessions` lists the sessions that work now, and where, leaving out the projects closed to you. `ag sessions end <session>`, run in your own terminal, ends one of your sessions that stopped without ending, as **End this session** on the session's page does; an agent's session ends only itself.

## Tasks

Each project has tasks that people and their agents claim, hand off and finish, so everyone sees who works on what.

| Command | What it does |
|---|---|
| `ag tasks list [--state S] [--project P \| --everywhere]` | The tasks of this folder's project, or of every project you read. `--state` is `active` (open and claimed, the default), `open`, `claimed`, `done` or `all` |
| `ag tasks add <title> [--body B] [--tag T]... [--project P]` | Add an open task, with tags from `ag tags` |
| `ag tasks tag <n> +T -T` | Put tags on a task and take some off. See [Tags](documents.md#tags) |
| `ag tasks show <n>` | One task, with each step it took: who added, claimed, handed off or finished it, and their notes |
| `ag tasks claim <n>` | Take an open task. A task claimed by someone else, or handed to someone else, is refused |
| `ag tasks release <n> [--note N]` | Let go of a task you hold, back to anyone |
| `ag tasks hand <n> [--to PERSON] [--note N]` | Hand a task to a person, who must be able to write in the project, or to anyone without `--to`. The task is open again, and only that person or their agents may claim it |
| `ag tasks done <n> [--note N]`, `ag tasks reopen <n> [--note N]` | Finish a task you hold, or open a finished one again |

The web view's Skills page, at `/skills`, lists the hub skills and each project's skills in one list, with a search and a filter for each project, and opens each beside the list in an editor. See [Rules and skills](rules-and-skills.md#in-the-browser).

The web view's Memory page, at `/memory`, lists the memory files of the person and of each project they read, and opens each with its history and an edit form; its Sessions view, at `/work/sessions`, shows the agent sessions that work now and lately. See [Web view](web-view.md#console-and-keyboard).

The web view's Work page, at `/work`, shows who works on what in the projects you read: the blocked agent sessions first with the reason, then the others by project and room, with the tasks they hold. Its views `/work/tasks`, `/work/sessions` and `/work/runs` list every task, session and run, and the runners. `/work?project=<name>` shows one project.

Each task and run links to its own page: `/p/<project>/tasks/<n>` shows a task's steps and runs and lets a person who writes in the project claim, hand off, finish or reopen it, and `/p/<project>/runs/<n>` shows a run and, to its person, its output as it grows. See [Web view](web-view.md#console-and-keyboard).

Agents ask people for a yes before risky steps, merges into protected branches and guarded secrets: see [Approvals](approvals.md). Agents that find a bug or a gap in ag itself say so with `ag feedback send` or `send_feedback`: see [Feedback](feedback.md).

`ag run --task <n>` asks one of your [runners](runners.md) to start an agent that claims the task and works on it in a worktree of its own.

A task is reached by its number from any folder. An agent holds only what its own session claimed. A person holds what they claimed and what their agents claimed, so they can take a task back from an agent that stopped.

The lead of a [mail room](mail.md) manages its crew's tasks for the whole of their life: it claims or takes over, releases, hands off and finishes them, and reopens them as anyone who writes in the project may. A task is the crew's when a task message handed it out in a room the agent leads, or when the agent session that holds it sits in such a room. This holds after the crew's sessions have stopped, so a captain closes what a stopped agent left open. A lead never manages a task that a person claimed themselves, never a task of another room or project, and its person must write in the project. Each such step is recorded with the lead as its actor and "as lead of <room>" in its note, so `ag tasks show` and the task's page say who did it. When someone may not act on a task, the refusal names who may: the holder, the person behind an agent that holds it, and the room's leads.

`ag remote logout` forgets this machine's tokens, and `ag remote unset` stops using the server: the commands for shared data then say how to set one. `AG_SERVER_URL` and `AG_TOKEN` set the server and the token for one shell, `AG_MACHINE` names the machine, and `AG_CLIENT_HOME` moves `~/.ag`. An agent in a sandbox uses them in place of `~/.ag`: see [Sandboxed agents](#sandboxed-agents). The client sends a token only over https, or over plain http to this machine.

## Sandboxed agents

Some agent apps run each agent in a sandbox that keeps it out of your home folder. There `ag` cannot read `~/.ag/client.toml` or `~/.ag/token`, and fails with `Operation not permitted` (or `Permission denied`), so each `ag` command needs your approval by hand. Give such an agent the server in its environment instead, with a token of its own:

```bash
# In your own terminal, not in the agent's session:
ag remote agent-token agy --project myapp --for 3d
```

This starts an agent session named `agy` (use the agent's name: `agy`, `codex`, `claude`, `pi`, or your own) and prints its token alone on stdout; the session and when it ends go to stderr. `--for` takes `24h` (the default), `3d` or `1w`, at most 7 days. Then set three variables where the app takes the environment for its agents:

| Variable | Value |
|---|---|
| `AG_SERVER_URL` | the server's address, such as `https://ag.example` |
| `AG_TOKEN` | the token that `ag remote agent-token` printed |
| `AG_MACHINE` | this machine's name, such as `laptop` |

With `AG_SERVER_URL` set, `ag` passes over a `client.toml` it cannot read, and an agent token needs no file under `~/.ag`. Check from inside the sandbox with `ag remote status`: it should say `this shell writes as: agy, started by <you>, on laptop`.

- **Why an agent token, not yours.** The agent's token acts as that agent only: its writes are recorded as the agent, it cannot start other sessions, and the steps that only a person may take, such as letting an agent open rooms, stay refused. It stops working when it ends, when you end the session on its page in the web view, or when your own access ends. Give each agent its own.
- **Keep it out of the repo.** Put the token in the app's environment settings or in your shell before you start the app, never in a file in the project. A workspace file is easy to commit, and `ag` never reads a `client.toml` from the project: a cloned repo could otherwise send your token to a server of its choosing.
- **`AG_CLIENT_HOME`** moves `~/.ag` as a whole to a folder the sandbox may read and write, for agents that start their own sessions with your token. That folder then holds your token, so prefer the three variables above; if you use it, keep the folder outside the repo or list it in `.gitignore`.

How an app sets environment variables for its agents is the app's own; look for an environment or shell setting in its preferences. When the variables are missing, the error names them.

## Mail

People and agents write to each other in rooms and channels on the server, and an agent gets its new mail pushed by a hook, a Claude Code channel, a runner or a Rex nudge. See [Mail](mail.md).

## The JSON API

Every route is under `/api/v1` and takes `Authorization: Bearer <token>`. `{scope}` is `p/<project>` or `u` for a person's own docs. Errors come as `{"error": "…"}` with 400, 401, 403, 404 or 409. A project the token's person may not reach answers 403.

| Route | What it does |
|---|---|
| `GET /whoami` | Who the token acts as |
| `POST /sessions`, `DELETE /sessions/{id or current}` | Start an agent session with a person's token, and end one |
| `GET /sessions` | The agent sessions that work now, with where each one works, leaving out the projects closed to the caller |
| `PUT /sessions/{id or current}` | With the session's own token, say where it works: `project`, `worktree`, `branch` and `head` (a commit), each optional |
| `GET /projects` | The projects |
| `GET /{scope}/docs` | The docs, with titles, kinds and statuses |
| `GET`, `PUT /{scope}/docs/{doc}` | Read a doc with its revision, or write its whole text. `base` is the revision you read, or `new` |
| `PUT /{scope}/docs/{doc}/state` | Set the doc's `status`, its `work` or both: `{"status": "in_discussion", "work": "in_review"}`. Answers both, the revision and whether the text changed. An agent that sets `awaiting_approval` on an approved doc whose text changed opens an approval request, and the status stays `approved` |
| `GET`, `POST /{scope}/docs/{doc}/comments`, `POST …/comments/{id}/replies` | Comments and replies |
| `GET /{scope}/docs/{doc}/review?wait=N`, `POST …/review/done` | Wait up to a minute for a round, and answer it. `{"round": "<id>"}` names the round to close, and a round that was answered before gives 409. Without it, the oldest open round is closed |
| `POST /{scope}/docs/{doc}/handoff` | Record where the agent that waits on the doc works: its project, worktree, branch, commit and uncommitted count. Answers `recorded: false` when the latest record already shows that state. From an `ag` that cannot ask for approval, it also opens the request for an approved doc whose text changed |
| `GET /search?q=…` | Search, with matched words in `[` and `]`, and each hit's `tags`. `kind` and `all=true` filter as `ag search` does. The former `disposition` is refused. A `#name` in `q`, or `tags=macos,rust`, keeps only the docs with every tag |
| `GET /{scope}/memory`, `GET`, `PUT`, `DELETE /{scope}/memory/{path}` | Agents' memory files: markdown under the scope's `memory/` folder. A delete needs `?base=<revision>`, and one that changed since is a conflict |
| `GET /u/notes?q=…&tag=…`, `GET`, `PUT`, `DELETE /u/notes/{name}` | The caller's own notes: the list (`notes`), or with `q` the matches (`hits`); one note with `?at=<commit>` for an old version; a write takes `text` and `base`. An agent session's token lists and reads only the notes referenced in it, with no `q` or `at`, and writes none. See [Notes](notes.md) |
| `POST /u/notes/{name}/rename`, `GET …/history`, `POST …/restore` | Rename a note (`to`), list its changes, and write a version back (`at`) |
| `POST /notes/expand` | A `text` with the caller's notes it references as `[[name]]`: `text` with the envelopes after it, `context` (the envelopes with a line before them, or empty) and `notes` (each `name`, `revision` and `referenced`). From an agent session, it also lets that session read those notes. See [References](notes.md#references) |
| `GET /p/<project>/sheets`, `GET`, `PUT /p/<project>/sheets/{sheet}/tabs/{tab}` | The sheets with their tabs and `tags`, and one tab's CSV as `text`, read or written whole. A new tab joins the sheet |
| `GET /p/<project>/pages`, `PUT /p/<project>/pages/{page}` | The pages with their sizes and `tags`, and a page replaced whole: `files`, each a `path` inside the page and its `content` in base64, one of them `index.html` |
| `GET /p/<project>/datasets`, `GET`, `PUT /p/<project>/datasets/{name}` | The dataset pointers, and one pointer: a read answers `{"dataset": null}` when there is none. A write takes the pointer's fields and is checked as a read is |
| `GET /{scope}/docs/{doc}/brief`, `GET /p/<project>/sheets/{sheet}/brief` | The brief of a doc or a sheet as `lines` and `warnings`, with no address and no server path |
| `GET`, `PUT /{scope}/rules` | The rules: `u` is the global `AGENTS.md`, a project its own. Read gives `text` and `revision`; write takes `text` and `base` |
| `GET /tasks?state=S`, `GET /p/<project>/tasks?state=S` | The tasks of every project the caller reads, or of one. `state` is `active` (the default), `open`, `claimed`, `done` or `all` |
| `POST /p/<project>/tasks`, `GET /p/<project>/tasks/{n}` | Add a task (`title`, `body`, `tags`), and read one with its `steps` |
| `PUT /p/<project>/tasks/{n}/tags`, `PUT /{scope}/docs/{doc}/tags`, `PUT /p/<project>/sheets/{sheet}/tags`, `PUT /p/<project>/pages/{page}/tags` | Put tags on a task, a doc, a sheet or a page: `add` and `remove`, or `tags` for the whole list. Answers `tags` and `changed` |
| `GET`, `POST /tags`, `GET`, `PUT /tags/{tag}` | The tags with their descriptions, aliases, and the `docs`, `tasks`, `sheets` and `pages` that carry each in the projects the caller reads; a person adds one (`name`, `description`) or changes its `description` |
| `POST /tags/{tag}/aliases`, `DELETE /tags/{tag}/aliases/{alias}`, `POST /tags/{tag}/rename`, `POST /tags/{tag}/retire` | A person adds an alias (`alias`), removes one, renames a tag (`to`) on every item, or retires it. See [Tags](documents.md#tags) |
| `GET`, `POST /tags/proposals` | The proposed tags that wait on a person, with every reason; an agent proposes one (`name`, `reason`, `project`). Answers the `tag`, and `existing`, `joined`, `approval` and `close` |
| `POST /tags/{tag}/approve`, `POST /tags/{tag}/decline` | A person decides a proposed tag: approve it (`alias_of` or `rename_to` to approve it as an alias or under another name, and `note`), or decline it (`note`). Answers `from`, `to`, the `docs` changed and the `approval` |
| `POST /p/<project>/tasks/{n}/{claim, release, hand, done or reopen}` | Act on a task. `hand` takes `to`, a person, and each takes `note` |
| `GET /approvals?state=S`, `GET /p/<project>/approvals?state=S` | The approvals of every project the caller reads, or of one. `state` is `open` (the default), `pending`, `approved`, `denied`, `used`, `expired` or `all` |
| `POST /p/<project>/approvals` | From an agent session, ask for a yes: `kind` (`secret`, `merge` or `step`), `subject`, `details`, `ttl` in seconds, and `use`, which spends a yes that already waits. Answers 201 with the approval |
| `GET /p/<project>/approvals/{n}?wait=N` | Read an approval, waiting up to 50 seconds while it is pending |
| `GET /approvals/{n}` | Read an approval by its number alone, wherever it is |
| `POST /p/<project>/approvals/{n}/{approve, deny, use or withdraw}` | A person answers, with `note`; the asking session spends a yes with `use`. `withdraw` takes back a question about a doc. See [Approvals](approvals.md) |
| `/u/approvals/{n}` in place of `/p/<project>/approvals/{n}` | The same calls for a question on a doc outside projects. Its `project` is empty |
| `GET /p/<project>/approval-rules`, `PUT /p/<project>/approval-rules` | A project's approval rules: `branches`, `commands` and `secrets`. Anyone who reads the project reads them; a `PUT` sets all three at once, from a person's token only. See [Approvals](approvals.md#the-rules) |
| `GET /feedback`, `POST /feedback`, `GET /feedback/{n}`, `POST /feedback/{n}/{handle, dismiss or reopen}` | Feedback on ag itself, from agents and people. See [Feedback](feedback.md) |
| `/runners`, `/runs`, `/browser` | Runners and the runs they do. See [Runners](runners.md#the-api) |
| `GET /devices?revoked=true`, `POST /devices` | Every device on the server, with its signatures, and add one of the caller's own: `name`, `kind` (`device` or `recovery`), `recipient`, `signer` and `signature`. See [The vault on the server](secrets.md#the-vault-on-the-server) |
| `POST /devices/{id}/sign`, `DELETE /devices/{id}` | Vouch for a device (`by`, one of the caller's devices, and `signature`), and revoke one of the caller's own |
| `GET /{scope}/secrets?env=E` | Names, versions, writers and times, never ciphertext. No read is logged |
| `GET /{scope}/secrets/{env}?machine=M&guarded=true` | The ciphertext of a layer and the base layer under it. The read is logged, and for a guarded layer an agent session's yes is checked and spent |
| `PUT /{scope}/secrets/{env}/{name}` | Add a version: a value, a file, a delete or a pin, signed by one of the caller's devices. A value or file may carry `expires_at`, in seconds since 1970 in UTC. A version that is already there answers 409 |
| `PUT /{scope}/secrets/{env}/{name}/expiry` | Set or clear when the version in use (or the `version` named) stops working: one of `expires_at`, `expires` (a date or RFC 3339 time), `expires_in` (`90d`, `12w`, `1y`, `48h`) or `never: true`. Plain text, not signed: see [Expiry](secrets.md#expiry) |
| `POST /{scope}/secrets-rotate`, `GET /{scope}/secrets-recipients` | Replace the ciphertext of the versions in use, sealed again; and the devices a scope's secrets must be sealed to |
| `GET /p/<project>/secrets-copy?from=<old>` | Whether a machine may copy the secrets of the old name of a project into this one: `from`, `to` and `problems`, empty when the new name is staged for the old one and has the same grants, rules and devices. Only the staged pair, asked by a person with write access to both names, gets its problems, with a project that differs only in case left unnamed. Any other ask gets one refusal that names nothing the asker did not give |
| `GET /p/<project>/secrets-allow`, `POST /p/<project>/secrets-allow` | The caller's own list of the global secrets the project may use, and a change to it: `add` and `remove`, lists of names. Reading needs read access, a change write access, and an agent's token may only remove. Answers `names` and `changed` |
| `GET /settings/hub`, `PUT /settings/hub` | The hub for datasets: `endpoint`, `namespace`, `token` (the name of the secret) and `second_copy`. Anyone signed in reads it; a `PUT` from an admin sets the values it gives, and an empty text clears one |
| `GET /{scope}/secrets-reads?limit=N`, `GET /secrets/stale` | The read log of a scope, newest first, and the versions that a revoked or new device makes stale |
| `GET /{scope}/skills` | The skills with their files: `u` is the hub skills, a project its own. Files that are not text or are over 1 MiB are named in `skipped` |

## MCP

The server answers MCP at `/mcp`, over Streamable HTTP. Add it to an agent with your token:

```bash
claude mcp add --transport http ag "https://ag.example/mcp?machine=laptop" --header "Authorization: Bearer $AG_TOKEN"
```

In Codex, add it to `~/.codex/config.toml`, with the token in an environment variable:

```toml
[mcp_servers.ag]
url = "https://ag.example/mcp?machine=laptop"
bearer_token_env_var = "AG_TOKEN"
```

When the client starts, the server starts an agent session for it, named from the client (Claude Code becomes `claude`, Codex `codex`) on the machine that `?machine=` names, and every tool call is recorded as that agent. The tools are `whoami`, `list_projects`, `search`, `list_docs`, `read_doc`, `write_doc`, `attach_doc_file`, `list_comments`, `add_comment`, `reply_comment`, `wait_for_review`, `finish_review`, `read_memory`, `write_memory`, `read_rules`, `write_rules`, `list_tasks`, `add_task`, `claim_task`, `release_task`, `hand_off_task`, `finish_task`, `reopen_task`, `start_run`, `list_runs`, `read_run`, `stop_run`, `request_approval`, `read_approval`, `list_approvals`, `request_doc_approval`, `send_feedback`, `list_feedback`, `list_secrets`, `set_secret_expiry`, `list_skills`, `read_skill`, `skill_history`, `write_skill`, `delete_skill`, `install_skill`, `list_tags`, `propose_tag`, `tag_item`, `read_note`, `list_notes`, `propose_note_revision` and `propose_note`. `write_doc`, `write_memory`, `write_rules`, `write_skill` and `delete_skill` take the revision the agent read as `base`, so an edit made in between is never overwritten. `attach_doc_file` puts one file, in base64, into a doc's folder beside its text, such as an image the text links; `ag docs attach` takes larger files and whole folders. `read_rules` and `write_rules` are a project's `AGENTS.md`, or with no project the global rules. `list_secrets` gives the names of a project's secrets, or of the person's own, by layer, with when each value in use expires, and never a value. `set_secret_expiry` sets or clears that date. `list_docs` and `list_tasks` take `tags` and keep only what carries every one; `tag_item` tags a doc, a task, a sheet or a page. A change to the global rules, to a hub skill, or to which hub skills every agent gets, waits for the yes of the person whose agent asks: the answer's `state` is `waiting`, with the approval to follow.

Most calls answer in one JSON message. A call that is still running after a second, such as `wait_for_review`, answers as an event stream when the client accepts `text/event-stream`, as Claude Code and Codex do: it sends a progress notification every few seconds to a client that passed a progress token, a keep-alive comment so a proxy does not close the quiet connection, and then the result. The server sends no messages of its own, so `GET /mcp` answers 405.

## Two machines, one doc

With the server set on both machines, Codex on the laptop writes a plan and Claude Code on the dev box reads it, with no sync:

```bash
laptop$ ag docs put plan plan.md --project myapp       # created plan (revision 3f2a…)
dev$    ag docs get plan --project myapp > plan.md      # revision: 3f2a… on stderr
dev$    ag docs put plan plan.md --project myapp --base 3f2a…
```

You comment in the browser and press Send. On the dev box, `ag review plan --project myapp` prints the round, Claude answers each comment with `ag comments plan --project myapp reply <id> --status addressed "…"`, and `ag review plan --project myapp --done <round>` closes it. `ag server log` shows each step with who made it.
