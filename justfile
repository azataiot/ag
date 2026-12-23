default:
    @just --list

# On macOS, AG_CODESIGN_IDENTITY names the certificate that signs the build,
# and APPLE_TEAM_ID the team that it must belong to.
# Build ag and link it as `ag`, and as the former names `az` and `a3t`, in ~/.local/bin
install:
    # The package was a3t-cli before the rename: its old az would stay in ~/.cargo/bin.
    -cargo uninstall --quiet a3t-cli 2>/dev/null
    @echo "Building ag into ${CARGO_TARGET_DIR:-target}/local (only changed code is recompiled)"
    @if [ "$(uname)" = Darwin ] && [ -n "${AG_CODESIGN_IDENTITY:-}" ]; then \
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}" && \
        cargo install --locked --path apps/cli --profile local --no-track --force --root "$CARGO_TARGET_DIR/unsigned" && \
        mkdir -p ~/.cargo/bin && \
        .github/scripts/sign-macos.sh "$CARGO_TARGET_DIR/unsigned/bin/ag" ~/.cargo/bin/ag; \
    else \
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}" cargo install --locked --path apps/cli --profile local && \
        if [ "$(uname)" = Darwin ]; then echo "This build has no stable signature, so macOS asks for the machine key again. Set AG_CODESIGN_IDENTITY to sign it"; fi; \
    fi
    mkdir -p ~/.local/bin
    ln -sf ~/.cargo/bin/ag ~/.local/bin/ag
    ln -sf ~/.cargo/bin/ag ~/.local/bin/az
    ln -sf ~/.cargo/bin/ag ~/.local/bin/a3t

test:
    cargo test --workspace

lint:
    cargo fmt --check
    cargo clippy --workspace --all-targets -- -D warnings

# Fail when a tracked file holds a word from the private list in the store
private-words:
    #!/bin/sh
    # The list is in the project's folder behind ./.ag; ./a3t is its former name.
    list=.ag/private-words.txt
    [ -f "$list" ] || [ ! -f a3t/private-words.txt ] || list=a3t/private-words.txt
    [ -f "$list" ] || { echo "private-words: no list at ./$list, nothing checked"; exit 0; }
    notice=apps/cli/assets/pierre-diffs-1.7.2.LICENSE
    upstream=7475a8421ec2dca78ce61d1eb37b9482acb74bb1b3b5bb32e1a24abc5ac28166
    # The public repo slug names the owner, so it is the one allowed match,
    # under its name and under its name from before the rename.
    allow=azataiot/ag
    allow_former=azataiot/a3t
    command -v perl >/dev/null || { echo "private-words: perl is missing" >&2; exit 2; }
    scan() {
        digest=$1
        shift
        set -- "$@" -- .
        if [ "${digest%% *}" = "$upstream" ]; then
            set -- "$@" ":(exclude,literal)$notice"
        fi
        hits=$(git grep -n -i -I -E -f "$list" "$@")
        status=$?
        [ "$status" -eq 1 ] && return 0
        [ "$status" -eq 0 ] || return "$status"
        stripped=$(printf '%s\n' "$hits" | perl -pe "s#(?<![\\w.-])\\Q$allow\\E(?![\\w-])(?!\\.(?!git(?![\\w.-]))[\\w-])##gi; s#(?<![\\w.-])\\Q$allow_former\\E(?![\\w-])(?!\\.(?!git(?![\\w.-]))[\\w-])##gi") || return 2
        left=$(printf '%s\n' "$stripped" | grep -i -E -f "$list")
        status=$?
        [ "$status" -eq 1 ] && return 0
        [ "$status" -eq 0 ] || return "$status"
        printf '%s\n' "$left"
        echo "private-words: the lines above hold a private word" >&2
        return 1
    }
    digest=
    if [ -f "$notice" ] && [ ! -L "$notice" ]; then
        digest=$(shasum -a 256 < "$notice") || digest=
    fi
    scan "$digest" || exit $?
    digest=$(git show ":$notice" 2>/dev/null | shasum -a 256) || digest=
    scan "$digest" --cached || exit $?
    echo "private-words: clean"

check: lint test private-words

# Bring this Mac to the current main: pull, build, install the agent hooks, link the rules
update:
    git pull --ff-only
    just install
    ag hooks install --all
    -ag hooks install --all --permissions
    -ag rules install --all
    ag init
    ag doctor

# Rebuild the two React Grab selection primitives embedded in the web viewer
react-grab-asset:
    #!/usr/bin/env python3
    import gzip
    import shutil
    import subprocess
    import tarfile
    import tempfile
    from pathlib import Path

    version = "0.2.0"
    assets = Path("apps/cli/assets")
    with tempfile.TemporaryDirectory() as scratch:
        work = Path(scratch)
        subprocess.run(["npm", "pack", "--ignore-scripts", "--silent", f"react-grab@{version}"], cwd=work, check=True)
        with tarfile.open(work / f"react-grab-{version}.tgz") as release:
            release.extractall(work, filter="data")
        entry = 'export { getElementAtPoint, isElementGrabbable } from "./package/dist/primitives.js";\n'
        (work / "picker.js").write_text(entry)
        subprocess.run(["bun", "build", "picker.js", "--minify", "--target", "browser", "--outfile", "pick.mjs"], cwd=work, check=True)
        (assets / f"react-grab-{version}.mjs.gz").write_bytes(gzip.compress((work / "pick.mjs").read_bytes(), mtime=0))
        shutil.copyfile(work / "package/LICENSE", assets / f"react-grab-{version}.LICENSE")

# Rebuild the self-contained optional patch viewer
pierre-asset:
    cd apps/cli/pierre && npm ci --ignore-scripts --no-audit && node build.js
