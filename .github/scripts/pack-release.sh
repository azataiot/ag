#!/bin/sh
# Pack one ag binary as the two archives of a release target.
# Usage: pack-release.sh <binary> <target> <folder>
set -eu
[ $# -eq 3 ] || { echo "usage: $0 <binary> <target> <folder>" >&2; exit 2; }
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
# One binary under both names, as two plain files: `az update` from before
# the rename extracts only `az` and needs a file.
cp "$1" "$stage/ag"
chmod 755 "$stage/ag"
cp "$stage/ag" "$stage/az"
cp "$(dirname "$0")/../../THIRD_PARTY_NOTICES" "$stage/"
chmod 644 "$stage/THIRD_PARTY_NOTICES"
mkdir -p "$3"
tar -czf "$3/ag-$2.tar.gz" -C "$stage" ag az THIRD_PARTY_NOTICES
# The same bytes under the name that older updaters ask for.
cp "$3/ag-$2.tar.gz" "$3/az-$2.tar.gz"
