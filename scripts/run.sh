#!/usr/bin/env bash
# One command to build, sign and start UroPay.
#
#   ./scripts/run.sh            build + sign target/UroPay.app, restart the menu-bar item
#   ./scripts/run.sh app        build + sign, then the voice agent in this terminal
#                               (listen → card → "yes" → Touch ID → send)
#   ./scripts/run.sh <command>  build + sign, then any `uropay <command>` from the bundle
#
# Always runs the signed bundle binary: an unsigned `cargo run` cannot reach the
# data-protection keychain (errSecMissingEntitlement, -34018; ADR 0016).
#
# The first run also downloads Vosk and its small Russian model (~50 MB, pinned by SHA-256)
# for the wake word «Уро» (scripts/fetch_vosk.sh, ADR 0017).
#
# Environment: NO_BUILD=1 skips the build when target/UroPay.app already exists.
# Everything build_app.sh accepts (BUNDLE_ID, IDENTITY, PROFILE, NO_WAKE) is passed through.
#
# Nothing here reads or prints a key.
set -euo pipefail
cd "$(dirname "$0")/.."

APP="$PWD/target/UroPay.app"
BIN="$APP/Contents/MacOS/uropay"

fail() {
    echo "run: $*" >&2
    exit 1
}

[[ "$(uname -s)" == "Darwin" ]] || fail "UroPay runs on macOS only"
command -v cargo >/dev/null || fail "cargo not found; install Rust from https://rustup.rs"

# --- 1. Build and sign ---------------------------------------------------------------------
if [[ "${NO_BUILD:-}" == "1" && -x "$BIN" ]]; then
    echo "run: NO_BUILD=1, using the existing $APP"
else
    echo "run: building and signing UroPay.app…"
    ./scripts/build_app.sh >/dev/null 2> >(grep -v "replacing existing signature" >&2)
fi
[[ -x "$BIN" ]] || fail "$BIN is missing after the build"

# --- 2. A command: run it from the bundle in this terminal -----------------------------------
if [[ $# -gt 0 ]]; then
    exec "$BIN" "$@"
fi

# --- 3. No command: restart the menu-bar item ----------------------------------------------
# One instance per user (flock on menubar.lock): an old instance would keep the lock and the
# new build would exit at once. Stop every process started from this bundle first.
if pgrep -f "$APP/Contents/MacOS/" >/dev/null; then
    echo "run: stopping the running UroPay…"
    pkill -TERM -f "$APP/Contents/MacOS/" || true
    for _ in $(seq 1 50); do
        pgrep -f "$APP/Contents/MacOS/" >/dev/null || break
        sleep 0.1
    done
    pkill -KILL -f "$APP/Contents/MacOS/" 2>/dev/null || true
fi

open "$APP"
for _ in $(seq 1 50); do
    pgrep -f "$BIN" >/dev/null && break
    sleep 0.1
done
pgrep -f "$BIN" >/dev/null || fail "UroPay did not start; see Console.app, process uropay"

echo
echo "UroPay is in the menu bar (the “U” icon next to the input-source indicator)."
echo
"$BIN" settings 2>/dev/null || true
cat <<'TEXT'

Voice:
  • Say “Уро” (the model hears it as «ура»), wait for the «Слушаю» panel, then say
    the command: «переведи виталику 10 долларов». The panel shows the card; Confirm →
    Touch ID → sent. The menu item “Слушать «Уро»” turns the microphone off.
  • macOS shows the orange microphone dot while UroPay listens for “Уро”.

Next:
  • Keys and microphone: click the “U” icon → “Настройки и ключи…”.
    Put the Gemini key and the wallet there; “Тест микрофона” and “Распознать команду”
    check the voice path (say “переведи виталику 10 долларов”).
  • Voice payments with the card and Touch ID:   ./scripts/run.sh app
  • Fast restart without a rebuild:              NO_BUILD=1 ./scripts/run.sh
TEXT
