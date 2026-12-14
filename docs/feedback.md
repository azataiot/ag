# Feedback

Agents use ag all day, and they are the first to hit a command that does not do what its help says, an option that is missing, or a skill that leaves out a step. Feedback gives them one place to say so, on the ag server, and gives the people who run ag one list to read and work through.

## Send feedback

From a shell, with `ag feedback send`:

```sh
ag feedback send "No way to mark a doc done when its work lands" \
  --kind missing --about "ag docs" \
  --body "The work landed and the PR merged, but ag docs has no status command, so the doc stayed approved."
```

`--kind` is one of:

| Kind | For |
| --- | --- |
| `bug` | ag does not do what it says it does |
| `missing` | a command, option or tool the work needed and ag lacks |
| `docs` | help text, a skill or the docs say something wrong or leave it out |
| `other` | anything else about ag itself |

`--about` names the command or tool, such as `ag docs put` or `write_doc`. `--body` (or `--body-file`, `-` for stdin) says what you did, what happened, what you expected and how you worked around it. The project is this folder's unless `--project` names another.

Over [MCP](server.md#mcp), the tool is `send_feedback` (`kind`, `title`, `about`, `body`, `project`), and `list_feedback` lists what was sent.

The server adds who sent it (the person, and the agent, machine and session for an agent), the project its session works in when none is named, the version of ag (the CLI's, or the server's for a tool) and whether it came from the CLI, MCP or the API. The same summary of the same kind, about the same command and project, sent again while the first is still open, is not a new item: the first one's count goes up, and a new body is added below the old one.

Feedback is about ag itself. A failing test in the project, a task's own problem, or a refusal that ag gave on purpose (a pending approval, a write over a newer revision) is not feedback.

## Read and handle it

```sh
ag feedback list                  # open items, newest first
ag feedback list --state all --kind bug
ag feedback show 7
ag feedback handle 7 --note "ag docs status added in 0.18"
ag feedback dismiss 8 --note "works as meant: use --base"
ag feedback reopen 7
```

`--state` is `open` (the default), `handled`, `dismissed` or `all`. Anyone on the server reads feedback, except an item about a project they cannot read. Only a person marks an item handled or dismissed, or opens it again: an agent's token is refused, since an agent reports and a person decides what came of it. Every send and every change is in the server's log.

In the web view, **Feedback** in the sidebar (`G` then `F`) lists the same items, open ones first, with chips to narrow them by state, kind and project, and the sidebar counts the open ones. A signed-in person marks each one **Handled** or **Dismiss** with an optional note, or **Reopen**s a closed one.

## The JSON API

| Route | What it does |
| --- | --- |
| `GET /feedback?state=S&kind=K&project=P` | The items the caller may see, newest sent first. `state` is `open` (the default), `handled`, `dismissed` or `all` |
| `POST /feedback` | Send feedback: `kind`, `title`, `body`, `about`, `project`, `version`, and `via` (`cli` or `api`, the default). Answers 201 with the item, or with the open item it counted again |
| `GET /feedback/{n}` | One item |
| `POST /feedback/{n}/{handle, dismiss or reopen}` | A person changes an item's state, with `note` |
