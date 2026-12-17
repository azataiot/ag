# Configuration and file layout

## Configuration

### `ag.toml`, in each repo

```toml
[project]
name = "myapp"        # the project on the ag server: letters, digits, '.', '_' and '-'
store = "a3t"         # the session hooks work only with this value

[secrets]
approve = ["production"]      # envs whose secrets an agent uses only with its person's yes

[approvals]                   # agent commands that wait for a yes on the ag server
branches = ["main"]           # pushes and merges into these
commands = ["terraform apply*"]
# Keep these on the server with `ag approvals rules import`: an agent can
# edit this file, and the file only adds to the server's rules.

[workflow]
test = "just test"
lint = "just lint"
```

`ag` finds `ag.toml` in the current folder or in a parent folder. A folder with no `ag.toml` is read from `az.toml`, the former name of the file; `ag migrate` renames it. ag reads the `[workflow]` table and prints one value with `ag config get <key>`. Skills and scripts use these values. ag itself does not act on them.

| Key | Default |
|---|---|
| `branch` | `direct` |
| `base` | `main` |
| `merge` | `squash` |
| `release` | `none` |
| `worktree` | `false` |
| `test`, `lint`, `check` | empty |
| `excalidraw` | the project name |

Run `ag config check` to validate the nearest project file offline. Use `ag config check --file PATH` to check a specific file. Export the schema with `ag config schema`. [Configuration format](specs/az-toml/README.md)

### Worktrees

`[git.worktree]` sets where `ag worktree add` puts a new worktree and where its branch starts. `workflow.base` stays the pull request target.

```toml
[git.worktree]
path = "~/.worktrees/{repo}/{name}"
base = "origin/main"
```

This uses the last fetched `origin/main`. Fetch first when you need the latest remote commit.
With no base, a new branch starts at the current checkout’s `HEAD`. `[git.worktree.slim]` sets which folders `ag worktree slim` deletes and what `ag worktree warm` runs. The former `[w3]` table still works, below `[git.worktree]`. [Worktrees](worktree.md) has every setting.

### Settings files

| File | What it holds | Written by |
|---|---|---|
| `~/.ag/client.toml` | the ag server's address and this machine's name on it | `ag remote set` |
| `~/.config/a3t/config.toml` | your worktree defaults under `[wt]` | by hand |

### Environment variables

| Variable | Effect |
|---|---|
| `A3T_HOME` | the folder of this machine's cache, in place of `~/.a3t` |
| `A3T_CONFIG_DIR` | the folder of the keys and of your settings, in place of `~/.config/a3t`. On macOS each folder has its own key in the keychain |
| `A3T_MACHINE` | this machine's name, in place of the short host name |
| `A3T_AGENT` | the agent name on replies and hand-off records |
| `A3T_WT_*` | the settings of `ag worktree`: see [Worktrees](worktree.md#settings) |
| `A3T_RELEASE_REPO` | the `owner/name` repository for `ag update` (build time in release builds, also run time in debug builds) |
| `A3T_RELEASE_API` | the release API for `ag update`, in place of `https://api.github.com` (debug builds only, for tests) |

## Where things live

| What | Where | Why there |
|---|---|---|
| The `ag` binary | `~/.local/bin/ag`, with the link `~/.local/bin/az` (and `~/.local/bin/a3t` after `just install`) | on your `PATH`, so the hooks find `az` |
| Docs, sheets, pages, memory, skills, rules | on the ag server, with a cache in `~/.a3t` and `~/.ag/mirror` on each machine | one copy for all repos and all machines |
| Files for one machine only | `./a3t/local` in each repo, never synced. A lost disk loses them | scratch data stays out of git and off the other machines |
| Secrets | the vault on the ag server, encrypted for each trusted device | the server holds no key, so it cannot read a secret value |
| This machine’s key | the login keychain on macOS, `~/.config/a3t/identity` on Linux | it never enters a repository |
| This machine’s signing key | `~/.config/a3t/signing` | git and `ssh-keygen` read it from a file |
| Your settings | `config.toml`, in the same folder as the signing key | they are per machine |
| Project settings | `ag.toml` in each repo | the repo names its own project |
