# Commands and agent hooks

## Commands

| Command | What it does |
|---|---|
| `ag init` | Link this repo to its project folder as `./.ag`, start the project's `skills.toml` and link its skills and rules from the ag server |
| `ag setup`, `ag sync` | Gone: shared data lives only on an ag server. They exit with status 2 and say what to run instead: `ag remote set <url>` or `ag server init`, and `ag server import` for an old store |
| `ag doctor` | Report the ag server, this machine's key and device, the links, the hooks and the detected agent. It ends with exit code 1 when a Mac still has its key in a file |
| `ag path [--user]` | Print the folder of this project, or the folder for docs that span projects |
| `ag worktree list`, `add`, `cp`, `cd`, `remove` | Git worktrees of this repo, also as `ag wt`. See [Worktrees](worktree.md) |
| `ag worktree slim`, `pin`, `unpin`, `warm` | Free the space that kept worktrees hold in build and dependency folders, keep chosen ones out, and restore one later |
| `ag shell zsh`, `bash`, `fish` | Print the shell code that makes `ag wt cd` change directory and completes every command |
| `ag config get <key>` | Print a `[workflow]` value from `ag.toml`, with its default |
| `ag config check [--file PATH]`, `ag config schema` | Validate project settings or print the bundled schema |
| `ag url <doc>` | Print the web address of a doc: its page on the ag server |
| `ag search <words>` | Search the docs of all projects and of the user scope. `#name` in the words, or `--tag name`, keeps only docs with that tag |
| `ag comments <doc>` | Read the comments on a doc, add one with `add`, or answer one with `reply` |
| `ag docs list` | List a scope's docs on the ag server, kept on this machine to read when it cannot be reached. `--legacy` lists the docs of this machine's old stores instead |
| `ag docs get`, `ag docs put` | Print a doc's text, or write it whole. `--base` refuses a write over a newer edit. `ag docs get --legacy` reads an old store's copy |
| `ag docs attach <doc> <file or folder>...` | Put files into a doc's folder beside its text, such as the images it links |
| `ag docs ask <doc>` | From an agent's session, ask a person to approve a doc's text, or files beside it with `--file`. See [Approvals](approvals.md#approval-of-a-doc) |
| `ag review <doc>` | Wait for the next round of comments and for the answers to approval requests, or answer the round with `--done <round>` |
| `ag brief <address>` | Print what an agent needs to join the work on a doc or a sheet |
| `ag docs tag <doc> +T -T` | Put tags on a doc and take some off |
| `ag docs check` | Check the typed questions and mermaid diagrams of a doc or of Markdown files (`--path`). `ag docs fold` points to `ag server fold` |
| `ag sheets set`, `list`, `get`, `tag` | Write, list and print tables with tabs, and tag them |
| `ag pages add`, `list`, `tag` | Add, list and tag HTML pages |
| `ag data push`, `add`, `pull`, `list` | Datasets and models on a Xet hub |
| `ag data hub` | Print the ag server's hub for datasets, or as an admin set it with `--endpoint`, `--namespace`, `--token-name` and `--second-copy true\|false`. See [Datasets](datasets.md#the-hub-on-an-ag-server) |
| `ag memory link`, `list`, `read`, `rm`, `restore` | Memory files on the ag server, which `ag memory link` keeps the agent's folder in. `rm` deletes one file there, and each machine drops its unchanged copy. `restore` copies a machine's Codex memory files back into an empty folder |
| `ag note list`, `add`, `show`, `edit`, `cp`, `search`, `history`, `rename`, `rm`, `restore` | Your own notes on the ag server, which no one else reads. See [Notes](notes.md) |
| `ag note proposals`, `proposal`, `accept`, `decline` | The changes agents proposed to your notes, with a word diff, to accept, edit first or decline. See [Proposed changes](notes.md#proposed-changes) |
| `ag note expand [file]` | A text with the notes it references as `[[name]]` added after it, as an agent gets them. See [References](notes.md#references) |
| `ag skills list`, `link`, `install` | Skills of the ag server's hub and of this project |
| `ag skills check [path]` | Check each skill's SKILL.md: its frontmatter, name and description. Fails on an error |
| `ag skills new <name> -d <description>` | Write a new skill with its SKILL.md. `--global` for a hub skill, `--project` for another project |
| `ag skills show`, `history <name>` | Print a skill, or one version of it with `--at <commit>`; list every version with who wrote it |
| `ag skills edit <name>` | Open the skill's SKILL.md in `$EDITOR`, then write it back against the version it was opened at |
| `ag skills pull <name>`, `push [path]` | Copy a skill into a folder to change it, then write the folder back. A copy that is out of date is refused |
| `ag skills rm <name>` | Delete a skill |
| `ag skills enable`, `disable <name>` | Give a hub skill to every agent with `--global`, or to this project only |
| `ag rules install` | Link the global rules file for each agent |
| `ag rules get` | Print the project's `AGENTS.md`, or the global rules with `--global`, and its revision on stderr. `--project` names another project |
| `ag rules put <file>` | Write the project's `AGENTS.md`, or the global rules with `--global`, whole from a file, or from stdin with `-`. `--base` is the revision you read, or `new` |
| `ag hooks install` | Write the ag hook entries into the settings of an agent |
| `ag key init`, `recovery` | The keys of this machine, and its device and the recovery key on the ag server |
| `ag devices`, `trust`, `revoke`, `recovery` | The devices on the ag server that may read your secrets, and which of them this machine trusts. See [Add a machine](secrets.md#add-a-machine) |
| `ag secrets set`, `list`, `run`, `history`, `use`, `delete`, `import`, `rotate` | Secrets in the vault on the ag server. A machine with no server has none, and each command says how to set one |
| `ag secrets expiry` | Show, set or clear when a secret stops working (`--expires DATE`, `--expires-in 90d`, `--never`). `set` takes `--expires` and `--expires-in` too. See [Expiry](secrets.md#expiry) |
| `ag secrets allow`, `disallow` | Let this project use a global secret, or stop it. The list is your own on the ag server, never in the repo |
| `ag serve` | Gone: the web view is `ag server start`'s. It exits with status 2 and says what to run instead |
| `ag tags`, `add`, `describe`, `alias`, `unalias`, `rename`, `retire` | The server's tags, which docs and tasks carry. A person keeps the list. See [Tags](documents.md#tags) |
| `ag tags propose <tag> <reason>`, `approve`, `decline` | An agent proposes a tag the list lacks; the person who started it approves or declines it |
| `ag tasks list`, `add`, `show`, `tag`, `claim`, `release`, `hand`, `done`, `reopen` | The tasks on the ag server: who works on what, and hand-offs between agents and people. See [The ag server](server.md) |
| `ag approvals list`, `show`, `wait`, `approve`, `deny`, `ask`, `withdraw`, `rules` | The questions agents ask people on the ag server before risky steps, merges and guarded secrets, and the rules that decide what asks. See [Approvals](approvals.md) |
| `ag feedback send`, `list`, `show`, `handle`, `dismiss`, `reopen` | Feedback on ag itself: agents report a bug, a missing command or wrong docs, and people mark it handled. See [Feedback](feedback.md) |
| `ag mail send`, `inbox`, `read`, `reply`, `done`, `wait`, `watch`, `notify`, `room`, `channel`, `hooks`, `bridge`, `import` | Rooms, channels and task messages between people and agents on the ag server. See [Mail](mail.md) |
| `ag runner start`, `list` | This machine's runner, which starts agents in worktrees for the runs asked of it. See [Runners](runners.md) |
| `ag run [prompt] [--task N]`, `ag runs`, `show`, `log`, `stop` | Ask a runner for a run, and follow, read or stop runs. See [Runners](runners.md) |
| `ag sessions` | The agent sessions that work now on the ag server, with each one's id, project, branch and worktree. See [The ag server](server.md) |
| `ag sessions end [<session>]` | End an agent session: a person ends any of theirs in their own terminal, an agent only its own. Frees the mail names it held, as after a restart |
| `ag server init`, `start`, `import`, `person`, `token`, `admin`, `sessions`, `log` | Run an ag server: one place for docs, comments, reviews and memory. See [The ag server](server.md) |
| `ag remote set`, `login`, `status`, `logout`, `unset` | Point this machine at an ag server, so `ag docs get`, `ag docs put`, `ag comments`, `ag review` and `ag search` use it |
| `ag update` | Install the latest release, or the release of a tag |
| `ag migrate` | Show how to move this machine, this repo and this install from the former names to ag: `~/.a3t` to `~/.ag/store`, `./a3t` to `./.ag` and the command `az` to `ag`, and the list of global secrets from the project file to your list on the ag server. `--yes` makes the change. See [Move from az to ag](install.md#move-from-az-to-ag) |
| `ag hook session-start`, `ag hook stop`, `ag guard` | The commands that the agent hooks call. Hooks installed before the rename call them as `az`, and `ag hooks install` replaces them |

Each command prints its flags with `--help`.

## Agent hooks

The agent hooks do the work at each session of Claude Code and Codex, on a machine that uses an [ag server](server.md). You do not run `ag init` by hand there:

```bash
ag hooks install --all   # or one of: claude, codex, agy, grok, pi
```

The installer writes up to three hooks:

- **Session start**: links the project to its cache folder as `./.ag`, replacing a former `./a3t` link, then links the rules, the worktree include file, the project skills and the hub skills from the server.
- **Stop**: writes linked agents' memory to the server.
- **Guard**: refuses a tool call that names a key or a decrypted secret.

Each hook calls `ag`, such as `ag hook stop`. An install replaces a hook from before the rename that calls `az`, and adds no second one.

The server holds the docs, rules and skills. Both hooks write linked agents' memory to the server, as [Agent memory on a server machine](server.md#agent-memory-on-a-server-machine) says. On a machine with no server, session start and stop do nothing.

Session start and stop do nothing in a repo whose `ag.toml` lacks `store = "ag"` (or the former `store = "a3t"`). The guard works in every folder, because the keys open the secrets of every project. In a project with approval rules, on the ag server or in its `ag.toml`, the guard also holds an agent's push to a protected branch, `gh pr merge` and listed commands until a person says yes: see [Approvals](approvals.md). A hook never fails a session: each problem becomes one line for the agent.

Antigravity, Grok and pi get only the guard. On a machine with only those agents, run `ag init` and `ag skills install --all` by hand.

pi has no hooks file, so its guard is an extension that ag writes whole, `~/.pi/agent/extensions/ag-guard.ts`. It hands each tool call to `ag guard` before it runs, and a call the guard refuses does not run. When `ag guard` cannot run, the call is refused too. pi loads the extension in a new session, or after `/reload`. A file of that name that ag did not write stays as it is.

The installer adds its own entries to the settings of each agent and leaves every other entry alone. This table shows what ag does for each agent:

| Agent | Name | Hooks file | Hooks | Global rules link | Skills folder |
|---|---|---|---|---|---|
| Claude Code | `claude` | `~/.claude/settings.json` | session start, stop, guard | `~/.claude/CLAUDE.md` | `~/.claude/skills` |
| Codex | `codex` | `~/.codex/hooks.json` | session start, stop, guard | `~/.codex/AGENTS.md` | `~/.agents/skills` |
| Antigravity | `agy` | `~/.gemini/config/hooks.json` | guard | `~/.gemini/AGENTS.md` | `~/.agents/skills` |
| Grok | `grok` | `~/.grok/config.toml` | guard | `~/.grok/AGENTS.md` | `~/.agents/skills` |
| pi | `pi` | `~/.pi/agent/extensions/ag-guard.ts` | guard | `~/.pi/agent/AGENTS.md` | `~/.agents/skills` |

When `CLAUDE_CONFIG_DIR`, `CODEX_HOME` or `PI_CODING_AGENT_DIR` is set, the hooks, the permission rules and the global rules link use that folder in place of `~/.claude`, `~/.codex` or `~/.pi/agent`, as the agent does. `ag memory` and the skills folders still use the default folders.

Two flags add more to the same run:

```bash
ag hooks install --all --permissions --rules
```

- **`--permissions`**: lets Claude and Codex use this machine's cache, `~/.ag/store`, and run `ag` with no prompt. `ag secrets set`, `delete`, `rotate`, `import` and `use` still prompt, and an edit in the vault is refused. Claude gets entries in `permissions` of `~/.claude/settings.json`. Codex gets the cache folders `projects`, `user`, `skills` and `memory` in `writable_roots` of `~/.codex/config.toml`, never the vault, and its own rules file, `~/.codex/rules/a3t.rules`. Grok and agy get no permission rules yet.

  `ag secrets run` and `ag key` do not prompt. An agent with these rules can run any program with your secrets, and can register this machine's keys on the ag server.
- **`--rules`**: links the global rules file, as `ag rules install` does.

`ag doctor` names each agent with missing permission rules.

Codex skips a new or changed hook until you trust it. After an install, run `/hooks` in Codex and trust the ag hooks. `ag doctor` names each ag hook that Codex does not trust yet.
