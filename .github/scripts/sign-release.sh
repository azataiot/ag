#!/bin/sh
# Sign the macOS build of a release, have Apple notarize it, then pack it.
# No archive exists before Apple accepts the build. It never runs the build,
# because the build comes from a job that ran the code of all dependencies.
# Usage: sign-release.sh <built> <target> <folder>
set -eu
umask 077
[ $# -eq 3 ] || { echo "usage: $0 <built> <target> <folder>" >&2; exit 2; }
# It changes the keychain search list, so it is not for a Mac in use.
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "$0 runs only in GitHub Actions" >&2; exit 2; }
for name in APPLE_TEAM_ID MACOS_SIGNING_P12 MACOS_SIGNING_P12_PASSWORD NOTARY_KEY_P8 NOTARY_KEY_ID NOTARY_ISSUER_ID; do
    eval "value=\${$name:-}"
    [ -n "$value" ] || { echo "$name is not set" >&2; exit 2; }
done
unset value

here=$(dirname "$0")
work=$(mktemp -d "${TMPDIR:-/tmp}/ag-release.XXXXXX")
keychain=$work/signing.keychain-db
trap 'security delete-keychain "$keychain" || true; rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

keychain_password=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
printf %s "$MACOS_SIGNING_P12" | base64 -d > "$work/signing.p12"
security create-keychain -p "$keychain_password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"
security import "$work/signing.p12" -k "$keychain" -f pkcs12 -P "$MACOS_SIGNING_P12_PASSWORD" -T /usr/bin/codesign
rm "$work/signing.p12"
unset MACOS_SIGNING_P12 MACOS_SIGNING_P12_PASSWORD
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain" > /dev/null
security list-keychains -d user -s "$keychain"

identities=$(security find-identity -v -p codesigning "$keychain" | awk '$1 ~ /^[0-9]+\)$/ { print $2 }')
count=$(printf %s "$identities" | grep -c . || true)
[ "$count" -eq 1 ] || { echo "expected one valid certificate, found $count" >&2; exit 1; }
AG_CODESIGN_IDENTITY=$identities "$here/sign-macos.sh" "$1" "$work/ag"

printf '%s\n' "$NOTARY_KEY_P8" > "$work/notary.p8"
unset NOTARY_KEY_P8
notary() {
    command=$1
    shift
    xcrun notarytool "$command" "$@" --key "$work/notary.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID"
}
ditto -c -k "$work/ag" "$work/ag.zip"
answer=$(notary submit "$work/ag.zip" --wait --timeout 1h --output-format json) ||
    { echo "the notary gave no result: $answer" >&2; exit 1; }
# notarytool also ends with 0 for a build that Apple refuses.
status=$(printf %s "$answer" | jq -r .status)
if [ "$status" != Accepted ]; then
    echo "FAIL: the notary answered $status" >&2
    notary log "$(printf %s "$answer" | jq -r .id)" >&2 || true
    exit 1
fi
echo "notarized: $(printf %s "$answer" | jq -r .id)"
"$here/pack-release.sh" "$work/ag" "$2" "$3"
