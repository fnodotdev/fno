#!/usr/bin/env bash
# Clean-machine smoke for the fno.sh curl-one-liner channel.
#
# Given a release tarball (fno-agent-<platform>.tar.gz) and its .sha256
# beside it, run the repo's installer against it (FNO_INSTALL_TARBALL) and prove:
#
#   1. `sh scripts/install/fno.sh` installs and reports success,
#   2. the four core binaries land in ~/.fno/install/bin and are linked into
#      the PATH dir,
#   3. `fno --version`, `fno mux ls` and `fno-agent --version` answer,
#   4. no uv and no Python CLI is involved,
#   5. a tampered .sha256 refuses, names both digests, and installs nothing,
#   6. a second run at the latest version is a clean no-op naming both versions,
#   9. an older install against a newer latest chooses to upgrade,
#  10. uninstall removes the binaries, links and marker, and a reinstall is fresh,
#   7. the PATH hint names the link dir,
#   8. a headless run without FNO_NO_WIRE keeps the non-interactive setup:
#      no wizard opens where no controlling terminal exists (agents, CI).
#  11. no agent CLI on PATH: the installer says one is needed, exactly once,
#  12. a stub agent CLI (gemini) on PATH silences that notice,
#  13. every run prints exactly one next: line.
#
# The whole run is isolated into a temp HOME and runs from a cwd outside any
# git repo. Per-check pass/fail; exits non-zero on any miss.
#
# Usage: fno_sh_smoke.sh <path-to-fno-agent-<platform>.tar.gz>
set -uo pipefail

TARBALL="${1:?usage: fno_sh_smoke.sh <fno-agent-<platform>.tar.gz>}"
TARBALL="$(cd "$(dirname "$TARBALL")" && pwd)/$(basename "$TARBALL")"
[ -f "$TARBALL" ] || { echo "FAIL[input] tarball not found: $TARBALL"; exit 1; }
[ -f "$TARBALL.sha256" ] || { echo "FAIL[input] no checksum beside it: $TARBALL.sha256"; exit 1; }

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
INSTALLER="$REPO_ROOT/scripts/install/fno.sh"
[ -f "$INSTALLER" ] || { echo "FAIL[input] installer not found at $INSTALLER"; exit 1; }

fail=0
pass() { printf 'PASS[%s] %s\n' "$1" "$2"; }
miss() { printf 'FAIL[%s] %s\n' "$1" "$2"; fail=1; }

BASE_TMP="$(mktemp -d)"
BASE_TMP="$(cd "$BASE_TMP" && pwd -P)"
trap 'rm -rf "$BASE_TMP"' EXIT
WORK="$BASE_TMP/work"
mkdir -p "$WORK" "$BASE_TMP/home"
cd "$WORK" || { echo "FAIL[env] cd to $WORK failed"; exit 1; }
# Run a lone copy, as fno.sh serves it. In the tree, a nightly or rc version
# stamp puts the installer on that channel, which never compares to stable.
cp "$INSTALLER" "$BASE_TMP/fno.sh" || { echo "FAIL[env] copy of $INSTALLER failed"; exit 1; }
INSTALLER="$BASE_TMP/fno.sh"

export HOME="$BASE_TMP/home" SHELL=/bin/sh FNO_NO_WIRE=1
unset FNO_STATE_DIR FNO_INSTALL_DIR
BIN="$HOME/.fno/install/bin"
LINKS="$HOME/.local/bin"

run_capture() { OUT="$("$@" 2>&1)"; RC=$?; }

# --- check 5 first, on a clean HOME: a tampered sum installs nothing ---
cp "$TARBALL" "$BASE_TMP/bad.tar.gz"
printf '%064d  bad.tar.gz\n' 0 > "$BASE_TMP/bad.tar.gz.sha256"
run_capture env FNO_INSTALL_TARBALL="$BASE_TMP/bad.tar.gz" sh "$INSTALLER"
if [ "$RC" -ne 0 ] && printf '%s' "$OUT" | grep -q 'sha256 mismatch' && [ ! -e "$BIN/fno" ]; then
  pass "sha-refusal" "a tampered .sha256 refused (rc=$RC) and installed nothing"
else
  miss "sha-refusal" "rc=$RC bin present=$([ -e "$BIN/fno" ] && echo yes || echo no) out: $(printf '%s' "$OUT" | tail -1)"
fi

# --- check 1: first-run install succeeds ---
run_capture env FNO_INSTALL_TARBALL="$TARBALL" sh "$INSTALLER"
INSTALL_OUT="$OUT"
if [ "$RC" -eq 0 ]; then
  pass "install" "fno.sh installed the tarball (rc=0)"
else
  miss "install" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

# --- check 11: no agent CLI on PATH -> the installer says one is needed, once ---
# This clean machine carries none of the eight wired CLIs (claude, gemini,
# codex, opencode, pi, omp, agy, footnote), the same assumption check 4
# already rests on for uv and Python.
NOTICE_COUNT=$(printf '%s' "$INSTALL_OUT" | grep -c 'fno needs an agent CLI')
if [ "$NOTICE_COUNT" -eq 1 ]; then
  pass "agent-cli-notice" "no agent CLI on PATH: the installer said one is needed, once"
else
  miss "agent-cli-notice" "notice printed $NOTICE_COUNT time(s), want 1: $(printf '%s' "$INSTALL_OUT" | tail -2)"
fi

# --- check 13: every run prints exactly one next: line ---
NEXT_COUNT=$(printf '%s' "$INSTALL_OUT" | grep -c '^fno: next:')
if [ "$NEXT_COUNT" -eq 1 ]; then
  pass "one-next-step" "the installer printed exactly one next: line"
else
  miss "one-next-step" "printed $NEXT_COUNT next: line(s), want 1: $(printf '%s' "$INSTALL_OUT" | tail -2)"
fi

# --- check 12: a stub agent CLI on PATH silences the no-agent-CLI notice ---
STUBBIN="$BASE_TMP/stubbin"
mkdir -p "$STUBBIN"
printf '#!/bin/sh\nexit 0\n' > "$STUBBIN/gemini"
chmod +x "$STUBBIN/gemini"
run_capture env PATH="$STUBBIN:$PATH" FNO_INSTALL_TARBALL="$TARBALL" sh "$INSTALLER"
if [ "$RC" -eq 0 ] && ! printf '%s' "$OUT" | grep -qF 'fno needs an agent CLI'; then
  pass "agent-cli-stub" "a stub gemini on PATH silenced the no-agent-CLI notice"
else
  miss "agent-cli-stub" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

# --- check 2: the four binaries in the install dir, linked into the PATH dir ---
for b in fno fno-agent; do
  if [ -x "$BIN/$b" ] && [ -x "$LINKS/$b" ]; then pass "binary:$b" "in $BIN and linked into $LINKS"
  else miss "binary:$b" "absent from $BIN or $LINKS"; fi
done

# --- check 3: the front door and fno-agent answer ---
run_capture "$LINKS/fno" --version
if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -qE 'fno[[:space:]]+[0-9]+\.[0-9]+'; then
  pass "version" "fno --version answers ($OUT)"
else
  miss "version" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"
fi
run_capture "$LINKS/fno" mux ls
if [ "$RC" -eq 0 ]; then pass "mux" "fno mux ls answers (rc=0)"
else miss "mux" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"; fi
run_capture "$LINKS/fno-agent" --version
if [ "$RC" -eq 0 ]; then pass "fno-agent" "fno-agent --version answers"
else miss "fno-agent" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"; fi

if [ "$(readlink "$BIN/fno-agent")" = fno ]; then pass "one-program" "fno-agent is a link to fno"
else miss "one-program" "fno-agent is a second program: $(ls -l "$BIN" | tr '\n' ' ')"; fi

# --- check 4: no uv and no Python CLI ---
if ! compgen -G "$LINKS/*py*" >/dev/null && ! printf '%s' "$INSTALL_OUT" | grep -qi 'uv tool'; then
  pass "no-python" "no Python link and no uv step"
else
  miss "no-python" "a Python CLI or a uv step appeared"
fi

# --- check 7: the PATH hint names the link dir ---
if printf '%s' "$INSTALL_OUT" | grep -qF "$LINKS"; then
  pass "path-hint" "the PATH step names $LINKS"
else
  miss "path-hint" "no line names $LINKS"
fi

# --- check 6: re-run at the latest version is a clean no-op that names both versions ---
HAVE="$("$LINKS/fno" version --json 2>/dev/null | sed -n -E 's/.*"package"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
run_capture env FNO_LATEST_VERSION="$HAVE" sh "$INSTALLER"
if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -qi 'already installed' \
   && printf '%s' "$OUT" | grep -qF "fno $HAVE is already installed" \
   && printf '%s' "$OUT" | grep -qF "latest is $HAVE" \
   && ! printf '%s' "$OUT" | grep -qi 'fetching the release'; then
  pass "idempotent" "second run named installed and latest $HAVE and fetched nothing (rc=0)"
else
  miss "idempotent" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

# --- check 9: a newer latest makes the installer upgrade, not no-op ---
# The tarball is local, so the upgrade fetch fails offline; the proof is the
# decision line and the attempt to fetch, never "already installed".
run_capture env FNO_LATEST_VERSION=999.0.0 FNO_RELEASE_REPO=invalid/none sh "$INSTALLER"
if printf '%s' "$OUT" | grep -qF "fno $HAVE is installed; the latest is 999.0.0. Upgrading." \
   && ! printf '%s' "$OUT" | grep -qi 'already installed'; then
  pass "upgrade-decision" "an older install against latest 999.0.0 chose to upgrade"
else
  miss "upgrade-decision" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

# --- check 10: uninstall removes the binaries, links and marker, then install is fresh ---
run_capture "$LINKS/fno" uninstall --yes
if [ -z "$(ls -A "$BIN" 2>/dev/null)" ] && [ ! -e "$LINKS/fno" ] && [ ! -L "$LINKS/fno" ] \
   && [ -z "$(find "$LINKS" -type l 2>/dev/null)" ] && [ ! -e "$HOME/.fno/install/channel" ]; then
  pass "uninstall-binaries" "uninstall removed the binaries, the PATH links and the channel marker"
else
  miss "uninstall-binaries" "rc=$RC left: $(ls "$BIN" "$LINKS" 2>&1 | tr '\n' ' ')"
fi
run_capture env FNO_INSTALL_TARBALL="$TARBALL" sh "$INSTALLER"
if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -qF "installed fno $HAVE into" \
   && ! printf '%s' "$OUT" | grep -qi 'already installed'; then
  pass "reinstall" "install after uninstall installed fresh instead of reporting already installed"
else
  miss "reinstall" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

# --- check 8: a headless run without FNO_NO_WIRE keeps the silent setup ---
# This smoke never owns a controlling terminal, so the installer must take
# the non-interactive path on its own: setup defers to the first `fno` only
# where /dev/tty opens, which is the journey script's attended business. The
# grep names the installer's own deferral line, which a headless run must
# never print, since nothing would then wire its agent CLIs.
run_capture env -u FNO_NO_WIRE FNO_INSTALL_TARBALL="$TARBALL" sh "$INSTALLER"
if [ "$RC" -eq 0 ] && ! printf '%s' "$OUT" | grep -qF 'next: run fno'; then
  pass "agent-silent" "headless run without FNO_NO_WIRE stayed on the non-interactive setup (rc=0)"
else
  miss "agent-silent" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
fi

echo "---"
if [ "$fail" -ne 0 ]; then
  echo "--- installer output (install run):"
  printf '%s\n' "$INSTALL_OUT"
  echo "fno.sh smoke: FAILED"
  exit 1
fi
echo "fno.sh smoke: all checks passed"
