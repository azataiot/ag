# Install

## Requirements

ag needs these things:

- macOS or Linux. The release builds are for macOS on Apple silicon and for Linux on x86_64 and arm64.
- `git`, for every command that reads or syncs the store.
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

A source build has no release source, so `ag update` stops. Run `just update` in the checkout, or set `A3T_RELEASE_REPO` to `owner/name` at build time. A debug build also reads `A3T_RELEASE_REPO` at run time.

## Move from az to ag

The command was named `az`, and the project file `az.toml`, before the rename to ag. Both still work:

- `az` runs the same command as `ag`. Its output and exit codes are the same. On a terminal it adds one line to stderr that names `az migrate`.
- A folder with no `ag.toml` reads `az.toml`. When both are there, `ag.toml` wins and `ag doctor` names the other.

`ag migrate` shows what it would change and changes nothing. `ag migrate --yes` makes the changes:

```bash
az migrate          # show the plan
az migrate --yes    # rename az.toml to ag.toml, and add ag beside az
```

- It renames `az.toml` to `ag.toml` in the project of the current folder, with `git mv` when git tracks the file. With `--keep`, it copies the file and leaves `az.toml` as it is.
- Run as `az`, it adds a link named `ag` beside that `az`, unless something named `ag` is already there.
- It never writes over a file. If `ag.toml` appears while it runs, it stops and leaves `az.toml` as it was.
- It moves the names of `[secrets] global` into the list of the store, and then removes that list from `ag.toml`. It keeps the other keys and the comments of the file. See [Layers](secrets.md#layers).

The store, the vault, the agent hooks, `A3T_*` variables and the `./a3t` link keep their names, so a migrated project needs nothing else. Commit the changed `ag.toml`, and run `ag sync` to send the list to the other machines.
