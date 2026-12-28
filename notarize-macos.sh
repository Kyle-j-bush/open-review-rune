#!/bin/sh
# Sign and notarize the macOS bundle already built by package.sh.
set -eu
cd "$(dirname -- "$0")"

: "${MACOS_CERTIFICATE:?Set the MACOS_CERTIFICATE secret to the base64-encoded Developer ID Application .p12}"
: "${MACOS_CERTIFICATE_PASSWORD:?Set the password for the .p12}"
: "${APPLE_ID:?Set the Apple Account used for notarization}"
: "${APPLE_TEAM_ID:?Set the Apple Developer Team ID}"
: "${APPLE_APP_SPECIFIC_PASSWORD:?Set an Apple app-specific password for notarization}"

app="dist/Open Review.app"
set -- dist/open-review-*-macos-arm64.zip
[ "$#" -eq 1 ] && [ -f "$1" ] && [ -d "$app" ] || { echo "Expected one macOS ARM64 release package." >&2; exit 1; }
archive=$1

umask 077
tmp=$(mktemp -d)
keychain="$tmp/signing.keychain-db"
trap 'security delete-keychain "$keychain" >/dev/null 2>&1 || :; rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
keychain_password=$(uuidgen)
printf '%s' "$MACOS_CERTIFICATE" | base64 -D > "$tmp/certificate.p12"
security create-keychain -p "$keychain_password" "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"
security import "$tmp/certificate.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
rm "$tmp/certificate.p12"
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain" >/dev/null
# codesign on macOS 15 only finds identities in listed keychains. Deleting the keychain unlists it.
security list-keychains -d user | xargs security list-keychains -d user -s "$keychain"

identity=$(security find-identity -v -p codesigning "$keychain" |
  awk '/"Developer ID Application:/{id=$2; n++} END {if (n == 1) print id; else exit 1}') ||
  { echo "The .p12 must contain one valid Developer ID Application identity." >&2; exit 1; }
codesign --force --sign "$identity" --keychain "$keychain" --options runtime --timestamp "$app"
codesign --verify --strict "$app"

ditto -c -k --keepParent "$app" "$tmp/submission.zip"
xcrun notarytool submit "$tmp/submission.zip" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
  --password "$APPLE_APP_SPECIFIC_PASSWORD" --wait --timeout 20m --output-format json > "$tmp/result.json"
if [ "$(plutil -extract status raw "$tmp/result.json")" != Accepted ]; then
  echo "Apple did not accept notarization. Submission ID:" >&2
  plutil -extract id raw "$tmp/result.json" >&2
  exit 1
fi

xcrun stapler staple "$app"
xcrun stapler validate "$app"
ditto -c -k --keepParent "$app" "$tmp/notarized.zip"
mv "$tmp/notarized.zip" "$archive"
