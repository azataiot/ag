# Rules and skills

## Rules

### Project rules

The rules for agents live on the ag server, not in the repo: `projects/myapp/AGENTS.md` in its data folder. `ag init` and the session hook fetch the file into `~/.ag/mirror` and link it into the repo as `./AGENTS.md`. Git does not track the link.

The benefit: every machine gets the same rules at its next session start. Thus all agents on all machines follow one set of rules, and the repo stays free of agent files. A repo with its own `AGENTS.md` keeps it.

Read and write the rules with `ag rules get` and `ag rules put`, from the project's folder or with `--project`:

```bash
ag rules get > rules.md            # the revision goes to stderr
ag rules put rules.md --base <revision>
```

`--base` is the revision you read, or `new` for rules that must not exist yet; rules that changed since you read them are refused. The rules are not a doc, so `ag docs get AGENTS` finds nothing and points here.

A project can also keep a worktree include file on the server: `projects/myapp/worktreeinclude` in its data folder, written there by hand or brought in by `ag server import`. `ag init` and the session hook fetch it and link it into the repo as `./.worktreeinclude`, in the same way. A repo with its own file of that name keeps it.

### Global rules

One rules file can hold for every project and every agent: the global rules on the server, `user/AGENTS.md` in its data folder. Link it to the place where each agent reads its global rules:

```bash
ag rules install --all   # or one of: claude, codex, agy, grok, pi
```

The benefit: you change one file. After the next fetch, each agent that you linked, on each machine, reads the new text through its link. `ag rules get --global` and `ag rules put --global` read and write it.

A file that is in the way moves to `<name>.before-a3t` beside it. An older backup is never replaced, and a second install at the same time is refused. Each agent is checked before the first change, so a refusal changes nothing. An agent with no config folder is skipped. `ag doctor` shows each link.

## Skills

A skill is a folder with a `SKILL.md` file. The server has two places for skills:

- **Hub skills**: `skills/<skill>`, for every project.
- **Project skills**: `projects/<name>/skills/<skill>`, for one project.

```bash
ag skills list             # hub skills and this project's skills
ag skills install --all    # link the hub skills for each agent: claude, codex, agy, grok or pi
ag skills link             # link this project's skills into .claude/skills and .agents/skills
```

Claude gets the links in `~/.claude/skills`. Codex, agy, Grok and pi all read `~/.agents/skills`, so one link there reaches the four of them. pi gets no second link in `~/.pi/agent/skills`, where the same skill would clash with the first.

The benefit: you write a skill one time, and no repo holds a copy that can drift. On each machine, the session-start hook fetches and then links the skills for every agent. `ag skills install --all` and `ag skills link` do the same links by hand. When a skill leaves the server, ag removes its link. A link that leads nowhere, or into the former cache `~/.a3t`, gives way to the skill of the same name, and `ag doctor` lists such links. Any other link or folder by a skill's name stays as it is.

ag keeps the project links out of git through the `info/exclude` file of the repo. An entry that is a real folder, or a link to another place, stays as it is.

### Which hub skills go where

Two small files say which hub skills each agent gets:

- **`user/skills.toml`**: `global = [...]`, the hub skills that every agent gets in every repo. With no file, every hub skill does.
- **`projects/<name>/skills.toml`**: `install = [...]`, hub skills that this project's repo gets on top of the global ones. They are linked into the repo with the project's own skills.

```bash
ag skills disable review --global   # no agent gets the hub skill review everywhere
ag skills enable review             # this project's repo gets it
```

### Writing skills

`ag init` makes the project's `skills` folder and an empty `skills.toml`, fetches the project's skills from the server, links them into the repo, and prints how to write them.

`ag skills new`, `edit`, `pull`, `push` and `rm` write a skill in one go, against the version it was read at, so two people cannot overwrite each other: a copy that is out of date is refused, and you read the skill again. Every version stays in the history (`ag skills history`, `ag skills show --at <commit>`).

```bash
ag skills new deploy -d "Deploy the app. Use when asked to ship."   # this project's own skill
ag skills edit deploy                                               # $EDITOR on SKILL.md, then write it back
ag skills pull review --global --to ./review                        # an editable copy of a hub skill
ag skills push ./review                                             # write it back
```

A `SKILL.md` starts with frontmatter: `name`, the folder's name in lowercase letters, digits and hyphens, and `description`, what the skill is for and when to use it. Each write is checked like `ag skills check`, and one with an error is refused.

## With an ag server

The rules and skills come from the [ag server](server.md): the session-start hook and the `ag rules` and `ag skills` commands fetch them into `~/.ag/mirror` and link them from there.

The server is the one place a skill is written. The copies in the mirror are read-only, and each session start fetches only the skills whose version changed. The server records which version of each skill each machine holds. When the server cannot read one of its skills, it names that skill and sends no list. Each machine then keeps its copies of the skills of that scope until the skill can be read again. The rules still arrive.

The linked `AGENTS.md` is that read-only copy, so change the rules on the server: with `ag rules put`, or the `write_rules` MCP tool, and read them with `ag rules get` or `read_rules`. After `ag rules put`, this machine's copy has the new text at once, and a project's first rules are linked into the checkout they were written from. Other machines get them at their next session start.

People and agents write skills through the same route: the `ag skills` commands, the [MCP tools](server.md#mcp) and the web view. An agent may change its own project's skills. A change to a hub skill, to the global list or to the global rules reaches every agent of every project, so an agent's change waits for a yes from its person, as an [approval](approvals.md) of kind `skill` that shows the change. The agent sends the same change again once it is approved.

The server adds one hub skill of its own, `ag`, which tells agents how to work with ag. It follows ag's updates until someone changes it; from then on it is yours. Deleted, it stays deleted.

### In the browser

The web view's **Skills** page, at `/skills` (`G` then `K`), lists every skill in one list: the hub skills and each project's own, each with where it lives, who gets it and how many machines hold an older version. Type in the search to narrow the list by name or description, and pick **Hub** or a project to see only its skills: the skills a project's agents get, its own and the hub skills they reach. `Enter` opens the first match, and the arrow keys move along the list. **New** makes a skill in the hub or in a project.

A skill opens beside the list, which stays as you left it, filtered and searched, with the open skill marked. On a phone the skill opens alone, with **All skills** to go back. A hub skill's **Who gets it** puts it in or out of the global list, and, when it is out, installs or uninstalls it for each project.

The skill opens in an editor with Markdown and YAML highlighting, a list of its files, undo, search and `⌘S` or `Ctrl+S` to save. It checks `SKILL.md` as you type, with the same checker as `ag skills check`, built to WebAssembly, and a save with an error is refused before it leaves the page. **Changes** shows your edits against the version you opened, and **History** lists the earlier versions, with who saved each one, to compare with or to start from.

The file list folds away with the **Files** button or `⌘B` (`Ctrl+B` off a Mac). A skill with only its `SKILL.md` opens with the list folded; once you open or fold it, the choice stays in the browser. A Markdown file shows in one of three views: **Edit**, the text; **Preview**, the page it reads as, with its frontmatter as a small header; and **Split**, both side by side. `⌘E` switches between Edit and Preview, and `⌘\` between Edit and Split. The server renders the preview as it renders a doc, so HTML in the file shows as text and never runs. A link in the preview to another file of the skill opens that file. The check, **Changes** and the shortcut list under `?` work in every view.

**Delete** says who has the skill now (the global list, the projects that install it, the machines that hold it) and asks you to type the skill's full name before it deletes it, as GitHub asks before a repository goes. The server refuses a delete from the web view without that name. Machines drop the skill at their next fetch, and its history stays on the server.

A save names the version it was read at. When someone saved the skill since you opened it, the save is refused and **Compare with theirs** shows your edits against their version, so you can save yours over it on purpose. A browser signs in as a person, so its changes to hub skills need no approval.
