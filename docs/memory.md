# Memory

```bash
ag memory link claude      # keep the agent's memory folder on the ag server, linked to a cache
ag memory link grok        # the same for Grok
ag memory link codex       # send Codex's memory files to the server at each session start and stop
ag memory list             # the memory files of the person and of this project
ag memory read decisions.md   # print one file of this project's memory (--user for your own)
ag memory rm claude/old.md    # delete one file on the server; its history keeps the text
ag memory restore codex --machine east   # copy the memory files of a machine into an empty Codex folder
```

Agent memory lives on the ag server, as markdown files under its `memory/` folders, which agents also read and write through MCP:

| Agent | Folder of the agent | Files on the server | How |
|---|---|---|---|
| Claude | `~/.claude/projects/<main checkout>/memory` | `claude/…` in the project's memory | a link to a cache in `~/.ag/store` |
| Grok | `~/.grok/memory-v2` | `grok/<machine>/…` in your own memory | a link to a cache in `~/.ag/store` |
| Codex | `~/.codex/memories` | `codex/<machine>/…` in your own memory | sent one way from its folder |

The session hooks write the agent's memory files to the server and fetch what other machines wrote. See [Agent memory on a server machine](server.md#agent-memory-on-a-server-machine).

Claude keeps one memory folder for each repository. Thus the worktrees of a repository use the link of its main checkout.

After a [rename of a project](server.md), run `ag memory link claude --renamed-from <old>` one time on each machine, in a checkout of the project. It moves every link of the old name to the new one, and brings the memory files that the server never got. A file that changed in both places is merged, or waits when both changed the same lines. It refuses while the server still has the old name. You can run it again: it takes what came later. The old cache folder stays. The session start and `ag doctor` name a link that still leads to the old name, but do not move it, because a deleted project looks the same as a renamed one.

The benefit for Claude: its own folder belongs to one checkout path on one machine. The memory files on the server belong to the project. Thus each checkout that you link, on each machine, reads and writes the same memory.

The benefit for Codex and Grok: the memory files of each machine are on the server. Another machine or another agent reads them with `ag memory list` and `ag memory read`. A new machine gets the Codex memory files of an old one with `ag memory restore`, into an empty `~/.codex/memories`. Claude's and Grok's memory files need no restore: `ag memory link` fetches them.

The web view's Memory page (`G Y`) lists the memory files, shows each file's history, and edits a file. See [the ag server](server.md).

`ag memory link` keeps the old folder beside the link as a backup. With `--adopt-link`, it also takes over a folder that links to another place. Only markdown goes to the server, and a memory file with credential-shaped text is held back, with the file and the line named. Each agent's own state stays on its machine.
