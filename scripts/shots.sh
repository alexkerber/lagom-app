#!/bin/sh
# Before/after screenshot sheets for demo screens. All generated files stay under target/shots
# (or --out for the sheets); the base checkout is a temporary git worktree under target/.
set -u
usage() {
    printf 'Usage: %s [--base <git ref, default origin/main>] [--out <dir>] [--review] <screen>...\n' "$0" >&2
    printf 'macOS only. Captures each LAGOM_SCREEN in light and dark with the base and the current\n' >&2
    printf 'checkout, and writes one PNG sheet per screen (default dir target/shots/sheets).\n' >&2
    printf -- '--review asks Gemini (agy, read-only) to review the sheets into <dir>/review.md.\n' >&2
    exit 2
}
cd "$(dirname "$0")/.." || exit 1
root=$PWD
base=origin/main
sheets=target/shots/sheets
review=0
while [ $# -gt 0 ]; do
    case "$1" in
        --base) [ $# -ge 2 ] || usage; base=$2; shift 2 ;;
        --out) [ $# -ge 2 ] || usage; sheets=$2; shift 2 ;;
        --review) review=1; shift ;;
        -h|--help|-*) usage ;;
        *) break ;;
    esac
done
[ $# -gt 0 ] || usage
# Screen names become file names, so keep them to the LAGOM_SCREEN alphabet.
for screen do
    case "$screen" in *[!a-z0-9-]*|-*) echo "Not a screen name: $screen" >&2; exit 2 ;; esac
done
if [ "$(uname -s)" != Darwin ]; then
    echo 'shots.sh needs macOS (screencapture and CoreGraphics).' >&2
    exit 1
fi
out=$root/target/shots
mkdir -p "$out/bin" "$out/base" "$sheets" || exit 1
base_sha=$(git rev-parse --verify --quiet "$base^{commit}") || { echo "Unknown git ref: $base" >&2; exit 1; }
head_sha=$(git rev-parse HEAD) || exit 1
base_short=$(git rev-parse --short "$base_sha")
head_label=$(git rev-parse --short "$head_sha")
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then head_label="$head_label+changes"; fi

wt=
lock=
pid=
raw=
status=0
own_child() {
    kill -0 "$pid" 2>/dev/null &&
        [ "$(ps -o ppid= -p "$pid" | tr -d ' ')" = "$$" ]
}
stop_app() {
    if [ -n "$pid" ]; then
        if own_child; then kill "$pid" 2>/dev/null || :; fi
        wait "$pid" 2>/dev/null || :
        pid=
    fi
}
cleanup() {
    stop_app
    if [ -n "$wt" ]; then git worktree remove --force "$wt" >/dev/null 2>&1 || :; fi
    if [ -n "$lock" ]; then rmdir "$lock" 2>/dev/null || :; fi
    # Keep the raw captures and their logs only when something failed.
    if [ -n "$raw" ] && [ "$status" = 0 ]; then rm -rf "$raw"; fi
}
trap cleanup 0
interrupted=0
launching=0
trap 'interrupted=129; [ "$launching" = 1 ] || exit "$interrupted"' HUP
trap 'interrupted=130; [ "$launching" = 1 ] || exit "$interrupted"' INT
trap 'interrupted=143; [ "$launching" = 1 ] || exit "$interrupted"' TERM

# Swift helpers: recompile only when the source is newer than the binary.
for tool in window-id shots-sheet; do
    if [ ! "$out/bin/$tool" -nt "scripts/$tool.swift" ]; then
        swiftc -O -o "$out/bin/$tool" "scripts/$tool.swift" >"$out/swift.log" 2>&1 ||
            { echo "Swift compile failed; see $out/swift.log" >&2; exit 1; }
    fi
done

# The base binary is cached by commit, so repeat runs against the same base skip the build.
base_bin=$out/base/$base_sha/lagom
if [ ! -x "$base_bin" ]; then
    # One base build at a time: the worktree path is fixed so cargo reuses its artifacts.
    mkdir "$out/base.lock" 2>/dev/null || { echo "Another shots.sh is building a base; remove $out/base.lock if not." >&2; exit 1; }
    lock=$out/base.lock
    # A killed run can leave its checkout registered; remove it through git only.
    git worktree remove --force "$out/base-src" >/dev/null 2>&1 || :
    if [ -e "$out/base-src" ]; then echo "Remove $out/base-src, then run again." >&2; exit 1; fi
    echo "Building base $base ($base_short)…"
    git worktree add --quiet --detach "$out/base-src" "$base_sha" || exit 1
    wt=$out/base-src
    (cd "$wt" && CARGO_TARGET_DIR="$out/base-target" "${CARGO:-cargo}" build --release -p lagom) >"$out/base-build.log" 2>&1 ||
        { echo "Base build failed; see $out/base-build.log" >&2; exit 1; }
    # Rename into place, so an interrupted copy never looks like a cached binary.
    mkdir -p "$out/base/$base_sha" && cp "$out/base-target/release/lagom" "$base_bin.tmp" &&
        mv "$base_bin.tmp" "$base_bin" || exit 1
    git worktree remove --force "$wt" >/dev/null 2>&1 || :
    wt=
    rmdir "$lock"; lock=
fi
echo "Building current checkout ($head_label)…"
CARGO_TARGET_DIR="$root/target" "${CARGO:-cargo}" build --release -p lagom >"$out/head-build.log" 2>&1 ||
    { echo "Build failed; see $out/head-build.log" >&2; exit 1; }
head_bin=$root/target/release/lagom

# A failed capture leaves no PNG, so the sheet shows an empty cell, and the script exits 1.
capture() { # <binary> <screen> <theme> <png>
    rm -f "$4"
    launching=1
    LAGOM_DEMO=1 LAGOM_SCREEN="$2" LAGOM_THEME="$3" "$1" >"$4.log" 2>&1 &
    pid=$!
    launching=0
    if [ "$interrupted" != 0 ]; then exit "$interrupted"; fi
    if window=$("$out/bin/window-id" "$pid"); then
        sleep 2
        kill -0 "$pid" 2>/dev/null && screencapture -x -o -l "$window" "$4" >>"$4.log" 2>&1 || rm -f "$4"
    fi
    stop_app
    [ -s "$4" ] || { rm -f "$4"; echo "Capture failed: $2 $3; see $4.log" >&2; status=1; }
}

# One raw directory per run, so parallel runs never mix captures.
raw=$(mktemp -d "$out/raw.XXXXXX") || exit 1
for screen do
    for theme in light dark; do
        capture "$base_bin" "$screen" "$theme" "$raw/before-$screen-$theme.png"
        capture "$head_bin" "$screen" "$theme" "$raw/after-$screen-$theme.png"
    done
    sheet=$sheets/$screen.png
    if "$out/bin/shots-sheet" "$sheet" "$screen" "before: $base $base_short" "after: $head_label" \
        "$raw/before-$screen-light.png" "$raw/after-$screen-light.png" \
        "$raw/before-$screen-dark.png" "$raw/after-$screen-dark.png" && [ -s "$sheet" ]; then
        echo "$sheet"
    else
        echo "Sheet failed: $screen" >&2
        status=1
    fi
done

if [ "$review" = 1 ]; then
    if ! command -v agy >/dev/null 2>&1; then
        echo 'Review skipped: agy (Gemini CLI) is not installed.' >&2
    else
        dir=$(cd "$sheets" && pwd) || exit 1
        files=
        for screen do files="$files $dir/$screen.png"; done
        echo "Reviewing sheets with agy…"
        # Headless agy auto-denies shell commands, so the prompt asks for its file view tool only.
        if agy -p "Read-only visual review of the lagom mail app screenshot sheets:$files. \
Open each image with your file view tool; do not run shell commands. \
Each sheet shows before (left column) and after (right column), light theme (top row) and dark theme (bottom row). \
Brand rules (DESIGN_PROMPT.md): flat colour, hard edges, small radii, no gradients, glass or shadows, one accent colour, short literal copy. \
List concrete problems in the after column only. For each, give the screen, the theme, the place on screen and a fix. \
If you find nothing, say: nothing found. Do not edit any file." \
            --add-dir "$dir" --mode plan --print-timeout 300s </dev/null >"$sheets/review.md" 2>"$out/review.log" &&
            [ -s "$sheets/review.md" ]; then
            echo "$sheets/review.md"
        else
            echo "Review failed; see $out/review.log" >&2
            status=1
        fi
    fi
fi
exit "$status"
