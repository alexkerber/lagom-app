# App Store listing (draft)

The text for the App Store Connect listing of `com.alexkerber.lagom`. `en-US/` uses the file names
of fastlane `deliver`, so a later upload script can read them as they are. Paste them by hand until then.

| File                         | Limit | Now  |
| ---------------------------- | ----- | ---- |
| `en-US/name.txt`             | 30    | 10   |
| `en-US/subtitle.txt`         | 30    | 26   |
| `en-US/promotional_text.txt` | 170   | 157  |
| `en-US/description.txt`      | 4000  | 1680 |
| `en-US/description-macos.txt` | 4000 | 1656 |
| `en-US/keywords.txt`         | 100   | 96   |
| `en-US/support_url.txt`      | URL   |      |
| `en-US/privacy_url.txt`      | URL   |      |
| `en-US/marketing_url.txt`    | URL   |      |

The Mac version page takes `description-macos.txt`. The Mac app does not read the device calendar, and
Microsoft sign-in is not verified in the Mac store build, so that text leaves both out. Every other text is the same on both pages.

Before you submit:

- The name "lagom" can be taken on the App Store. Then use "lagom mail".
- `lagommail.app/support` and `lagommail.app/privacy` are live (checked 2026-11-17). App Review opens both.
- The description names only what the iOS app does on `main`. Google and Microsoft sign-in are not in
  the iOS app yet, so the copy says "Gmail works with an app-specific password". Update it when they land.

## Age rating answers

Every content question is **None** or **No**: no violence, sexual content, profanity, horror, drugs,
alcohol, tobacco, gambling, contests, medical content or weapons.

| Question                | Answer | Why                                                             |
| ----------------------- | ------ | --------------------------------------------------------------- |
| Unrestricted web access | No     | Links in mail open in Safari, not in the app.                   |
| User-generated content  | No     | No public feed or shared content. Mail goes between two people. |
| Messaging and chat      | Yes    | It is an email app.                                             |
| Advertising             | No     |                                                                 |
| Parental controls       | No     |                                                                 |
| Age assurance           | No     |                                                                 |

Apple computes the rating from these answers. Expect 4+, or a higher rating because of messaging.
Not verified against the questionnaire in App Store Connect today.

## App Privacy answers

Answer: **Data Not Collected.**

Apple counts data as collected when it leaves the device to the developer or a partner. What the code does:

- Mail, contacts from mail, drafts and the account password go only between the device and the mail
  server the user types in. The password stays in the iOS Keychain.
- Calendar events come from the device's calendars (EventKit) after the user allows it. lagom shows
  them and sends them nowhere, so they are not collected.
- No analytics, no crash reporter, no ads, no third-party SDK. lagom runs no server.
- Email-first setup sends the **domain** of the address (not the address) to
  `autoconfig.thunderbird.net` (Mozilla) to look up the server settings. lagom keeps nothing from it.
  Decision for the owner: treat this as not collected (no identifier, one lookup) or mention it in the
  privacy policy. The privacy policy should mention it either way.
- `PrivacyInfo.xcprivacy` declares no collected data and no tracking, to match.

## Screenshots: shot list

Flat style, as `DESIGN_PROMPT.md` asks: warm paper, a left-aligned Hauora caption and the real screen
with a hairline edge. No gradient, no device mockup, no shadow. The dark slide has a flat near-black
background. `compose/compose.py` renders each slide at the store size; the screen runs off the bottom.

| Set         | Size (px)   | Capture                                            |
| ----------- | ----------- | -------------------------------------------------- |
| iPhone 6.9" | 1320 × 2868 | iPhone Pro simulator (1206 × 2622)                 |
| iPad 13"    | 2064 × 2752 | iPad Pro 13" simulator, portrait, a message open   |
| Mac         | 2880 × 1800 | The window (`LAGOM_DEMO_WIDTH=1280`), no desktop   |

Capture from the demo store, in a debug build under its own bundle ID
(`PRODUCT_BUNDLE_IDENTIFIER=com.alexkerber.lagom.shots`), at a daytime hour:

```sh
xcrun simctl status_bar "$UDID" override --dataNetwork wifi --wifiMode active --wifiBars 3 \
    --cellularMode active --cellularBars 4 --batteryState discharging --batteryLevel 100
xcrun simctl terminate "$UDID" com.alexkerber.lagom.shots
xcrun simctl launch "$UDID" com.alexkerber.lagom.shots -LagomDemo -LagomTheme light \
    -lagom.section mail -lagom.notificationsAsked YES
xcrun simctl io "$UDID" screenshot --mask alpha mail-light.png
xcrun simctl status_bar "$UDID" clear
```

- `-LagomTheme` takes `light` or `dark`; `-lagom.section` takes `mail`, `today`, `calendar` or `todo`.
  Terminate the app before each launch, or the new arguments do not apply.
- `--mask alpha` keeps the device's own screen corners, so the status bar sits inside them and the
  hairline follows them. `-LagomDemoOpen` opens the first message (iPad).
- Do not override the time. The status bar, "synced" and the now line all read the real clock. Launch and
  capture inside one minute.
- Mac: `LAGOM_DEMO=1`, `LAGOM_SCREEN` (`inbox`, `home`, `calendar` or `todo`) and `LAGOM_THEME` (`light` or
  `dark`), captured as `scripts/smoke.sh` does: `screencapture -x -o -l` with the window's ID.

1. **Mail.** "Done, Reply or Later." / "Every message gets one answer."
2. **Today.** "Your day in one sentence." / "Unread mail, events and tasks at a glance."
3. **Calendar.** "Your week at a glance." / "Your calendar, next to your mail."
4. **To-do.** "Lists that stay simple." / "Turn a message into a task."
5. **Dark mail.** "Calm, day and night." / "Private by default. No tracking, no ads."

## Review notes (per release)

- A test IMAP account with its password, and the server names if discovery does not find them.
- "lagom has no account of its own. Tap Add account on the first screen and enter the test account."
- Demo account: "Sign in with `review@lagommail.app` and any password. It opens sample data on the device and connects to no server. Remove the account in Settings to leave the demo."
- Mac: "In Choose your mail, click Other (IMAP) and enter `review@lagommail.app`."
