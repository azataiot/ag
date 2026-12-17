# Set up a machine and a repo

## Set up a machine

ag keeps shared data on an [ag server](server.md): the docs, sheets, pages, memory, skills, rules and secrets. Point each machine at one:

```bash
ag remote set https://ag.example --machine laptop
ag remote login          # paste your token
```

Or run the server on this machine: `ag server init`, then `ag server start`, as [Set up a server](server.md#set-up-a-server) says.

With no server set, the commands for shared data stop and say so: `<what> live(s) on an ag server: set one with ag remote set <url>, or run ag server init on this machine`. A few commands read only local files and work without one: `ag docs check --path`, `ag docs list --legacy`, `ag docs get --legacy` and `ag skills check <path>`.

`ag setup` and `ag sync`, which cloned and synced a git store, are gone. They exit with status 2 and say what to run instead. A machine with a store from an earlier release copies it to the server with `ag server import`, and its old docs stay readable with `--legacy`.

The hub for `ag data` is the server's: see [The hub on an ag server](datasets.md#the-hub-on-an-ag-server).

## Use it in a repo

Each repo names its project in `ag.toml`:

```toml
[project]
name = "myapp"
store = "ag"
```

Then, in the repo:

```bash
ag init                  # link ./.ag to ~/.ag/store/projects/myapp, and the rules and skills from the server
ag config get branch     # read [workflow] settings, with defaults
ag doctor                # show the server, this machine's key, the links and the agent hooks
```

`ag init` makes the folders `docs`, `sheets`, `pages`, `skills`, `memory` and `local` in the project folder, which is this machine's cache of the server's project. Each checkout and each git worktree of the repo that you link gets the same folder. It also keeps `./.ag` out of git, in the repo's `.git/info/exclude`, unless an ignore file covers it already.
