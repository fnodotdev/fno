#!/usr/bin/env bash
# Install apt packages on a hosted Ubuntu runner with every wait bounded.
# A dead mirror used to stall `apt-get update` for the whole job budget
# (28 minutes on 2026-10-07). Job and step timeouts only kill the run after
# the fact. These options make apt itself give up in seconds, and the
# `timeout` wrappers cap each call if apt still hangs.
#
# The azure mirror line is dropped here, not in each caller: the mirror can
# answer nothing and callers kept forgetting the drop. A missing mirrors
# file is no error. Every package is asked from dpkg-query first, so a
# runner image that already carries it never reaches apt; the question is
# the package name, never a command name, and only the full "install ok
# installed" status counts (dpkg -s also accepts a package that was
# removed but left its config files). A killed or failed update or install
# gets exactly one bounded second try; a second failure is the job's red,
# named with the same message as before.
#
# usage: scripts/ci/apt-install.sh <package>...
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: apt-install.sh <package>..." >&2
  exit 2
fi

# Ask dpkg-query, not command -v and not dpkg -s: tesseract-ocr ships the
# tesseract binary, the package is the thing apt installs, and `dpkg -s`
# exits 0 for a package that was removed but left its config files behind.
missing=()
for pkg in "$@"; do
  status="$(dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null || true)"
  if [ "$status" != "install ok installed" ]; then
    missing+=("$pkg")
  fi
done
if [ "${#missing[@]}" -eq 0 ]; then
  echo "apt-install: all packages already installed"
  exit 0
fi

mirrors=/etc/apt/apt-mirrors.txt
if [ -f "$mirrors" ]; then
  # The azure mirror can answer nothing; dropping it sends apt to
  # archive.ubuntu.com. A runner without the file keeps its own mirrors.
  sudo sed -i '/azure\.archive\.ubuntu\.com/d' "$mirrors" || true
fi

opts=(
  -o Acquire::http::Timeout=20
  -o Acquire::https::Timeout=20
  -o Acquire::Retries=3
  -o Dpkg::Lock::Timeout=60
)

# bounded <seconds> <apt-get args...>
bounded() {
  local secs=$1 rc=0
  shift
  sudo timeout --kill-after=10 "$secs" apt-get "${opts[@]}" "$@" || rc=$?
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    echo "apt-install: 'apt-get $1' ran past ${secs}s and was killed; the mirror is not answering" >&2
  fi
  return "$rc"
}

# bounded_retry <seconds> <apt-get args...>: the one second try. A stalled
# transfer restarts on the retry; a second failure leaves the kill message
# above and a nonzero exit.
bounded_retry() {
  local secs=$1
  shift
  if ! bounded "$secs" "$@"; then
    echo "apt-install: retrying once" >&2
    bounded "$secs" "$@"
  fi
}

bounded_retry 100 update
bounded_retry 150 install -y ${missing[@]+"${missing[@]}"}
