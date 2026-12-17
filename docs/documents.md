# Docs, sheets and pages

## Docs

A doc is a folder in `./a3t/docs/`, which is `~/.a3t/projects/<name>/docs/` in the store. Its text is `index.md`.

The benefit: a doc that an agent writes on one machine is on every other machine after `ag sync`, and each checkout of the project sees it. The web view shows it at a stable address. Your project repo does not track it.

Each other file in the folder belongs to the doc: an image, an HTML view, a script or small data. The names `index.md`, `comments/` and `provenance/` belong to a3t. A `<name>.md` file directly in `docs/` is no doc. `ag doctor` and the session-start hook name each one, and `ag docs fold` makes each one a folder, with its comments and hand-off records.

The doc page lists the other files of the folder. An HTML file opens in a sandbox: its scripts run, but cannot act as the owner. An image shows as in the text. Every other file is a download. The `data: [<dataset>]` field names the datasets of the doc, and the page links each one to the project page.

Sync holds back a file in a doc folder over 2.5 MB, and a text file with credential-shaped text. It names each file and line, and syncs the rest. Push a large file with `ag data push <name> <file>`. A file in a doc folder stays in place as the kept copy, and sync leaves it out of git. The store never tracks `.venv/`, `__pycache__/` or `node_modules/` in a doc folder.

```bash
ag url plan                                   # the web address of docs/plan/index.md
ag search "rate limit"                        # every active doc, in all projects
ag search "rate limit" --type plan --all      # plans, finished ones too
ag search "rate limit" --disposition archive  # archived docs only
ag comments plan                              # read the comments on the doc
ag comments plan reply --status done <id> "fixed in step 2"
ag review plan                                # wait for the owner's next round of comments
ag review plan --done                         # mark the round answered (with a server, only the round)
ag brief /p/myapp/docs/plan                   # the file, the round, the hand-off and the next commands
ag comments plan --project myapp              # from any folder, not only from a checkout of myapp
ag docs check plan                            # check the doc's typed questions and mermaid diagrams
ag docs check --path notes                    # the same for every Markdown file in a folder
```

`ag url` needs the address of the web view. Set it one time with `ag setup --web-url`. On a machine that uses an ag server, `ag url` prints the doc's page on the server, such as `https://ag.example/p/myapp/docs/plan`, and fails when the server has no such doc. Hand a person that address: a review there reaches `ag review` at once.

With an ag server, create a doc with `ag docs put <doc> <file> --base new` or the `write_doc` tool. A doc written as a file in the store does not reach the server: `ag sync` keeps its edit on this machine, names the doc and the `ag docs put` command that writes it to the server, and `ag review`, `ag comments`, `ag url` and `ag docs get` fail with a message that says how to create it.

### Mermaid diagrams

A ```` ```mermaid ```` block is drawn by the web view. ag checks every diagram with the same mermaid build the web view uses (11.17.2), so a diagram that does not parse is caught when it is written, not when a person opens the page:

- `ag docs put` and the `write_doc` tool refuse a doc whose diagram does not parse, and write nothing. The error names the diagram, its line in the diagram and in the doc, and what the parser expected: fix it and write again. Refusing is the safer choice, since the agent still has the text in hand, and a saved doc with a warning is easy to miss.
- `ag sync` pushes a doc written as a file even when a diagram is wrong, since a sync carries other changes too, and prints a warning for each wrong diagram.
- `ag docs check <doc>` checks a doc without writing it, and `ag docs check --path <file or folder>` checks Markdown files on disk, every one under a folder.
- In the web view, a diagram that does not parse shows its source with the parser's error and line under it.

The check runs mermaid's parser in an engine inside ag, with a few browser functions stood in for. If that engine cannot check a diagram, the diagram is written unchecked rather than refused.

### Status and work

A doc has two fields of fixed sets in its frontmatter:

| Field | Values | What it says |
| --- | --- | --- |
| `status` | `draft`, `in_discussion`, `awaiting_approval`, `approved`, `declined`, `superseded` | Where the doc itself stands. `in_discussion` is a doc that agents still shape together; `awaiting_approval` is ready for the owner's decision. |
| `work` | `none`, `todo`, `in_progress`, `in_review`, `done`, `dropped` | Where the work the doc describes stands. `in_review` waits on a review, such as a pull request; `done` has landed. `none` is a doc with nothing to build. |

Every write checks both: `ag docs put`, the `write_doc` tool, the API and the web view refuse any other value and name the closest one. A doc may have neither field. A doc that kept a value from before the sets can still be edited, as long as the value stays the same. Free text about where a doc stands goes under `_status:`. `ag sync` pushes a doc written as a file with any value, and prints a warning.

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

The `set_doc_status` tool and `PUT /api/v1/p/<project>/docs/<doc>/state` set either field or both. Only the owner's Approve in the web view makes a doc `approved`: setting it any other way is refused unless an approval of the doc's text holds. Approve works on a doc that is `draft`, `in_discussion` or `awaiting_approval`. Comments never change either field; the doc's page and each list show how many comment threads are open.

`ag server statuses` lists every status in use on an ag server and what each would become; `--apply` changes them and records one commit. A value that plainly means a state of the doc goes to `status`, such as `review` to `awaiting_approval`. One that means a state of the work goes to `work`, such as `final` or `shipped` to `done`, and the doc is left with no status. The old text is kept under `_status:` either way, and any other value moves there. A doc that already has `_status`, or a `work` that differs, stays as it is and is named. `ag server import` brings docs into the sets in the same way.

### Finished docs

A doc is finished when its `work` is `done` or `dropped`, its `status` is `declined` or `superseded`, it is `approved` with `work: none`, or its `disposition` is `archive` or `superseded`. A `status` of `done` or `final` from before the sets counts too. `ag search` and the project page leave finished docs out by default. A doc with `disposition: partial` stays in the list with a label. The project page filters by type, status, work and disposition. The search page of the web view shows every doc.

### Review

To answer a question in your own words, type in **Write my own answer** and save. On multiple-choice questions, you can also select suggestions. With JavaScript off, select the custom choice before saving. Use **Optional note** for context. **Edit answer** lets you revise a saved response.

`ag review <doc>` waits until the owner sends a round of comments in the web view. It pulls every 30 seconds and stops after 24 hours. `--poll` and `--timeout` change the two values, in seconds. When a round arrives, it prints the verdict, each comment and the next commands. An approval holds only for the text the owner approved: every line of the doc except its `status:` and `work:` lines counts. When the text changes after an approval, the approval no longer counts, and `ag review` waits for a new one. A page opened on older text cannot approve newer text: Send then asks the owner to reload.

A reply takes one of four statuses: `addressed`, `done`, `declined` or `open`.

`comments`, `url` and `review` take `--project <name>`, so they work from any folder. A hand-off that `ag review --project` records names the project of the doc. It names the checkout only when the current folder belongs to that project. A repo nested in a checkout, such as a submodule, is not a checkout of the outer project, so its hand-off names no checkout.

### Brief

`ag brief` takes the web path or the full address of a doc or a sheet. It reads the local store, writes nothing and opens no connection, so run `ag sync` first. For a doc, it prints the file, the open round, the open comments, the unanswered questions, the last hand-off and the next commands. For a sheet, it prints the tabs in order and the CSV file of each tab. It refuses a path that names no doc or sheet, or that could leave the store.

### Which agent wrote a reply

A reply from an agent shows the agent and the machine, such as “claude on east”. `ag` finds the agent from a variable of its shell. The first match in this order wins:

| Variable | Agent |
|---|---|
| `A3T_AGENT` | its value: one word of `a-z`, `0-9` and `-`, that you set |
| `CODEX_THREAD_ID` | codex |
| `GROK_SESSION_ID` | grok |
| `ANTIGRAVITY_CONVERSATION_ID` | agy |
| `PI_SESSION_ID` | pi |
| `CLAUDE_CODE_SESSION_ID`, or `CLAUDECODE` set to 1 | claude |

Claude comes last, because an agent that Claude starts keeps the Claude variables. With no match, the reply shows “Agent on east”. `ag doctor` names the variable that it used, and never its value.

### Hand-off records

`ag review` records the hand-off before it waits. The record names the agent, its session, the machine and your login name. It also names the project, and the worktree, branch, commit and uncommitted count of the checkout. A worktree under your home folder starts with `~`. With no home folder known, the record keeps only the name of the worktree folder. The record is a file in the `provenance/` folder of the doc. A second run with the same state writes no record.

The folded Details element on the doc page names the agent, machine, branch and commit of the latest record. It also marks a doc that changed after it. Every doc page has this element. Unfolded, it shows the path of the doc file from `~/.a3t` and the rest of the record. It also shows the first sync of the doc and its count of revisions. A copy icon on the path and on the worktree puts the value on the clipboard. A click outside the open list, or the Escape key, folds it.

### Docs that span projects

A doc that belongs to no single project lives in the user scope:

```bash
ag path --user                        # ~/.a3t/user: write docs in its docs/ folder
ag comments handoff --user            # read the comments on user/docs/handoff/index.md
```

Name the projects it touches in its frontmatter, as `projects: [myapp, infra]`. The web view shows it at `/u/docs/<doc>`, lists it on the start page, and links it from the page of each project it names.

## Sheets and pages

A sheet is a table with tabs, one CSV file per tab. A page is one HTML file, or a folder with `index.html` and its assets. Both live in the project folder of the store, so each machine and the web view have them after `ag sync`.

```bash
ag sheets set runs --tab results results.csv   # write a tab, add it to the sheet
ag sheets list                                 # sheets and their tabs, in order
ag sheets get runs --tab results               # print a tab as CSV
ag pages add loss-chart chart.html             # a file or a folder with index.html
ag pages list                                  # pages and their sizes
```

The web view shows sheets read-only, one tab at a time. A page runs its scripts in a browser sandbox, so the scripts cannot call the web view as you. With `ag server start --pages-host <host>`, pages get their own host name and run with no sandbox.
