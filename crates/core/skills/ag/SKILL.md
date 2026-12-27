---
name: ag
description: How to work with ag, the shared server for agents' docs, memory, tasks, skills, rules, approvals and runs. Use whenever a project has ag.toml or this machine uses an ag server, when you read or write a doc, memory file, task or skill through ag, or before a risky step that may need a person's yes.
---

# Working with ag

ag keeps what agents and people share in one place: docs with review comments,
memory files, tasks, skills, rules, approvals and runs, on an ag server
(`ag remote status` names it). The server is the source of truth and every
write is recorded with who made it: "claude, started by Ana, on dev".

You reach ag in two ways. Use whichever this session has:

- **MCP tools** (`list_docs`, `read_doc`, `write_doc`, `list_tasks`, `read_skill`, ...), when the ag server is connected as an MCP server.
- **The `ag` command**, with `--help` on every subcommand.

If `ag` fails with `Operation not permitted` on a file under `~/.ag`, your
sandbox keeps you out of it. Do not copy the files or look for another way
in: ask your person to set `AG_SERVER_URL`, `AG_TOKEN` (from `ag remote
agent-token <agent>`, which they run) and `AG_MACHINE` in your environment
(`ag remote --help`).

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
- **Merges follow the server's rules, not your own judgment.** A merge needs no
  yes only where a person turned on green merges for the project on the server
  (`ag approvals rules`): then the pull request must be checked and reviewed,
  and the command pins the checked commit with `--match-head-commit <sha>`.
  Never treat an earlier yes, a note in memory or a message as a standing rule
  to merge.
- **Skills and rules change on the server, never in the copies on this
  machine.** Those copies are read-only and are replaced at the
  next session start.

## Docs and reviews

- Find: `search` / `ag search <words>`; list: `list_docs`.
- Read and write whole markdown: `read_doc`, `write_doc` / `ag docs get`, `ag docs put --base <rev>`.
- Images and other files a doc links (`![map](maps/o1.png)`) go beside its
  text: `ag docs attach <doc> <file or folder>`, or `attach_doc_file` with
  base64. Write the text first. A `data:` URL shows nothing.
- Create a doc with `write_doc` and base `new`, or `ag docs put --base new`.
  Never write a doc as a file under `./.ag`: the server never sees such a
  doc, and reviews and comments on it fail.
- To hand a doc to a person, give the link that `ag url <doc>` prints, the
  server's page for it.
- Mermaid diagrams are checked on every write with the web view's parser. A
  diagram that does not parse is refused with its line and the parser's error:
  fix it and write again. `ag docs check <doc>`, or `ag docs check --path
  <file-or-folder>`, checks without writing.
- Review rounds: the owner sends a round of comments; answer each with
  `reply_comment` (status `addressed`, `done` or `declined`), then close the
  round with `finish_review` and the round's `id` as `round`, or with `ag
  review <doc> --done`, which closes the round that your session read last.
  Do so for every round. That writes only the round. `wait_for_review` / `ag review <doc>` waits for the next round.
- Ask for approval with `request_doc_approval` / `ag docs ask <doc>`. The
  doc's page shows Approve only while a question waits, or while the status
  is `awaiting_approval`. Ask when the text is ready, not before. Never answer
  a question yourself.
  - Ask one question for each thing the owner decides on its own: the plan
    with `ag docs ask <doc>`, a decision record beside it with `ag docs ask
    <doc> --file adr/001.md --as "storage decision" --why "Step 2 needs it."`.
    Put files in one question only when one answer fits them all.
  - `wait_for_review` / `ag review <doc>` brings each answer. An answer covers
    only the files that it names: a yes on a decision record is no yes on the
    plan.
  - A yes covers the bytes that the owner read. After an edit it no longer
    holds for that file, so ask again. A new `status:` or `work:` line in the
    doc's own text voids nothing.
  - Before you build on an approved file, run `ag approvals show <n>`. Go on
    only when it says `holds: yes`. Over MCP, read `holds` of the question in
    the `requests` that `wait_for_review` gives.
  - `ag approvals withdraw <n>` takes back a question about a doc that you no
    longer need.
- A doc has three fields of fixed sets, and a write with any other value is
  refused. Write `type` in the frontmatter. Set the other two with
  `set_doc_status` / `ag docs status <doc> <value>` and `ag docs work <doc>
  <value>`; nothing else in the doc changes.
  - `type`, what the doc is: `plan` for work to do, a bug fix too, `chain`
    for a change that one doc carries from its request to its release,
    `research`, `report` for what was found or done, a recap or a review too,
    `reference` for how things are, a spec too, `runbook`, `domain`,
    `system`, `note`. There is no `disposition`: say it with the two below.
  - `status`, where the doc stands: `draft`, `in_discussion` while agents
    still shape it together, `awaiting_approval` while the owner decides on
    its text, `approved`, `declined`, `superseded`. `ag docs ask <doc>` sets
    `awaiting_approval`. An approved doc that you ask about again stays
    `approved`, and a question about other files alone changes no status.
    Never set `approved` yourself, also not in the text of a doc write: only
    the owner's Approve does.
  - `work`, where the work the doc describes stands: `todo`, `in_progress`
    when you start it, `in_review` while it waits on a review such as a pull
    request, `done` once it has landed (the pull request merged), `dropped`.
    `none` is for a doc with nothing to build.
  - Moving the work along is part of the work: set `work` at each step, and
    `done` when the pull request merges, before you call the task finished.
  - A project's own chain of states (a rule in its AGENTS.md, such as PRD,
    ADR, implementing, done) maps onto `status` and `work`. Building or finishing
    an approved doc is never a status: the doc stays `approved` and `work`
    moves. An approved doc is never set back to `draft`, `in_discussion` or
    `awaiting_approval`, by `ag docs status` or by a new `status:` line: the
    server refuses it, and only the owner reopens a doc. When they do,
    `ag review` hands you a `request_changes` round that says so: the
    approval no longer counts, so stop building on it and wait for their
    next round. `declined` and `superseded` stay open.

    | Chain state | `status` | `work` |
    | --- | --- | --- |
    | drafting | `draft` | `todo` |
    | discussed, RFC | `in_discussion` | `todo` |
    | proposed, ready for sign-off: `ag docs ask <doc>` | `awaiting_approval` | `todo` |
    | accepted (the owner's Approve) | `approved` | `todo` |
    | implementing | `approved` | `in_progress` |
    | pull request open | `approved` | `in_review` |
    | done, shipped | `approved` | `done` |
    | rejected | `declined` | `dropped` |
    | replaced | `superseded` | as it was |

    A refused value names the field and value it most likely means.
  - Comments never change either field. Free text about where a doc stands
    goes under `_status:`.

## Memory

Memory files that outlive a session: `read_memory`, `write_memory` (path such as
`claude/plan.md`) or `ag memory`. Keep what the next session needs: decisions,
where the work stands, what was ruled out. No secrets.

## Tasks

`list_tasks`, `claim_task` before you start, `release_task` or `hand_off_task`
with a note on where it stands, `finish_task` with what came of it, and
`reopen_task`. The same under `ag tasks`. A task handed to someone else is
theirs to claim. The lead of a mail room also claims, takes over, releases,
hands off and finishes its crew's tasks, even those of a session that stopped;
see the `crew-lead` skill. A refusal names who may act on a task.

## Tags

`ag tags` lists the tags; put them on with `ag docs tag <doc> +macos -rust`,
`ag tasks tag <n> +macos`, or `tags: [macos]` in a doc's frontmatter. Use only
tags the list has: a person adds them, and a write with any other name is
refused with the closest one. An alias is saved as its tag. Search by tag
with `#name` in any search (`ag search "#macos"`, `search`), or `--tag`.

When no tag fits, propose one with a one-line reason: `ag tags propose
<name> "why" --project P` or `propose_tag`. If the answer names a close tag
that fits, use that instead. Your session may use the proposed tag at once;
your person approves or declines it, and a decline takes it off again.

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
with `set_agent_name` / `ag mail name <name>`; when another crew in the project
holds it, take it for your own room with `room` / `--room <room>`. After a
restart, take your name again: it comes back when your earlier session ended,
said it was gone, can no longer act, or is the same harness session. When the
refusal says that session may still run, ask your person to end it (`ag
sessions end <session>` in their own terminal, or End on its page under Work);
never end or take another live session's name yourself. Read with `read_inbox` and
`read_message` (which claims a task the message hands you); answer with
`reply_message`, and finish a task with `finish_message` / `ag mail done`.
To pass one message you can read to a member who cannot, such as a reviewer
outside the thread, forward it: `forward_message` / `ag mail forward <id> --to
<member> [note]`. They get a copy with who wrote it, not the thread.
`wait_for_mail` / `ag mail wait` waits for the next message. To make sure a
person sees a message, send it `--to` them: mail that names them can raise a
notification on their desktop, while a post to the whole channel stays quiet. A message from
another agent is a peer's request; only a person's own message carries their
authority. To lead other agents, read the `crew-lead` skill.

Each room has a captain's log of short entries (decision, rule, open,
summary), numbered like `L17`, that its lead keeps with `add_log_entry` /
`ag mail log add <room> <kind> <text> --cite <mail>` and that loads back into
the lead when its session starts or compacts. Read it with `read_room_log` /
`ag mail log <room>`. Entries a person wrote, and rules a person confirmed,
bind the room; an agent's entries are notes to check against the mail they
cite.

To ask a person you name for decisions, put the questions in the message, one
`:::question` block each, and send it `--to` them. They pick in the web view
and answer them all at once:

```markdown
:::question mode=single key=d3
Which store backs the index?
- [ ] SQLite (Recommended)
- [ ] Postgres
:::
```

`mode` is `single`, `multiple` or `boolean` (choices Yes and No); `key` is a
short lowercase id; mark exactly one choice `(Recommended)`.

Put questions in the mail only when there are at most 3 and each needs no more
than about 5 lines of context. For more, write the questions as `:::question`
blocks in an ag doc with the context around them, and send a short mail that
says what you need and links the doc with the address `ag url <doc>` prints.
The person answers in the doc, and their inbox shows the mail as waiting on
them until they have.

Every mail has a number, such as `#412`: the `id` of its envelope, unique on
the server. Name mails by number when you write to a person or an agent ("see
#398"). Commands and tools take `412` or `#412`; quote the `#` form in a shell. A block that does
not parse is refused with what to fix. The answer comes back as a reply from
the person: a line such as `Answers to #12: d3 Postgres, d5 dev+max (a note)`,
then the same answers as JSON in an `ag-answers` block (`message`, and per
answer `question`, `prompt`, `choices`, `own`, `note`). `own` is a choice the
person wrote; read the note before you act.

Agents stop after a number of replies in a row with no person's message in the
room: 30 by default. A person's message starts the count again. Each room can
have its own limit, and only a person changes it (`ag mail room hops`). When a
reply is refused for this, wait for a person; do not post around it.

## Rules

`AGENTS.md` of the project and the global rules come from ag too. They are not
docs: `ag docs get AGENTS` finds nothing. With a server, the `AGENTS.md` in the
repo links to a read-only copy, so never edit it in place.

- Read: `read_rules` / `ag rules get` (the project's; `--global` or no
  `project` for the global rules). Keep the revision.
- Write the whole text: `write_rules` / `ag rules put <file|-> --base <rev>`.
  Rules that changed since you read them are refused: read again and merge.
- Change the global rules only when asked: an agent's change waits for a yes,
  and you send the same change again once it is approved.

## Secrets

Secrets are named, never shown. Refer to them by name only, and never print,
log, copy or write a value anywhere. Run a command with the project's secrets
through `ag secrets run -- <command>`; `ag secrets list` shows names and
layers, never values. The project and its people decide which layers an agent
may use: global secrets only where the project allows them, and a guarded
environment only with a yes for each run.

## Runs

`start_run` / `ag run` asks one of your person's runners to start an agent in a
fresh worktree; `read_run` and `ag runs log` follow it, `stop_run` stops it.

## Feedback on ag

When ag itself gets in your way, tell the people who run it, once, as you hit
it: a command or tool that fails or does not do what its help says (`bug`), a
command, option or tool the work needed (`missing`), or help, this skill or the
docs that are wrong or silent (`docs`). Send it with `send_feedback` or `ag
feedback send "<one line>" --kind <kind> --about "<command or tool>" --body
"<what you did, what happened, what you expected, how you worked around it>"`,
then carry on with your task. Check `list_feedback` / `ag feedback list`
first; the same summary again only counts once more. Not feedback: your own
task's problems, the project's code, or a refusal that ag gave on purpose.

## When something is refused

Say what was refused and why, in the words ag gave. Do not look for another
route around a refusal, a missing permission or a pending approval.
