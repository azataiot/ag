# ag

**One store for everything your coding agents write and read: docs, memory, skills, rules and secrets, the same on every machine and in every project.**

ag is a command line tool. Its command is `ag`. It keeps agent data in a git repository that you own, outside your projects, and syncs it between machines.

ag was named a3t, with the command `az`, before the rename. `az` and the project file `az.toml` still work, and `ag migrate` moves a setup to the new names: see [Move from az to ag](docs/install.md#move-from-az-to-ag).

## Beta status

ag is in beta and under active development. Before 1.0, configuration formats, specifications, and APIs may change between releases. We may remove obsolete behavior, so upgrades can require changes to your configuration or integrations.

## Why

You run coding agents in many repos and on more than one machine. Then these problems start:

- A plan that an agent wrote on the laptop is not on the server.
- Each agent keeps its memory on one machine, and no other agent can read it.
- Rules and skills are copied into each repo, and the copies drift apart.
- API keys sit in `.env` files, and an agent can print them.

ag puts all of this in one store, and each repo gets a link to its own folder there. Git syncs the store. Secrets go to a second, encrypted vault. A web view lets you read each doc and comment on it.
## Quick start

### With your coding agent

Paste this prompt into Claude Code, Codex or another coding agent:

```text
Install and set up ag on this machine. Follow https://raw.githubusercontent.com/azataiot/ag/main/docs/agent-setup.md step by step. Ask me for each value that it needs.
```

The agent finds your platform, installs `ag` from a release, connects the store, the vault, your agents and your repos, and reports the result. [docs/agent-setup.md](docs/agent-setup.md) holds the steps that it follows.

### By hand

Create two empty private git repositories, one for the store and one for the vault. Install `ag` (see [Install](docs/install.md)). Then:

```bash
ag setup --store-remote git@example.com:you/store.git --vault-remote git@example.com:you/vault.git
cd ~/code/myapp
printf '[project]\nname = "myapp"\nstore = "a3t"\n' > ag.toml
ag init                  # link ./a3t to this project's folder in the store
ag hooks install --all   # Claude Code and Codex sessions now link and sync by themselves
```

Write a doc as `./a3t/docs/plan/index.md` and run `ag sync`. Commit `ag.toml` to your repo. On a second machine, run the first line, then `ag init` in a checkout of the repo. The doc is there.

For secrets, run `ag key init` on each machine, and approve each new machine from one that has the secrets. [Secrets](docs/secrets.md) has the steps.
## What you get

ag gives you these things:

- **Docs that follow you**: a plan, a research note or a report is a folder in the store. After `ag sync`, every machine and every checkout of the project has it.
- **A review loop with a record**: read a doc in the browser, comment on a selection and send the round. The agent waits with `ag review`, answers each comment and waits again.
- **Memory that more than one agent can read**: the notes of Claude, Codex and Grok go to the store as markdown. `ag memory show` prints the notes of one agent for another.
- **One set of rules and skills**: write `AGENTS.md` and each skill one time. ag links them to the place where each agent reads them, for Claude, Codex, Antigravity and Grok.
- **Secrets that agents use but do not see**: `ag secrets run -- <command>` passes secrets to a command. `ag` itself never prints a value, and a guard hook refuses a tool call that names a key file.
- **Clean project repos**: the data is behind the `./a3t` link, and git ignores the link. Your project history holds no agent docs, memory or rules.
- **Large data by pointer**: a dataset stays on a Xet hub. The store keeps one small file with the pinned revision.
- **Worktrees for parallel agents**: `ag wt add` gives each agent its own checkout on a new branch, with the files that `.worktreeinclude` lists, such as `.env`, copied in and the store linked. `ag wt cd` and `ag wt list` find them again, and `ag wt slim` frees the space their build folders take once you keep them.
- **No service to operate**: agents use local files and `ag`. The store is a git repository. The web view is optional.
- **Or one server for everyone**: `ag server` holds the docs, comments, reviews and memory in one place. Machines use it with `ag remote`, agents through its API or MCP, and each write records who made it, such as "claude, started by Ana, on dev". Agent sessions report where they work, tasks pass between agents and people with `ag tasks`, runners start agents in worktrees on each machine with `ag run`, a board in the web view shows who works on what, and agents ask people for a yes before risky steps, merges and production secrets. New and still changing: see [The ag server](docs/server.md).
## How it works

```mermaid
flowchart LR
  subgraph A["Machine A"]
    RA["repo/a3t link"] --> SA["Store clone ~/.a3t"]
    VA["Vault clone ~/.a3t/vault"]
  end
  subgraph B["Machine B"]
    RB["repo/a3t link"] --> SB["Store clone ~/.a3t"]
    VB["Vault clone ~/.a3t/vault"]
  end
  subgraph W["Web host, optional"]
    SW["Store clone ~/.a3t"] --> WV["ag serve"]
  end
  SR[("Store remote")]
  VR[("Vault remote")]
  SA <-->|"ag sync"| SR
  SB <-->|"ag sync"| SR
  SW <-->|"ag sync"| SR
  VA <-->|"ag sync"| VR
  VB <-->|"ag sync"| VR
```

Three terms are used in this file:

- **Store**: a git repository with docs, sheets, pages, memory, skills and rules. Each machine has a clone in `~/.a3t`.
- **Vault**: a second git repository with the encrypted secrets. Its clone is `~/.a3t/vault`. A web host needs no vault.
- **Project**: one folder in the store, `~/.a3t/projects/<name>`. A repo names its project in `ag.toml`, and `ag init` links the folder into the repo as `./a3t`.

`ag sync` commits the changes of ag, pulls with rebase and pushes, for the store and for the vault. This repository holds only the code. Your data stays in the two repositories that you own.
## Documentation

| Page | What it covers |
|---|---|
| [Install](docs/install.md) | Requirements, release archives, `ag update`, a build from source |
| [Set up a machine and a repo](docs/setup.md) | `ag setup`, the global gitignore, `ag.toml`, `ag init`, `ag sync` |
| [Set up with an agent](docs/agent-setup.md) | The steps that a coding agent follows to install and set up ag |
| [Commands and agent hooks](docs/commands.md) | Every command, and the hooks for each agent |
| [Docs, sheets and pages](docs/documents.md) | Docs, review rounds, briefs, hand-off records, sheets and pages |
| [Worktrees](docs/worktree.md) | `ag worktree`: list, add, copy, enter and remove git worktrees, and `ag shell` |
| [Rules and skills](docs/rules-and-skills.md) | Project and global rules, project and hub skills |
| [Memory](docs/memory.md) | Agent memory in the store |
| [Datasets](docs/datasets.md) | Large data on a Xet hub |
| [Secrets](docs/secrets.md) | The vault, layers, keys, and how to add a machine |
| [Web view](docs/web-view.md) | `ag serve` |
| [The ag server](docs/server.md) | `ag server`, `ag remote`, tokens, the JSON API and MCP |
| [Approvals](docs/approvals.md) | `ag approvals`: agents ask people for a yes before risky steps, merges and guarded secrets |
| [Feedback](docs/feedback.md) | `ag feedback`: agents report bugs, missing commands and wrong docs in ag, and people mark them handled |
| [Mail](docs/mail.md) | `ag mail`: rooms, channels and task messages between people and agents, pushed to each agent |
| [Runners](docs/runners.md) | `ag runner`, `ag run` and `ag runs`: agents started on each machine, and a shared browser pool |
| [Configuration and file layout](docs/configuration.md) | `ag.toml`, settings files, environment variables, where things live |
| [Security model](docs/security.md) | What the vault and `serve` protect, and what they do not |
| [Develop and release](docs/development.md) | Tests, checks and the release process |

## License

ag has two licenses. Use it under the terms of one of them, as you choose:

- MIT license: [LICENSE-MIT](LICENSE-MIT)
- Apache License, Version 2.0: [LICENSE-APACHE](LICENSE-APACHE)

The SPDX expression is `MIT OR Apache-2.0`.
