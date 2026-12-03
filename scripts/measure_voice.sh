#!/usr/bin/env bash
# Measures the local voice path only: startup, silence timeout, listener CPU/RAM.
# Recognition and execution latency need a Gemini key and a funded wallet: this script
# prints "not measured" for them instead of inventing numbers.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -q -p uropay -p voice-listener

echo "== startup: voice-listener --list-devices =="
/usr/bin/time -p ./target/debug/voice-listener --list-devices >/dev/null 2>/tmp/measure_time.txt || true
grep -E "real|user|sys" /tmp/measure_time.txt

echo "== silence timeout: one command, no speech (3 s budget) =="
# stdin stays open so the app sends `start` itself, then the listener hits its 3 s timeout.
(
  sleep 8 | /usr/bin/time -p ./target/debug/uropay voice --record-only >/tmp/measure_voice.out 2>/tmp/measure_voice_err.txt
) &
runner=$!
peak_rss=0
peak_cpu=0
samples=0
while kill -0 "$runner" 2>/dev/null; do
  line=$(ps -axo rss=,pcpu=,comm= | awk '$3 ~ /voice-listener$/ {print $1, $2}' | head -1)
  if [ -n "${line:-}" ]; then
    set -- $line
    [ "$1" -gt "$peak_rss" ] && peak_rss=$1
    # pcpu can be fractional; compare with awk
    peak_cpu=$(awk -v a="$peak_cpu" -v b="$2" 'BEGIN {print (b>a)?b:a}')
    samples=$((samples+1))
  fi
  sleep 0.2
done
wait "$runner" || true

echo "listener peak RSS: ${peak_rss} KiB (${samples} samples)"
echo "listener peak CPU: ${peak_cpu} %"
grep -E "real|user|sys" /tmp/measure_voice_err.txt || true
echo "app output:"
cat /tmp/measure_voice.out
echo
echo "recognition latency (Gemini): not measured — needs a key in the Keychain"
echo "execution latency (Sepolia):  not measured — needs a funded wallet and Touch ID"
