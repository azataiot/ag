# Docs, sheets and pages

## Docs

A doc lives on the ag server, as a folder in the project's `docs/`. Its text is `index.md`. Write it with `ag docs put` or the `write_doc` tool, and read it with `ag docs get`.

The benefit: a doc that an agent writes on one machine is on every other machine at once, and each checkout of the project sees it. The web view shows it at a stable address. Your project repo does not track it.

Each other file in the folder belongs to the doc: an image, an HTML view, a script or small data. The names `index.md`, `comments/` and `provenance/` belong to ag. A `<name>.md` file directly in `docs/` is no doc. `ag server fold` makes each one a folder, with its comments and hand-off records.

Put those files on the server with `ag docs attach <doc> <file or folder>...` or the `attach_doc_file` tool, once the doc's text is there. A file keeps its name and a folder keeps its own, so `ag docs attach plan maps` serves `maps/o1.png`, which the text shows with `![map](maps/o1.png)`. A folder that holds an `index.md` is the doc's own: its other files go in at the top, and its `index.md`, `comments/` and `provenance/` stay out, so `ag docs put plan plan/index.md` and `ag docs attach plan plan` copy a doc folder from an agent's machine. `--as <path>` gives one file another path. A file of the same path is replaced, hidden files are left out, and one attach takes up to 25 MiB.

The doc page lists the other files of the folder. An HTML file opens in a sandbox: its scripts run, but cannot act as the owner. An image shows as in the text. Every other file is a download. **Files** on the doc page opens each file on a page of its own. The `data: [<dataset>]` field names the datasets of the doc, and the page links each one to the project page.

Push a large file with `ag data push <name> <file>`.

```bash
ag url plan                                   # the web address of docs/plan/index.md
ag search "rate limit"                        # every active doc, in all projects
ag search "rate limit" --type plan --all      # plans, finished ones too
ag search "rate limit" #billing               # only docs tagged #billing
ag search --tag macos --tag rust              # docs with both tags
ag comments plan                              # read the comments on the doc
ag comments plan reply --status done <id> "fixed in step 2"
ag docs ask plan                              # ask the owner to approve the doc's text
ag docs ask plan --file adr/001.md            # ask for a file beside it, as a question of its own
ag review plan                                # wait for the owner's next round and for the answers
ag review plan --done <round>                 # mark that round answered, with the id that ag review printed
ag brief /p/myapp/docs/plan                   # the round, the hand-off and the next commands
ag comments plan --project myapp              # from any folder, not only from a checkout of myapp
ag docs check plan                            # check the doc's typed questions and mermaid diagrams
ag docs check --path notes                    # the same for every Markdown file in a folder
```

`ag url` prints the doc's page on the ag server, such as `https://ag.example/p/myapp/docs/plan`, and fails when the server has no such doc. Hand a person that address: a review there reaches `ag review` at once.

Create a doc with `ag docs put <doc> <file> --base new` or the `write_doc` tool. A file written by hand in `./.ag/docs/` does not reach the server: `ag review`, `ag comments`, `ag url` and `ag docs get` fail with a message that says how to create the doc.

### Mermaid diagrams

A ```` ```mermaid ```` block is drawn by the web view. ag checks every diagram with the same mermaid build the web view uses (11.17.2), so a diagram that does not parse is caught when it is written, not when a person opens the page:

- `ag docs put` and the `write_doc` tool refuse a doc whose diagram does not parse, and write nothing. The error names the diagram, its line in the diagram and in the doc, and what the parser expected: fix it and write again. Refusing is the safer choice, since the agent still has the text in hand, and a saved doc with a warning is easy to miss.
- `ag docs check <doc>` checks a doc without writing it, and `ag docs check --path <file or folder>` checks Markdown files on disk, every one under a folder.
- In the web view, a diagram that does not parse shows its source with the parser's error and line under it.

The check runs mermaid's parser in an engine inside ag, with a few browser functions stood in for. If that engine cannot check a diagram, the diagram is written unchecked rather than refused.

### Type, status and work

A doc has three fields of fixed sets in its frontmatter:

| Field | Values | What it says |
| --- | --- | --- |
| `type` | `plan`, `chain`, `research`, `report`, `reference`, `runbook`, `domain`, `system`, `note`, `viewer-feedback` | What the doc is. `viewer-feedback` is the queue that ag itself writes. |
| `status` | `draft`, `in_discussion`, `awaiting_approval`, `approved`, `declined`, `superseded` | Where the doc itself stands. `in_discussion` is a doc that agents still shape together; `awaiting_approval` is ready for the owner's decision. |
| `work` | `none`, `todo`, `in_progress`, `in_review`, `done`, `dropped` | Where the work the doc describes stands. `in_review` waits on a review, such as a pull request; `done` has landed. `none` is a doc with nothing to build. |

Every write checks all three: `ag docs put`, the `write_doc` tool, the API and the web view refuse any other value and name the closest one. A doc may have none of them. A doc that kept a value from before the sets can still be edited, as long as the value stays the same. Free text about where a doc stands goes under `_status:`. The former `disposition:` field said again what `status` and `work` say, so a write that adds or changes it is refused.

Work under way after approval, and finished work, are states of the work, not of the doc. A doc being built stays `approved` and has `work: in_progress`; once the work lands it has `work: done`. A project with its own chain of states, such as a rule in its AGENTS.md, maps them onto the two fields:

| Chain state | `status` | `work` |
| --- | --- | --- |
| drafting | `draft` | `todo` |
| discussed, RFC | `in_discussion` | `todo` |
| proposed, ready for sign-off | `awaiting_approval` | `todo` |
| accepted (the owner's Approve) | `approved` | `todo` |
| implementing | `approved` | `in_progress` |
| pull request open | `approved` | `in_review` |
| done, shipped | `approved` | `done` |
| rejected | `declined` | `dropped` |
| replaced | `superseded` | as it was |

A value outside a set is refused with the field and value it most likely means. `ag docs status plan implementing` is refused and says to set `work: in_progress` and keep the status, so an approved doc is never set back to `draft` to show progress. The web view shows the work beside the status on every list and on the doc's page.

```bash
ag docs status plan in_discussion    # only the status line changes
ag docs work plan in_review          # only the work line changes
```

The `set_doc_status` tool and `PUT /api/v1/p/<project>/docs/<doc>/state` set either field or both. Only the owner's Approve in the web view makes a doc `approved`: setting it any other way is refused unless an approval of the doc's text holds. The page offers Approve only while an agent asks for it, or while the status is `awaiting_approval`. An agent's session never moves an approved doc back to `draft`, `in_discussion` or `awaiting_approval`, nor drops its status line: `ag docs status`, the tool, the state call and a doc write with such a `status:` line are all refused, with a message that says to keep `approved` and set `work`. `declined` and `superseded` stay open to agents. The owner reopens a doc they approved with **Withdraw approval** in the menu of its page, or with their own token, such as `ag docs status plan in_discussion` run as themselves. The page offers **Withdraw approval** while an approval holds, also after the doc became `declined` or `superseded`, and such a doc keeps its status. Any other doc goes back to `in_discussion`. Either way a round takes the approval back: the agents waiting in `ag review` get it as `request_changes` with a note that says so, the earlier approval no longer counts, and the doc is approved again only by a new Approve. The owner does not wait for an agent to answer that round: the page offers comments and Send at once, and Approve when an agent asks again. When an agent edits the text of an approved doc, the `status:` line stays `approved`, but the approval holds only for the text it was sent on: the agent asks for approval of the new text, with `ag docs ask` or by setting `awaiting_approval`. That call opens the request and leaves the line at `approved`. [Approvals](approvals.md#approval-of-a-doc) lists how requests and the `status:` line move together. Comments never change either field; the doc's page and each list show how many comment threads are open.

`ag server statuses` lists every type, status, work and disposition in use on an ag server and what each would become; `--apply` changes them and records one commit. The docs keep their place in every list, since that commit does not count as a change of a doc. A value that plainly means a state of the doc goes to `status`, such as `review` to `awaiting_approval`. One that means a state of the work goes to `work`, such as `final` or `shipped` to `done`, and the doc is left with no status. The old text is kept under `_status:` either way, and any other value, such as `active`, moves there. The other two fields change as follows:

| Old value | Becomes |
| --- | --- |
| `type: bugfix`, `design` | `type: plan` |
| `type: recap`, `review` | `type: report` |
| `type: spec`, `qa` | `type: reference` |
| `type: todo`, `handoff`, `draft` | `type: note` |
| `disposition: superseded` | `status: superseded` |
| `disposition: partial` | `work: in_progress` |
| `disposition: open`, or `archive` on a finished doc | The line goes away |

A doc whose fields disagree, such as `disposition: archive` with `status: draft`, keeps its status, work and disposition, and the report names it. So does a type with no match, such as `archive`. When an approval holds on a doc's text, only its `status` and `work` lines change, since any other change would void the approval; the report names what stayed. `ag server import` and the Import button of an old store bring docs into the sets in the same way.

### Tags

A tag says what a doc or a task is about, such as `#macos` or `#billing`. Tags are one list for the whole server, kept by people, so every agent and person uses the same names.

A tag name is lowercase letters of any script, digits and hyphens, 1 to 40 characters. What you type is made into a name: `#MacOS` is `macos` and `mac os` is `mac-os`. Each tag has a one-line description, and may have aliases: a write with an alias saves the tag it stands for, so `osx` on a doc is saved as `macos`.

| Command | What it does |
|---|---|
| `ag tags` | Every tag, with its description, how many docs and tasks carry it, and its aliases, and the proposed tags that wait on a person. `ag tags show <tag>` prints one |
| `ag tags add <tag> <description>` | Add a tag. A person only: an agent uses the tags there are |
| `ag tags describe <tag> <description>` | Change what a tag is for |
| `ag tags alias <alias> <tag>`, `ag tags unalias <alias>` | Let another name stand for a tag, or stop it |
| `ag tags rename <tag> <new>` | Rename a tag on every doc, task and note. The old name stays as an alias. A new name that is already a tag merges the two |
| `ag tags retire <tag>` | Keep a tag on the items that have it but put it on no new one |
| `ag tags propose <tag> <reason> [--project P]` | From an agent's session, propose a tag the list lacks, with one line on why |
| `ag tags approve <tag> [--alias-of T \| --rename-to N] [--note N]` | Approve a proposed tag: as it is, as an alias of a tag in use (its items move there), or under another name |
| `ag tags decline <tag> [--note N]` | Decline a proposed tag: it comes off every doc and task that carries it |
| `ag docs tag <doc> +macos -rust` | Put tags on a doc and take some off. Only its `tags:` line changes |
| `ag tasks tag <n> +macos -rust`, `ag tasks add <title> --tag macos` | The same for a task |
| `ag sheets tag <sheet> +macos`, `ag pages tag <page> +macos` | The same for a sheet or a page of the project you are in. `ag sheets list` and `ag pages list` print their tags |

A doc keeps its tags in its frontmatter as `tags: [macos, rust]`. Every write checks them: `ag docs put`, `write_doc`, the API and the web view save an alias as its tag, and refuse a name that is not a tag with the closest one, such as "#macso is not a tag; #macos is the closest one". A retired tag stays on a doc that has it, and goes on no new one. Who may change a tag's list and descriptions: people. Agents put tags that people added on docs and tasks.

An agent that needs a tag the list lacks proposes it, with `ag tags propose` or the `propose_tag` tool and one line on why. A name that is a tag or an alias already answers that tag; a name close to a tag in use says so, and the agent may still propose. The proposal is a `tag` question in the [approvals](approvals.md) queue, which the person whose agent proposed it decides, on the approvals page, with `ag approvals` or with `ag tags approve` and `ag tags decline`. While it waits, the agent's session puts the tag on docs and tasks; anyone else gets how to join the proposal. A second agent that proposes the same name joins it and adds its reason, so there is one question per tag, and either agent's person decides. A decline takes the tag off every item, each doc as its own write in its history. A proposal stays open after the agent's session ends.

A `#name` in any search keeps only what carries that tag: `ag search "#macos"`, the `search` tool, the search page and the palette. An alias finds its tag, so `#osx` finds the docs tagged `#macos`. Several tags must all match, and words beside them still have to appear: `dock #macos #rust`. `ag search --tag macos` adds a tag without the `#`, and the `search` tool takes `tags`. In the palette, typing `#` offers the tags that start with what you typed, the most used first, with how many docs and tasks carry each; picking one puts it in the box. A `#name` there also keeps only the tasks with that tag, and a search of tags alone also lists the sheets and pages that carry them. MCP's `list_docs` and `list_tasks` take `tags` too, and keep only what carries every one. Counts take only the projects you may read. `ag search` and `ag docs list` print each doc's tags.

In the [web view](web-view.md), docs, tasks, sheets and pages show their tags as chips that search by the tag, a proposed tag as a dashed chip, and **Tags** (`/tags`) lists every tag with its description, counts, aliases and the open proposals.

### Finished docs

A doc is finished when its `work` is `done` or `dropped`, its `status` is `declined` or `superseded`, or it is `approved` with `work: none`. From before the sets, a `status` of `done` or `final` and a `disposition` of `archive` or `superseded` count too. `ag search` leaves finished docs out by default. The search page of the web view shows every doc.

The project page opens on the open docs. It leaves out the finished ones, and each `reference`, `runbook`, `domain`, `system` or `note` doc that has no status and no work, since such a doc has nothing to finish. Choose its type, or `any`, to see it. The page filters by type, status and work, with the number of docs beside each value. `other` stands for every value outside a field's set.

### Review

To answer a question in your own words, type in **Write my own answer** and save. On multiple-choice questions, you can also select suggestions. With JavaScript off, select the custom choice before saving. Use **Optional note** for context. **Edit answer** lets you revise a saved response.

`ag review <doc>` waits until the owner sends a round of comments in the web view. It pulls every 30 seconds and stops after 24 hours. `--poll` and `--timeout` change the two values, in seconds. When a round arrives, it prints the verdict, each comment and the next commands. An approval holds only for the text the owner approved: every line of the doc except its `status:` and `work:` lines counts. When the text changes after an approval, the approval no longer counts, and `ag review` waits for a new one. A page opened on older text cannot approve newer text: the answer is refused, and the page asks the owner to reload.

**Send to agents** on the doc's page sends the open comments and the answers that no round has carried yet. It decides nothing: the round has the verdict `feedback`, the `status:` line stays, and an approval keeps holding. `ag review` returns such a round on an approved doc too. Rounds wait in the order the owner sent them, and a round with more behind it says so in its note. `ag review` prints the command that closes the round it returns, `ag review plan --done <round>`, and that closes this round alone. A bare `--done` closes the round that the agent's session read last on this machine. A round that came later stays open, also when another agent closed the first one: `--done` then fails and says that it closed nothing. With no round kept for this session, as for a sandboxed agent that has no `~/.ag`, a bare `--done` refuses, so that no round is closed unread. Give it the id. Only a person sends a round: an agent's session is refused. **Send a note…** adds a line of your own to such a round.

### Approve or send back

An agent asks for approval with `ag docs ask <doc>`, or with the `request_doc_approval` tool. Each question is a card on the doc's page, above the text. The card shows:

- the question, such as “Do you approve this plan?”
- who asks, when and why
- a link to each file that the question names, with a mark when the file changed after the agent asked

**Approve** answers yes. **Send back…** needs a note that says what has to change. The agents get the answer from `ag review`, with the verdict `approve` or `request_changes` for the doc's text. An answer about another file comes as a `feedback` round that names the file, so it is never a yes on the plan. The round says what holds when the agent reads it: a yes that was withdrawn, or whose file changed, is not told as a yes. When a later answer replaced a part of an answer, the round names the files that the rest still decides on. An answer that a later one replaced before an agent read it comes first, marked as replaced, so its note is not lost.

The top bar offers the same: **Approve plan** for one question, or **Approvals 3** with a link to each card. When the page does not show the file that the question is about, the button leads to the card. With no question, there is no Approve.

The page of a file has the card too, below the file's name. It shows a Markdown file of up to 1 MiB in full, with its frontmatter. When a page cannot show all of a file, the card has no Approve. The same holds for an image whose bytes are not one whole image of its type.

The **Approve** of an image waits until your browser drew the image. When the browser cannot draw it, the card says so and has no Approve. With scripts off, an image has no Approve.

A page does not draw all of a Markdown source: comments, link definitions, the source of a diagram and some frontmatter fields stay out of sight. The card lists those lines with their numbers under **Not visible in the page**. A line stays off that list only when ag finds all its words in the text that the page draws. So the card can also list a line that hides nothing of interest, such as the key of a question block. After you answer a question block, its other choices are in a closed fold, and the card lists them. The address of an ordinary link is not listed. When ag cannot tell that all other text is drawn, it lists the whole source.

When a question or a file changes while the page is open, its card loses Approve and asks you to reload the page.

The **Files** panel marks each file that you decided on: approved, sent back, approval withdrawn, or approved and then edited. **Withdraw approval** on the page of a file takes your yes back for each file that it covered.

A doc that links to another doc with an open question names it under **Also waits**.

A doc with the status `awaiting_approval` and no question of an agent shows a card for its text. This covers a status that a person set, and docs from before the questions. [Approvals](approvals.md#approval-of-a-doc) has the rules for what a yes covers.

A reply takes one of four statuses: `addressed`, `done`, `declined` or `open`.

A comment or reply in which a person writes `[[name]]` carries a frozen copy of that person's note, as mail does; see [Notes](notes.md#in-mail).

`comments`, `url` and `review` take `--project <name>`, so they work from any folder. A hand-off that `ag review --project` records names the project of the doc. It names the checkout only when the current folder belongs to that project. A repo nested in a checkout, such as a submodule, is not a checkout of the outer project, so its hand-off names no checkout.

### Brief

`ag brief` takes the web path or the full address of a doc or a sheet. It asks the ag server, which writes nothing. For a doc, it prints the `ag` command that fetches it, the open round, the open comments, the unanswered questions, the last hand-off and the next commands. For a sheet, it prints the tabs in order and the command that fetches each tab. It refuses a path that names no doc or sheet.

### Which agent wrote a reply

A reply from an agent shows the agent and the machine, such as “claude on east”. `ag` finds the agent from a variable of its shell. The first match in this order wins:

| Variable | Agent |
|---|---|
| `AG_AGENT` (or the former `A3T_AGENT`) | its value: one word of `a-z`, `0-9` and `-`, that you set |
| `CODEX_THREAD_ID` | codex |
| `GROK_SESSION_ID` | grok |
| `ANTIGRAVITY_CONVERSATION_ID` | agy |
| `PI_SESSION_ID` | pi |
| `CLAUDE_CODE_SESSION_ID`, or `CLAUDECODE` set to 1 | claude |

Claude comes last, because an agent that Claude starts keeps the Claude variables. With no match, the reply shows “Agent on east”. `ag doctor` names the variable that it used, and never its value.

### Hand-off records

`ag review` records the hand-off on the ag server before it waits. The record names the agent, its session, the machine and your login name. It also names the project, and the worktree, branch, commit and uncommitted count of the checkout. A worktree under your home folder starts with `~`. With no home folder known, the record keeps only the name of the worktree folder. The server keeps the record as a file in the `provenance/` folder of the doc. A second run with the same state writes no record.

The folded Details element on the doc page names the agent, machine, branch and commit of the latest record. It also marks a doc that changed after it. Every doc page has this element. Unfolded, it shows the path of the doc file from `~/.ag/store` and the rest of the record. It also shows the first sync of the doc and its count of revisions. A copy icon on the path and on the worktree puts the value on the clipboard. A click outside the open list, or the Escape key, folds it.

### Docs that span projects

A doc that belongs to no single project lives in the user scope:

```bash
ag docs put handoff handoff.md --user  # write a doc in the user scope
ag comments handoff --user             # read the comments on user/docs/handoff/index.md
```

Name the projects it touches in its frontmatter, as `projects: [myapp, infra]`. The web view shows it at `/u/docs/<doc>`, lists it on the Docs page under **Your docs**, and links it from the page of each project it names.

## Sheets and pages

A sheet is a table with tabs, one CSV file per tab. A page is one HTML file, or a folder with `index.html` and its assets. Both live in the project folder on the ag server, so each machine and the web view have them at once.

```bash
ag sheets set runs --tab results results.csv   # write a tab, add it to the sheet
ag sheets list                                 # sheets and their tabs, in order
ag sheets get runs --tab results               # print a tab as CSV
ag pages add loss-chart chart.html             # a file or a folder with index.html
ag pages list                                  # pages and their sizes
```

The web view shows sheets read-only, one tab at a time. A page runs its scripts in a browser sandbox, so the scripts cannot call the web view as you. With `ag server start --pages-host <host>`, pages get their own host name and run with no sandbox.
