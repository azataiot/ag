# Worktrees

`ag worktree`, or `ag wt` for short, lists, creates, copies, enters and removes the git worktrees of the repository you are in. It came from w3, the former worktree tool, which it replaces. The commands, the output and the settings are w3's, so a script that called `w3 list` works with `ag worktree list`.

## Commands

| Command | What it does |
|---|---|
| `ag wt list [PATTERN]` (`ls`) | List the worktrees. `--status` adds local changes and how far each branch is ahead of or behind its upstream |
| `ag wt add NAME` | Create a worktree on the new branch `NAME` and print its path. `-b BRANCH` checks out an existing branch instead, and `--base REF` starts the new branch at `REF` |
| `ag wt cp NAME` | Copy the worktree you are in onto the new branch `NAME`, with its staged, unstaged and untracked changes, and print its path |
| `ag wt cd [PATTERN]` | Print the path of one worktree. With more than one match on a terminal, it opens a picker. With `ag shell` loaded, it changes the directory |
| `ag wt slim [TARGET]` | Show which ignored build and dependency folders of a kept worktree it would delete, and how much space they take. `--yes` deletes them. `--all` takes every worktree of this repository, `--all-repos` every repository with worktrees where new worktrees go |
| `ag wt pin [TARGET]`, `unpin` | Keep a worktree out of `slim`, or let `slim` take it again. Without a target, the worktree you are in |
| `ag wt warm [TARGET]` | Restore a slimmed worktree's dependencies. Without a target, the worktree you are in |
| `ag wt remove TARGET` (`rm`) | Remove one worktree, named by its folder name, its branch or its path. The branch stays. A worktree with local changes or ignored files is refused; `--force` discards them. The main checkout, the worktree you are in, and a locked or nested worktree are always refused |

A pattern is a regular expression on the folder name and the branch. It ignores case unless it has an uppercase letter.

`add` and `cp` copy the files that `.worktreeinclude` lists from the main checkout into the new worktree, such as `.env`. `--include FILE` names another file, and `--include ""` copies nothing. If a copy fails, the worktree and its new branch are removed again.

In a project with an `ag.toml`, `add` and `cp` also link the new worktree, as `ag init` does: `./.ag` to the project's cache folder, and `AGENTS.md` and `.worktreeinclude` when the ag server has them. A machine without a server gets no links. A link that fails is a warning, and the worktree stays.

## Free disk space with `slim`

Agents build in their worktrees, and a kept worktree can hold gigabytes of `target`, `node_modules` and caches. `ag wt slim` deletes those folders and keeps the code, the changes and the branch, so you can come back to the worktree later and rebuild:

```sh
ag wt slim --all                 # show what would go, and how much space it frees
ag wt slim --all --yes           # delete it
ag wt slim --all-repos --older-than 7d --yes
```

It deletes these folders wherever they are in the worktree: `target`, `node_modules`, `.turbo`, `.next`, `.nuxt`, `.svelte-kit`, `.parcel-cache`, `.pnpm-store`, `.venv`, `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache` and `.gradle`. `dist` and `build` are left out, since some projects keep files they made by hand there; `--dir dist` or `extra` below adds them.

What slim never touches:

- a folder that git does not ignore, so tracked files and untracked work stay
- the main checkout and the worktree you are in
- a locked worktree, and one you pinned with `ag wt pin`
- a folder that holds a file the include file copies in, such as `.env`, and the `./.ag` link
- anything behind a link: a linked folder is skipped, never followed

`--older-than 7d` with `--all` or `--all-repos` skips worktrees where git saw work more recently: a commit, a checkout, a staged change or a status that refreshed the index. Edits that git has not seen yet do not count, so pin a worktree you are editing.

After a slim, `ag wt list --status` shows the worktree as `slimmed`, and `ag wt cd` reminds you of `ag wt warm`. `warm` runs the commands in `[git.worktree.slim] warm`, or else the install that the worktree's lockfiles call for: `pnpm install --frozen-lockfile`, `bun install --frozen-lockfile`, `yarn install` or `npm ci` for one JavaScript lockfile, `cargo fetch` and `uv sync --frozen`. Their output goes to stderr.

## Change directory and complete with `ag shell`

A program cannot change the directory of your shell, so `ag wt cd` prints a path. `ag shell` prints a shell function that runs it and changes the directory. Add one line to your shell's rc file:

```sh
eval "$(ag shell zsh)"     # ~/.zshrc
eval "$(ag shell bash)"    # ~/.bashrc
ag shell fish | source     # ~/.config/fish/config.fish
```

Then `ag wt cd fix` moves you to the worktree whose name or branch matches `fix`. The same line loads completion for every `ag` command, with worktree names and branches for the patterns and for `-b`. `--w3` also defines `w3` as `ag worktree`, for hands that still type `w3`.

## Output for scripts and agents

On a terminal, `list` prints a table. In a pipe, it prints tab-separated lines with full paths. `--format json` prints one JSON object for every command, and never opens the picker:

```json
{"schema_version":1,"command":"list","ok":true,"data":{"worktrees":[...]},"error":null}
```

A failure has `"ok": false` and an `error` with a `code`, such as `worktree_not_found`, `ambiguous_worktree`, `invalid_name`, `invalid_configuration`, `copy_failed`, `unsafe_removal`, `unsafe_slim` or `warm_failed`. The exit code is 0 on success, 1 on failure, 2 for wrong arguments, and 130 when you close the picker. `add` and `cp` report the files they copied, the links they made under `linked`, and any `warnings`. `slim` reports `dry_run`, the `bytes` it frees, each worktree with its `entries`, and the `skipped` ones with a `reason`. With `--status`, `list` adds `pinned` and `slimmed` to each status.

## Settings

Each layer overrides the one before it:

1. the defaults
2. w3's own user file, `~/.config/w3/config.toml` (or under `$XDG_CONFIG_HOME`)
3. the `[wt]` table of your ag settings, `~/.config/a3t/config.toml`
4. the `[w3]` table of the project file, w3's former place
5. the `[git.worktree]` table of the project file
6. the `W3_*` environment variables, w3's former names
7. the `AG_WT_*` environment variables (or the former `A3T_WT_*`, for one more release)
8. the flags

In `ag.toml`, `[git.worktree]` sets where new worktrees go and where new branches start:

```toml
[git.worktree]
path = "~/.worktrees/{repo}/{name}"   # {repo} is the main checkout's folder name
base = "origin/main"                  # without it, the current HEAD
```

`origin/main` is the last fetched state; fetch first when you need the latest commit. `git.base_branch` and `[workflow] base` stay the pull-request target.

`[git.worktree.slim]` tunes `slim` and `warm` for the project:

```toml
[git.worktree.slim]
older_than = "7d"             # with --all, skip worktrees active this recently; m, h, d or w
extra = ["dist"]              # more ignored folders: a name, or a path from the worktree root
exclude = [".venv"]           # folders never to delete
warm = ["pnpm install --frozen-lockfile", "cargo fetch"]
```

`warm` runs those commands with `sh -c` in the worktree, so read them before you warm a worktree of a project that is not yours. `extra` and `exclude` add to the ones in your own settings, and `older_than` replaces them.

In `~/.config/a3t/config.toml`, the `[wt]` table holds your own defaults:

```toml
[wt]
path = "~/.worktrees/{repo}/{name}"
include = ".worktreeinclude"
base = "origin/main"
head_length = 8                 # SHA characters in table and plain output, 1 to 40

[wt.format]
tty = "table"                   # table, plain or json
pipe = "plain"

[wt.table]
columns = ["name", "branch", "head", "state", "path"]

[wt.plain]
columns = ["path", "head", "branch", "state"]

[wt.json]
fields = ["path", "head", "branch", "bare", "locked", "prunable", "current"]

[wt.slim]
older_than = "14d"
extra = ["build"]
exclude = []
```

| Variable | Effect |
|---|---|
| `AG_WT_FORMAT` | `table`, `plain` or `json` for every command |
| `AG_WT_HEAD_LENGTH` | SHA characters in table and plain output |
| `AG_WT_COLUMNS` | columns for table and plain output, comma-separated |
| `AG_WT_FIELDS` | fields for JSON output, comma-separated |
| `AG_WT_PATH` | where new worktrees go |
| `AG_WT_INCLUDE` | the include file; empty copies nothing |
| `AG_WT_BASE` | where new branches start |

The w3 names, `W3_FORMAT`, `W3_HEAD_LENGTH`, `W3_COLUMNS`, `W3_FIELDS`, `W3_WORKTREE_PATH`, `W3_WORKTREE_INCLUDE` and `W3_ADD_BASE`, still work below these.

## Move from w3

Replace `w3` with `ag wt` in scripts, and `eval "$(w3 init zsh)"` with `eval "$(ag shell zsh --w3)"` in your rc file. w3's settings files, its `[w3]` table and its variables keep working, so you can move them to `[wt]`, `[git.worktree]` and `AG_WT_*` when it suits you. Then uninstall w3.
