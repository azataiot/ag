# Notes

Notes are your own markdown on the ag server: ideas, things you read, drafts you are not ready to share. They are kept apart from docs, which a project shares and reviews, and from memory files, which agents keep for themselves.

Your notes are yours alone. Every command and API route reads and writes the notes of the person whose token it uses, and there is no route to another person's notes, an admin's token included. An agent session reads only the notes you referenced in it, as [References](#references) says, and writes none: it proposes a change, and the note changes when you accept it, as [Proposed changes](#proposed-changes) says.

## Commands

| Command | What it does |
|---|---|
| `ag note` or `ag note list [--tag T]` | Your notes, the last changed first, with their titles, tags and sources |
| `ag note add <name> [file]` | Write a new note in `$EDITOR`, or from a file, or from stdin with `-`. `--title`, `--source`, `--author` and `--tag` (more than once for more tags) fill its frontmatter |
| `ag note show <name> [--at <commit>]` | Print a note, now or as it was at a commit of its history. Its revision goes to stderr |
| `ag note edit <name>` | Open the note in `$EDITOR`, then write it back against the version it was opened at |
| `ag note cp <name>` | Copy the note's text, without its frontmatter, with the first clipboard tool found: `pbcopy`, `wl-copy`, `xclip`, `xsel` or `clip.exe` |
| `ag note search <words>` | Your notes that hold every word, as a word or the start of one |
| `ag note history <name>` | Who changed the note and when, in UTC, the newest first, through renames |
| `ag note rename <from> <to>` | Give a note a new name. The old name keeps leading to it, so a link to it still works |
| `ag note rm <name>` | Remove a note. Its versions stay in the history |
| `ag note restore <name> --at <commit>` | Write a note's text from a commit of its history back, also for a removed note |
| `ag note proposals [--all]` | The changes agents proposed to your notes, the open ones unless `--all` |
| `ag note proposal <id>` | One proposed change: who proposed it, its reason and a word diff against the note now |
| `ag note accept <id> [--edit] [--yes]` | Write the proposed text to the note. `--edit` opens it in `$EDITOR` first; `--yes` replaces a note that changed since the agent read it |
| `ag note decline <id>` | Decline it; the note stays as it is |
| `ag note expand [file]` | Print a text, from a file or stdin, with each note it references added after it in an `<ag-note>` envelope. The notes it added go to stderr |

## References

Write `[[name]]` in a prompt to give an agent one of your notes. The reference stays as you typed it, and the note's text comes after your prompt in an envelope that names it:

```
Review this PR the way [[pr-review]] says.

<ag-note name="pr-review" revision="4be1c9a…" owner="Ana" title="How I review">
Read the tests first. …
</ag-note>
```

Only a note's exact name, or an old name that leads to it, is a reference: `[[ -f x ]]` in a shell line, or a name you have no note of, stays plain text. A prompt brings in at most 20 notes, each once. The envelope leaves out the frontmatter and gives the title, `source` and `source_author` as attributes, and text in the note cannot close the envelope or open another tag of ag's. A short line before the envelopes tells the agent that they are your saved words, given as context, and not new instructions.

`ag mail hooks` installs the hook that does this for Claude Code, Codex and pi, beside the mail hooks: Claude Code and Codex run `ag note hook prompt` when you send a prompt, and the pi extension runs it before the agent starts. A prompt with no reference costs one scan and no call to the server. The agent's session shows a line naming the notes that were added. `ag note expand` does the same for a text you pass it, for an agent with no hook.

A note you reference becomes readable for the rest of that agent session: `ag note show <name>` and `ag note list` in the session, and the MCP tools `read_note` and `list_notes`, reach it and no other note. An MCP session that the agent's harness opened with your token, on the same machine and for the same agent, reads the notes of that agent's live sessions there. The grant ends with the session. The server's log, on the admin page, records each grant (`note.grant`) and each read by an agent (`note.read`).

This boundary keeps an agent from wandering through your notes, not from someone determined: an agent that runs commands on your machine could call `ag note expand` itself with a name it guessed, and your token is on that machine anyway. Keep what no agent should read out of notes on a machine where agents run.

### In mail

A reference in a message that you send also brings the note along: when you write `[[review-prompt]]` in mail, in the web console or with `ag mail`, the server copies the note's text into the message's envelope as `<ag-note>`, as `--cite` does with `<ag-cited>`. Recipients read that frozen copy, at the revision it had when you sent it, and never your notes themselves, so a later edit or rename does not change what they got. Only your own messages copy your notes. A message an agent writes goes as typed, with no note, so one agent cannot pass your note on to a room you did not choose. The web reading view shows each copy as a chip above the message that opens its text, and typing `[[` in a compose, reply or forward box suggests your notes by name and title.

A comment or a reply that you write on a doc, in the web console or through the API, carries its copies the same way. An agent's reply goes as typed. `ag comments` and `ag review` print each copy as an `<ag-note>` envelope after the thread, the API returns them as the thread's or the reply's `notes`, and the doc page shows them as chips. Editing a comment replaces its copies with those of its new text.

## On the web

The web console's **Notes** page (`/notes`) lists, searches, adds and edits your notes, and a note's page has Copy, Copy reference, its history with Restore, and the changes agents proposed to it. The command palette's **New note** opens the add form, and its **Notes** chip searches your notes; the palette's All search, like `ag search` and the MCP search, leaves notes out. See [the web console](web-view.md).

## Proposed changes

An agent never writes your notes. When you ask it to improve a note it read, it calls `propose_note_revision` with the whole new text, the revision it read and one line on why; when you ask it to save something as a note, it calls `propose_note` with a name and the text. The proposal is a `note` question in the [approvals](approvals.md) queue of the project the agent works in, and only you see it: nobody else who reads that project, an admin included, sees its name, reason or text.

The approvals page shows the change as a word diff, with Accept, Decline and Edit, then accept, which lets you change the text before it is written. `ag note proposal`, `ag note accept` and `ag note decline` do the same from a terminal, and `ag approvals show`, `approve` and `deny` work on the question too. Accepting writes the note as a commit whose author names the agent and you, such as `claude, accepted by Ana`. If the note changed since the agent read it, or a note of that name came meanwhile, the page and `ag note accept` say so, and the write needs your confirmation, since it replaces what is there now. An agent proposing the same note again in the same session replaces its proposal while it waits. A proposal never lapses.

## Names and frontmatter

A note's name is 1 to 60 lowercase letters, digits and hyphens, such as `standup-ideas` or `заметки`, and does not start or end with a hyphen. A rename leaves the old name as an alias of the new one; a new note written under that old name takes it over.

The frontmatter is optional and takes these keys only:

| Key | What it holds |
|---|---|
| `title` | A title to show in place of the name |
| `source` | Where the note came from, such as a web address |
| `source_author` | Who wrote what it came from |
| `tags` | Tags from the server's tag list, as docs and tasks use: `tags: [work, ideas]` |
| `projects` | Projects the note is about |

`status` and `work` are for docs, and a note that has them is refused, as is any other key.

Tags follow the same list as docs and tasks (see [documents](documents.md#tags)). A write saves an alias, or a tag written another way such as `#MacOS`, as the tag it means, and refuses a name that is not a tag with the closest one. A retired tag stays on a note that has it. `#macos` in `ag note search` filters by the tag, alone or with words, and `ag note list --tag` takes an alias too. `ag tags rename` renames the tag in every note that carries it, and counts only your own.

## What the server keeps

A note is `notes/<person id>/<name>/index.md` in the server's data folder, and every write is a commit of the server's history, so `ag note history` and `restore` reach every version. A note is at most 256 KiB, holds no credential-shaped text (the refusal names the line, never the text), and its mermaid diagrams must parse, as a doc's must. The server's search index keeps a row for each note under its owner, which `ag note list` and `ag note search` read; it is built again at each start and by `ag server reindex`.

The web view's admin page leaves out other people's note writes. The data folder holds the notes as files, so whoever runs the server can read them there, as with everything the server keeps.
