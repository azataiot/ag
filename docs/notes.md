# Notes

Notes are your own markdown on the ag server: ideas, things you read, drafts you are not ready to share. They are kept apart from docs, which a project shares and reviews, and from memory files, which agents keep for themselves.

Your notes are yours alone. Every command and API route reads and writes the notes of the person whose token it uses, and there is no route to another person's notes, an admin's token included. An agent session's token reaches no notes at all.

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

## Names and frontmatter

A note's name is 1 to 60 lowercase letters, digits and hyphens, such as `standup-ideas` or `заметки`, and does not start or end with a hyphen. A rename leaves the old name as an alias of the new one; a new note written under that old name takes it over.

The frontmatter is optional and takes these keys only:

| Key | What it holds |
|---|---|
| `title` | A title to show in place of the name |
| `source` | Where the note came from, such as a web address |
| `source_author` | Who wrote what it came from |
| `tags` | Tags, lowercase letters, digits and hyphens: `tags: work, ideas` |
| `projects` | Projects the note is about |

`status` and `work` are for docs, and a note that has them is refused, as is any other key.

## What the server keeps

A note is `notes/<person id>/<name>/index.md` in the server's data folder, and every write is a commit of the server's history, so `ag note history` and `restore` reach every version. A note is at most 256 KiB, holds no credential-shaped text (the refusal names the line, never the text), and its mermaid diagrams must parse, as a doc's must. The server's search index keeps a row for each note under its owner, which `ag note list` and `ag note search` read; it is built again at each start and by `ag server reindex`.

The web view's admin page leaves out other people's note writes. The data folder holds the notes as files, so whoever runs the server can read them there, as with everything the server keeps.
