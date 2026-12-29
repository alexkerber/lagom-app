# Todo

Open work only. Finished work is in the Git history and the merged pull requests.

## Google Tasks

- [ ] A task whose mail belongs to an account that is not set up here can take the mail's Message-ID and subject along when it moves to another Google account. Keep the link's account and send it only there.
- [ ] A task pulled from one Google account and moved by the person into another account's list uploads its subject and link there. The link names the first install's account, so lagom cannot tell it from the person's own task without an owner column.
- [ ] A task from a removed account's mail counts as the person's own once that account is gone. If the person moved it into another account's list, its subject then uploads there.
- [ ] An edit that another device makes between the push and the pull of one sync is skipped, and the cursor moves past it. Read a pushed task again when Google's `updated` is newer than the answer.
- [ ] A move to another list deletes the old copy and sends the local one, so a note changed on another device since the last pull is lost. Use `tasks.move` inside one account.
- [ ] A task that an older build sent with a link to another account's mail still goes up whole, so its change can overwrite a newer note. Send only the changed fields and remove the link with `If-Match`.
- [ ] A reorder makes a task again that another device deleted. Accept the deletion when only the position changed.
- [ ] When sign-in fails after the lists are read and before a task is sent, the sent fields count as unknown although nothing went up. A change that is then taken back can overwrite a newer edit of that field. Get the token before `synced` is changed.
- [ ] A task edited offline on one device, and deleted and undone on another, comes back as two tasks. Nothing is lost.
- [ ] With two Tasks accounts, no UI picks the account for a local list, so new lists stay local. Add a picker.

## Mail and sync

- [ ] First sign-in to a large Gmail inbox: rows and the planner now appear during the import (#337). Measure on a device that rows show early, that Calendar does not say "Calendar not synced yet." and that My Tasks appears beside Work and Private.
- [ ] Accounts from older builds have no stored provider subject until their next sign-in, which binds by email address. Store the subject at the next token refresh.
- [ ] A desktop calendar event created during re-authentication appears locally only at the next sync. Show it at once.
- [ ] A send that is refreshing its token when a Calendar grant replaces the credential records `ReauthRequired`, and the follow-up sync skips the failed row. Requeue the send when the credential changed during the attempt, before SMTP submission.
- [ ] Threading: cached v7 rows lack complete References and In-Reply-To. The migration uses the stored Message-ID and thread key; a bounded sync refetches missing metadata on later passes. Threads are complete only for locally synced mail.
- [ ] Threading: prefer Gmail X-GM-THRID when async-imap exposes an accessor.
- [ ] Conversation copies are compared by stored fields, not bytes. Copies synced by different app versions, or with bodies over 4 MiB, may show twice. Durable fix: a raw-part hash.
- [ ] iOS background refresh while the device is locked needs a decision on file protection and the Keychain class.
- [ ] JMAP.
- [ ] Push beyond IMAP IDLE.
- [ ] POP3 is not supported. Proposal: stay with IMAP, because Done, Later, folders and sync need it.

## Mail UI

- [ ] Message list: long threads as compact collapsed cards (sender, count, latest line). A click or Right opens them. Desktop first, then iOS and Android.
- [ ] Newsletters: one grouped row in Inbox for mail with a usable unsubscribe choice. It opens the group, and Done or Unsubscribe act on the whole group. Sync stores only the parsed choice (`set_unsubscribe`), so an unsupported `List-Unsubscribe` header looks like no header.
- [ ] Expanded message bodies have their own scroll areas. Try native scrolling and clipping by hand on macOS and Windows.
- [ ] Sidebar unread counts use `ink2` and measure 3.5:1 on the flat grey of a capture (under 4.5:1). Measure them on real glass over a light and a dark desktop. If they stay under 4.5:1, give the sidebar its own secondary ink.
- [ ] iPad Reply: the caret once jumped from line 2 to the end of the quote after the first typed letter. Not reproduced in 11 scripted runs.
- [ ] Desktop sheets: in `scripts/shots.sh` captures the week grid shows faintly through New event and Compose. Not verified on screen; the arrival fade may stop short of full opacity in an off-screen window.
- [ ] Desktop: the native web view may cover GPUI controls on macOS and Windows: an agent confirmation sheet, the Undo toast of an agent send, recipient suggestions over the quote, tooltips and the mail drag preview. Found in a code review, not verified.

Folders, open questions. The code has a default for each:

- [ ] Gmail labels and IMAP folders look the same for now. A Gmail message can have several labels.
- [ ] Folders per account (default) or merged across accounts.
- [ ] Shortcuts: only ⌘K for now, no G and a letter per folder.
- [ ] Swipe to "Move to": a swipe stage that opens the folder list.

## Calendar and to-do

- [ ] Event panel: edit the event in the panel. Show the description once sync stores it.
- [ ] Device calendar: create and edit events in a writable device calendar. New event still needs a writable Google calendar.
- [ ] Device calendar: the calendar's own colour on its events, a meeting link, and a reload on the system's calendar-changed notice.
- [ ] Microsoft calendar in Today, and Microsoft meetings with Teams attached.
- [ ] Microsoft To Do sync.
- [ ] Todo lays out every visible task and Today every due task. Virtualize if large lists need it.
- [ ] To-do rows keep space for the row menu while it rests at 20 % opacity, so due chips sit inset from the list's right edge. Hide the menu until hover or focus and let the chip take its place.
- [ ] Weather on Today: a place chosen in Settings first (Open-Meteo from the core, no location permission), "Use my location" on mobile later. Check Open-Meteo's non-commercial terms and name it on the privacy page.

## Desktop

- [ ] Layout pass: the same place for page titles, primary actions, close buttons, side panels and keyboard hints on every page. Audit first, then fixes on macOS, Windows and Linux.
- [ ] A "Run in the background" setting. lagom starts at login and keeps a menu bar icon after the last window closes, so mail keeps syncing and connected AI agents can still reach it. macOS first, then Windows and Linux.
- [ ] Mac App Store build: try the sandboxed app by hand (keychain, sync, attachments, default mail app, review demo).
- [ ] Glass for floating controls on macOS is a spike on branch `spike/glass-controls`. It costs about 0.18 ms of GPU time per frame (M4 Max). It is not merged, because HTML mail draws in a web view above Metal and gets no glass.

### Windows and Linux

- [ ] Windows: the app's own scripts do not run in WebView2 (`html/fit.js` and the link, key and wheel bridge). Measured on the CI runner: an HTML message loads and no bridge message arrives in 30 s. The body then stays 480 pt tall and scrolls inside itself. Hypothesis: `with_javascript_disabled` also stops document-created scripts. A fix that turns page scripts on needs a security review.
- [ ] Windows: toasts and the taskbar badge call COM while the app is borrowed (`notifications/toast.rs`, `badge.rs`). Hypothesis: a COM call that pumps messages there aborts lagom, as the web view did. Move the calls into a task if they pump.
- [ ] Windows and Linux: the default 1440 x 900 window is centred also on a smaller display, so its title bar starts off screen. Fit the first window to the display.
- [ ] Windows: the release build gets no Google or Microsoft client ID, so browser sign-in is off there.
- [ ] Windows: the Microsoft Store as the easy install path, with an MSIX package that the Store signs.
- [ ] Windows: check whether WebView2 contacts Microsoft on its own. List any connections on the privacy page.
- [ ] Windows: `sync.parse_save_1000` took 9.2 s on the CI runner against 1.3 s on Linux. Find out whether it is the runner or lagom, then gate Windows times in `scripts/perf.py`.
- [ ] Linux: HTML mail draws a safe subset. Columns, colours, backgrounds and fonts are not drawn, and text is not selectable.
- [ ] Linux: set `LAGOM_DEB_MAINTAINER` for releases. The `.deb` names the issues page as its maintainer now.

## Mobile

- [ ] One app on every platform: compare Mac, iPhone, iPad and Android per screen against `DESIGN_PROMPT.md`, rank the gaps and fix them in that order. Same pages, titles, order of actions and words; each platform's own controls. `docs/mobile-parity.md` has the feature table.
- [ ] Store builds have no Google client ID, so they hide Google sign-in until Google's verification is done.
- [ ] iOS and Android: an account that signs in with a provider has no "Sign in again" when the provider refuses its token. The only way is to remove the account and add it again.
- [ ] iOS and Android: the HTML signature shows as text in Compose. Desktop has a preview.

## AI agents

- [ ] Task changes by an agent. `docs/ai-agents.md` covers mail and calendar only.

## Try by hand

Tests cover the logic of these. They still need a recorded check on real hardware.

- [ ] macOS: swipe on a trackpad, a Magic Mouse and a mouse drag, including release outside the window and the delete stage. Hover, press, scrolling and swipe against scroll.
- [ ] macOS: typing with an IME (Japanese, Pinyin) and dead keys, mouse and double-click selection, drag past the edge, scrolling a long body and the Edit menu.
- [ ] macOS: the caret, the accent selection and the focus ring in text fields. Captures come from an inactive window, where GPUI hides them.
- [ ] Desktop: Compose in a 600 pt window. A GPUI test covers it; before and after pictures are missing.
- [ ] Motion in `docs/motion.md` on macOS, Windows and Linux, also with reduced motion.
- [ ] HTML mail on macOS and Windows: CID images, remote images blocked until asked, narrow and wide windows, text selection and links.
- [ ] Linux after the zbus 6 upgrade: notifications, the file picker, opening links and the password store.
- [ ] HTML mail on Linux, on X11 and Wayland: newsletter layout, images, links and dark mode.
- [ ] Notifications: permission, delivery and clicks in the macOS bundle, on Windows (toasts reach a running lagom only) and on a Linux notification server. The unread badge on a Windows taskbar and a Linux dock.
- [ ] Windows: the URL that `NavigateToString` reports in the navigation gate, the `Zone.Identifier` stream on saved attachments, and whether `<iframe srcdoc>` resource hints are inert.
- [ ] iPhone: data protection class and backup exclusion of the mail store, the `WhenUnlockedThisDeviceOnly` keychain write, and link previews off.
- [ ] iPhone and iPad: the message bar on iOS 18, large Dynamic Type, VoiceOver, and gestures, WKWebView privacy, and layout on regular-size phones and the iPhone Duo.
- [ ] Android: Keystore persistence and invalidation, WebView privacy, gestures, TalkBack, tablet and foldable layout, the device calendar and the review demo.
- [ ] To-do on macOS, Windows and Linux: keyboard, focus and layout.
- [ ] TLS and STARTTLS against real providers, and the native keychain on each platform.
- [ ] Google and Microsoft sign-in on a phone, with a real account at each provider.
- [ ] A pasted HTML signature as Gmail, Outlook and Apple Mail show it after the sanitizer.

## Security

- [ ] HTML to text: a sender can still hide text from the reader that an agent gets (`docs/html-to-text-known-leaks.md`).
- [ ] Prove Windows signing in CI. It waits for a certificate.
- [ ] Hardening on mobile: Android `FLAG_SECURE` and an iOS app-switcher cover, Android Keystore `setUnlockedDeviceRequired(true)`, the content of lock-screen notifications, and Android sign-in through App Links instead of a custom scheme.
- [ ] Hardening in the core: strip bidi and control characters from the sender name and subject at parse, strip URL userinfo and show the host in one-click unsubscribe, and block private addresses as remote images on macOS, iOS and Android.
- [ ] Three logs print the raw error instead of `error.log()`: `google/change.rs`, `lagom-ffi/src/planner.rs` and `apps/desktop/src/sync.rs`.

## Tests and CI

- [ ] Measure the performance budgets that have no number yet (`docs/performance.md`).
- [ ] `contacts::tests::lookup_50k_messages_under_5ms` can fail on a busy macOS runner: it times single lookups.
- [ ] `sync::agent_socket_tests::account_scoped_reads_over_the_socket_are_pure_and_audited` failed once under load with `WouldBlock`. Make the socket read wait for readiness.
- [ ] Windows FFI tests time out now and then (`done_and_delete_move_through_imap_without_crossing_accounts`, `inline_loading_fetches_legacy_mail_and_reuses_cache`), and once the desktop test `forward_downloads_once_and_read_flags_reach_the_server`. The hang guard is now 30 s. If a run still times out, look for a real hang.
- [ ] The desktop GreenMail test counts as passed when there is no server. Mark it ignored, as the core tests are.
- [ ] `cargo fmt --check` reports differences, and CI runs neither `fmt` nor Clippy. Agree on a baseline first.

## Release and site

- [ ] Google verification for Calendar and Tasks only (`docs/google-verification.md`): remove the mail scope in the Cloud Console, record a new demo video, submit again and close the CASA request.
- [ ] Site: `privacy.html` and `support.html` describe Google sign-in for mail. Change them with the release that uses app passwords for Gmail.
- [ ] Trademark search for "Lagom" in classes 9, 38 and 42: search the official databases by hand.
- [ ] Bundle the licence texts of the fonts in the Apple packages.
- [ ] Site: a "macOS · Mac App Store" button beside the .dmg button when the app is live there.
- [ ] Site: a short Getting started page next to Support, as numbered steps: install, add an account, the four pages, the keyboard shortcuts and where mail is stored.
