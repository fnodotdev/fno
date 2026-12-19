#!/usr/bin/env bash
# run.sh: regenerate one or all twelve asciinema casts from one command.
#
#   docs/recording/run.sh                  all lessons, in file order
#   docs/recording/run.sh L10              one lesson, by tag
#   docs/recording/run.sh L01 L15          several
#
# Each lesson records itself headless against the throwaway demo world it
# builds (lib/demo-env.sh): its own state root, its own graph, demo-
# prefixed ids, no live-system fact. The cast lands in casts/<lesson>.cast,
# gitignored: casts are generated artifacts the runner regenerates, never
# checked in.
#
# Requires asciinema 3.x (brew install asciinema). No other dependency:
# python3 and git ship with the system.
set -euo pipefail

RECORDING_DIR="$(cd "$(dirname "$0")" && pwd -P)"
LESSONS_DIR="$RECORDING_DIR/lessons"
CASTS_DIR="$RECORDING_DIR/casts"
# A wide, short canvas: enough columns that JSON output never wraps.
SIZE=100x32
IDLE_CAP=1.5

command -v asciinema >/dev/null 2>&1 || {
  echo "run.sh: asciinema is not on PATH. Install it (brew install asciinema) and retry." >&2
  exit 1
}

lessons=()
if [ "$#" -gt 0 ]; then
  for want in "$@"; do
    matched=""
    for f in "$LESSONS_DIR"/L*.sh; do
      [ -e "$f" ] || continue
      base="$(basename "$f" .sh)"
      case "$base" in
        "$want"|"$want"-*)
          lessons+=("$f")
          matched=1
          break
          ;;
      esac
    done
    if [ -z "$matched" ]; then
      echo "run.sh: no lesson matches '$want'. Lessons:" >&2
      ls "$LESSONS_DIR"/L*.sh 2>/dev/null | xargs -n1 basename >&2 || true
      exit 2
    fi
  done
else
  for f in "$LESSONS_DIR"/L*.sh; do
    [ -e "$f" ] && lessons+=("$f")
  done
fi

if [ "${#lessons[@]}" -eq 0 ]; then
  echo "run.sh: no lessons under $LESSONS_DIR" >&2
  exit 2
fi

mkdir -p "$CASTS_DIR"

# The title line each lesson carries under the shebang: `# title: ...`.
lesson_title() {
  sed -n '2s/^# title: //p' "$1"
}

# One cast, with a verdict line per lesson: tag, seconds, events, bytes.
rec_one() {
  local f="$1"
  local base title out
  base="$(basename "$f" .sh)"
  title="$(lesson_title "$f")"
  [ -n "$title" ] || title="$base"
  out="$CASTS_DIR/$base.cast"
  echo "== $base"
  # Relative script path: the cast header records the command, so an
  # absolute path would publish this machine's checkout path.
  if ! (cd "$RECORDING_DIR/../.." && asciinema rec --headless \
      --window-size "$SIZE" -i "$IDLE_CAP" --overwrite \
      -t "$title" -c "bash docs/recording/lessons/$(basename "$f")" "$out"); then
    rm -f "$out"
    echo "run.sh: $base recorded a failure; cast deleted" >&2
    return 1
  fi
  python3 - "$out" <<'PY'
import json, sys
path = sys.argv[1]
with open(path) as f:
    header = json.loads(f.readline())
    events = 0
    total = 0.0
    for line in f:
        row = json.loads(line)
        events += 1
        # asciicast v2/v3 event stamps are deltas from the previous event.
        total += float(row[0])
verdict = "ok" if events > 0 and header.get("version") else "EMPTY"
print(f"   {verdict}: {total:.1f}s, {events} events, {header['term']['cols']}x{header['term']['rows']}")
sys.exit(0 if verdict == "ok" else 1)
PY
}

rc=0
for f in "${lessons[@]}"; do
  rec_one "$f" || rc=1
done
echo "casts in $CASTS_DIR"
exit "$rc"
