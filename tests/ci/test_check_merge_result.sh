#!/usr/bin/env bash
# tests/ci/test_check_merge_result.sh
#
# scripts/ci/check-merge-result.sh on the merge of two heads that are each
# clean: a name one side deletes and the other still uses is red and named, a
# textual conflict is red, and a clean merge is ok. Needs ruff, or uvx for it.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 1

script="$(pwd)/scripts/ci/check-merge-result.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
g() { git -C "$work" "$@"; }

fails=0
expect() { # expect <desc> <head> <exit> <text the answer holds>
  local out rc
  out="$(bash "$script" "$work" main "$2" 2>&1)"; rc=$?
  if [ "$rc" -eq "$3" ] && printf '%s' "$out" | grep -qF -- "$4"; then
    echo "  ok: $1"
  else
    echo "  FAIL: $1 (exit $rc, want $3): $out"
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
g checkout -q main
printf '\n\ndef one():\n    return 1\n' > "$work/tests/py/sub/a.py"
g commit -q -a -m "main drops the name"

expect "a clean merge is ok" clean 0 "python-static: checked 1 Python files"
expect "a name lost in the merge is red, with its file and line" uses-it 3 "tests/py/sub/a.py:4:12: F821"
expect "a textual conflict is red, with its file" conflicts 3 "conflict in tests/py/sub/a.py"

if [ "$fails" -eq 0 ]; then
  echo "test_check_merge_result: ALL PASS"
fi
exit "$fails"
