#!/usr/bin/env bash
# tests/ci/test_check_merge_result.sh
#
# scripts/ci/check-merge-result.sh on the merge of two heads that are each
# clean: a name one side deletes and the other still uses is red and named, a
# textual conflict is red, and a clean merge is ok. With a memory, heads that
# change nothing a step reads share one run, and the answer reads the same.
# Needs ruff, or uvx for it.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 1

script="$(pwd)/scripts/ci/check-merge-result.sh"
work="$(mktemp -d)"
side="$(mktemp -d)"
trap 'rm -rf "$work" "$side"' EXIT
memory=()
g() { git -C "$work" "$@"; }

fails=0
expect() { # expect <desc> <head> <exit> <text the answer holds>
  local out rc
  out="$(bash "$script" "$work" main "$2" ${memory[@]+"${memory[@]}"} 2>&1)"; rc=$?
  if [ "$rc" -eq "$3" ] && printf '%s' "$out" | grep -qF -- "$4"; then
    echo "  ok: $1"
  else
    echo "  FAIL: $1 (exit $rc, want $3): $out"
    fails=$((fails + 1))
  fi
}
ran() { # ran <desc> <count>: how often ruff ran since the last call
  local n
  n="$(cat "$side/runs" 2>/dev/null | wc -l | tr -d ' ')"
  : > "$side/runs"
  if [ "$n" -eq "$2" ]; then
    echo "  ok: $1"
  else
    echo "  FAIL: $1 (ruff ran $n times, want $2)"
    fails=$((fails + 1))
  fi
}
branch() { # branch <name> <file> <content>, cut from the first commit
  g checkout -q -b "$1" base
  printf '%b' "$3" > "$work/$2"
  g add -A
  g commit -q -m "$1"
}

g init -q -b main
g config user.name t
g config user.email t@example.invalid
mkdir -p "$work/tests/py/sub"
printf 'LIMIT = 1\n\n\ndef one():\n    return 1\n' > "$work/tests/py/sub/a.py"
g add -A
g commit -q -m base
g tag base
branch uses-it tests/py/sub/a.py 'LIMIT = 1\n\n\ndef one():\n    return LIMIT\n'
branch conflicts tests/py/sub/a.py 'LIMIT = 2\n\n\ndef one():\n    return 1\n'
branch clean notes.txt 'words\n'
branch clean-too more.txt 'words\n'
branch adds-code tests/py/sub/b.py 'TWO = 2\n'
g checkout -q main
printf '\n\ndef one():\n    return 1\n' > "$work/tests/py/sub/a.py"
g commit -q -a -m "main drops the name"

expect "a clean merge is ok" clean 0 "python-static: checked 1 Python files"
expect "a name lost in the merge is red, with its file and line" uses-it 3 "tests/py/sub/a.py:4:12: F821"
expect "a textual conflict is red, with its file" conflicts 3 "conflict in tests/py/sub/a.py"

memory=("$side/memory")
printf 'echo run >> "%s/runs"\nexec %s "$@"\n' "$side" "${RUFF:-uvx ruff}" > "$side/ruff.sh"
printf 'echo run >> "%s/runs"\nexit 9\n' "$side" > "$side/crash.sh"
export RUFF="bash $side/ruff.sh"
expect "the first head pays for the step" clean 0 "python-static: checked 1 Python files"
expect "a head with the same files reads the same answer" clean-too 0 "python-static: checked 1 Python files"
ran "two heads that change no input run the step once" 1
expect "a changed input is read" adds-code 0 "python-static: checked 2 Python files"
ran "a changed input runs the step" 1
find "$side/memory" -name '*.json' -exec touch -t 202001010000 {} +
expect "an old answer is not used" clean 0 "python-static: checked 1 Python files"
ran "an old answer runs the step" 1
RUFF="bash $side/crash.sh" expect "a crashed tool is unknown" clean 4 "named no file"
RUFF="bash $side/crash.sh" expect "a crashed tool is asked again" clean 4 "named no file"
ran "another ruff command runs the step, and an unknown is not kept" 2
printf 'def one():\n    return GONE\n' > "$work/tests/py/sub/a.py"
g commit -q -a -m "main turns red"
expect "a red main is red on a head" clean 3 "tests/py/sub/a.py:2:12: F821"
expect "a red main is red on the next head, with the same text" clean-too 3 "tests/py/sub/a.py:2:12: F821"
ran "a red main runs the step once" 1

# This repository has both steps. The remembered answer is the fresh one.
fresh="$(bash "$script" "$PWD" HEAD HEAD 2>&1)"; fresh_rc=$?
for time in first second; do
  told="$(bash "$script" "$PWD" HEAD HEAD "$side/both" 2>&1)"; told_rc=$?
  if [ "$fresh_rc $fresh" = "$told_rc $told" ] && [ "$fresh_rc" -ne 4 ]; then
    echo "  ok: the $time read with a memory equals a fresh one: $told"
  else
    echo "  FAIL: the $time read with a memory gave $told_rc $told, a fresh one $fresh_rc $fresh"
    fails=$((fails + 1))
  fi
done

if [ "$fails" -eq 0 ]; then
  echo "test_check_merge_result: ALL PASS"
fi
exit "$fails"
