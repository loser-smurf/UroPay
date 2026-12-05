#!/usr/bin/env bash
# Downloads and verifies what the wake word «Уро» needs (ADR 0017). Idempotent.
#
#   target/vosk/lib/libvosk.dylib    Vosk 0.3.42 for macOS (x86_64 + arm64), install name
#                                    rewritten to @rpath/libvosk.dylib
#   ~/Library/Application Support/UroPay/models/vosk-model-small-ru-0.22
#                                    small Russian model, 45 MB on disk: the wake word and
#                                    Russian commands (ADR 0026)
#   ~/Library/Application Support/UroPay/models/vosk-model-small-en-us-0.15
#                                    small English model, 40 MB: English commands (ADR 0027)
#
# Every archive is pinned by SHA-256; a mismatch stops the script and nothing is installed.
# Prints the library folder on stdout (for VOSK_LIB_DIR); everything else goes to stderr.
set -euo pipefail
cd "$(dirname "$0")/.."

LIB_URL="https://github.com/alphacep/vosk-api/releases/download/v0.3.42/vosk-osx-0.3.42.zip"
LIB_SHA="65395f196c9d0583d79949142b25560acaf9c295f36284e18433097f3adb0ea1"
# name sha256, one model per line; each comes from https://alphacephei.com/vosk/models/
MODELS_PINNED="vosk-model-small-ru-0.22 961d5ff98a17f4aa6de69864d0aa71fa5bac682301d2b5d17a3f24c5c99a46d4
vosk-model-small-en-us-0.15 30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498"

LIB_DIR="$PWD/target/vosk/lib"
MODELS="$HOME/Library/Application Support/UroPay/models"

log() { echo "fetch_vosk: $*" >&2; }
fail() {
    log "$*"
    exit 1
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fetch() { # url sha256 destination
    log "downloading $1"
    curl --fail --location --silent --show-error --output "$3" "$1"
    local actual
    actual="$(shasum -a 256 "$3" | awk '{ print $1 }')"
    [[ "$actual" == "$2" ]] || fail "checksum mismatch for $1: expected $2, got $actual"
}

# --- library -------------------------------------------------------------------------------
if [[ ! -f "$LIB_DIR/libvosk.dylib" ]]; then
    fetch "$LIB_URL" "$LIB_SHA" "$WORK/lib.zip"
    mkdir -p "$WORK/lib"
    unzip -q "$WORK/lib.zip" -d "$WORK/lib"
    dylib="$(find "$WORK/lib" -name libvosk.dylib -type f | head -n 1)"
    [[ -n "$dylib" ]] || fail "libvosk.dylib is not in the archive"
    mkdir -p "$LIB_DIR"
    cp "$dylib" "$LIB_DIR/libvosk.dylib"
    # The archive ships the bare install name "libvosk.dylib"; @rpath lets the listener find
    # it next to itself (cargo builds) and in Contents/Frameworks (UroPay.app).
    install_name_tool -id @rpath/libvosk.dylib "$LIB_DIR/libvosk.dylib"
    codesign --force --sign - "$LIB_DIR/libvosk.dylib" 2>/dev/null
    log "library ready: $LIB_DIR/libvosk.dylib"
fi

# --- models --------------------------------------------------------------------------------
while read -r MODEL_NAME MODEL_SHA; do
    [[ -d "$MODELS/$MODEL_NAME/am" ]] && continue
    fetch "https://alphacephei.com/vosk/models/$MODEL_NAME.zip" "$MODEL_SHA" "$WORK/model.zip"
    rm -rf "$WORK/model"
    mkdir -p "$WORK/model"
    unzip -q "$WORK/model.zip" -d "$WORK/model"
    [[ -d "$WORK/model/$MODEL_NAME/am" ]] || fail "unexpected model archive layout"
    mkdir -p "$MODELS"
    chmod 700 "$HOME/Library/Application Support/UroPay" 2>/dev/null || true
    rm -rf "${MODELS:?}/$MODEL_NAME"
    mv "$WORK/model/$MODEL_NAME" "$MODELS/$MODEL_NAME"
    log "model ready: $MODELS/$MODEL_NAME"
done <<<"$MODELS_PINNED"

echo "$LIB_DIR"
