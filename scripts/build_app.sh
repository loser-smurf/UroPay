#!/usr/bin/env bash
# Builds and signs target/UroPay.app (ADR 0016).
#
# Why: Keychain items with Touch ID access control live in the data-protection keychain, and
# macOS lets only a binary signed with a team identity and a provisioning profile use it.
# An ad-hoc `cargo build` gets errSecMissingEntitlement (-34018).
#
# Needs, once: an "Apple Development" certificate in the login keychain and a macOS
# development provisioning profile for the App ID $BUNDLE_ID (or a wildcard App ID) that
# includes this Mac. Xcode makes both: new macOS App with this bundle identifier, Signing →
# "Automatically manage signing", your team, build once.
#
# Environment (all optional):
#   BUNDLE_ID  bundle identifier            (default com.uropay.app)
#   IDENTITY   codesign identity (SHA-1)    (default: the one the profile was issued for)
#   PROFILE    path to .provisionprofile    (default: searched in the usual folders)
#   NO_WAKE=1  build without the wake word «Уро» (no Vosk download, no libvosk in the bundle)
#
# Nothing here reads or prints a key. The script signs; it does not install or launch.
set -euo pipefail
cd "$(dirname "$0")/.."

BUNDLE_ID="${BUNDLE_ID:-com.uropay.app}"
APP="target/UroPay.app"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fail() {
    echo "build_app: $*" >&2
    exit 1
}

# --- 1. Provisioning profile --------------------------------------------------------------
profile_field() { # profile-plist key-path
    /usr/libexec/PlistBuddy -c "Print :$2" "$1" 2>/dev/null
}

this_mac="$(system_profiler SPHardwareDataType | awk -F': ' '/Provisioning UDID/ { print $2 }')"

pick_profile() {
    local candidate decoded app_id team platform best=""
    for candidate in "$@"; do
        [[ -f "$candidate" ]] || continue
        decoded="$WORK/candidate.plist"
        security cms -D -i "$candidate" >"$decoded" 2>/dev/null || continue
        platform="$(profile_field "$decoded" "Platform:0" || true)"
        [[ "$platform" == "OSX" ]] || continue
        team="$(profile_field "$decoded" "TeamIdentifier:0" || true)"
        app_id="$(profile_field "$decoded" "Entitlements:com.apple.application-identifier" || true)"
        if [[ -n "$this_mac" ]] &&
            ! profile_field "$decoded" "ProvisionedDevices" | grep -q "$this_mac"; then
            continue
        fi
        if [[ "$app_id" == "$team.$BUNDLE_ID" ]]; then
            echo "$candidate"
            return 0
        fi
        if [[ "$app_id" == "$team.*" && -z "$best" ]]; then
            best="$candidate"
        fi
    done
    [[ -n "$best" ]] && echo "$best"
}

if [[ -z "${PROFILE:-}" ]]; then
    shopt -s nullglob
    PROFILE="$(pick_profile \
        "$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles/"*.provisionprofile \
        "$HOME/Library/MobileDevice/Provisioning Profiles/"*.provisionprofile || true)"
    shopt -u nullglob
fi
[[ -n "${PROFILE:-}" && -f "$PROFILE" ]] || fail "no macOS development provisioning profile for \
$BUNDLE_ID that includes this Mac. Create one in Xcode (new macOS App, bundle identifier \
$BUNDLE_ID, Signing: Automatically manage, build once) or pass PROFILE=/path/to/file."

security cms -D -i "$PROFILE" >"$WORK/profile.plist"
TEAM="$(profile_field "$WORK/profile.plist" "TeamIdentifier:0")"
[[ -n "$TEAM" ]] || fail "the profile has no team identifier"

# --- 2. Signing identity: a certificate the profile was issued for -------------------------
# Several teams may have an "Apple Development" certificate on this Mac; only one matches.
if [[ -z "${IDENTITY:-}" ]]; then
    available="$(security find-identity -v -p codesigning | awk '/"Apple Development/ { print $2 }')"
    index=0
    while cert="$(plutil -extract "DeveloperCertificates.$index" raw -o - "$WORK/profile.plist" 2>/dev/null)"; do
        hash="$(printf '%s' "$cert" | base64 -D | shasum -a 1 | awk '{ print toupper($1) }')"
        if grep -qx "$hash" <<<"$available"; then
            IDENTITY="$hash"
            break
        fi
        index=$((index + 1))
    done
fi
[[ -n "${IDENTITY:-}" ]] || fail "no signing certificate in the keychain matches the profile \
(team $TEAM); sign in to that team in Xcode → Settings → Accounts"

# --- 3. Build -----------------------------------------------------------------------------
# The listener links libvosk for the wake word (ADR 0017); fetch_vosk.sh pins it by SHA-256.
if [[ "${NO_WAKE:-}" == "1" ]]; then
    VOSK_LIB=""
    cargo build --release -q -p uropay -p voice-listener
else
    VOSK_LIB="$(./scripts/fetch_vosk.sh)"
    VOSK_LIB_DIR="$VOSK_LIB" cargo build --release -q -p uropay
    VOSK_LIB_DIR="$VOSK_LIB" cargo build --release -q -p voice-listener --features wake
fi

# Apple's on-device speech recognizer, as a small Swift helper (ADR 0030): Rust needs no
# `unsafe` for the Speech framework. Without swiftc the app falls back to Vosk alone.
SPEECH_HELPER=""
if command -v swiftc >/dev/null; then
    swiftc -O apps/uropay-speech/main.swift -o "$WORK/uropay-speech"
    SPEECH_HELPER="$WORK/uropay-speech"
else
    echo "build_app: no swiftc; commands are recognized by Vosk only" >&2
fi

# --- 4. Bundle ----------------------------------------------------------------------------
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/uropay target/release/voice-listener "$APP/Contents/MacOS/"
[[ -n "$SPEECH_HELPER" ]] && cp "$SPEECH_HELPER" "$APP/Contents/MacOS/uropay-speech"
cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
if [[ -n "$VOSK_LIB" ]]; then
    mkdir -p "$APP/Contents/Frameworks"
    cp "$VOSK_LIB/libvosk.dylib" "$APP/Contents/Frameworks/"
fi

cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
    <key>CFBundleName</key><string>UroPay</string>
    <key>CFBundleDisplayName</key><string>UroPay</string>
    <key>CFBundleExecutable</key><string>uropay</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSUIElement</key><true/>
    <key>NSAppleEventsUsageDescription</key>
    <string>UroPay reads names, notes and URLs from Contacts when you press Import, to find wallet addresses and .eth names.</string>
    <key>NSContactsUsageDescription</key>
    <string>UroPay reads names, notes and URLs from Contacts when you press Import, to find wallet addresses and .eth names.</string>
    <key>NSSpeechRecognitionUsageDescription</key>
    <string>UroPay turns your spoken command into text on this Mac only (on-device recognition). The audio is not saved and not sent anywhere.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>UroPay listens for “Uro” on this Mac and then records one spoken command. Audio is not saved; only the command after “Uro” is sent for recognition.</string>
</dict>
</plist>
PLIST

# --- 5. Entitlements: only what the profile grants ------------------------------------------
ENTITLEMENTS="$WORK/uropay.entitlements"
cat >"$ENTITLEMENTS" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.application-identifier</key><string>$TEAM.$BUNDLE_ID</string>
    <key>com.apple.developer.team-identifier</key><string>$TEAM</string>
</dict>
</plist>
PLIST
if profile_field "$WORK/profile.plist" "Entitlements:keychain-access-groups" >/dev/null; then
    /usr/libexec/PlistBuddy \
        -c "Add :keychain-access-groups array" \
        -c "Add :keychain-access-groups:0 string $TEAM.$BUNDLE_ID" \
        "$ENTITLEMENTS"
fi

# --- 6. Sign: nested code first, then the bundle -------------------------------------------
if [[ -f "$APP/Contents/Frameworks/libvosk.dylib" ]]; then
    codesign --force --timestamp=none --sign "$IDENTITY" "$APP/Contents/Frameworks/libvosk.dylib"
fi
codesign --force --timestamp=none --sign "$IDENTITY" "$APP/Contents/MacOS/voice-listener"
if [[ -f "$APP/Contents/MacOS/uropay-speech" ]]; then
    codesign --force --timestamp=none --sign "$IDENTITY" "$APP/Contents/MacOS/uropay-speech"
fi
codesign --force --timestamp=none --sign "$IDENTITY" --entitlements "$ENTITLEMENTS" "$APP"
codesign --verify --deep --strict "$APP"

echo "Signed $APP (team $TEAM, bundle $BUNDLE_ID)."
echo "Entitlements:"
codesign -d --entitlements - --xml "$APP" 2>/dev/null | plutil -p - || true
echo
echo "Start:  open $APP"
echo "CLI with the same Keychain access: $APP/Contents/MacOS/uropay <command>"
