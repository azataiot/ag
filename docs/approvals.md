# Approvals

An agent asks a person for a yes before a risky step, a merge into a protected branch, or the use of guarded secrets. The person answers in the web view or in their own shell, and the agent goes ahead only after a yes. Approvals live on the [ag server](server.md), so the person can answer from any machine, and each question and answer is recorded as who asked and who decided, such as "claude, started by Ana, on dev".

Approvals need an ag server, and are new in this release: their commands and API may change before 1.0.

## What asks

Four things ask, each from an agent's session. A person never asks: they just go ahead.

| Kind | Asked by | Who may answer |
|---|---|---|
| `merge` | The guard hook, before an agent pushes to a protected branch or runs `gh pr merge` | Anyone who can write in the project |
| `step` | The guard hook, before an agent runs a command that matches a listed pattern, or the agent itself with `ag approvals ask` | Anyone who can write in the project |
| `secret` | `ag secrets run --env E`, when `E` is a guarded environment | Only the person who started the agent |
| `skill` | The server, when an agent changes a hub skill, the hub's global list or the global rules. The question shows the change. See [Rules and skills](rules-and-skills.md#with-an-ag-server) | Only the person who started the agent |

A project opts in with its `ag.toml`:

```toml
[approvals]
branches = ["main", "release/*"]   # the default is ["main"]
commands = ["terraform apply*", "kubectl delete *"]

[secrets]
approve = ["production"]
```

`*` matches any run of characters and `?` one character. A project with no `[approvals]` table, and an env that `approve` does not list, ask for nothing.

## How an agent waits

The guard hook refuses the command and tells the agent the approval's number:

```text
ag guard: this merge waits for a person's yes: approval 7 in project myapp, on the approvals page of the ag web view. Run `ag approvals wait 7`, then run the same command again.
```

The agent runs `ag approvals wait 7`, which ends when a person answers, and then runs the same command again. The guard asks again, finds the yes, and lets the command through. A yes is good for one run: the run after it asks again. `ag secrets run` works the same way.

Asking the same thing twice gives the same question while it waits. A question waits an hour for an answer (up to a day with the API's `ttl`), and a yes is good for 30 minutes. A question lapses when the agent's session ends.

When the server cannot be reached, or the machine has no server set, the command is refused. An agent may not run `ag approvals approve` or `deny`, however it sets its environment.

## Answer a question

In the web view, `/approvals` lists the questions that wait, with Approve and Deny and a note, then the ones answered lately. The inbox counts the questions that wait for you, and the board shows them for each project.

In a shell of your own:

| Command | What it does |
|---|---|
| `ag approvals list [--state S] [--project P \| --everywhere]` | The questions of this folder's project, or of every project you read. `--state` is `open` (pending and approved, the default), `pending`, `approved`, `denied`, `used`, `expired` or `all` |
| `ag approvals show <n>` | One question and its answer |
| `ag approvals approve <n> [--note N]`, `ag approvals deny <n> [--note N]` | Answer a question. Refused in an agent's session |
| `ag approvals wait <n> [--timeout S]` | Wait for an answer, up to 600 seconds by default. Fails when the answer is no or the question lapses |
| `ag approvals ask <subject> [--kind K] [--details D] [--wait S]` | From an agent's session, ask a person for a yes. `--kind` is `step` (the default), `merge` or `secret` |

## Over MCP and the API

An agent connected over [MCP](server.md#mcp) asks with `request_approval` (`subject`, `details`), which waits up to 30 seconds for the answer, reads a question with `read_approval`, and lists questions with `list_approvals`. The JSON API routes are in [The ag server](server.md#the-json-api).

## What it does not do

The gate is a check that agents meet in their normal tools. It does not stop a person, and it does not stop a program that pushes or decrypts on its own without the guard hook or `ag secrets run`. The settings live in `ag.toml`, which an agent can edit in its own checkout, so review changes to that file like any other. Protect the branches on your git host too, and keep production keys off machines where agents run unattended.
