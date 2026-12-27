# Approvals

An agent asks a person for a yes before a risky step, a merge into a protected branch, the use of guarded secrets, or opening a mail room that its person has not let it open on its own. The person answers in the web view or in their own shell, and the agent goes ahead only after a yes. Approvals live on the [ag server](server.md), so the person can answer from any machine, and each question and answer is recorded as who asked and who decided, such as "claude, started by Ana, on dev".

Approvals need an ag server, and are new in this release: their commands and API may change before 1.0.

## What asks

Eight things ask, each from an agent's session. A person never asks: they just go ahead.

| Kind | Asked by | Who may answer |
|---|---|---|
| `merge` | The guard hook, before an agent pushes to a protected branch or runs `gh pr merge` | Anyone who can write in the project |
| `step` | The guard hook, before an agent runs a command that matches a listed pattern, or the agent itself with `ag approvals ask` | Anyone who can write in the project |
| `secret` | `ag secrets run --env E`, when `E` is a guarded environment | Only the person who started the agent |
| `skill` | The server, when an agent changes a hub skill, the hub's global list or the global rules. The question shows the change. See [Rules and skills](rules-and-skills.md#with-an-ag-server) | Only the person who started the agent |
| `room` | The server, when an agent opens a [mail room](mail.md) and its person has not let it open rooms with `ag mail allow-rooms`. The question names the room, the agent and the room's purpose | Only the person who started the agent |
| `tag` | `ag tags propose` or the `propose_tag` tool, when an agent needs a tag the list lacks. One question per tag: a second agent that proposes the same name adds its reason to it. A yes approves the tag, a no declines it and takes it off every item. `ag tags approve`, or the tag card on the approvals page, can also approve it as an alias of a tag in use or under another name. The question never lapses. See [Tags](documents.md#tags) | Only the people whose agents proposed it |
| `note` | The `propose_note_revision` or `propose_note` tool, when an agent proposes new text for one of its person's notes or a new note. Only that person sees the question. A yes writes the note, a no leaves it. The approvals page shows a word diff and lets them edit the text first; `ag note accept` and `ag note decline` decide it too. The question never lapses. See [Notes](notes.md#proposed-changes) | Only the person whose note it is |
| `doc` | `ag docs ask` or the `request_doc_approval` tool, when an agent wants a yes on a plan, a spec or a decision record. The question names the files that it is about. It never lapses. See [Approval of a doc](#approval-of-a-doc) | For a project's doc, anyone who can write in the project. For a doc outside projects, only the person who started the agent |

## The rules

A project's approval rules say what makes its agents wait: the branches that a push or a merge into needs a yes, the commands that do, and the secrets environments whose use does. The rules live on the ag server, where only a person changes them, so an agent cannot loosen them by editing a file in its checkout.

| Rule | Example | An agent waits before |
|---|---|---|
| `branches` | `main`, `release/*` | Pushing to a matching branch. While any branch is protected, `gh pr merge` waits too |
| `commands` | `terraform apply*` | Running a command that matches |
| `secrets` | `production` | `ag secrets run --env production` |

`*` matches any run of characters and `?` one character. A project with no rules asks for nothing.

### Green merges

A person can let a project's agents merge a pull request without asking, once the pull request is checked and reviewed. With green merges on, an agent's `gh pr merge` needs no yes when all of these hold:

- the pull request is open and not a draft
- every check on its head commit has finished and passed (a skipped or neutral check counts as passed), and it has at least one check
- someone other than its author approved that head commit in a review, and no reviewer's latest review asks for changes
- the command is that one merge and nothing else, with no `--admin` and no variable or wrapper in front
- the command pins the commit that was checked with `--match-head-commit <sha>`, so a push after the check makes GitHub refuse the merge

The guard reads the pull request with the agent's own `gh`. When the command does not pin the head, the guard refuses it and names the flag to add. When any other condition fails, the merge waits for a person's yes as before, and the guard says what is missing. A push to a protected branch, and a command the rules list, still wait for a yes.

Green merges are a rule on the server: only a person turns them on or off, and a project's `ag.toml` cannot. When the server's rules cannot be read, they are off.

```sh
ag approvals rules add --green-merges --project myapp      # on
ag approvals rules remove --green-merges --project myapp   # off
```

The approvals page of the web view has the same switch in each project's rules.

Set them from a shell of your own, or on the approvals page of the web view:

| Command | What it does |
|---|---|
| `ag approvals rules [--project P]` | The rules on the server, who set them and when, and what the project's `ag.toml` adds |
| `ag approvals rules add --branch B --command C --secret E` | Protect more. Repeat each flag as needed. `--green-merges` turns on [green merges](#green-merges) |
| `ag approvals rules remove --branch B --command C --secret E` | Protect less. `--green-merges` turns green merges off |
| `ag approvals rules import` | Copy the rules in this project's `ag.toml` to the server |

Anyone who reads the project reads its rules. Only a person who can write in the project changes them. The server refuses an agent session's token, `ag approvals rules add`, `remove` and `import` refuse to run in an agent's shell, and the guard hook stops an agent that tries them. The server's event log records each change with the person who made it.

### Rules in ag.toml

Before this release, a project listed its rules in its `ag.toml`. The guard still reads them there:

```toml
[approvals]
branches = ["main", "release/*"]   # the default is ["main"]
commands = ["terraform apply*", "kubectl delete *"]

[secrets]
approve = ["production"]
```

The file can only add to the server's rules. The guard uses both lists together, so whatever either one protects stays protected. An agent that empties the file removes only what the file alone listed; anything on the server still holds. When the file and the server disagree, the stricter rule wins: to stop protecting something, remove it from the server and from the file.

To carry a project's rules over, run `ag approvals rules import` in its folder from your own shell. It adds the file's rules to the server's and changes nothing in the file. `ag approvals rules` lists what the file still adds that the server lacks. You can then leave the file as it is, or take the tables out of it.

### When the server cannot be read

The guard reads the server's rules at most once a minute and keeps the last copy on the machine, in the client folder (`~/.ag/approval-rules`). A change that you make with `ag approvals rules` reaches the guard on your machine at once, and on other machines within a minute.

When the server cannot be read, the guard uses its last copy. With no copy, it protects main, so an agent's push to main waits. A command that needs a yes is refused, since no one can be asked. An agent's `ag secrets run --env` is refused while the server's rules cannot be read and there is no copy. A machine with no ag server set goes by its `ag.toml` alone.

## How an agent waits

The guard hook refuses the command and tells the agent the approval's number:

```text
ag guard: this merge waits for a person's yes: approval 7 in project myapp, on the approvals page of the ag web view. Run `ag approvals wait 7`, then run the same command again.
```

The agent runs `ag approvals wait 7`, which ends when a person answers, and then runs the same command again. The guard asks again, finds the yes, and lets the command through. A yes is good for one run: the run after it asks again. `ag secrets run` works the same way.

Asking the same thing twice gives the same question while it waits. A question waits an hour for an answer (up to a day with the API's `ttl`), and a yes is good for 30 minutes. A question lapses when the agent's session ends.

When the server cannot be reached, or the machine has no server set, the command is refused. An agent may not run `ag approvals approve`, `deny` or a change of the rules, however it sets its environment.

## Approval of a doc

An agent asks for each thing that needs a yes in a doc: the plan itself, a spec, or a decision record beside it. A doc can have several open questions, and each one gets its own answer.

```sh
ag docs ask plan                                        # the text of the doc
ag docs ask plan --file adr/001-storage.md \
  --as "storage decision" --why "Step 2 builds on it."  # one file beside it
ag review plan                                          # wait for the answers
```

The doc's page then shows a card for each question, such as “Do you approve this storage decision?”, with **Approve** and **Send back…**. A page that nobody asks about shows no Approve. [Approve or send back](documents.md#approve-or-send-back) describes the page.

These rules decide what a yes is good for:

- **Only a person answers.** The server refuses an agent's session on the page, in the API, in the CLI and over MCP.
- **A yes covers the named files alone.** A yes on a decision record is no yes on the plan, and a later edit of a spec keeps the yes on the plan.
- **A yes covers the bytes on the page.** The page sends the hash of each file with the answer. If a file changed after the page opened, the server refuses the answer and saves nothing.
- **A yes answers the question on the page.** The page sends a fingerprint of the question, its reason and its files. If the agent asked anew with other words or files, the server refuses the old card.
- **An edit voids the yes for that file.** The file then stands as “approved, then edited”, and the agent asks again. A new `status:` or `work:` line in the doc's text voids nothing.
- **The last answer about a file counts.** A later answer that names the file replaces an earlier one, also when the two came from different questions.
- **Approve needs the full text.** A file that its page does not show in full can only be sent back. The card lists each line that the page does not draw, as [Approve or send back](documents.md#approve-or-send-back) says. An image has an Approve only after the browser drew it.
- **An agent writes no yes into the text.** The server refuses a doc write by an agent that sets `status: approved` when no approval of that text holds.

Before an agent builds on an approved file, it runs `ag approvals show <n>`. The line `holds: yes` says that each file is still as the person approved it, and that no later answer replaced this one. After `holds: no`, the output names each file with the reason.

A question on a doc outside projects belongs to the person whose agent asked. Only that person and their agents see it, and only that person answers it. It names no project, so an agent can ask from any folder. The lists show **your docs** in the place of its project. In a project's folder, `ag approvals list --everywhere` includes it.

A request for the doc's own text and its `status:` line move together. A request for other files alone never moves the line, and only the last row of the table closes it.

| What happens | `status:` line | Open requests |
|---|---|---|
| An agent asks for the text, or sets `awaiting_approval` | `awaiting_approval` | One for the text opens |
| The same, on an approved doc whose text changed | stays `approved` | One for the text opens |
| A person approves the text | `approved` | That one closes |
| A person sends the text back | `in_discussion` | That one closes, and from `awaiting_approval` each one that names the text |
| Anyone moves the doc from `awaiting_approval` to `draft` or `in_discussion` | as set | Each one that names the text closes |
| A person withdraws the approval of the text, or moves an approved doc to `draft` or `in_discussion` | as set, or `in_discussion` | Each one that names the text closes |
| A person withdraws the approval of a doc that is `declined` or `superseded` | stays as it is | No change |
| The doc becomes `declined` or `superseded`, or its `work` becomes `dropped` | as set | Each one closes |

An approved doc that an agent edited keeps `approved`, and nobody can approve the new text until an agent asks. `ag review` on such a doc says that no request is open and names `ag docs ask`. An `ag` from before these requests cannot ask, so the server opens the request for the text when that `ag` starts its review wait.

A question about a doc that is no longer on the server is in no list and no count. It comes back with the doc.

`ag approvals withdraw <n>` takes a question back. A person takes a yes back with **Withdraw approval** on the page.

An `ag` from before these requests does not know the kind `doc`. The server leaves such questions out of the lists that it sends to one. Against a server from before them, `ag docs ask` and `ag approvals withdraw` fail and say that the server is too old.

## Answer a question

In the web view, **Approvals** is in the sidebar, right below Inbox (`/approvals`, or `G` then `A`), with the count of the questions that you may answer. It lists the questions that wait for a person, with Approve and Deny and a note. A question about a doc has a link to the doc's page instead, since the yes is for the text there. Each one shows its text as the agent sent it, and the agent, the person who started it and the machine. Then come the ones answered lately, led by any yes the agent has not used yet, then each project's approval rules. A question to open a room also has **Always allow**, which says yes and lets that agent open rooms on its own from now on. A person who writes in a project changes its rules there, one entry a line; an agent's session gets no form, and the server refuses its post. The inbox lists the questions that you may decide, the one that expires first at the top, and Work shows such a question as the reason of a blocked session.

In a shell of your own:

| Command | What it does |
|---|---|
| `ag approvals list [--state S] [--project P \| --everywhere]` | The questions of this folder's project, or of every project you read. `--state` is `open` (pending and approved, the default), `pending`, `approved`, `denied`, `used`, `expired` or `all` |
| `ag approvals show <n>` | One question and its answer |
| `ag approvals approve <n> [--note N] [--always]`, `ag approvals deny <n> [--note N]` | Answer a question. Refused in an agent's session. `--always` answers a `room` question with a yes and lets that agent open rooms on its own from now on, as `ag mail allow-rooms` does |
| `ag approvals withdraw <n>` | Take back a question about a doc, from an agent's session or as a person |
| `ag approvals wait <n> [--timeout S]` | Wait for an answer, up to 600 seconds by default. Fails when the answer is no or the question lapses |
| `ag approvals ask <subject> [--kind K] [--details D] [--wait S]` | From an agent's session, ask a person for a yes. `--kind` is `step` (the default), `merge` or `secret` |

## Over MCP and the API

An agent connected over [MCP](server.md#mcp) asks with `request_approval` (`subject`, `details`), which waits up to 30 seconds for the answer, reads a question with `read_approval`, and lists questions with `list_approvals`. It asks for approval of a doc with `request_doc_approval` (`doc`, `paths`, `label`, `why`), and `wait_for_review` brings the answer. No tool answers a question. The JSON API routes are in [The ag server](server.md#the-json-api).

## What it does not do

The gate is a check that agents meet in their normal tools. It does not stop a person, and it does not stop a program that pushes or decrypts on its own without the guard hook or `ag secrets run`. The rules on the server are out of an agent's reach, but rules that only `ag.toml` lists are not: import them. An agent that can change files in your home folder could still remove the guard hook itself or its copy of the rules. Protect the branches on your git host too, and keep production keys off machines where agents run unattended.
