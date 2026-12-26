#!/usr/bin/env bash
# Install apt packages on a hosted Ubuntu runner with every wait bounded.
# A dead mirror used to stall `apt-get update` for the whole job budget
# (28 minutes on 2026-10-07). Job and step timeouts only kill the run after
# the fact. These options make apt itself give up in seconds, and the
# `timeout` wrappers cap each call if apt still hangs.
#
# usage: scripts/ci/apt-install.sh <package>...
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: apt-install.sh <package>..." >&2
  exit 2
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

bounded 100 update
bounded 150 install -y "$@"
