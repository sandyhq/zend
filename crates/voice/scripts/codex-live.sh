#!/usr/bin/env bash
# Live check of the Codex transcription client: two real requests to chatgpt.com
# with the Codex login on THIS host. Run on the build server from the checkout
# root (the login lives there):
#
#   CHECKOUT=zend-voice-g1 infra/dev/on-server.sh --host crates/voice/scripts/codex-live.sh
#
# 1. builds the example in the build container and copies the binary out
#    (the container has no login and the host has no toolchain);
# 2. transcribes tests/fixtures/speech-20s.wav: exit 0 only when the text holds
#    at least 3 of the words the fixtures README lists for that clip;
# 3. runs it again with --bad-token and requires the outcome Unauthorized.
set -euo pipefail
cd "$(dirname "$0")/../../.."
fixtures=crates/voice/tests/fixtures
bin=target/codex_transcribe

infra/dev/run.sh cargo build -p zend-voice --example codex_transcribe
mkdir -p target
infra/dev/run.sh cp /opt/target/debug/examples/codex_transcribe /src/target/

# Expected words: the README row of speech-20s.wav, last column.
words="$(sed -n 's/^| `speech-20s.wav` | 20 s | \(.*\) |$/\1/p' "$fixtures/README.md" | tr ',' '\n' | tr -d ' ')"
[ -n "$words" ] || { echo "codex-live: no expected words in $fixtures/README.md" >&2; exit 2; }

echo "== good token"
good="$("$bin" "$fixtures/speech-20s.wav")" && rc=0 || rc=$?
echo "$good"
[ "$rc" = 0 ] || { echo "codex-live: FAIL: transcription failed (exit $rc)" >&2; exit 1; }
text="$(printf '%s\n' "$good" | sed -n 's/^text: //p' | tr '[:upper:]' '[:lower:]')"
found=0
for w in $words; do
  case "$text" in *"$w"*) found=$((found + 1));; *) echo "codex-live: missing word: $w";; esac
done
echo "codex-live: $found of $(printf '%s\n' "$words" | wc -l) expected words found"
[ "$found" -ge 3 ] || { echo "codex-live: FAIL: fewer than 3 expected words" >&2; exit 1; }

echo "== bad token"
bad="$("$bin" "$fixtures/speech-20s.wav" --bad-token)" && rc=0 || rc=$?
echo "$bad"
printf '%s\n' "$bad" | grep -qx 'outcome: Unauthorized' \
  || { echo "codex-live: FAIL: --bad-token did not give Unauthorized" >&2; exit 1; }
echo "codex-live: OK"
