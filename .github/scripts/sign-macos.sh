#!/bin/sh
# Sign a macOS build of ag with the certificate that AG_CODESIGN_IDENTITY
# names, and put it in place only when it has the one stable identity.
# APPLE_TEAM_ID is the team that the certificate must belong to. It never
# comes from the signed file, which would then vouch for itself.
# Usage: sign-macos.sh <built> <installed>
set -eu
[ $# -eq 2 ] || { echo "usage: $0 <built> <installed>" >&2; exit 2; }
[ -n "${AG_CODESIGN_IDENTITY:-}" ] ||
    { echo "AG_CODESIGN_IDENTITY is not set: it holds the SHA-1 of a Developer ID Application certificate" >&2; exit 2; }
[ -n "${APPLE_TEAM_ID:-}" ] ||
    { echo "APPLE_TEAM_ID is not set: it holds the ID of the team that signs ag" >&2; exit 2; }

# The keychain trusts this name and the team. A change of the name makes
# macOS ask again on every Mac.
identifier=ag-cli

# Beside the target, so that the last step is one rename.
staged=$(mktemp "$(dirname "$2")/.ag-signing.XXXXXX")
trap 'rm -f "$staged"' EXIT
trap 'exit 1' HUP INT TERM
cp "$1" "$staged"
chmod 755 "$staged"
codesign --force --identifier "$identifier" --options runtime --timestamp --sign "$AG_CODESIGN_IDENTITY" "$staged"
"$(dirname "$0")/check-signature.sh" "$staged" "$identifier" "$APPLE_TEAM_ID"
mv -f "$staged" "$2"
echo "signed $2 as $identifier"
