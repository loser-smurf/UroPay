#!/usr/bin/env bash
# Measures how UroPay understands spoken commands, end to end through Gemini.
#
# Each phrase from scripts/eval/phrases.tsv is spoken by the macOS voice Milena into a
# 16 kHz WAV and sent through `uropay intent --audio … --understand-only`: the same prompt,
# schema, contact names and strict parser as a real command. Nothing is planned, signed or
# sent. The Gemini key is read by UroPay from the Keychain; it never appears here.
#
#   ./scripts/eval_intent.sh                  # all phrases
#   PHRASES=my.tsv ./scripts/eval_intent.sh   # another set
#   BIN=path/to/uropay ./scripts/eval_intent.sh
#   DELAY=1 ./scripts/eval_intent.sh          # shorter pause (paid tier)
#   MODEL=gemini-3.5-flash ./scripts/eval_intent.sh   # compare another model
set -euo pipefail

cd "$(dirname "$0")/.."
BIN="${BIN:-target/UroPay.app/Contents/MacOS/uropay}"
PHRASES="${PHRASES:-scripts/eval/phrases.tsv}"
VOICE="${VOICE:-Milena}"
# Pause between requests: the free Gemini tier allows only a few requests a minute.
DELAY="${DELAY:-5}"
# Gemini model to check; empty means the one UroPay is configured with.
MODEL="${MODEL:-}"

[[ -x "$BIN" ]] || { echo "no $BIN: run ./scripts/run.sh first" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

pass=0
total=0
while IFS=$'\t' read -r phrase expected || [[ -n "$phrase" ]]; do
    [[ -z "$phrase" || "$phrase" == \#* ]] && continue
    [[ $total -gt 0 ]] && sleep "$DELAY"
    total=$((total + 1))
    wav="$work/$total.wav"
    say -v "$VOICE" -o "$wav" --data-format=LEI16@16000 "$phrase"

    model_args=()
    [[ -n "$MODEL" ]] && model_args=(--model "$MODEL")
    if got="$(RUST_LOG=error "$BIN" intent --audio "$wav" --understand-only "${model_args[@]+"${model_args[@]}"}" 2>"$work/err")"; then
        :
    else
        got="error: $(grep -E '^uropay:' "$work/err" | tail -1 | sed 's/^uropay: //')"
    fi

    ok=0
    IFS='|' read -ra options <<<"$expected"
    for option in "${options[@]}"; do
        option="$(echo "$option" | xargs)"
        [[ "$got" == "$option" ]] && ok=1
    done
    if [[ $ok -eq 1 ]]; then
        pass=$((pass + 1))
        printf '  ok    %s\n' "$phrase"
    else
        printf '  FAIL  %s\n        expected: %s\n        got:      %s\n' "$phrase" "$expected" "$got"
    fi
done <"$PHRASES"

echo
echo "understood correctly: $pass of $total"
[[ $pass -eq $total ]]
