#!/usr/bin/env python3
"""Store screenshots: a caption over the real screen on a flat brand background, rendered by headless Chrome.

    python3 compose.py slides.json OUT_DIR

slides.json is a list of {"name", "size": [w, h], "caption", "sub"?, "image", "style": "calm"|"dark",
"radius"? (the screen's corner radius in screenshot pixels, for a capture without its own rounded corners)}.
Image paths are absolute or relative to slides.json. Fonts come from site/fonts, so the captions match lagommail.app.

The screen shares the caption's left edge, spans the slide and runs off the bottom. A hairline follows its outline:
the capture's own transparent corners (`simctl io screenshot --mask alpha`, a macOS window) or "radius".
"""
import html as markup
import json
import pathlib
import struct
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[3]
FONTS = ROOT / "site" / "fonts"
CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

# Background, ink, secondary ink and hairline per style: the site's tokens, flat.
STYLES = {
    "calm": ("#F5F5F3", "#111110", "#5F5F5A", "#D4D4CF"),
    "dark": ("#111110", "#F5F5F3", "#A3A39C", "#3D3D3A"),
}


def page(slide, base):
    w, h = slide["size"]
    bg, ink, ink2, line = STYLES[slide.get("style", "calm")]
    image = pathlib.Path(slide["image"])
    image = image if image.is_absolute() else base / image
    if not image.is_file():
        sys.exit(f"missing image for {slide['name']}: {image}")
    unit = min(w, h) / 100  # type scales with the short side, so phone, tablet and Mac read alike
    edge = unit * 7
    top = h * 0.25  # the screen's top edge: the same place on every slide
    radius = 0
    if slide.get("radius"):
        # The slide scales the capture, so the device's radius scales with it. PNG: width follows the IHDR tag.
        head = image.read_bytes()[:20]
        if head[:8] != b"\x89PNG\r\n\x1a\n":
            sys.exit(f"radius needs a PNG capture for {slide['name']}: {image}")
        radius = slide["radius"] * (w - 2 * edge) / struct.unpack(">I", head[16:20])[0]
    sub = f'<p>{markup.escape(slide["sub"])}</p>' if slide.get("sub") else ""
    outline = " ".join(f"drop-shadow({x}px {y}px 0 {line})" for x, y in ((1, 0), (-1, 0), (0, 1), (0, -1)))
    return f"""<!doctype html><html><head><meta charset="utf-8"><style>
@font-face {{ font-family: Hauora; font-weight: 700; src: url("{(FONTS / 'hauora-sans-700.woff2').as_uri()}"); }}
@font-face {{ font-family: Hauora; font-weight: 400; src: url("{(FONTS / 'hauora-sans-400.woff2').as_uri()}"); }}
html, body {{ margin: 0; width: {w}px; height: {h}px; overflow: hidden; }}
body {{ background: {bg}; color: {ink}; font-family: Hauora; padding: 0 {edge}px; box-sizing: border-box; }}
header {{ height: {top}px; display: flex; flex-direction: column; justify-content: center; }}
h1 {{ font-weight: 700; font-size: {unit * 6.6}px; line-height: 1.1; letter-spacing: -0.03em; margin: 0; white-space: nowrap; }}
p {{ font-weight: 400; font-size: {unit * 3.5}px; line-height: 1.3; color: {ink2}; margin: {unit * 1.6}px 0 0; white-space: nowrap; }}
div {{ filter: {outline}; }}
img {{ display: block; width: 100%; border-radius: {radius}px {radius}px 0 0; }}
</style></head><body><header><h1>{markup.escape(slide["caption"])}</h1>{sub}</header><div><img src="{image.as_uri()}"></div></body></html>"""


def main():
    spec = pathlib.Path(sys.argv[1]).resolve()
    out = pathlib.Path(sys.argv[2]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for slide in json.loads(spec.read_text()):
            w, h = slide["size"]
            html = pathlib.Path(tmp) / f'{slide["name"]}.html'
            html.write_text(page(slide, spec.parent))
            png = out / f'{slide["name"]}.png'
            png.unlink(missing_ok=True)
            for attempt in range(3):  # headless Chrome now and then hangs after the shot; try again
                try:
                    subprocess.run([CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--force-device-scale-factor=1",
                                    "--allow-file-access-from-files", f"--user-data-dir={tmp}/chrome-{slide['name']}", f"--window-size={w},{h}", f"--screenshot={png}", html.as_uri()],
                                   capture_output=True, timeout=60)
                    break
                except subprocess.TimeoutExpired:
                    continue
            # Headless Chrome can exit 2 at shutdown after writing the shot; the file is the result.
            if not png.exists() or png.stat().st_size == 0:
                sys.exit(f"no screenshot for {slide['name']}")
            print(png)


if __name__ == "__main__":
    main()
