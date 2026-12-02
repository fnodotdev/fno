#!/usr/bin/env bash
# Refuse a PR whose packaged .crate is over the CI size gate.
#
# crates.io caps uploads at 10 MiB and answers 413 Payload Too Large, and the
# release path only warns and leaves the crate off the registry
# (scripts/release/publish-crates.sh). This gate runs in the crates-publish
# dry run, right after `cargo publish --dry-run`, so an oversized package is
# caught on the PR instead of stranding the change at release.
#
# Usage: check-crate-size.sh <crate-name> <crate-dir>
#   <crate-dir> holds the manifest. The packaged .crate is searched in the
#   layouts cargo actually writes:
#     1. <crate-dir>/target/package/           (classic, no build-dir config)
#     2. $CARGO_BUILD_BUILD_DIR/package/       (fno's own env override)
#     3. $CARGO_HOME/build/*/*/package/        (this repo's .cargo/config.toml
#        redirects the build dir outside the checkout:
#        build-dir = "{cargo-cache-home}/build/{workspace-path-hash}",
#        and cargo shards the hash into a two-char prefix dir). Several
#        hashes can exist on a long-lived machine, so the newest match wins.
#   A CI runner holds exactly one; a fresh checkout at a moved path holds none.
set -euo pipefail

# 9.5 MiB in bytes: half a MiB of headroom under the crates.io 10 MiB cap.
CAP_BYTES=9961472
# Warn (never refuse) from this percent of the gate up: a crate that ships at
# 99.4% of the cap today must be visible before it tips over.
WARN_PCT=90

name="${1:?usage: check-crate-size.sh <crate-name> <crate-dir>}"
dir="${2:?usage: check-crate-size.sh <crate-name> <crate-dir>}"

ver="$(perl -ne 'if(/^version = "(.*)"/){print $1; exit}' "$dir/Cargo.toml")"

# The dry run already succeeded when this runs, so a missing .crate means the
# gate looked in every layout cargo writes and found nothing. Refuse loud
# rather than pass a gate that verified nothing.
crate_path="$dir/target/package/$name-$ver.crate"
if [ ! -s "$crate_path" ] && [ -n "${CARGO_BUILD_BUILD_DIR:-}" ]; then
  candidate="$CARGO_BUILD_BUILD_DIR/package/$name-$ver.crate"
  [ -s "$candidate" ] && crate_path="$candidate"
fi
if [ ! -s "$crate_path" ]; then
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  found=""
  for candidate in "$cargo_home"/build/*/*/package/"$name-$ver.crate"; do
    [ -s "$candidate" ] || continue
    if [ -z "$found" ] || [ "$candidate" -nt "$found" ]; then found="$candidate"; fi
  done
  [ -n "$found" ] && crate_path="$found"
fi
if [ ! -s "$crate_path" ]; then
  echo "refuse: no packaged .crate for $name $ver in any cargo layout:" >&2
  echo "  $dir/target/package/$name-$ver.crate" >&2
  [ -n "${CARGO_BUILD_BUILD_DIR:-}" ] && echo "  $CARGO_BUILD_BUILD_DIR/package/$name-$ver.crate" >&2
  echo "  ${CARGO_HOME:-$HOME/.cargo}/build/*/*/package/$name-$ver.crate" >&2
  echo "  cargo publish --dry-run must leave the .crate in one of them" >&2
  exit 1
fi

bytes=$(( $(wc -c < "$crate_path") ))
mib="$(( bytes / 1048576 )).$(( (bytes % 1048576) * 10 / 1048576 ))"
pct=$(( bytes * 100 / CAP_BYTES ))

if [ "$bytes" -gt "$CAP_BYTES" ]; then
  echo "refuse: $name $ver .crate is ${mib} MiB ($bytes bytes), over the 9.5 MiB CI gate ($CAP_BYTES bytes)" >&2
  echo "  crates.io caps uploads at 10 MiB (413) and release only warns and skips (scripts/release/publish-crates.sh)." >&2
  echo "  Slim the package: prune the include list in $dir/Cargo.toml or move content out." >&2
  exit 1
fi

echo "ok: $name $ver .crate is ${mib} MiB ($bytes bytes) - ${pct}% of the 9.5 MiB gate"
if [ "$pct" -ge "$WARN_PCT" ]; then
  echo "::warning::$name $ver .crate is at ${pct}% of the 9.5 MiB gate ($bytes bytes); slim it before the gate refuses it"
fi
