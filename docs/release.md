# Release process

One git tag releases every platform. This page lists the version rule, the steps per platform
and the steps that need a human (certificates, store accounts, secrets).

## Version: the tag is the only source

- Release tags look like `v1.2.3`. A pre-release looks like `v1.2.3-beta.4`.
- `LAGOM_VERSION` is the tag without the `v`: `1.2.3` or `1.2.3-beta.4`.
- CI workflows set `LAGOM_VERSION` from `github.ref_name`. Local scripts take it as their first argument.
- `Cargo.toml` versions stay `0.0.0`. Do not bump them. Rust code that needs the app version reads
  `option_env!("LAGOM_VERSION")` and treats `None` as a development build.
- Numeric fields that refuse a suffix use the `1.2.3` part only.
- Release files are named `lagom-<LAGOM_VERSION>` plus a platform suffix and extension.
- Each file also goes up without the version (`lagom-windows-x64-setup.exe`, `lagom.dmg`), so
  `https://github.com/alexkerber/lagom-app/releases/latest/download/<name>` always gives the newest
  published release. The site links there. Betas are full releases, not GitHub pre-releases, because
  "latest" skips pre-releases; a tag makes a draft, and publishing the draft ships it.

| Platform | Where the version goes                                                                       | Build number                                                            |
| -------- | -------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------- |
| macOS    | `CFBundleShortVersionString` = `1.2.3`, dmg `lagom-1.2.3.dmg`                                | `CFBundleVersion` = commit time, UTC `YYYYMMDDHHMM`                     |
| Windows  | `lagom.rc` `FILEVERSION`/`PRODUCTVERSION` = `1,2,3,0`, installer `lagom-1.2.3-windows-x64.*` | none                                                                    |
| Linux    | package version `1.2.3`, files `lagom-1.2.3-linux-x86_64.*`                                  | none                                                                    |
| iOS      | `MARKETING_VERSION` = `1.2.3` (pass it to `xcodebuild`, do not edit `project.yml`)           | `CURRENT_PROJECT_VERSION` = UTC minute (`release.sh` already does this) |
| Android  | `versionName` = `LAGOM_VERSION`                                                              | `versionCode` = major×1 000 000 + minor×10 000 + patch×100 + n          |

Android `n` is the pre-release number (`beta.4` gives 4) and 99 for the final release. So
`v1.2.3-beta.4` gives 1020304 and `v1.2.3` gives 1020399, and the final release always sorts last.

The Windows, Linux and Android rows are the agreed rule. Their scripts implement it in their own
branches. Not verified on `main` when this page was written.

## Cut a release

1. Merge everything for the release to `main`. CI must be green on `main`.
2. Do the manual checks in [Before you tag](#before-you-tag).
3. Tag and push: `git tag -s v1.2.3 -m "lagom 1.2.3" && git push origin v1.2.3`.
4. Each desktop packaging workflow builds on the tag and uploads its files to one **draft** GitHub
   release. The first workflow to finish creates the draft.
5. Download every file from the draft. Install and open each one on a clean machine or account.
6. Check that the tag has one draft with every platform's files. Only `release-draft.yml` creates it, at tag push; the platform uploads wait for it (`scripts/upload-release.sh`). Write the release notes and publish the draft. Publishing makes it the "latest" release.
7. Upload the iOS and Android builds to the stores (see below). Store review takes one to several days.

### Before you tag

- Sign in with Google, Microsoft and one plain IMAP account on a release build.
- Send, reply, archive and search on each account.
- Check that a notification appears for new mail.
- Read `TODO.md` for open items that block the release.

## Release credentials: the `release` environment

Signing and upload secrets live in the GitHub environment `release`, not in the repository secrets.

- The environment's deployment policy admits only tags that match `v*`. A job with
  `environment: release` on a branch or a pull request stops at the gate and gets no secret.
- A tag ruleset lets only repository admins create, update or delete `v*` tags. So only an admin
  chooses the code that reaches the secrets. Anyone with write access can still start a
  `workflow_dispatch` on an existing `v*` tag: it runs that tag's code again.
- A job that holds a release credential runs no cargo, no rustup, no build script and no code from
  an artifact. It runs on a fresh GitHub-hosted runner, checks out `github.sha` and checks each
  artifact against a hash from the job that made it. A compromised Rust dependency then runs code
  only in jobs without a credential. That job still signs what the build made: the split keeps the
  keys away from the build, it does not prove the build benign.
- Environment secrets: `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_NOTARY_KEY`,
  `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID` and `SPARKLE_ED_PRIVATE_KEY` (macOS).
  `WINDOWS_CERTIFICATE` and `WINDOWS_CERTIFICATE_PASSWORD` (Windows).
  `APP_STORE_CONNECT_KEY`, `APP_STORE_CONNECT_KEY_ID`, `APP_STORE_CONNECT_ISSUER_ID` and the optional
  `IOS_SIGNING_P12` and `IOS_SIGNING_P12_PASSWORD` (iOS). `LAGOM_ANDROID_KEYSTORE`,
  `LAGOM_ANDROID_KEYSTORE_PASSWORD`, `LAGOM_ANDROID_KEY_ALIAS` and the optional
  `LAGOM_ANDROID_KEY_PASSWORD` (Android).
- Repository secrets: only build inputs, the OAuth client IDs that ship in the app. `LAGOM_OAUTH_ENV`
  (macOS and Linux). `LAGOM_GOOGLE_CLIENT_ID`, `LAGOM_GOOGLE_CLIENT_SECRET` and
  `LAGOM_MICROSOFT_CLIENT_ID` (Windows).
- Store a secret with `gh secret set <NAME> --env release`. After you move one, delete the
  repository copy with `gh secret delete <NAME>`: a workflow on any branch can read a repository secret.
  Move a platform's secrets when its workflow split is on `main`; the old workflow reads repository secrets.
- A `workflow_dispatch` on a branch never asks for the environment. It builds without signing.
- Not verified: a tag run with the environment (written 2026-11-21).

## macOS

Workflow: `.github/workflows/package-macos.yml`. Script: `scripts/package-macos.sh`.

- The dmg holds one universal app (Apple Silicon and Intel), built with `lipo`. Minimum macOS 13.
- Tags `v*`: build, sign with the Developer ID, notarize, staple and upload to the draft release.
- Pull requests that change packaging: a dmg with an ad-hoc signed app, as a workflow artifact.
  The dmg itself is unsigned.
- `workflow_dispatch` on a branch: as a pull request, with the version `0.0.0-dev.<sha>`. It never
  uses the Developer ID: the keys are in the `release` environment, which admits only `v*` tags. On
  a `v*` tag it runs as a tag push.
- When the environment lacks `MACOS_CERTIFICATE_P12` or `APPLE_NOTARY_KEY`, a tag run fails in `sign`
  and attaches nothing. An ad-hoc release would not open on other Macs, and its new signature would
  make the keychain ask about every saved password after an update.
- Keychain prompts: the login keychain trusts the app by its designated requirement, which for a
  Developer ID build is the identifier `app.lagommail.desktop` and team `3KFU9JQ5LH`. A Developer ID
  update therefore reads the saved passwords without a prompt. Switching between an ad-hoc or Xcode
  development build and a Developer ID build asks once per item.
- No entitlements file. The app is not sandboxed, and the hardened runtime allows the network,
  keychain, notifications and WKWebView.

CI jobs. No job that runs cargo, a build script or code from an artifact gets a release credential
or a write token:

| Job       | Runs                                                                                                                                                                                                                                                                | Secrets                               |
| --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------- |
| `build`   | cargo, `package-macos.sh --build-only`: the unsigned universal `lagom.app`. Uploads it as a tar, with its SHA-256 as a job output.                                                                                                                                  | `LAGOM_OAUTH_ENV` (a build input)     |
| `check`   | Not `v*` tags. A fresh runner, a sparse checkout of this commit. `unpack-macos-app.sh`, then `package-macos.sh --sign-only` ad hoc. The dmg is a workflow artifact.                                                                                                 | None                                  |
| `sign`    | `environment: release`, `v*` tags only. As `check`: `unpack-macos-app.sh` checks the hash and the entries before any step gets a key. Then `--sign-only` signs with the Developer ID, packs, notarizes and staples. No cargo, no rustup, nothing from the tar runs. | `MACOS_*`, `APPLE_NOTARY_*`           |
| `release` | `v*` tags after `sign`. No environment. Checks the dmg hash from `sign` and attaches it to the draft.                                                                                                                                                               | `GITHUB_TOKEN` with `contents: write` |

`unpack-macos-app.sh` allows only the files that `--build-only` writes, as plain files and folders.
Tested locally 2026-11-30 with test tars: a wrong or malformed hash, a symbolic link, a hard link,
an extra or a missing file and a path outside `lagom.app` each stop it. An app from
`--build-only` passes, and `--sign-only` makes an ad-hoc dmg from it. Not verified: a tag run.

Local release from a Mac with the Developer ID in the login keychain:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin   # once
scripts/package-macos.sh 1.2.3                                # writes target/macos/lagom-1.2.3.dmg
```

`--build-only` stops at the unsigned `target/macos/lagom.app`. `--sign-only` signs that app and makes
the dmg without cargo. Without either flag the script does both.
`LAGOM_SIGN_IDENTITY=-` signs ad hoc and skips notarization. `LAGOM_NOTARIZE=0` signs but skips
notarization. Notarization uses the keychain profile `lagom-notary` unless `LAGOM_NOTARY_KEY`,
`LAGOM_NOTARY_KEY_ID` and `LAGOM_NOTARY_ISSUER` are set.

### GitHub secrets for macOS

`LAGOM_OAUTH_ENV` is a repository secret. All others are secrets of the `release` environment (see
[Release credentials](#release-credentials-the-release-environment)).

| Secret                       | Content                                                                                                                                 |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| `MACOS_CERTIFICATE_P12`      | Base64 of the "Developer ID Application" certificate and private key, exported as .p12                                                  |
| `MACOS_CERTIFICATE_PASSWORD` | The .p12 export password                                                                                                                |
| `APPLE_NOTARY_KEY`           | The full text of the App Store Connect API key file `AuthKey_<id>.p8`                                                                   |
| `APPLE_NOTARY_KEY_ID`        | The API key ID (10 characters)                                                                                                          |
| `APPLE_NOTARY_ISSUER_ID`     | The issuer ID (a UUID) from the same App Store Connect page                                                                             |
| `LAGOM_OAUTH_ENV`            | The full text of `.env.oauth` (Google and Microsoft client IDs). Optional; without it OAuth sign-in is off. Linux uses the same secret. |

### Human steps for macOS (once)

1. In the Apple Developer account (team `3KFU9JQ5LH`), create a **Developer ID Application**
   certificate. This needs the Account Holder role or an Admin with Developer ID access.
2. In Keychain Access, export the certificate with its private key as `lagom-devid.p12` with a strong password.
3. In App Store Connect, go to Users and Access, Integrations, Team Keys. Create a key with the
   **Developer** role. Download the .p8 file (Apple allows one download). Note the key ID and issuer ID.
4. Store the secrets:

   ```sh
   base64 -i lagom-devid.p12 | gh secret set MACOS_CERTIFICATE_P12 --env release
   gh secret set MACOS_CERTIFICATE_PASSWORD --env release
   gh secret set APPLE_NOTARY_KEY --env release < AuthKey_XXXXXXXXXX.p8
   gh secret set APPLE_NOTARY_KEY_ID --env release --body XXXXXXXXXX
   gh secret set APPLE_NOTARY_ISSUER_ID --env release --body xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
   gh secret set LAGOM_OAUTH_ENV < .env.oauth
   ```

5. Delete the local .p12 and .p8 copies, or keep them only in a password manager.
6. Push a `v*` tag and check that the `sign` log shows `Authority=Developer ID Application` and an
   accepted notarization. A dispatch on a branch signs ad hoc only.

### Mac App Store

`LAGOM_MAS=1 scripts/package-macos.sh 1.2.3` builds the store version. Add `LAGOM_MAS_UPLOAD=1` to upload it.

- The app is sandboxed with `apps/desktop/macos/appstore.entitlements`: network client, Downloads and
  files the user picks. Its data lives in `~/Library/Containers/com.alexkerber.lagom`, apart from the dmg
  version's data. The two versions do not share accounts.
- The bundle ID is the iOS one, `com.alexkerber.lagom`. Add macOS as a platform on the same App Store
  Connect record: one name, one universal purchase.
- The script signs ad hoc with the entitlements, wraps the app in an `.xcarchive` and lets
  `xcodebuild -exportArchive` sign it for the store with automatic signing (team `3KFU9JQ5LH`), as the
  iOS release does. No certificate to create by hand. Not verified end to end: App Store Connect
  answered 500 on 2026-11-17.
- No dmg and no notarization; the store does both jobs.

## Windows

Workflow: `.github/workflows/package-windows.yml`. Script: `scripts/package-windows.ps1`.

- Build the installer on `windows-latest` from the tag. Set `FILEVERSION`/`PRODUCTVERSION` in
  `apps/desktop/lagom.rc` from `LAGOM_VERSION` at build time.
- Tags `v*`: sign `lagom.exe`, the uninstaller and the installer, and upload to the same draft
  release with `scripts/upload-release.sh`. It waits for the draft from `release-draft.yml` and stops
  when the release is already published.
- Pull requests that change the desktop app and every other run: an unsigned installer as a
  workflow artifact. On a `v*` tag a `workflow_dispatch` runs as a tag push.
- When the environment lacks `WINDOWS_CERTIFICATE`, a tag run attaches an unsigned installer and warns.

CI jobs. No job that runs cargo, a build script or code from an artifact gets a release credential
or a write token:

| Job       | Runs                                                                                                                                                                                                                                                      | Secrets                                                      |
| --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------ |
| `build`   | cargo, `package-windows.ps1 -BuildOnly`. Uploads `lagom.exe`, with its SHA-256 as a job output.                                                                                                                                                           | `LAGOM_GOOGLE_*`, `LAGOM_MICROSOFT_CLIENT_ID` (build inputs) |
| `check`   | Not `v*` tags. A fresh runner, a sparse checkout of this commit. Checks the hash, then `package-windows.ps1 -PackageOnly` without a certificate. The installer is a workflow artifact.                                                                    | None                                                         |
| `sign`    | `environment: release`, `v*` tags only. As `check`, with the certificate: Inno Setup packs `lagom.exe`, and signtool signs it, the uninstaller and the installer. Checks the Authenticode signature. No cargo, no rustup, nothing from the artifact runs. | `WINDOWS_CERTIFICATE*`                                       |
| `release` | `v*` tags after `sign`. No environment. Checks the installer hash from `sign` and attaches it to the draft.                                                                                                                                               | `GITHUB_TOKEN` with `contents: write`                        |

`scripts/package-windows.ps1 [version]` builds and packs in one go. `-BuildOnly` stops at
`target\release\lagom.exe`. `-PackageOnly` packs that exe and runs no cargo. Not verified: a tag run.

| Secret                                                                              | Content                                                                            |
| ----------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| `WINDOWS_CERTIFICATE`                                                               | Base64 of the code signing .pfx. A secret of the `release` environment.            |
| `WINDOWS_CERTIFICATE_PASSWORD`                                                      | The .pfx password. A secret of the `release` environment.                          |
| `LAGOM_GOOGLE_CLIENT_ID`, `LAGOM_GOOGLE_CLIENT_SECRET`, `LAGOM_MICROSOFT_CLIENT_ID` | Sign-in client IDs, build inputs. Repository secrets. Without them sign-in is off. |

- Human step: get a code signing service. Azure Trusted Signing (Artifact Signing) is the cheapest
  route for an individual. An OV or EV certificate on a hardware token also works. Unsigned installers
  get a SmartScreen warning. Signed ones still warn until the publisher earns reputation.
  `package-windows.ps1` signs with a .pfx file only.

## Linux

Script: `scripts/package-linux.sh [version]`. Workflow: `.github/workflows/package-linux.yml`.

- Builds `lagom-<LAGOM_VERSION>-linux-x86_64.deb` and `.AppImage` on `ubuntu-22.04`, not
  `ubuntu-latest`: the packages need at least the glibc they were built with, so the oldest
  supported Ubuntu reaches the most distributions.
- The .deb version replaces `-` with `~` (`1.2.3~beta.4`), so a pre-release sorts before `1.2.3`.
- CI installs the .deb, starts lagom through D-Bus activation and the AppImage under Xvfb.
- Uploads to the same draft release, as for macOS.
- No signing certificate is needed. Optional: publish a `SHA256SUMS` file with the release.
- Human step: set `LAGOM_DEB_MAINTAINER` (or the script default) to a real contact address.
- Human step for a Flathub or Snap listing: create the store account and submit the manifest.

## iOS and iPadOS

Workflow: `.github/workflows/package-ios.yml`. Script: `apps/mobile/apple/release.sh <version> [--upload | --unsigned]`.

- The script builds the Rust library (`scripts/build-apple.sh`), generates the Xcode project and archives
  the Release build. With `LAGOM_PREBUILT=1` it skips the Rust build and uses `Generated/` as it is. It passes
  `MARKETING_VERSION=${LAGOM_VERSION%%-*}` and `CURRENT_PROJECT_VERSION` = the UTC minute to `xcodebuild`.
  `project.yml` keeps development values. A pre-release `1.2.3-beta.4` ships as `1.2.3`, and TestFlight
  tells builds apart by the build number.
- Signing is automatic (team `3KFU9JQ5LH`): the Apple ID in Xcode, or an App Store Connect API key when
  `LAGOM_ASC_KEY` (path to the .p8), `LAGOM_ASC_KEY_ID` and `LAGOM_ASC_ISSUER` are set.
- Tags `v*`: archive, sign, export and upload to TestFlight.
- `workflow_dispatch` on a `v*` tag: as a tag push. On a branch: an unsigned archive with the version
  `0.0.0-dev.<sha>`, as a build check. It no longer exports a signed .ipa: the key is in the `release`
  environment, which admits only `v*` tags.
- Pull requests that change Apple packaging: an unsigned archive, as a build check. Pull requests never
  get the signing secrets.
- When the environment lacks the App Store Connect key, a tag run fails in `upload`. Nothing is uploaded.

CI jobs. No job that runs cargo, a build script or code from an artifact gets a release credential:

| Job      | Runs                                                                                                                                                                                                                    | Secrets                                              |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `rust`   | rustup, cargo, `scripts/build-apple.sh`. Uploads `LagomFFI.xcframework` and `LagomCore.swift` as one tar, with its SHA-256 as a job output.                                                                             | None                                                 |
| `check`  | Not on `v*` tags. A fresh runner, a sparse checkout of this commit, `unpack-ffi.sh`, then `LAGOM_PREBUILT=1 release.sh --unsigned`.                                                                                     | None                                                 |
| `upload` | `environment: release`, `v*` tags only. A fresh runner, a sparse checkout of this commit. `unpack-ffi.sh` checks the hash and the entries before any key is on the runner. Then `LAGOM_PREBUILT=1 release.sh --upload`. | `APP_STORE_CONNECT_*`, `IOS_SIGNING_P12*` (optional) |

`upload` runs no cargo, rustup or Rust build step. `project.yml` has no build phase scripts, no Swift
packages and no package plugins, so `xcodebuild` runs no project code either. The artifact holds a
static library, its headers and module map, and one Swift file. Xcode compiles and links them into
the app; nothing from the tar runs on the runner. Tested locally 2026-11-21: the unsigned archive
from the artifact with `cargo` and `rustup` replaced by stubs that fail.

Residual risk in `upload`:

- The Rust library and `LagomCore.swift` come from `rust`. A compromised dependency can change the
  code that ships in the app. The split keeps the key away from that code at build time; it does not
  make the app code benign.
- `xcodebuild archive` compiles the artifact's header, module map and Swift file while the App Store
  Connect key is on disk, because automatic signing needs the key in the same command. A module map
  or header that names another file could compile that file into the app. So `unpack-ffi.sh` allows
  only the files `build-apple.sh` writes, the module map uniffi writes and the three system headers
  uniffi includes. Swift reads no file at compile time without a macro plugin, and `project.yml` loads
  none. The key also sits in a folder with a random name. Closing this fully means archiving
  unsigned in a job without the key and signing outside `xcodebuild archive`: a change to the signing
  approach, not done (open decision).
- `brew install xcodegen` runs Homebrew and the XcodeGen bottle, unpinned. XcodeGen runs while the
  key is on disk. Pin it (a release zip with a checksum) to close that.
- Xcode 27.2 and the `xcode-27` runner image are GitHub's.
- No OAuth secret: the iOS app has no Google or Microsoft sign-in yet.

Local release from a Mac signed in to Xcode with the team:

```sh
apps/mobile/apple/release.sh 1.2.3 --upload     # or without --upload: export an .ipa to apps/mobile/apple/build/export
apps/mobile/apple/release.sh 1.2.3 --unsigned   # build check, no Apple account needed
```

Then test the build in TestFlight on an iPhone and an iPad, and submit it for review in App Store Connect.

### App Store files

- `apps/mobile/apple/PrivacyInfo.xcprivacy`: no tracking and no collected data. Required-reason APIs:
  UserDefaults (`CA92.1`, `@AppStorage`) and file timestamps (`C617.1`, `stat`/`fstat`/`lstat` from Rust
  and SQLite on files in the app container) and disk space (`E174.1`, `statvfs` before VACUUM). The file says how it was measured. Measure again when a
  dependency changes: `nm -u` on the archived binary.
- `Info.plist` (from `project.yml`): `ITSAppUsesNonExemptEncryption` is `false` (see below).
  `NSPhotoLibraryAddUsageDescription` covers "Save to Photos" in the attachment share sheet and on mail
  images. Notifications need no usage string. The app asks for no photos, files, contacts, camera,
  microphone or location access.
- The launch screen is the `LaunchBackground` colour, the same as `Theme.background` (`#FFFFFF` light,
  `#1E1E1E` dark), so the first frame does not flash.
- `brand/store/app-store/`: name, subtitle, promotional text, description, keywords, URLs, age rating
  answers, App Privacy answers and the screenshot shot list.

### Export compliance

The app uses TLS (rustls with ring) for IMAP, SMTP and HTTPS to the user's own servers, and the iOS
Keychain for the password. It does not encrypt data of its own. That is standard encryption for
communication in a mass-market app with public source, which is why `ITSAppUsesNonExemptEncryption` is
`false`. Not verified against today's App Store Connect questionnaire: because rustls is not Apple's own
TLS, App Store Connect can ask about "standard encryption algorithms instead of Apple's" and about
France. If it asks for documents, set the key to `true` and add the `ITSEncryptionExportComplianceCode`
it gives you.

### GitHub secrets for iOS

All are secrets of the `release` environment (see
[Release credentials](#release-credentials-the-release-environment)).

| Secret                        | Content                                                                                        |
| ----------------------------- | ---------------------------------------------------------------------------------------------- |
| `IOS_SIGNING_P12`             | Base64 of one .p12 with the "Apple Development" and "Apple Distribution" certificates and keys |
| `IOS_SIGNING_P12_PASSWORD`    | The .p12 export password                                                                       |
| `APP_STORE_CONNECT_KEY`       | The full text of the App Store Connect API key file `AuthKey_<id>.p8`                          |
| `APP_STORE_CONNECT_KEY_ID`    | The API key ID (10 characters)                                                                 |
| `APP_STORE_CONNECT_ISSUER_ID` | The issuer ID (a UUID). The same value as `APPLE_NOTARY_ISSUER_ID`.                            |

Xcode creates and downloads the App Store provisioning profile itself with the API key
(`-allowProvisioningUpdates`). No profile secret. Automatic signing archives with the development
certificate and signs the export with the distribution certificate, so the .p12 needs both. Without the
development key Xcode makes a new development certificate on every run, and the team hits Apple's limit.

### Human steps for iOS

Once:

1. In App Store Connect, create the app record for `com.alexkerber.lagom` (name, primary language
   English (U.S.), SKU `lagom-ios`).
2. In the Apple Developer account, make sure the team has an **Apple Development** and an **Apple
   Distribution** certificate, with their private keys in your login keychain. In Keychain Access, select
   both and export them together as `lagom-signing.p12` with a strong password. The development
   profile needs at least one registered device in the team.
3. In App Store Connect, go to Users and Access, Integrations, Team Keys. Create a key with the
   **App Manager** role. Download the .p8 file (Apple allows one download). Note the key ID. Not
   verified that App Manager may create the profile from CI; if step 6 fails on the profile, use **Admin**.
4. Store the secrets:

   ```sh
   base64 -i lagom-signing.p12 | gh secret set IOS_SIGNING_P12 --env release
   gh secret set IOS_SIGNING_P12_PASSWORD --env release
   gh secret set APP_STORE_CONNECT_KEY --env release < AuthKey_XXXXXXXXXX.p8
   gh secret set APP_STORE_CONNECT_KEY_ID --env release --body XXXXXXXXXX
   gh secret set APP_STORE_CONNECT_ISSUER_ID --env release --body xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
   ```

5. Delete the local .p12 and .p8 copies, or keep them only in a password manager.
6. Push a `v*` tag. Check that the `upload` log signs with "Apple Distribution" and uploads the build.
   A dispatch on a branch archives unsigned only.
7. Put the support and privacy pages on the site (`brand/store/app-store/README.md` lists the URLs).
8. Fill in the listing from `brand/store/app-store/`, the age rating and App Privacy ("Data Not Collected").
   Answer the export compliance question once (see above).

Per release:

- Upload screenshots when the UI changes (6.9" iPhone and 13" iPad, see the shot list).
- Give App Review a test IMAP account and password in the review notes.
- Test the TestFlight build on an iPhone and an iPad, then submit for review.

## Android

Workflow: `.github/workflows/package-android.yml`. Store text and Data safety answers:
`brand/store/google-play/`.

- `build.gradle.kts` reads `LAGOM_VERSION` and sets `versionName` and `versionCode` by the rule above.
  Without it, the build is `0.0.0-dev` with `versionCode` 1. A version that does not fit the rule
  stops the build.
- The release build runs R8 and shrinks resources. `app/proguard-rules.pro` keeps JNA and the UniFFI
  bindings, which find native code by name.
- Tags `v*`: build the App Bundle and the APK, sign them with the upload key and attach both to the
  draft release. Files: `lagom-<LAGOM_VERSION>-android.aab` and `.apk`.
- Pull requests that change Android packaging: build unsigned, as a workflow artifact only.
- `workflow_dispatch` on a branch: build unsigned with the development version, as a workflow artifact.
  It no longer signs: the upload key is in the `release` environment, which admits only `v*` tags.
  On a `v*` tag it runs as a tag push.
- When the environment lacks the upload key, a tag run fails in `sign` and attaches nothing.

CI jobs. No job that runs Gradle, cargo, a build script or code from an artifact gets a release
credential:

| Job       | Runs                                                                                                                                                                                                                                            | Secrets                               |
| --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------- |
| `build`   | cargo-ndk, `scripts/build-android.sh`, Gradle `bundleRelease` and `assembleRelease` without a signing config. Uploads the unsigned AAB and APK, with their SHA-256 as job outputs.                                                              | None                                  |
| `sign`    | `environment: release`, `v*` tags only. A fresh runner and no checkout. Checks both hashes, then `zipalign`, `apksigner` (build-tools 36.0.0) and `jarsigner` (JDK 17). Verifies both signatures and that the signer is the upload certificate. | `LAGOM_ANDROID_*`                     |
| `release` | `v*` tags after `sign`. No environment. Checks the hashes from `sign` and attaches the files to the draft.                                                                                                                                      | `GITHUB_TOKEN` with `contents: write` |

`sign` compares the signer with the upload certificate's SHA-256,
`dc2bee3081b108a24f8f7b4fe0e855ce5608d1e54b6145b0d536ef5b30676efe` (from `apksigner` in the
v0.1.30-beta.7 run, 2026-11-20). Change `UPLOAD_CERT_SHA256` in the workflow when the upload key changes.
`jarsigner -verify` runs without `-strict`, which refuses every self-signed certificate (measured
2026-11-21); the pinned certificate does that job. Tested locally 2026-11-21 with a throwaway key:
signing and both verifications pass, the pinned certificate refuses the throwaway signer, a changed
AAB fails `jarsigner -verify`, and an empty or wrong hash stops the job.
It signs what `build` made: the split keeps the key away from Gradle and cargo, it does not prove the
app code benign. `setup-java` and `setup-android` run in `sign` too, pinned to a commit.

Local release build:

```sh
scripts/build-android.sh
LAGOM_VERSION=1.2.3 apps/mobile/android/gradlew -p apps/mobile/android :app:bundleRelease
```

A local release build signs in Gradle: it reads four values from the environment or from
`~/.gradle/gradle.properties`, never from the repository. Without them the release output is unsigned.
CI never gives Gradle the key.

In CI all four are secrets of the `release` environment.

| Secret or property                | Content                                                                       |
| --------------------------------- | ----------------------------------------------------------------------------- |
| `LAGOM_ANDROID_KEYSTORE`          | Base64 of the upload keystore (`base64 -i lagom-upload.jks`)                  |
| `LAGOM_ANDROID_KEYSTORE_PASSWORD` | The keystore password                                                         |
| `LAGOM_ANDROID_KEY_ALIAS`         | The key alias (`upload`)                                                      |
| `LAGOM_ANDROID_KEY_PASSWORD`      | The key password. Optional; the keystore password is used when it is missing. |

Per release: download the `.aab` from the draft release and upload it to the Play Console, internal
testing track first, then production.

Human steps (once):

1. Create the Play Console developer account and the app `com.alexkerber.lagom`.
2. Create the upload keystore and store it as GitHub secrets:

   ```sh
   keytool -genkeypair -v -keystore lagom-upload.jks -keyalg RSA -keysize 4096 -validity 10000 -alias upload
   base64 -i lagom-upload.jks | gh secret set LAGOM_ANDROID_KEYSTORE --env release
   gh secret set LAGOM_ANDROID_KEYSTORE_PASSWORD --env release
   gh secret set LAGOM_ANDROID_KEY_ALIAS --env release --body upload
   ```

   Keep the keystore and its password in a password manager, then delete the local copy.

3. Turn on Play App Signing and upload the first `.aab` by hand. Google keeps the app signing key.
4. New personal developer accounts must run a closed test with at least 12 testers for 14 days
   before production access. Plan for this.
5. Fill in the store listing, Data safety, content rating and target audience from
   `brand/store/google-play/`. Icon `brand/store/play-icon-512.png`, feature graphic
   `brand/store/play-feature-1024x500.png`. Take the screenshots from the shot list there.
6. Push a `v*` tag and check that the `sign` log shows the certificate from
   `apksigner verify --print-certs`. A dispatch on a branch builds unsigned only.

## OAuth providers (all platforms)

- Google: the scope `https://mail.google.com/` is a restricted scope. A public release needs Google's
  OAuth app verification and a yearly CASA security assessment. Until then, only test users added in
  the Google Cloud console can sign in (100 at most). Start this early; it can take weeks.
- Microsoft: complete publisher verification in Microsoft Entra so users do not see "unverified".

## In-app update check: decision

Decision: a small "new version available" check against GitHub releases fits. Sparkle does not fit now.
Not implemented on this branch. Tracked as an open item below.

- Sparkle installs updates itself, but it is macOS only. It needs an embedded framework, an EdDSA key,
  a hosted appcast and Objective-C glue from Rust. Revisit when automatic installs matter.
- The check that fits:
  - At most once a day, send `GET https://api.github.com/repos/alexkerber/lagom-app/releases/latest` with
    the reqwest client in `lagom-core`. Send no cookies and no identifiers. GitHub sees the IP address
    and a fixed user agent only.
  - Compare `tag_name` with `LAGOM_VERSION` as numbers. Skip the check in development builds.
  - When the release is newer, show one quiet row: "lagom 1.2.4 is available" with a link to the
    release page. No download in the app.
  - Settings get a "Check for updates" switch, off by default, saved with the other settings. lagom sends
    nothing until the person turns it on.
  - Add the check to `site/privacy.html` ("What lagom sends") in the same pull request.
  - The same code serves macOS, Windows and Linux. The stores update iOS and Android.
- Why it is not on this branch: it needs a settings switch and a row in the main window. Other
  branches change those files now. Do it after they merge.

## Open items

- [ ] Desktop: the update check described above.
