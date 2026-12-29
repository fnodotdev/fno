#!/usr/bin/env bash
# tests/ci/test_apt_install.sh
#
# Exercises scripts/ci/apt-install.sh against stub sudo, timeout, apt-get
# and dpkg-query on a throwaway PATH. Covers an install killed inside its
# bound that succeeds on the one bounded second try, an update killed twice
# that goes red named, the dpkg-query short-circuit that skips apt when
# every named package is really installed (and installs only the missing
# name from a mixed request, and reinstalls a package that was removed but
# left its config files), and the mirror drop that stays silent without the
# mirrors file.
#
# Run: bash tests/ci/test_apt_install.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APT_INSTALL="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/apt-install.sh"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
BIN="$TMP/bin"
LOG="$TMP/calls.log"
CALLS="$TMP/calls.count"
SCENARIO="$TMP/scenario"
ERR="$TMP/stderr.txt"
OUT="$TMP/stdout.txt"
mkdir -p "$BIN"

PASS=0; FAIL=0
ok()  { PASS=$((PASS + 1)); }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL: %s\n' "$1"; }

# Stub sudo logs every call and swallows the sed: the real mirrors file is
# nobody's test fixture. Everything else is handed to the stub timeout.
cat > "$BIN/sudo" <<'EOF'
#!/bin/bash
printf 'sudo %s\n' "$*" >> "$SUDO_LOG"
if [ "$1" = "sed" ]; then exit 0; fi
exec "$@"
EOF

# Stub timeout sheds the real timeout's flags and execs the stubbed command,
# so the scenario controls the exit code.
cat > "$BIN/timeout" <<'EOF'
#!/bin/bash
case "${1:-}" in
  --kill-after=*) shift ;;
  --kill-after)   shift 2 ;;
esac
secs=$1; shift
printf 'timeout %s %s\n' "$secs" "$1" >> "$SUDO_LOG"
exec "$@"
EOF

# Stub apt-get exits with the nth line of the scenario file for call n;
# past the last line the answer is 0.
cat > "$BIN/apt-get" <<'EOF'
#!/bin/bash
n=$(cat "$CALL_COUNT" 2>/dev/null || printf '0')
n=$((n + 1))
printf '%s\n' "$n" > "$CALL_COUNT"
printf 'apt-get %s\n' "$*" >> "$SUDO_LOG"
code=$(sed -n "${n}p" "$SCENARIO" 2>/dev/null)
[ -n "$code" ] || code=0
exit "$code"
EOF

# Stub dpkg-query models the caller's shape (-W -f=<fmt> <pkg>): $3 is the
# package. DPKG_INSTALLED and DPKG_REMOVED (space separated) hold packages
# that answer "install ok installed" and "deinstall ok config-files"; an
# unknown name exits 1 like the real tool.
cat > "$BIN/dpkg-query" <<'EOF'
#!/bin/bash
printf 'dpkg-query %s\n' "$*" >> "$SUDO_LOG"
pkg=$3
case " ${DPKG_INSTALLED:-} " in
  *" $pkg "*) printf 'install ok installed\n'; exit 0 ;;
esac
case " ${DPKG_REMOVED:-} " in
  *" $pkg "*) printf 'deinstall ok config-files\n'; exit 0 ;;
esac
exit 1
EOF
chmod +x "$BIN"/*

reset_run() {
  : > "$LOG"
  printf '0\n' > "$CALLS"
  : > "$ERR"
  : > "$OUT"
}

run_install() {
  # run_install <scenario-lines> <installed-list> <pkg...>
  # REMOVED (optional, read at call time) names packages the stub answers
  # "deinstall ok config-files" for.
  local scenario="$1" installed="$2"; shift 2
  printf '%s\n' "$scenario" > "$SCENARIO"
  reset_run
  PATH="$BIN:$PATH" SUDO_LOG="$LOG" CALL_COUNT="$CALLS" SCENARIO="$SCENARIO" \
    DPKG_INSTALLED="$installed" DPKG_REMOVED="${REMOVED:-}" \
    bash "$APT_INSTALL" "$@" > "$OUT" 2> "$ERR"
}

apt_calls()  { grep -c '^apt-get' "$LOG"; }

# --- install killed inside its bound succeeds on the one retry ---
run_install '0
124
0' '' tesseract-ocr
got=$?
[ "$got" -eq 0 ] || bad "killed install then retry: want exit 0, got $got" || true
grep -Fq 'ran past 150s and was killed' "$ERR" \
  && ok || bad "killed install then retry: the 150s kill message is missing"
[ "$(apt_calls)" -eq 3 ] && ok || bad "killed install then retry: want 3 apt-get calls, got $(apt_calls)"
grep -Eq '^apt-get .* update$' "$LOG" && ok || bad "killed install then retry: no update call logged"
grep -Eq '^apt-get .* install .*,? ?tesseract-ocr' "$LOG" \
  && ok || bad "killed install then retry: no install call for the named package"
grep -Fq 'retrying once' "$ERR" && ok || bad "killed install then retry: no retry line on stderr"
# Mirror arms: the drop is logged only where the mirrors file exists, and a
# host without one is no error.
if [ -f /etc/apt/apt-mirrors.txt ]; then
  # The logged sed pattern holds escaped dots, so the mirror name never
  # matches as a fixed string; assert on the drop command instead.
  grep -Fq 'sudo sed' "$LOG" \
    && ok || bad "mirror present: the drop is missing from the log"
else
  grep -Fq 'sudo sed' "$LOG" \
    && bad "no mirrors file: the script still tried the drop" || ok
fi

# --- update killed twice: red, named, install never attempted ---
run_install '124
124' '' tesseract-ocr
got=$?
[ "$got" -eq 124 ] || bad "update killed twice: want exit 124, got $got" || true
grep -Fq 'ran past 100s and was killed' "$ERR" \
  && ok || bad "update killed twice: the 100s kill message is missing"
[ "$(apt_calls)" -eq 2 ] && ok || bad "update killed twice: want exactly 2 apt-get calls, got $(apt_calls)"
grep -Eq '^apt-get .* install ' "$LOG" \
  && bad "update killed twice: install ran after both updates failed" || ok

# --- an installed package skips apt entirely; a missing one installs alone ---
run_install '0
0' 'tesseract-ocr' tesseract-ocr
got=$?
[ "$got" -eq 0 ] || bad "already installed: want exit 0, got $got" || true
[ "$(apt_calls)" -eq 0 ] && ok || bad "already installed: apt-get ran $(apt_calls) times, want 0"
grep -Fq 'all packages already installed' "$OUT" \
  && ok || bad "already installed: the short-circuit line is missing"
grep -F 'dpkg-query' "$LOG" | grep -Fq 'tesseract-ocr' \
  && ok || bad "already installed: dpkg-query was not asked for the package"

run_install '0
0' 'tesseract-ocr' tesseract-ocr vim-tiny
got=$?
[ "$got" -eq 0 ] || bad "mixed request: want exit 0, got $got" || true
grep -E '^apt-get .* install ' "$LOG" | grep -Fq 'vim-tiny' \
  && ok || bad "mixed request: the missing package was not installed"
grep -E '^apt-get .* install ' "$LOG" | grep -Fq 'tesseract-ocr' \
  && bad "mixed request: the installed package was queued again" || ok

# --- a removed package that left config files is not "installed" ---
# dpkg -s exits 0 for "deinstall ok config-files"; only the full installed
# status may skip apt.
REMOVED=tesseract-ocr
run_install '0
0' '' tesseract-ocr; got=$?
REMOVED=
[ "$got" -eq 0 ] || bad "removed package: want exit 0, got $got" || true
grep -E '^apt-get .* install ' "$LOG" | grep -Fq 'tesseract-ocr' \
  && ok || bad "removed package: the config-files leftover was not reinstalled"

printf '%s passed, %s failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
