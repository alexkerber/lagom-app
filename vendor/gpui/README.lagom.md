# Local GPUI patch

Source: gpui 0.2.2 from crates.io, archive SHA-256
`979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`.
The library sources, build script, resources and Apache license are retained.
Examples, standalone upstream tests, documentation, their manifest targets
and package author metadata are omitted. This dependency is excluded from workspace membership; Lagom's
headless tests exercise the patch without launching an application.

Local source changes:

- `src/scene.rs`, `src/window.rs` and `src/platform/mac/{metal_renderer.rs,shaders.metal}`:
  `Window::paint_backdrop` samples earlier paint under a small rounded control.
  Draw order includes the blur margin. Metal reads the drawable directly
  (`framebufferOnly = false`) into a reusable, control-sized texture with a
  horizontal Gaussian pass. The fragment shader finishes the vertical blur,
  tint and one-device-pixel edge. Each control samples the previous composite.
  Native child views are outside this image. Blade and DirectX use a tinted quad.

- `src/platform.rs`: shared reopen routing, including when another window is
  visible. A visible message popout must not prevent reopening a hidden main.
- `src/platform/mac/platform.rs`: use that routing for the AppKit delegate
  and return the required BOOL (NO when handled, YES for AppKit fallback).
- `src/platform/test/platform.rs`: retain the reopen callback, simulate the
  same visibility input and record platform quit requests.
- `src/app/test_context.rs`: expose those test operations; register reopen
  through `Application::on_reopen`, as production does.
- `Cargo.toml`: `image` keeps only the formats Lagom shows (PNG, JPEG, WebP,
  GIF, BMP). `img()` and image clipboard reads no longer decode TIFF, ICO,
  AVIF, EXR, HDR, PNM, QOI, TGA, DDS or Farbfeld; Lagom reads only text from
  the clipboard. The defaults also add an AVIF encoder (rav1e).
- `src/platform/linux/platform.rs` and `Cargo.toml`: no `oo7`. The Linux
  `write_credentials`, `read_credentials` and `delete_credentials` return an
  error. Lagom stores passwords with lagom-core's `keyring` and never calls
  GPUI's credentials API.

- `src/platform/mac/window.rs`: no legacy WindowServer blur. Upstream calls the
  private `CGSSetWindowBackgroundBlurRadius` on macOS 11 and older, and App
  Review rejects a binary that references it. Lagom requires macOS 13, which
  takes the `NSVisualEffectView` path.
- `src/platform/mac/platform.rs`: the diagonal resize cursor styles use the
  arrow. Upstream calls private `NSCursor` selectors for them; Lagom never
  shows either style.

- `src/elements/text.rs`: each measure of a text element truncates a fresh
  copy of its runs. Layout measures one element more than once at different
  widths; the shared runs kept the first truncation's lengths, so a later,
  wider truncation could end a run inside a character and abort the app in
  Core Text (seen with an emoji in a clamped mail preview). Headless tests
  use a no-op text system and cannot reach that slice.

- `src/platform/windows/directx_renderer.rs`: the DirectComposition target sits
  behind the window's child windows (`CreateTargetForHwnd(hwnd, false)`).
  Upstream puts it on top, so GPUI's frame covered Lagom's WebView2 child and
  HTML mail showed an empty body. `.github/workflows/windows-start.yml` checks
  on a Windows runner that the demo newsletter is on screen.

The `image` and `oo7` changes keep the Linux release binary in its 30 MB budget
(`docs/performance.md`).

The desktop regressions dispatch Close Window, assert no quit request, and
reopen through the platform callback with a surviving popout. A positive
control checks that `App::quit` is observable. Native AppKit visibility still
requires manual acceptance; headless tests do not call `orderOut`.

Remove the patch when upstream supports both visible-window reopening and
observable quit/reopen test events.
