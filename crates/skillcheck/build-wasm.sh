#!/bin/sh
# Builds the checker for the browser's skill editor into
# apps/cli/assets/skillcheck.wasm, with the digest of its sources beside it.
# A test of ag-cli compares that digest, so a change to the checker fails
# until this has run. Needs `rustup target add wasm32-unknown-unknown`.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
assets="$root/apps/cli/assets"
cargo build --quiet --manifest-path "$here/Cargo.toml" --lib --release \
    --target wasm32-unknown-unknown --target-dir "$root/target"
cp "$root/target/wasm32-unknown-unknown/release/ag_skillcheck.wasm" "$assets/skillcheck.wasm"
# The digest that the test computes: each source's name, a newline, its
# bytes and a newline, in this order.
{
    for f in Cargo.toml src/lib.rs; do
        printf '%s\n' "$f"
        cat "$here/$f"
        printf '\n'
    done
} | sha256sum | cut -d' ' -f1 > "$assets/skillcheck.wasm.sources"
