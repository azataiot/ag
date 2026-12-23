#!/bin/sh
# Pass when a macOS binary has the one stable identity: a fixed identifier,
# a Developer ID Application certificate of one team, the hardened runtime
# and a secure timestamp. It reads the file only, never the keychain.
# Usage: check-signature.sh <binary> <identifier> <team-id>
set -eu
[ $# -eq 3 ] || { echo "usage: $0 <binary> <identifier> <team-id>" >&2; exit 2; }
req="identifier \"$2\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$3\""
codesign --verify --strict -R="$req" "$1" || { echo "FAIL: $1 is not $2 of team $3" >&2; exit 1; }
info=$(codesign -d --verbose=4 "$1" 2>&1)
echo "$info" | grep -q 'flags=.*runtime' || { echo "FAIL: no hardened runtime" >&2; exit 1; }
echo "$info" | grep -q '^Timestamp=' || { echo "FAIL: no secure timestamp" >&2; exit 1; }
echo "PASS: $1 is $2 of team $3"
