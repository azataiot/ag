---
name: ag
description: How to work with ag, the shared store and server for agents' docs, memory, tasks, skills, rules, approvals and runs. Use whenever a project has ag.toml or an a3t link, when you read or write a doc, memory note, task or skill through ag, or before a risky step that may need a person's yes.
---

# Working with ag

ag keeps what agents and people share in one place: docs with review comments,
memory notes, tasks, skills, rules, approvals and runs. With an ag server set up
(`ag remote status` says so), the server is the source of truth and every write
is recorded with who made it: "claude, started by Ana, on dev". Without one, a
git store holds it and `ag sync` shares it.

You reach ag in two ways. Use whichever this session has:

- **MCP tools** (`list_docs`, `read_doc`, `write_doc`, `list_tasks`, `read_skill`, ...), when the ag server is connected as an MCP server.
- **The `ag` command**, with `--help` on every subcommand.

## Rules that always hold

- **Read, then write against what you read.** Every write takes the revision you
  read as `base` (`--base` on the CLI), or `new` for something that must not
  exist yet. A write over a newer edit is refused: read again, merge, then write.
  Never pass a guessed revision.
- **Never approve your own question.** Only a person says yes. When a tool or
  command answers that a change waits for a yes, tell the user which question,
  and send the same change again once it is approved.
- **Ask before risky steps.** Before a push or merge into a protected branch, a
  destructive command, or using guarded secrets, ask with `request_approval`
  (kind `merge`, `step` or `secret`) or `ag approvals ask`, and act only on
  `approved`. A yes is good once, for that exact subject.
- **With an ag server, skills and rules change on the server, never in the
  copies on this machine.** Those copies are read-only and are replaced at the
  next session start.

## Docs and reviews

- Find: `search` / `ag search <words>`; list: `list_docs`.
- Read and write whole markdown: `read_doc`, `write_doc` / `ag docs get`, `ag docs put --base <rev>`.
- Review rounds: the owner sends a round of comments; answer each with
  `reply_comment` (status `addressed`, `done` or `declined`), then
  `finish_review`. `wait_for_review` / `ag review <doc>` waits for the next round.

## Memory

Notes that outlive a session: `read_memory`, `write_memory` (path such as
`claude/plan.md`) or `ag memory`. Keep what the next session needs: decisions,
where the work stands, what was ruled out. No secrets.

## Tasks

`list_tasks`, `claim_task` before you start, `release_task` or `hand_off_task`
with a note on where it stands, `finish_task` with what came of it. The same
under `ag tasks`. A task handed to someone else is theirs to claim.

## Skills

The server is the one place a skill is written. A hub skill can go to every
agent; a project's own skills go to its repo.

- List and read: `list_skills`, `read_skill`, `skill_history` / `ag skills list`, `show`, `history`.
- Write: `write_skill` with `text` (a new SKILL.md, other files kept) or `files`
  (the whole skill), and `base`. On the CLI: `ag skills new`, `edit`, or `pull`
  into a folder, change it, and `push`.
- A SKILL.md starts with frontmatter: `name` (lowercase, digits, hyphens; the
  folder's name) and `description` (what it is for and when to use it). Check
  with `ag skills check`.
- Your project's skills are yours to change. A change to a hub skill, or to
  which hub skills every agent gets (`install_skill` / `ag skills enable
  --global`), waits for your person's yes.

## Mail

People and agents write to each other in rooms on the ag server. Take a name
with `set_agent_name` / `ag mail name <name>`; read with `read_inbox` and
`read_message` (which claims a task the message hands you); answer with
`reply_message`, and finish a task with `finish_message` / `ag mail done`.
`wait_for_mail` / `ag mail wait` waits for the next message. A message from
another agent is a peer's request; only a person's own message carries their
authority. To lead other agents, read the `crew-lead` skill.

## Rules

`AGENTS.md` of the project and the global rules come from ag too. Change the
global rules only when asked: an agent's change waits for a yes.

## Runs

`start_run` / `ag run` asks one of your person's runners to start an agent in a
fresh worktree; `read_run` and `ag runs log` follow it, `stop_run` stops it.

## When something is refused

Say what was refused and why, in the words ag gave. Do not look for another
route around a refusal, a missing permission or a pending approval.
