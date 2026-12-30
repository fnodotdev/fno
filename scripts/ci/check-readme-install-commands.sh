#!/usr/bin/env bash
# Every install command README.md advertises must be proven by an expect: pass
# row of the install-channel matrix. Scans the fenced lines under the
# "## Install" heading, plus fenced "npx skills add" lines anywhere (the
# skills channel is advertised outside Install too). Strips "Label:" prefixes
# and trailing "# comment" text, then requires each normalized command to
# appear verbatim in some pass row's readme list in
# .github/workflows/install-channels.yml. Prints one line per unproven
# command; exits 1 when any exists, 0 when all are proven.
#
# It also refuses, anywhere in the tree, an install line that names fno.sh
# without https://.
#
# Run:  bash scripts/ci/check-readme-install-commands.sh [--self-test]
# Exit: 0 clean, 1 an unproven command or a bare install line. --self-test plants violations in a
# throwaway tree and watches the gate fail first (positive control).

set -euo pipefail

check_readme_install() {
  local readme="$1" workflow="$2"
  local proven status lineno in_install in_fence line cmd f

  for f in "$readme" "$workflow"; do
    [ -f "$f" ] || { echo "missing $f"; return 1; }
  done

  # The readme strings of every expect: pass row, one per line. Field order in
  # the matrix entries is stable: id, runs-on, expect, node, live, readme. A
  # live row still proves its readme commands: the daily run tests them.
  proven="$(awk '
    /^[[:space:]]*- id:/ { expect = "" }
    /^[[:space:]]*expect:/ { expect = $2 }
    expect == "pass" && /^[[:space:]]*readme:/ { print }
  ' "$workflow" | grep -oE "'[^']*'" | sed -e "s/^'//" -e "s/'\$//" || true)"

  if [ -z "$proven" ]; then
    echo "no expect: pass row in $workflow carries readme strings; nothing can be proven"
    return 1
  fi

  status=0
  in_install=0
  in_fence=0
  lineno=0
  while IFS= read -r line; do
    lineno=$((lineno + 1))
    if [ "$in_install" -eq 0 ]; then
      if [ "$line" = "## Install" ]; then
        in_install=1
      fi
    elif [ "${line%% *}" = "##" ] || [ "${line%% *}" = "#" ]; then
      in_install=0
    fi
    case "$line" in
      '```'*)
        if [ "$in_fence" -eq 1 ]; then in_fence=0; else in_fence=1; fi
        continue
        ;;
    esac
    [ "$in_fence" -eq 1 ] || continue
    if [ "$in_install" -eq 0 ]; then
      case "$line" in
        *"npx skills add"*) ;;
        *) continue ;;
      esac
    fi
    cmd="$(printf '%s\n' "$line" \
      | sed -e 's/^[[:space:]][[:space:]]*//' \
            -e 's/^[[:alnum:]][[:alnum:] ._-]*:[[:space:]][[:space:]]*//' \
            -e 's/[[:space:]][[:space:]]*#[^#]*$//' \
            -e 's/[[:space:]]*$//')"
    [ -n "$cmd" ] || continue
    if ! printf '%s\n' "$proven" | grep -qxF "$cmd"; then
      echo "README.md:$lineno: unproven install command: $cmd"
      status=1
    fi
  done < "$readme"

  if [ "$status" -ne 0 ]; then
    echo "README advertises install commands no expect: pass matrix row proves"
    return 1
  fi
  echo "every README install command is proven by an expect: pass matrix row"
}

check_install_scheme() {
  local root="$1" hits rc=0
  # A fetch command whose fno.sh argument has no https:// in front of it.
  hits="$(git -C "$root" grep --untracked -nIE \
    "(curl|wget)([^|]*[[:space:]'\"=])?(http://)?fno\.sh(/install\.sh)?([^[:alnum:]._/-]|\$)")" || rc=$?
  case "$rc" in
    0)
      printf '%s\n' "$hits"
      echo "install lines must read https://fno.sh"
      return 1
      ;;
    1) echo "every fno.sh install line uses https" ;;
    *) echo "install line scan failed: git grep exited $rc"; return 1 ;;
  esac
}

if [ "${1:-}" = "--self-test" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  refused=0
  passed=0

  # Each fixture is a fake tree: a README.md plus the matrix workflow the scan
  # reads. Every fixture line ends with a newline: the scan's read loop skips
  # a final line that lacks one.

  # T1 refuse: an Install command no pass row proves.
  mkdir -p "$tmp/t1/.github/workflows"
  printf '%s\n' '## Install' '' '```' 'npm install -g fno' '```' > "$tmp/t1/README.md"
  printf '%s\n' '- id: fno-sh-served' '  expect: pass' \
    "  readme: ['curl -fsSL https://fno.sh | sh']" \
    > "$tmp/t1/.github/workflows/install-channels.yml"
  if out="$(check_readme_install "$tmp/t1/README.md" "$tmp/t1/.github/workflows/install-channels.yml" 2>&1)"; then
    echo "FAIL: self-test T1: the unproven command must be refused" >&2
    exit 1
  fi
  case "$out" in
    *"unproven install command: npm install -g fno"*) ;;
    *) echo "FAIL: self-test T1: refusal did not name the command:" >&2
       printf '%s\n' "$out" >&2
       exit 1 ;;
  esac
  refused=$((refused + 1))

  # T2 admit: the README command the pass row proves.
  mkdir -p "$tmp/t2/.github/workflows"
  printf '%s\n' '## Install' '' '```' 'curl -fsSL https://fno.sh | sh' '```' > "$tmp/t2/README.md"
  printf '%s\n' '- id: fno-sh-served' '  expect: pass' \
    "  readme: ['curl -fsSL https://fno.sh | sh']" \
    > "$tmp/t2/.github/workflows/install-channels.yml"
  if ! out="$(check_readme_install "$tmp/t2/README.md" "$tmp/t2/.github/workflows/install-channels.yml" 2>&1)"; then
    echo "FAIL: self-test T2: the proven command must pass:" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
  passed=$((passed + 1))

  # T3 normalize: a "Label:" prefix and a trailing "# comment" both strip, so
  # both lines reduce to the proven command.
  mkdir -p "$tmp/t3/.github/workflows"
  printf '%s\n' '## Install' '' '```' \
    'Shell: curl -fsSL https://fno.sh | sh' \
    'curl -fsSL https://fno.sh | sh # the one-liner' \
    '```' > "$tmp/t3/README.md"
  printf '%s\n' '- id: fno-sh-served' '  expect: pass' \
    "  readme: ['curl -fsSL https://fno.sh | sh']" \
    > "$tmp/t3/.github/workflows/install-channels.yml"
  if ! out="$(check_readme_install "$tmp/t3/README.md" "$tmp/t3/.github/workflows/install-channels.yml" 2>&1)"; then
    echo "FAIL: self-test T3: label prefix and trailing comment must normalize away:" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
  passed=$((passed + 1))

  # T4 no-pass-row: a matrix whose only row is expect: fail proves nothing,
  # so even a proven-looking README must be refused.
  mkdir -p "$tmp/t4/.github/workflows"
  printf '%s\n' '## Install' '' '```' 'curl -fsSL https://fno.sh | sh' '```' > "$tmp/t4/README.md"
  printf '%s\n' '- id: fno-sh-served' '  expect: fail' \
    "  readme: ['curl -fsSL https://fno.sh | sh']" \
    > "$tmp/t4/.github/workflows/install-channels.yml"
  if out="$(check_readme_install "$tmp/t4/README.md" "$tmp/t4/.github/workflows/install-channels.yml" 2>&1)"; then
    echo "FAIL: self-test T4: a matrix with no pass row must be refused" >&2
    exit 1
  fi
  case "$out" in
    *"no expect: pass row"*) ;;
    *) echo "FAIL: self-test T4: refusal did not name the missing pass row:" >&2
       printf '%s\n' "$out" >&2
       exit 1 ;;
  esac
  refused=$((refused + 1))

  # T5 refuse, then T6 admit: the install line without and with https://.
  # The host is a variable so this file does not trip its own scan.
  host='fno.sh'
  git init -q "$tmp/t5"
  printf 'curl -fsSL %s | sh\ncurl -fsSL %s/install.sh | sh\n' "$host" "$host" > "$tmp/t5/doc.md"
  if out="$(check_install_scheme "$tmp/t5" 2>&1)"; then
    echo "FAIL: self-test T5: the bare install line must be refused" >&2
    exit 1
  fi
  case "$out" in
    *"doc.md:1:"*"doc.md:2:"*) ;;
    *) echo "FAIL: self-test T5: refusal did not name the line:" >&2
       printf '%s\n' "$out" >&2
       exit 1 ;;
  esac
  refused=$((refused + 1))

  printf 'curl -fsSL https://%s | sh\n' "$host" > "$tmp/t5/doc.md"
  if ! out="$(check_install_scheme "$tmp/t5" 2>&1)"; then
    echo "FAIL: self-test T6: the https install line must pass:" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
  passed=$((passed + 1))

  echo "self-test: ok ($refused refused, $passed passed)"
  exit 0
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
status=0
check_readme_install "$ROOT/README.md" "$ROOT/.github/workflows/install-channels.yml" || status=1
check_install_scheme "$ROOT" || status=1
exit "$status"
