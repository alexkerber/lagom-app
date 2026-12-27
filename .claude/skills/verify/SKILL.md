---
name: verify
description: "Check a lagom change by running the real desktop, iOS or Android app and trying to break it. Use right before every commit that changes behaviour. Not for docs or tests alone."
---

# Verify a lagom change

Run the part for each app that the change reaches. A change in
`crates/lagom-core` reaches all three; one in `crates/lagom-ffi` reaches iOS and Android.
Use demo data or the local test server only. Never open the real store
(`~/Library/Application Support/lagom`), a real mailbox or the installed app.

## Desktop: mail, sync, sending, search, accounts

`scripts/verify-desktop.sh` runs the real app against a local mail server (macOS, needs Docker running).
It makes a temporary store and adds `verify@lagom.test` through the normal Add account form. It takes about
10 seconds after the build. Run it in the background and wait for the line `Ready.` Then:

```sh
target/verify/mail 'Räksmörgås 🦐'                   # deliver a mail; a second argument is a file with headers and body
target/verify/lagom emails                          # what the app has; `--help` lists all commands
target/verify/lagom action archive <message id>     # act through the app
target/verify/lagom draft create --to verify@lagom.test --subject Hi --body Hello
target/verify/lagom draft send <draft id>           # leaves after a few seconds, without an approval click
target/verify/server INBOX 'SEARCH SUBJECT "Hi"'    # what the server has; also '' 'LIST "" *' and 'FETCH 1:* (FLAGS)'
```

Compare the app with the server after each action. `target/verify/app.log` must stay empty,
unless you break the network on purpose.
Stop the script with TERM or Ctrl-C. It removes the app, the container, the store and the keychain entry.

- Do not open the store with `sqlite3` while the app runs. It can break the running app (see `TODO.md`).
  Copy the files with `cp` and read the copy.
- The window stays behind other windows and does not repaint there. A capture of it can be old.
- No server: `docker pause <container>`, act, `docker unpause <container>`. The app must not claim success.

## Desktop: what you see

`scripts/shots.sh --review <screen>...` makes before and after pictures in light and dark. The names are in
`with_screen` in `apps/desktop/src/main_window.rs`. `LAGOM_DEMO_WIDTH` and `LAGOM_DEMO_HEIGHT` set the size:
check a narrow window too. It needs an unlocked screen. To click through a change by hand, run
`LAGOM_DEMO=1 cargo run -p lagom` (sample mail, no store, no network).

## iOS and Android

Use a simulator or emulator that is already running and that no one else uses. Ask before you start, stop or
erase one. The device must have no real account in lagom: Android syncs in the background also in the demo.
Build a debug app (`.github/workflows/ci.yml` has the commands), install it and start it with sample mail:

```sh
xcrun simctl install <udid> <derived data>/Build/Products/Debug-iphonesimulator/Lagom.app
xcrun simctl launch <udid> com.alexkerber.lagom -LagomDemo
adb -s <serial> install -r apps/mobile/android/app/build/outputs/apk/debug/app-debug.apk
adb -s <serial> shell am start -n com.alexkerber.lagom/app.lagommail.android.MainActivity --es lagomDemo mail --es lagomTheme dark
```

A release build ignores these switches. `apps/mobile/apple/Sources/Demo.swift` and `DebugLaunch` in
`MainActivity.kt` list the others. A new iOS install shows a notification page first: tap "Not now".
Go through the changed flow by hand or with `maestro --device <id> test <flow>`.
The demo does not sync. Test sync with the desktop script, because the core is shared.

## Try to break it

Pick what fits: empty list, very long text, emoji and åäö, HTML mail with remote images, the same action twice,
undo, quit in the middle, no network, two accounts, large text, dark mode, a narrow window.

## Report

Say what you ran, on which device, and what it showed. Say what you did not run. If something did not build or
start, give the error. This does not replace the tests or the review rules in `AGENTS.md`.
