# Set up ag with an agent

Install ag and set it up on this machine. Do the steps in order. The pages in [docs](https://github.com/azataiot/ag/tree/main/docs) explain each command in full.

## Rules

- Get each value in the table below from the user, or propose one and use it after the user agrees. Never use a URL, a name or a key that the user did not give or accept.
- Never print a secret value. Never read the key files of this machine or the files in the vault. The ag guard hook refuses such a read after step 6.
- Run each command, then read its output. If a command fails, stop and show the user the error and the command.
- Start an ag server only with the user's yes.
- At the end, give the user the report from step 9.

## 0. Collect the values

| Value | Example | Needed |
|---|---|---|
| The ag server's address, or run a new server on this machine | `https://ag.example` | always |
| The user's token for that server | `agp_…` | always: the user pastes it into `ag remote login` |
| This machine's name in the server's history | `laptop` | always |
| First machine, or a machine that joins | first | always |
| Repos to connect, each with a project name | `~/code/myapp` as `myapp` | optional |

ag keeps shared data only on an ag server. If the user has none yet, [Set up a server](server.md#set-up-a-server) shows how to run one with `ag server init` and `ag server start`. Run a server only with the user's yes. If this machine has a store from an earlier release in `~/.a3t`, `ag server import` copies it to the new server.

For the other values, you can propose a default and ask the user to accept it:

- The machine name: the output of `hostname -s`.
- The project name of a repo: the name of its folder.

## 1. Find the platform

```bash
uname -s -m
```

| Output | Install from |
|---|---|
| `Darwin arm64` | the release archive `ag-aarch64-apple-darwin.tar.gz` |
| `Linux x86_64` | the release archive `ag-x86_64-unknown-linux-gnu.tar.gz` |
| `Linux aarch64` | the release archive `ag-aarch64-unknown-linux-gnu.tar.gz` |
| anything else | source |

## 2. Check the requirements

```bash
for c in git ssh-keygen curl tar gzip uvx; do command -v "$c" >/dev/null && echo "ok $c" || echo "missing $c"; done
```

- `git` and `ssh-keygen` are required. If one is missing, stop and tell the user.
- `curl`, `tar` and `gzip` are required for the release download. If one is missing, install from source. `ag update` needs `tar` and `gzip`, and no `gh`.
- `uvx` is needed only for `ag data`. Tell the user if it is missing, and continue.

## 3. Install `ag`

Other tools can also be named `ag` or `az`, such as The Silver Searcher and the Azure CLI. Look at the version line:

```bash
ag --version
```

- If it prints one line of the form `ag 1.2.3`, ag is installed. Skip to step 4.
- If `az --version` prints one line of the form `az 1.2.3`, an install from before the rename is there. Run `az update`, then `az migrate --yes`, and skip to step 4.
- If it prints something else, another `ag` is on `PATH`. Tell the user. Install ag, and make sure that `~/.local/bin` comes first on `PATH`.

Run the block for your platform as one command. It downloads the release, examines the checksum and installs the binary as `ag`, with the link `az` that the agent hooks call.

macOS, Apple silicon:

```bash
d=$(mktemp -d) && cd "$d" && tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && base=https://github.com/azataiot/ag/releases/download/$tag && curl -fsSLO "$base/ag-aarch64-apple-darwin.tar.gz" && curl -fsSLO "$base/az_${tag#v}_checksums.txt" && shasum -a 256 --ignore-missing -c "az_${tag#v}_checksums.txt" && tar -xzf ag-aarch64-apple-darwin.tar.gz ag && mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az
```

Linux, x86_64:

```bash
d=$(mktemp -d) && cd "$d" && tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && base=https://github.com/azataiot/ag/releases/download/$tag && curl -fsSLO "$base/ag-x86_64-unknown-linux-gnu.tar.gz" && curl -fsSLO "$base/az_${tag#v}_checksums.txt" && sha256sum --ignore-missing -c "az_${tag#v}_checksums.txt" && tar -xzf ag-x86_64-unknown-linux-gnu.tar.gz ag && mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az
```

Linux, arm64:

```bash
d=$(mktemp -d) && cd "$d" && tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && base=https://github.com/azataiot/ag/releases/download/$tag && curl -fsSLO "$base/ag-aarch64-unknown-linux-gnu.tar.gz" && curl -fsSLO "$base/az_${tag#v}_checksums.txt" && sha256sum --ignore-missing -c "az_${tag#v}_checksums.txt" && tar -xzf ag-aarch64-unknown-linux-gnu.tar.gz ag && mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az
```

If the checksum line does not say `OK`, stop and tell the user. If `curl` finds no `ag` archive, the latest release is from before the rename: use `az` in place of `ag` in the archive name and in the commands of this page. If `curl` finds no release, install from source.

From source. It needs Rust and `just`:

```bash
git clone https://github.com/azataiot/ag.git ~/ag-src && cd ~/ag-src && just install
```

Then examine the result. The agent hooks call `az` by name, and you call `ag`, so both must be the first on `PATH`:

```bash
command -v ag && ag --version && command -v az && az --version
```

The paths must be `~/.local/bin/ag` and `~/.local/bin/az`, and the version lines must read `ag 1.2.3` and `az 1.2.3` with the real numbers. If not, tell the user to put `~/.local/bin` first on `PATH` in their shell profile. Do not edit the profile without their yes.

## 4. Set up the machine

```bash
ag remote set <server-url> --machine <machine>
ag remote login
ag remote status
```

`ag remote login` asks for the token: let the user paste it, and never print it. `ag remote status` names the server and the person it takes this machine for.

## 5. Create the keys of this machine

```bash
ag key init
```

`ag key init` makes the keys of this machine, registers it as a device on the ag server, and prints its id and the fingerprint of its signing key. Show both to the user.

On the first machine, continue with step 6.

On a machine that joins, the secrets do not open yet. Give the user these steps for a machine that already has the secrets:

```bash
ag devices
ag devices trust <id> --fingerprint <fingerprint>
ag secrets rotate
```

Fill in the id and the fingerprint of this machine. `ag devices trust` refuses a key whose fingerprint differs. After the user confirms that they ran the steps, run `ag devices` here and trust their other machine the same way, after the user compared its fingerprint.

## 6. Connect the agents

Find the agents on this machine:

```bash
for a in claude codex agy grok; do command -v "$a" >/dev/null && echo "found $a"; done
```

Before you continue, tell the user this: for each agent, `ag rules install` moves an existing global rules file, such as `~/.claude/CLAUDE.md`, to a name that ends in `.before-a3t`, and links the server's global rules in its place. Continue only with the user's yes.

Run these three commands for each agent that you found, with its name in place of `<agent>`:

```bash
ag hooks install <agent>
ag rules install <agent>
ag skills install <agent>
```

A new server has no global rules yet. Then `ag rules install` says that the server holds no global rules. That is expected: continue. After the user writes them with `ag rules put --global <file>`, run the command again.

## 7. Connect each repo

Do this for each repo that the user named. If `ag.toml` already exists and names the project, skip the first command.

```bash
cd <repo>
printf '[project]\nname = "<project>"\nstore = "ag"\n' > ag.toml
ag init
```

Tell the user to commit `ag.toml`. Do not commit it yourself unless the user tells you to.

## 8. Examine the result

```bash
ag doctor
```

Read each line. These lines are expected and need no fix:

- `<agent> memory: not linked, run ag memory link <agent>`. `ag memory link` keeps the memory of that agent on the server, where every machine reads it. Offer it to the user, and run it only with their yes.
- `<agent> rules: not linked`, while the server has no global rules.
- A line for an agent that is not on this machine.

These lines need the user:

- `claude memory: links to <folder>, not to <folder>`. The memory is not sent to the server. The line names the command for a renamed project. Ask the user whether the folder is of the former name before you run it.
- `cache: <folder> is of a project that the server does not have`. It can be the folder of an old project name, and can hold files that no other place has. Tell the user, and delete nothing.

For any other problem, run the command that the line names, or tell the user.

## 9. Report

Give the user:

- The output of `ag --version`.
- The install method: release archive or source.
- The output of `ag doctor`.
- The fingerprint from `ag key init`, and whether the secrets open on this machine.
- Each agent that you connected, and each repo, with its project name.
- Each step that you skipped or that failed, with the reason.
