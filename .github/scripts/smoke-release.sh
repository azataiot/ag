#!/bin/sh
# Run the binaries of the two archives of a release target, as an install and
# an older updater unpack them.
# Usage: smoke-release.sh <folder> <target> <version>
set -eu
[ $# -eq 3 ] || { echo "usage: $0 <folder> <target> <version>" >&2; exit 2; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/ag" "$work/legacy"
tar -xzf "$1/ag-$2.tar.gz" -C "$work/ag"
test -s "$work/ag/THIRD_PARTY_NOTICES"
test "$("$work/ag/ag" --version)" = "ag $3"
test "$("$work/ag/az" --version)" = "az $3"
tar -xzf "$1/az-$2.tar.gz" -C "$work/legacy" az
test -f "$work/legacy/az" && test ! -L "$work/legacy/az"
test "$("$work/legacy/az" --version)" = "az $3"
echo "$2 runs as $3"
