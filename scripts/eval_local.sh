#!/usr/bin/env bash
# Measures speech-to-text of money commands on this Mac, without Gemini (ADR 0031).
#
# Each phrase is spoken by a macOS voice into a 16 kHz WAV and recognized by the signed
# bundle (`uropay intent --audio … --local-only`): Apple's on-device text and Vosk's
# independent reading, both normalized as they would go to Gemini. scripts/eval_local.py then
# checks the amount in both readings and the recipient's name. Nothing is planned or sent.
#
#   ./scripts/eval_local.sh scripts/eval/money_ru.tsv
#   VOICE=Daniel ./scripts/eval_local.sh scripts/eval/money_en.tsv
#   RATE=230 ./scripts/eval_local.sh scripts/eval/money_ru.tsv   # faster speech
set -euo pipefail

cd "$(dirname "$0")/.."
PHRASES="${1:-scripts/eval/money_ru.tsv}"
VOICE="${VOICE:-Milena}"
RATE="${RATE:-}"
APP="${APP:-target/UroPay.app}"

[[ -x "$APP/Contents/MacOS/uropay" ]] || { echo "no $APP: run ./scripts/build_app.sh" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

rate_args=()
[[ -n "$RATE" ]] && rate_args=(-r "$RATE")
results="$work/results.tsv"
: >"$results"
total=0
while IFS=$'\t' read -r phrase expected || [[ -n "$phrase" ]]; do
    [[ -z "$phrase" || "$phrase" == \#* ]] && continue
    total=$((total + 1))
    wav="$work/$total.wav"
    # `say` sometimes hangs on a phrase: give it 30 s, then skip the phrase.
    say -v "$VOICE" "${rate_args[@]+"${rate_args[@]}"}" -o "$wav" --data-format=LEI16@16000 "$phrase" &
    speaker=$!
    for _ in $(seq 300); do kill -0 "$speaker" 2>/dev/null || break; sleep 0.1; done
    if kill -0 "$speaker" 2>/dev/null || ! wait "$speaker" || [[ ! -s "$wav" ]]; then
        kill "$speaker" 2>/dev/null || true
        printf '%s\t%s\t%s\n' "$phrase" "$expected" "" >>"$results"
        continue
    fi
    : >"$work/out"
    # Through LaunchServices, so macOS lets UroPay use Apple's recognizer (ADR 0030).
    RUST_LOG=error open -W -n --stdout "$work/out" --stderr "$work/err" "$APP" \
        --args intent --audio "$wav" --local-only
    printf '%s\t%s\t%s\n' "$phrase" "$expected" "$(tail -1 "$work/out")" >>"$results"
done <"$PHRASES"

echo "voice $VOICE${RATE:+, rate $RATE}, $total phrases"
python3 -I scripts/eval_local.py "$results"
