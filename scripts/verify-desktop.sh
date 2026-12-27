#!/bin/sh
# Runs the real desktop app against a local GreenMail server: temporary store, own keychain
# service, no real account. Stays up until it is stopped, then removes all of it.
# Needs macOS, Docker, sqlite3 and curl. See .claude/skills/verify/SKILL.md.
set -eu
cd "$(dirname "$0")/.."
out=$PWD/target/verify
bin=$PWD/target/debug/lagom
email=verify@lagom.test
unset LAGOM_DEMO LAGOM_TEST_ACCOUNT LAGOM_TOKEN
mkdir -p target
mkdir "$out" 2>/dev/null || { echo "Already running? Stop it, or remove $out." >&2; exit 1; }
data=
service=
box=
app=
cleanup() {
    trap '' HUP INT TERM
    if [ -n "$app" ]; then kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :; fi
    if [ -n "$box" ]; then docker stop "$box" >/dev/null 2>&1 || echo "Could not stop container $box" >&2; fi
    if [ -n "$data" ]; then
        while security delete-generic-password -s "$service" >/dev/null 2>&1; do :; done
        rm -rf "$data"
    fi
    rm -rf "$out"
}
trap cleanup 0
trap 'exit 130' HUP INT TERM

"${CARGO:-cargo}" build -q -p lagom
# A short path: a Unix socket path has a limit of 104 bytes.
data=$(mktemp -d /tmp/lagom-verify.XXXXXX)
data=$(cd "$data" && pwd -P)
# This run's own keychain service.
service=${data##*/}
db=$data/lagom.sqlite3
box=$(docker run -d --rm -p 127.0.0.1::3143 -p 127.0.0.1::3025 \
    -e 'GREENMAIL_OPTS=-Dgreenmail.setup.test.all -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.auth.disabled' \
    greenmail/standalone:2.1.2)
imap=$(docker port "$box" 3143)
smtp=$(docker port "$box" 3025)

# Waits until the command prints something: wait_for <what> <command...>
wait_for() {
    what=$1
    shift
    for _ in $(seq 60); do
        if [ -n "$("$@" 2>/dev/null)" ]; then return; fi
        sleep 0.5
    done
    echo "No $what after 30 seconds. App log:" >&2
    cat "$out/app.log" >&2 || :
    exit 1
}
start_app() { # [test account]
    # LAGOM_SCREEN keeps the window behind the person's work.
    env LAGOM_DATA_DIR="$data" LAGOM_KEYCHAIN_SERVICE="$service" LAGOM_SCREEN=inbox ${1:+LAGOM_TEST_ACCOUNT="$1"} \
        "$bin" >>"$out/app.log" 2>&1 &
    app=$!
}
# `mail <subject> [file]` delivers a message; the file holds headers after Subject, a blank line and a body.
cat >"$out/mail" <<EOF
#!/bin/sh
{ printf 'From: Ada <ada@lagom.test>\r\nTo: $email\r\nMessage-ID: <%s.%s@lagom.test>\r\nSubject: %s\r\n' "\$(date +%s)" "\$\$" "\$1"
  if [ -n "\${2:-}" ]; then cat "\$2"; else printf '\r\nHello\r\n'; fi; } |
    curl -sS --mail-from ada@lagom.test --mail-rcpt $email -T - smtp://$smtp
EOF
# `server <folder> <IMAP command>`: what the server holds, without the app.
cat >"$out/server" <<EOF
#!/bin/sh
curl -sS --user $email:test "imap://$imap/\$1" -X "\$2"
EOF
chmod +x "$out/mail" "$out/server"
wait_for 'mail server' curl -sS --user "$email:test" "imap://$imap"
"$out/mail" 'First message'

# First start: the app makes the store. Never open the store with sqlite3 while the app runs.
start_app
wait_for 'store' ls "$data/desktop.lock"
kill "$app"
wait "$app" 2>/dev/null || :

# The CLI identity that Settings > AI Agents makes. Full access and no approval click: this store only.
token=lgm_00000001_$(openssl rand -base64 32 | tr "+/" "-_" | tr -d "=\n")
sqlite3 "$db" "PRAGMA foreign_keys=ON;
    INSERT INTO agents(id,kind,name,host,remote,created) VALUES('000000000001','developer','verify','local',0,unixepoch());
    INSERT INTO agent_tokens(id,agent,hash,level,created) VALUES('00000001','000000000001',x'$(printf %s "$token" | shasum -a 256 | cut -d' ' -f1)',3,unixepoch());
    UPDATE agent_access SET level=3;
    INSERT INTO agent_access VALUES('','mail','',3),('','calendar','',3);
    UPDATE agent_settings SET value='1' WHERE key='enabled';
    UPDATE agent_settings SET value='0' WHERE key='confirm';"
cat >"$out/lagom" <<EOF
#!/bin/sh
LAGOM_DATA_DIR='$data' LAGOM_TOKEN='$token' exec "\$(dirname "\$0")/../debug/lagom" "\$@"
EOF
chmod 700 "$out/lagom"
start_app "$email|test|$imap|$smtp|plain"
first() { "$out/lagom" emails | grep 'First message'; }
wait_for 'synced message' first
echo "Ready. Store: $db"
echo 'target/verify/lagom <command>, target/verify/mail <subject> [file], target/verify/server <folder> <IMAP command>'
wait "$app"
echo 'lagom stopped.' >&2
exit 1
