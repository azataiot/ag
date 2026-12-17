# Memory

```bash
ag memory link claude      # move the agent's memory folder into the store and link it back
ag memory link grok        # the same for Grok
ag memory link codex       # copy Codex's notes into the store on every sync
ag memory list             # memory folders in the store
ag memory show codex       # print an agent's notes for another agent to read
ag memory read decisions.md   # print one note of this project's memory (--user for your own)
ag memory restore codex --machine east   # copy the notes of a machine into an empty Codex folder
```

Agent memory lives in the store, not in the folder of each agent:

| Agent | Folder of the agent | Place in the store | How |
|---|---|---|---|
| Claude | `~/.claude/projects/<checkout>/memory` | `projects/<name>/memory/claude` | a link |
| Grok | `~/.grok/memory-v2` | `memory/grok/<machine>` | a link |
| Codex | `~/.codex/memories` | `memory/codex/<machine>` | a copy on each `ag sync` |

The benefit for Claude: its own folder belongs to one checkout path on one machine. The store folder belongs to the project. Thus each checkout that you link, on each machine, reads and writes the same memory after `ag sync`.

The benefit for Codex and Grok: the notes of each machine are in the store. Another machine or another agent reads them with `ag memory show <agent> --machine <name>`. A new machine gets the Codex notes of an old one with `ag memory restore`.

With an ag server, memory is notes under the server's `memory/` folders, which agents read and write through MCP. `ag memory link` then needs no store: the agent's folder links to a cache in `~/.a3t` (Codex's is copied), and the session hooks write its notes to the server and fetch what other machines wrote. See [Agent memory on a server machine](server.md#agent-memory-on-a-server-machine). `ag memory list` lists the notes of the person and of this project, and `ag memory read <path>` prints one. The web view's Memory page (`G Y`) lists them, shows each note's history, and edits a note. See [the ag server](server.md).

`ag memory link` keeps the old folder beside the link as a backup. With `--adopt-link`, it also takes over a folder that links to another place. Only markdown under `memory/` enters git. When two machines add lines to the same memory file, sync keeps the lines of both, so the memory of a project never stops a sync. The rule is in each clone's `.git/info/attributes`, not in the store. Each agent’s own state stays on its machine. Sync stops when linked memory holds credential-shaped text, and names the file and the line. It skips a Codex copy with such text and says so.
