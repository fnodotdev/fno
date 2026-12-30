#!/usr/bin/env bash
# macos-sign.sh sign: a timestamp-service outage is tried again, any other
# codesign error is not, and no try drops --timestamp. codesign, security and
# sleep are fakes, so this runs on Linux.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
script="${MACOS_SIGN_SCRIPT:-$root/scripts/release/macos-sign.sh}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin" "$tmp/app.app/Contents/MacOS"
touch "$tmp/fno" "$tmp/app.app/Contents/MacOS/inner" "$tmp/fno-sign.keychain-db"

cat > "$tmp/bin/codesign" <<'EOF'
#!/usr/bin/env bash
# Fails the first $FAILS signing calls with $MESSAGE.
echo "$*" >> "$LOG"
[ "$1" = "--force" ] || exit 0
n="$(grep -c '^--force' "$LOG")"
[ "$n" -gt "$FAILS" ] || { echo "${!#}: $MESSAGE" >&2; exit 1; }
EOF
printf '#!/bin/sh\necho "  1) ABC \\"Developer ID Application: Test\\""\n' > "$tmp/bin/security"
printf '#!/bin/sh\necho "sleep $1" >> "$LOG"\n' > "$tmp/bin/sleep"
chmod +x "$tmp"/bin/*

outage="The timestamp service is not available."
fail() { echo "FAIL: $1"; cat "$tmp/log" "$tmp/err"; exit 1; }

# check <name> <path> <failing calls> <message> <want exit> <want signing calls> <want waits>
check() {
  : > "$tmp/log"
  local code=0 signs waits
  PATH="$tmp/bin:$PATH" RUNNER_TEMP="$tmp" LOG="$tmp/log" FAILS="$3" MESSAGE="$4" \
    bash "$script" sign "$2" > /dev/null 2> "$tmp/err" || code=$?
  signs="$(grep -c '^--force' "$tmp/log" || true)"
  waits="$(sed -n 's/^sleep //p' "$tmp/log" | paste -sd, -)"
  [ "$code" -eq "$5" ] || fail "$1: exit $code, want $5"
  [ "$signs" -eq "$6" ] || fail "$1: $signs signing calls, want $6"
  [ "$waits" = "$7" ] || fail "$1: waits '$waits', want '$7'"
  ! grep '^--force' "$tmp/log" | grep -qv -- '--timestamp' || fail "$1: a try dropped --timestamp"
}

check "healthy file" "$tmp/fno" 0 "" 0 1 ""
check "outage clears" "$tmp/fno" 2 "$outage" 0 3 "20,40"
check "outage lasts" "$tmp/fno" 99 "$outage" 1 4 "20,40,60"
grep -qF "$outage" "$tmp/err" || fail "outage lasts: codesign's error is hidden"
check "other error" "$tmp/fno" 99 "errSecInternalComponent" 1 1 ""
# The bundle's inner file signs first, so the second call is the bundle's own.
check "bundle outage" "$tmp/app.app" 1 "$outage" 0 3 "20"

echo "ok: macos-sign retry"
