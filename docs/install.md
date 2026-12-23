# Install

## Requirements

ag needs these things:

- macOS or Linux. The release builds are for macOS on Apple silicon and for Linux on x86_64 and arm64.
- `git`, for the worktree commands and for the data folder of an ag server.
- `ssh-keygen` from OpenSSH, for the secrets. It makes the signing key of a machine.
- `curl`, `tar` and `gzip`, for the release install. `ag update` needs only `tar` and `gzip`, because `tar` unpacks the archive with `gzip`.
- `gh`, the GitHub command line tool, only for `ag update --gh` with a private release repository.
- `uvx` from uv, only for `ag data`. It runs the hub client.
- Rust and `just`, only for a build from source.

## Install

### Release archive

Each release has one archive per platform and one checksum file:

| Platform | Archive |
|---|---|
| macOS, Apple silicon | `ag-aarch64-apple-darwin.tar.gz` |
| Linux, x86_64 | `ag-x86_64-unknown-linux-gnu.tar.gz` |
| Linux, arm64 | `ag-aarch64-unknown-linux-gnu.tar.gz` |

A release also carries the same archives under the former name, such as `az-aarch64-apple-darwin.tar.gz`, for `az update` in releases from before the rename. The checksum file keeps its former name, `az_<version>_checksums.txt`, for the same reason.

Download the archive of your platform from the [Releases page](https://github.com/azataiot/ag/releases), or use `curl`. The checksum file names the version, so the first line reads the tag of the latest release. On macOS:

```bash
tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && \
base=https://github.com/azataiot/ag/releases/download/$tag && \
curl -fsSLO "$base/ag-aarch64-apple-darwin.tar.gz" && \
curl -fsSLO "$base/az_${tag#v}_checksums.txt" && \
shasum -a 256 --ignore-missing -c "az_${tag#v}_checksums.txt" && \
tar -xzf ag-aarch64-apple-darwin.tar.gz ag && \
mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az && \
ag --version
```

On Linux, x86_64:

```bash
tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && \
base=https://github.com/azataiot/ag/releases/download/$tag && \
curl -fsSLO "$base/ag-x86_64-unknown-linux-gnu.tar.gz" && \
curl -fsSLO "$base/az_${tag#v}_checksums.txt" && \
sha256sum --ignore-missing -c "az_${tag#v}_checksums.txt" && \
tar -xzf ag-x86_64-unknown-linux-gnu.tar.gz ag && \
mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az && \
ag --version
```

On Linux, arm64:

```bash
tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/azataiot/ag/releases/latest) && tag=${tag##*/} && \
base=https://github.com/azataiot/ag/releases/download/$tag && \
curl -fsSLO "$base/ag-aarch64-unknown-linux-gnu.tar.gz" && \
curl -fsSLO "$base/az_${tag#v}_checksums.txt" && \
sha256sum --ignore-missing -c "az_${tag#v}_checksums.txt" && \
tar -xzf ag-aarch64-unknown-linux-gnu.tar.gz ag && \
mkdir -p ~/.local/bin && mv ag ~/.local/bin/ag && ln -sf ag ~/.local/bin/az && \
ag --version
```

Each step runs only when the one before it worked, so a failed download stops before the checksum. The checksum line must say `OK`. For a fixed release, set `tag=v0.8.0` and run the block from its second line.

The macOS binary of 0.30.0 and later is signed with a Developer ID certificate under the fixed name `ag-cli`, and Apple notarizes it. The checksum shows that the archive is complete, and the signature shows who made the binary. This command prints `Identifier=ag-cli` and a `TeamIdentifier`:

```bash
codesign -dv ~/.local/bin/ag
```

macOS trusts the name and the team, not one build. When it asks whether `ag` may read the machine key, answer **Always Allow**. The next signed release then reads the key with no dialog.

With `gh`, the download is one line. On macOS:

```bash
gh release download --repo azataiot/ag --pattern 'ag-aarch64-apple-darwin.tar.gz' --pattern 'az_*_checksums.txt'
```

On Linux, the pattern is the archive of your platform from the table above. Then examine the checksum and install as above.

The archive holds two copies of one binary, `ag` and `az`. Install `ag` in a folder on your `PATH`. The link `az` keeps scripts and agent hooks from before the rename working, because they call `az` by name. `ag hooks install` replaces those hooks with hooks that call `ag`. `az` does the same as `ag`, and on a terminal it says that it is the former name. `ag migrate` moves a project and an install to the new name: see [Move from az to ag](#move-from-az-to-ag).

Other programs use these names too. The Silver Searcher is also `ag`, and the Azure CLI is also `az`. If one of them is installed, the folder of ag must come first on `PATH`. `ag --version` must then print one line, `ag` and the version.

### Update

A release build updates itself from the releases of its repository:

```bash
ag --version          # the installed version
ag update --check     # the installed and the latest version, no change
ag update             # install the latest release when it is newer
ag update <tag>       # install that release, such as v1.2.3, also an older one
ag update --gh        # download with gh, for a private release repository
```

`ag update` reads the release from the GitHub API and downloads it over HTTPS. It needs no `gh` and no login. A release build follows only HTTPS addresses, redirects included. GitHub allows a limited number of API calls an hour without a login, so a refused lookup names a wait or `--gh`. A refused download names only a wait, because `gh` downloads from the same place.

`ag update --gh` downloads with `gh` instead, which also reads a private release repository. A public repository needs no `gh` login with `gh` 2.96.0 or later. An older `gh` needs `gh auth login`.

The update does these steps:

1. It compares the SHA-256 hash of the archive with the checksum file of the release.
2. It runs the new binary and reads its version.
3. It renames the new binary over the old one. The old binary stays beside it with `.previous` added to its name, such as `ag.previous`.

An update takes the `ag` archive of the release, or for a release from before the rename the `az` archive. A copy of the binary under its other name in the same folder, as a release archive unpacks it, becomes a link to the updated binary.

After an update, run `ag hooks install --all --permissions`, `ag rules install --all`, `ag skills install --all` and `ag doctor`. Restart `ag server start` if it runs from this binary.

### Build from source

```bash
git clone https://github.com/azataiot/ag.git
cd ag
just install
```

`just install` builds the `ag` binary with `cargo install`. It links the binary as `ag`, and as the former names `az` and `a3t`, in `~/.local/bin`.

The build uses the optimized `local` profile and keeps its files in the checkout's `target` folder, or in `CARGO_TARGET_DIR` when that is set. The first build takes a few minutes. After that, `just install` and `just update` recompile only the code that changed. The `local` profile skips the link-time optimization and the single codegen unit of the release archives, so its binary is a little larger.

On macOS a source build has no stable signature by default, so macOS asks for the machine key again after each build that changes the binary. With a Developer ID Application certificate in your login keychain, `just install` can sign the build. Set both variables in your shell profile:

| Variable | Value |
|---|---|
| `AG_CODESIGN_IDENTITY` | the SHA-1 hash of the certificate, from `security find-identity -v -p codesigning` |
| `APPLE_TEAM_ID` | the ID of the team that the certificate must belong to |

`just install` then signs the build as `ag-cli`, checks the signature, and only then replaces the installed `ag`. If signing or verification fails, the installed `ag` stays as it was. When macOS asks whether `codesign` may use the signing key, answer **Allow**. With **Always Allow**, each program with your user account can sign software in your name.

A source build has no release source, so `ag update` stops. Run `just update` in the checkout, or set `AG_RELEASE_REPO` to `owner/name` at build time. A debug build also reads `AG_RELEASE_REPO` at run time.

## Move from az to ag

ag was named a3t, with the command `az`, before the rename. For one release the former names still work beside the new ones:

| Former name | New name | Until you move it |
|---|---|---|
| the command `az` (and `a3t`) | `ag` | runs the same command. On a terminal it adds one line to stderr that names `az migrate` |
| the variables `A3T_*`, such as `A3T_HOME` | `AG_*`, such as `AG_HOME` | read when the new one is unset, with one line on stderr that names the new variable. A hook and the guard stay quiet |
| this machine's cache `~/.a3t` | `~/.ag/store` | used while `~/.ag/store` is missing, with one line on stderr that names `ag migrate` |
| a repo's link `./a3t` | `./.ag` | `ag init` and the session-start hook replace it with `./.ag` |
| the hook markers `# a3t-hook-start`, `# a3t-hook-stop`, `# a3t-guard` | `# ag-hook-start`, `# ag-hook-stop`, `# ag-guard` | `ag hooks install` replaces the old hooks in place |
| the keychain items `a3t machine key` and `a3t recovery key` (macOS) | `ag machine key` and `ag recovery key` | read, and copied to the new name |

The project file `az.toml` is no longer read. In a folder that has an `az.toml` and no `ag.toml`, every command that needs the project file fails with a message that says to rename it: `git mv az.toml ag.toml`.

`ag migrate` shows what it would change and changes nothing. `ag migrate --yes` makes the changes:

```bash
ag migrate          # show the plan
ag migrate --yes    # move ~/.a3t to ~/.ag/store and ./a3t to ./.ag
```

- It moves this machine's cache from `~/.a3t` to `~/.ag/store`. When both exist, it moves neither and says so: keep the one you need, move the other away, and run it again. With `AG_HOME` set, the cache stays where that names.
- It renames the current repo's link `./a3t` to `./.ag`, or removes it when `./.ag` is already there. Other repos get `./.ag` from `ag init`, the session-start hook or `ag migrate` run there.
- It points the agents' memory links that led into `~/.a3t` to the new place.
- It links the current repo's skills again from the ag server, in place of links in `.claude/skills` and `.agents/skills` that lead into `~/.a3t` or nowhere. In other repos, `ag skills link` or the session-start hook replaces such links, and `ag doctor` lists them.
- Run as `az`, it adds a link named `ag` beside that `az`, unless something named `ag` is already there.
- It never writes over a file or folder, and a second run finds nothing to do.
- It moves the names of `[secrets] global` into your list of the project on the ag server, and then removes that list from `ag.toml`. It keeps the other keys and the comments of the file. See [Layers](secrets.md#layers).

`store = "a3t"` in `ag.toml` still works, as does `store = "ag"`. An old store in `~/.a3t` stays readable: `ag docs list --legacy` reads it, and `ag server import --from ~/.a3t` copies it to an ag server. Commit the changed `ag.toml`.
