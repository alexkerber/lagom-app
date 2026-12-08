#!/usr/bin/env bash
# Build a universal (Apple Silicon + Intel) lagom.app, sign it, notarize and staple it, and pack it
# in a .dmg. Usage: scripts/package-macos.sh [version [--build-only|--sign-only]]
# (version without the "v", e.g. 1.2.3). --build-only stops at the unsigned target/macos/lagom.app;
# --sign-only signs that app, packs, notarizes and staples the dmg, and runs no cargo.
# Signing: LAGOM_SIGN_IDENTITY (default "Developer ID Application"); "-" signs ad hoc, which also
# skips notarization. Notarization: an App Store Connect API key (LAGOM_NOTARY_KEY path,
# LAGOM_NOTARY_KEY_ID, LAGOM_NOTARY_ISSUER) or else the notarytool keychain profile
# LAGOM_NOTARY_PROFILE (default lagom-notary). LAGOM_NOTARIZE=0 skips it. See docs/release.md.
# LAGOM_MAS=1 builds for the Mac App Store instead: sandboxed, the iOS bundle ID (one universal
# purchase), and Xcode signs and exports it from an archive (LAGOM_MAS_UPLOAD=1 uploads it). No dmg.
# Sparkle updates: only in the dmg, and only when apps/desktop/macos/sparkle-ed-public-key exists
# (scripts/sparkle-keys.sh). The App Store build never contains Sparkle. The build phase compiles the
# updater and writes the Sparkle keys into Info.plist. The sign phase checks them against the key
# file, embeds the pinned Sparkle.framework (scripts/sparkle.sh) and signs it.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo"
version=${1:-0.1.0}
mode=${2-}
if [[ ! $mode =~ ^(--build-only|--sign-only)?$ || $# -gt 2 ]]; then
    echo "Usage: $0 [version [--build-only|--sign-only]]" >&2
    exit 2
fi
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "Version must look like 1.2.3 or 1.2.3-beta.1, not '$version'." >&2
    exit 2
fi
identity=${LAGOM_SIGN_IDENTITY:-Developer ID Application}
profile=${LAGOM_NOTARY_PROFILE:-lagom-notary}
out=target/macos
app=$out/lagom.app
dmg=$out/lagom-$version.dmg
mas=${LAGOM_MAS:-0}
bundle_id=app.lagommail.desktop
[[ $mas == 0 ]] || bundle_id=com.alexkerber.lagom
[[ -z $mode || $mas == 0 ]] || { echo "LAGOM_MAS=1 builds and signs in one go; drop $mode." >&2; exit 2; }
# Intel builds otherwise target macOS 10.12; it is also LSMinimumSystemVersion.
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-13.0}
sparkle_file=apps/desktop/macos/sparkle-ed-public-key
feed=https://lagommail.app/appcast.xml
sparkle_key=
if [[ $mas == 0 && -s $sparkle_file ]]; then
    sparkle_key=$(< "$sparkle_file")
    if [[ ! $sparkle_key =~ ^[A-Za-z0-9+/]{43}=$ ]]; then
        echo "$sparkle_file is not an EdDSA public key." >&2
        exit 1
    fi
elif [[ $mas == 0 ]]; then
    echo "warning: no $sparkle_file, so this dmg has no automatic updates (scripts/sparkle-keys.sh)" >&2
fi
# The dmg uses the Android versionCode rule (docs/release.md), so Sparkle sees 1.2.3 (…99) as newer
# than 1.2.3-beta.4 (…04), even on one commit. Development builds (0.0.0-dev.<sha>) get n = 0.
build_number_of() {
    [[ $1 =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)(-(.+))?$ ]] || return 1
    local major=$((10#${BASH_REMATCH[1]})) minor=$((10#${BASH_REMATCH[2]})) patch=$((10#${BASH_REMATCH[3]}))
    local pre=${BASH_REMATCH[5]} n=0
    if [[ -z $pre ]]; then
        n=99
    elif [[ $pre == dev.* ]]; then
        n=0
    elif [[ $pre =~ ^beta\.([0-9]+)$ ]]; then
        # Only beta.N: the number alone orders builds, so rc.1 would sort below beta.4.
        n=$((10#${BASH_REMATCH[1]}))
    else
        return 1
    fi
    (( minor <= 99 && patch <= 99 && n <= 99 && (n < 99 || ${#pre} == 0) )) || return 1
    echo $((major * 1000000 + minor * 10000 + patch * 100 + n))
}
if [[ $(build_number_of 1.2.3-beta.4) != 1020304 || $(build_number_of 1.2.3) != 1020399 || $(build_number_of 0.0.0-dev.1234567) != 0 ]] \
    || build_number_of 1.2.3-rc.1 >/dev/null; then
    echo 'build_number_of breaks the rule in docs/release.md.' >&2
    exit 1
fi
if [[ $mas == 0 ]] && ! build_number=$(build_number_of "$version"); then
    echo "Version '$version' does not fit the build number rule in docs/release.md." >&2
    exit 2
fi
# Info.plist from this checkout. The sign phase writes it again, so the dmg never carries an
# Info.plist from the build job (CI's build job ran cargo and build scripts).
write_info_plist() {
    year=$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y)
    sparkle_plist=
    if [[ -n $sparkle_key ]]; then
        # EdDSA-signed updates over HTTPS, checked before the dmg is opened. Automatic checks stay
        # off until the person turns them on in Settings (docs/release.md); then daily, with a
        # background download and install on quit.
        sparkle_plist="<key>SUFeedURL</key><string>$feed</string>
    <key>SUPublicEDKey</key><string>$sparkle_key</string>
    <key>SUVerifyUpdateBeforeExtraction</key><true/>
    <key>SUEnableAutomaticChecks</key><false/>
    <key>SUScheduledCheckInterval</key><integer>86400</integer>
    <key>SUAutomaticallyUpdate</key><true/>"
    fi
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleName</key><string>lagom</string>
    <key>CFBundleDisplayName</key><string>lagom</string>
    <key>CFBundleIdentifier</key><string>$bundle_id</string>
    <key>CFBundleExecutable</key><string>lagom</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleIconName</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
    <key>CFBundleVersion</key><string>$build_number</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>NSHumanReadableCopyright</key><string>© $year Alex Kerber. MIT License.</string>
    <key>NSHighResolutionCapable</key><true/>
    <!-- Lets Intel Macs with two GPUs stay on the integrated one. -->
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <!-- Standard TLS only; see "Export compliance" in docs/release.md. -->
    <key>ITSAppUsesNonExemptEncryption</key><false/>
    $sparkle_plist
    <!-- mailto links: Settings can make lagom the default mail app. -->
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLName</key><string>Email Address URL</string>
            <key>CFBundleURLSchemes</key><array><string>mailto</string></array>
        </dict>
    </array>
</dict>
</plist>
PLIST
    plutil -lint "$app/Contents/Info.plist" >/dev/null
}
# Releases are universal. LAGOM_MAC_TARGETS=aarch64-apple-darwin gives a local build on a Mac without the Intel Rust target.
read -ra targets <<< "${LAGOM_MAC_TARGETS:-aarch64-apple-darwin x86_64-apple-darwin}"

if [[ $mode != --sign-only ]]; then
    # The single version source for code that needs it (option_env!), see docs/release.md.
    export LAGOM_VERSION=$version
    # build.rs compiles the updater only with LAGOM_SPARKLE=1.
    export LAGOM_SPARKLE=0
    [[ -z $sparkle_key ]] || LAGOM_SPARKLE=1
    [[ -f .env.oauth ]] || echo 'warning: no .env.oauth, so Google and Microsoft sign-in are off in this build' >&2
    for target in "${targets[@]}"; do
        if [[ -f .env.oauth ]]; then
            CARGO_BUILD_TARGET=$target scripts/build-release.sh
        else
            cargo build --release --locked -p lagom --target "$target"
        fi
    done

    rm -rf "$out"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    binaries=()
    for target in "${targets[@]}"; do binaries+=("target/$target/release/lagom"); done
    lipo -create -output "$app/Contents/MacOS/lagom" "${binaries[@]}"
    # One arch per check: Xcode 27 lipo reads a second arch as an input file.
    [[ -n ${LAGOM_MAC_TARGETS:-} ]] || for arch in arm64 x86_64; do lipo "$app/Contents/MacOS/lagom" -verify_arch "$arch"; done
    # App Review rejects a binary that references private WindowServer calls (CGS/SLS) or private
    # AppKit selectors such as `_windowResize…Cursor`.
    imports=$(nm -arch all -u "$app/Contents/MacOS/lagom")
    if grep -E '_(CGS|SLS)[A-Z]' <<<"$imports"; then echo "private WindowServer API referenced" >&2; exit 1; fi
    if strings -a "$app/Contents/MacOS/lagom" | grep -E '^_window[A-Z][A-Za-z]*Cursor$'; then echo "private AppKit cursor referenced" >&2; exit 1; fi
    cp brand/app-icon/export/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
    # Assets.car carries the dark and tinted icons for macOS 26 (CFBundleIconName); older macOS uses the .icns.
    icons=$(mktemp -d)
    xcrun actool brand/app-icon/AppIcon.icon --compile "$icons" --platform macosx \
        --minimum-deployment-target "$MACOSX_DEPLOYMENT_TARGET" --app-icon AppIcon --include-all-app-icons \
        --output-partial-info-plist "$icons/partial.plist" >/dev/null
    cp "$icons/Assets.car" "$app/Contents/Resources/Assets.car"
    rm -rf "$icons"
    # The store build keeps the commit time as its bundle version: App Store Connect has builds with
    # that number, and it must not go down. Rebuilding one commit gives the same Info.plist.
    [[ $mas == 0 ]] || build_number=$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y%m%d%H%M)
    write_info_plist
fi
[[ $mode != --build-only ]] || { echo "$app"; exit 0; }
[[ -f $app/Contents/MacOS/lagom ]] || { echo "No $app: build it first (--build-only)." >&2; exit 1; }

if [[ $mas != 0 ]]; then
    # App Store rules: no updater of our own. Stop if Sparkle code or files got in.
    if [[ -e $app/Contents/Frameworks ]] || grep -q SPUStandardUpdaterController "$app/Contents/MacOS/lagom"; then
        echo 'The App Store build contains Sparkle.' >&2
        exit 1
    fi
    # Sign locally with the sandbox entitlements; Xcode re-signs for the store and keeps them.
    codesign --force --sign - --entitlements apps/desktop/macos/appstore.entitlements "$app"
    archive=$out/lagom.xcarchive
    mkdir -p "$archive/Products/Applications"
    cp -R "$app" "$archive/Products/Applications/"
    cat > "$archive/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>ArchiveVersion</key><integer>2</integer>
    <key>Name</key><string>lagom</string>
    <key>SchemeName</key><string>lagom</string>
    <key>CreationDate</key><date>$(date -u +%Y-%m-%dT%H:%M:%SZ)</date>
    <key>ApplicationProperties</key>
    <dict>
        <key>ApplicationPath</key><string>Applications/lagom.app</string>
        <key>CFBundleIdentifier</key><string>$bundle_id</string>
        <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
        <key>CFBundleVersion</key><string>$build_number</string>
        <key>Architectures</key><array>$(for a in $(lipo -archs "$app/Contents/MacOS/lagom"); do printf "<string>%s</string>" "$a"; done)</array>
    </dict>
</dict>
</plist>
PLIST
    options=$out/ExportOptions.plist
    cat > "$options" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>method</key><string>app-store-connect</string>
    <key>teamID</key><string>3KFU9JQ5LH</string>
    <key>signingStyle</key><string>automatic</string>
    <key>destination</key><string>$([[ ${LAGOM_MAS_UPLOAD:-0} != 0 ]] && echo upload || echo export)</string>
</dict>
</plist>
PLIST
    # A local API key never signs out, unlike the Apple ID in Xcode; see docs/release.md.
    [[ -n ${LAGOM_ASC_KEY:-} && -n ${LAGOM_ASC_KEY_ID:-} && -n ${LAGOM_ASC_ISSUER:-} || ! -f .env.asc ]] || source ./.env.asc
    auth=(-allowProvisioningUpdates)
    if [[ -n ${LAGOM_ASC_KEY:-} ]]; then
        auth+=(-authenticationKeyPath "$LAGOM_ASC_KEY" -authenticationKeyID "$LAGOM_ASC_KEY_ID"
            -authenticationKeyIssuerID "$LAGOM_ASC_ISSUER")
    fi
    xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$options" -exportPath "$out/appstore" "${auth[@]}"
    echo "$out/appstore"
    exit 0
fi

# In CI the app comes from the build job, which ran cargo. Check that it is the dmg build of this
# version with this commit's Sparkle key and feed. That catches mix-ups and a swapped key in
# Info.plist. It cannot prove that the code inside is benign.
plist=$app/Contents/Info.plist
key() { /usr/libexec/PlistBuddy -c "Print :$1" "$plist" 2>/dev/null; }
if [[ $(key CFBundleIdentifier) != app.lagommail.desktop || $(key CFBundleShortVersionString) != "${version%%-*}" \
    || $(key CFBundleVersion) != "$build_number" ]]; then
    echo "$app is not the dmg build of lagom $version." >&2
    exit 1
fi
if [[ -n $sparkle_key ]]; then
    if [[ $(key SUPublicEDKey) != "$sparkle_key" || $(key SUFeedURL) != "$feed" ]]; then
        echo "$app has another SUPublicEDKey or SUFeedURL than $sparkle_file and $feed." >&2
        exit 1
    fi
elif key SUPublicEDKey >/dev/null || key SUFeedURL >/dev/null; then
    echo "$app has Sparkle keys, but this commit has no $sparkle_file." >&2
    exit 1
fi
# Then sign only what this checkout says: a fresh Info.plist (a platform-qualified key or another
# Sparkle setting from the build would otherwise pass). --sign-only can run again on the same app,
# so the framework is replaced, never merged.
write_info_plist
rm -rf "$app/Contents/Frameworks"

# No entitlements file: the app is not sandboxed, and the hardened runtime allows everything it
# uses (network, keychain, notifications, WKWebView, which runs in Apple's own processes).
sign() {
    if [[ $identity == - ]]; then
        codesign --force --options runtime --sign - "$@"
    else
        codesign --force --options runtime --timestamp --sign "$identity" "$@"
    fi
}
if [[ -n $sparkle_key ]]; then
    # The pinned, checksummed release (scripts/sparkle.sh), never a copy from the build job. Its XPC
    # services are for sandboxed apps only, so they stay out. Signed inside out, as Sparkle
    # documents for signing without Xcode.
    framework=$app/Contents/Frameworks/Sparkle.framework
    sparkle_dir=$(scripts/sparkle.sh)
    mkdir -p "$app/Contents/Frameworks"
    ditto "$sparkle_dir/Sparkle.framework" "$framework"
    rm -rf "$framework/XPCServices" "$framework/Versions/B/XPCServices"
    sign "$framework/Versions/B/Autoupdate"
    sign "$framework/Versions/B/Updater.app"
    sign "$framework"
fi
sign "$app"
codesign --verify --strict --deep "$app"

stage=$out/dmg
# --sign-only can run again on the same app.
rm -rf "$stage" "$dmg"
mkdir -p "$stage"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname lagom -srcfolder "$stage" -format UDZO "$dmg"
rm -rf "$stage"

if [[ $identity != - ]]; then
    codesign --force --timestamp --sign "$identity" "$dmg"
    if [[ ${LAGOM_NOTARIZE:-1} != 0 ]]; then
        if [[ -n ${LAGOM_NOTARY_KEY:-} ]]; then
            xcrun notarytool submit "$dmg" --key "$LAGOM_NOTARY_KEY" \
                --key-id "$LAGOM_NOTARY_KEY_ID" --issuer "$LAGOM_NOTARY_ISSUER" --wait
        else
            xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait
        fi
        xcrun stapler staple "$dmg"
        spctl --assess --type open --context context:primary-signature "$dmg"
        # A local release signs the update with the Keychain key here. CI signs it in the sparkle
        # job on a fresh runner, so the private key never shares a machine with cargo.
        if [[ -n $sparkle_key && -z ${CI:-} ]]; then scripts/sparkle-item.sh "$version" >&2; fi
    fi
fi
echo "$dmg"
