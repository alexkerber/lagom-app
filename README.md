# lagom

> **lagom** /ˈlɑːɡɔm/ ("LAH-gom") _adv., adj._ Swedish.
> Not too much. Not too little. Just right.

A fast, minimal, keyboard-first email client. Made in Sweden. Open source.

Status: early. Nothing to install yet.

[Privacy](site/privacy.html) · [Support](site/support.html)

## Layout

| Path                | What                                                             |
| ------------------- | ---------------------------------------------------------------- |
| `crates/lagom-core` | Shared Rust core: accounts, sync, local store and search. No UI. |
| `apps/desktop`      | macOS, Linux and Windows. First target.                          |
| `apps/mobile`       | Native iPhone, iPad, Android phone and tablet. Second target.    |
| `site`              | The website. Static HTML.                                        |

One repository holds all apps, so the core and every app change in the same commit.

## Smoke test

Run `./scripts/smoke.sh` to build the release app and run workspace tests.
Add `--visual` to also capture the main-window demo screens in light and dark themes. This
opens app windows one after another, so do not type while it runs. Visual checks
require macOS, a graphical session, Swift, and Screen Recording permission for
the terminal. Only the app processes started by the script are stopped.

Results, logs, and screenshots land in `target/smoke/`, with a browser grid at
`target/smoke/index.html` and a contact sheet at `target/smoke/sheet.png`.
Install `rsvg-convert` with `brew install librsvg` to generate the PNG sheet;
otherwise that sheet is skipped with a warning.
Use `--quick` to skip tests.

## Before/after sheets

Run `./scripts/shots.sh [--base <ref>] [--out <dir>] [--review] <screen>...` for every visible
change, for example `./scripts/shots.sh --review home calendar`. It builds the base ref (default
`origin/main`) in a temporary worktree under `target/` and builds the current checkout.
It captures each `LAGOM_SCREEN` in light and dark with both builds. It writes one PNG
per screen to `target/shots/sheets/`: before and after in columns, light and dark in
rows, each capture at half size. Base builds are cached by commit. Screens that open a
second window or need live accounts (`popout`, `popout-html`, `add-account-form`) do not
work here, as in the smoke test. The script is macOS
only and needs Swift and Screen Recording permission for the terminal. Capture windows
open without focus and show the inactive window look, so you can keep typing. A base
older than this script can still take focus for its own captures. `--review` asks Gemini (`agy`, plan mode) to check the after
column against the brand rules and writes `review.md` next to the sheets. Without `agy`
it skips the review with a message. Check each finding against the image before you
fix it.

## MCP

In Settings > AI Agents, enable access, choose the permitted accounts and levels,
and connect the agent. For manual MCP setup, use the desktop binary's absolute
path with `lagom mcp --agent <id>`. Use the agent ID from its generated MCP entry or installed lagom skill.
