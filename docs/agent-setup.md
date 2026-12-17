# Set up ag with an agent

Install ag and set it up on this machine. Do the steps in order. The pages in [docs](https://github.com/azataiot/ag/tree/main/docs) explain each command in full.

## Rules

- Get each value in the table below from the user, or propose one and use it after the user agrees. Never use a URL, a name or a key that the user did not give or accept.
- Never print a secret value. Never read the key files of this machine or the files in the vault. The ag guard hook refuses such a read after step 6.
- Run each command, then read its output. If a command fails, stop and show the user the error and the command.
- Create a git repository only with the user's yes.
- At the end, give the user the report from step 9.

## 0. Collect the values

| Value | Example | Needed |
|---|---|---|
| Store remote: an empty private git repository, or the store of an earlier machine | `git@example.com:you/store.git` | always |
| Vault remote: a second empty private git repository, or the vault of an earlier machine | `git@example.com:you/vault.git` | always, except on a web host |
| First machine, or a machine that joins | first | always |
| Your name for comments in the web view | `sam` | optional |
| Repos to connect, each with a project name | `~/code/myapp` as `myapp` | optional |

If the user has no store and no vault yet, offer to create both on GitHub. With the user's yes, and with `gh auth status` logged in, run:

```bash
gh repo create a3t-store --private
gh repo create a3t-vault --private
gh repo view a3t-store --json sshUrl --jq .sshUrl
gh repo view a3t-vault --json sshUrl --jq .sshUrl
```

Both repositories must be private. Use the two SSH URLs as the store remote and the vault remote, if `ssh -T git@github.com` greets the user. If it does not, use `--json url --jq .url` in place of `--json sshUrl --jq .sshUrl` to get HTTPS URLs. If the user picks other names or another git host, use those.

For the other values, you can propose a default and ask the user to accept it:

- The name for comments: the output of `git config user.name`.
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
ag setup --store-remote <store-url> --vault-remote <vault-url>
```

On a web host that must not hold secrets, use `--no-vault` in place of `--vault-remote`, and skip step 5.

If the user gave a name for comments:

```bash
ag setup --owner <name>
```

## 5. Create the keys of this machine

Secrets live on the ag server, so this step needs one: skip it on a machine that uses none.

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

Before you continue, tell the user this: for each agent, `ag rules install` moves an existing global rules file, such as `~/.claude/CLAUDE.md`, to a name that ends in `.before-a3t`, and links the store file in its place. Continue only with the user's yes.

Run these three commands for each agent that you found, with its name in place of `<agent>`:

```bash
ag hooks install <agent>
ag rules install <agent>
ag skills install <agent>
```

A new store has no rules yet. Then `ag rules install` says that the store holds no `user/AGENTS.md`. That is expected: continue. After the user writes `~/.a3t/user/AGENTS.md`, run the command again.

## 7. Connect each repo

Do this for each repo that the user named. If `ag.toml` already exists and names the project, skip the first command.

```bash
cd <repo>
printf '[project]\nname = "<project>"\nstore = "a3t"\n' > ag.toml
ag init
```

Tell the user to commit `ag.toml`. Do not commit it yourself unless the user tells you to.

## 8. Examine the result

```bash
ag doctor
```

Read each line. These lines are expected and need no fix:

- `<agent> memory: not linked, run ag memory link <agent>`. `ag memory link` moves the memory of that agent into the store, where every machine syncs it. Offer it to the user, and run it only with their yes.
- `<agent> rules: not linked`, while the store has no `user/AGENTS.md`.
- `vault: missing at …`, on a web host that you set up with `--no-vault`.
- A line for an agent that is not on this machine.

For any other problem, run the command that the line names, or tell the user.

## 9. Report

Give the user:

- The output of `ag --version`.
- The install method: release archive or source.
- The output of `ag doctor`.
- The fingerprint from `ag key init`, and whether the secrets open on this machine.
- Each agent that you connected, and each repo, with its project name.
- Each step that you skipped or that failed, with the reason.
