# lagom

> **lagom** /ˈlɑːɡɔm/ ("LAH-gom") _adv., adj._ Swedish.
> Not too much. Not too little. Just right.

A fast, keyboard-first email client for macOS, Windows, Linux, iPhone, iPad and Android.
Mail, calendar and to-do in one window. Written in Rust. Your mail goes directly between your
device and your mail server.

![The lagom main window with a message list and an open email](site/lagom-light.webp)

## Download

lagom is in beta.

| Platform                         | Get it                                                                                                                                                                                                       |
| -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| macOS 13 or later                | [.dmg](https://github.com/alexkerber/lagom-app/releases/latest/download/lagom.dmg)                                                                                                                           |
| Windows, 64-bit x86              | [.exe](https://github.com/alexkerber/lagom-app/releases/latest/download/lagom-windows-x64-setup.exe)                                                                                                         |
| Linux, 64-bit x86                | [.AppImage](https://github.com/alexkerber/lagom-app/releases/latest/download/lagom-linux-x86_64.AppImage) or [.deb](https://github.com/alexkerber/lagom-app/releases/latest/download/lagom-linux-x86_64.deb) |
| iPhone and iPad, iOS 18 or later | [App Store](https://apps.apple.com/app/id6832751327)                                                                                                                                                         |
| Android 10 or later              | [Google Play](https://play.google.com/store/apps/details?id=com.alexkerber.lagom)                                                                                                                            |

[Website](https://lagommail.app) · [Privacy](https://lagommail.app/privacy) ·
[Support](https://lagommail.app/support) · [Report a vulnerability](SECURITY.md)

## Build

You need stable Rust. On Linux, install the packages listed in
[`ci.yml`](.github/workflows/ci.yml) first.

```sh
LAGOM_DEMO=1 cargo run -p lagom   # the desktop app with sample mail, no account and no network
cargo test --workspace
```

For iOS and Android, see [`apps/mobile/README.md`](apps/mobile/README.md).

## Layout

| Path                | What                                                             |
| ------------------- | ---------------------------------------------------------------- |
| `crates/lagom-core` | Shared Rust core: accounts, sync, local store and search. No UI. |
| `crates/lagom-ffi`  | Swift and Kotlin bindings for the core.                          |
| `crates/lagom-cli`  | Command line tool on the core.                                   |
| `apps/desktop`      | macOS, Windows and Linux, on a patched GPUI in `vendor/`.        |
| `apps/mobile`       | iPhone and iPad in SwiftUI, Android in Jetpack Compose.          |
| `site`              | The website. Static HTML.                                        |

## AI agents

lagom has no built-in AI. In Settings > AI Agents you can let an agent on your computer read or act
on the accounts you choose, over MCP. It is off until you turn it on.
[`docs/ai-agents.md`](docs/ai-agents.md) describes the permissions and the threat model.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). lagom is released under the [MIT licence](LICENSE).
