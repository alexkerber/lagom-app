#!/bin/bash
# Unpack the lagom.app that CI's `build` job made (scripts/package-macos.sh --build-only) into
# target/macos, so package-macos.sh --sign-only can sign it and run no cargo.
# It checks the tar against the hash from the job that made it and allows only the files that
# --build-only writes (plain files and folders, from the listing before extraction). Nothing in the
# tar runs: codesign, hdiutil and notarytool only read the app.
# Usage: scripts/unpack-macos-app.sh <lagom-app.tar> <sha256>
set -euo pipefail
usage="Usage: $0 <lagom-app.tar> <sha256>"
tar=${1:?$usage}
sha=${2:?$usage}
fail() { echo "The app artifact: $*" >&2; exit 1; }
[[ $sha =~ ^[0-9a-f]{64}$ ]] || fail "not a SHA-256: $sha"
echo "$sha  $tar" | shasum -a 256 -c -
tar=$(cd "$(dirname "$tar")" && pwd)/$(basename "$tar")
cd "$(dirname "$0")/.."

# The listing in variables: `tar | grep -q` under pipefail can fail on SIGPIPE and skip a check.
names=$(tar -tf "$tar")
types=$(tar -tvf "$tar" | cut -c1 | sort -u | tr -d '\n')
[[ $types == -d ]] || fail "holds links or special files (types: $types)"
allowed='^lagom\.app/((Contents|Contents/MacOS|Contents/Resources)/?)?$|^lagom\.app/Contents/(Info\.plist|MacOS/lagom|Resources/(AppIcon\.icns|Assets\.car))$'
if grep -Ev "$allowed" <<<"$names"; then fail "holds files that package-macos.sh --build-only does not write"; fi
[[ -z $(sort <<<"$names" | uniq -d) ]] || fail "lists a file twice"

rm -rf target/macos
mkdir -p target/macos
tar -xf "$tar" -C target/macos
[[ -z $(find target/macos ! -type f ! -type d) && -z $(find target/macos -type f -links +1) ]] || fail "holds links or special files"
for file in Info.plist MacOS/lagom Resources/AppIcon.icns Resources/Assets.car; do
    [[ -f target/macos/lagom.app/Contents/$file ]] || fail "lacks Contents/$file"
done
