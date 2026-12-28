# Contributing

Bug reports and small fixes are welcome. Open an issue before you build a new feature, so that we
agree on it first.

## Before a pull request

```sh
cargo test --workspace
node --test apps/desktop/src/main_window/html/*.test.cjs
```

- Keep one change per pull request, with a test for a bug fix.
- Mail logic belongs in `crates/lagom-core`, not in Swift, Kotlin or the desktop UI.
- Try the change in the real app. `LAGOM_DEMO=1 cargo run -p lagom` starts it with sample mail.
  On macOS with Docker, `scripts/verify-desktop.sh` runs it against a local mail server.
- Use made-up names and addresses in tests and screenshots.

## Visible changes (macOS)

`scripts/shots.sh home calendar` builds `origin/main` and your checkout and writes one
before-and-after sheet per screen to `target/shots/sheets/`. Attach the sheets to the pull request.
It needs Swift and the Screen Recording permission for your terminal.

`scripts/smoke.sh` builds the release app and runs the workspace tests. Add `--visual` to capture
the demo screens in light and dark. The results are in `target/smoke/`.
