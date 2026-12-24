#!/usr/bin/env bash
# scripts/ci/cargo-deps-prune.sh [target-triple]
#
# Delete this repo's own crates from every cargo build directory a CI job
# filled, and leave the third-party crates. .github/actions/cargo-deps runs it
# before a save. It deletes build output, so it refuses outside CI.
set -euo pipefail

[ "${CI:-}" = true ] || { echo "cargo-deps-prune: CI only" >&2; exit 2; }
cd "$(git rev-parse --show-toplevel)"

report() { du -shc ~/.cargo/registry ~/.cargo/git ~/.cargo/build crates/*/target 2>/dev/null || true; }
echo "before:"; report

for lock in crates/*/Cargo.lock; do
  dir="$(dirname "$lock")"
  # A lockfile entry with no `source` line is a path crate: one of ours.
  own=()
  while read -r name; do own+=(-p "$name"); done < <(
    awk '/^name = /{n=$3} /^source = /{n=""} /^$/{if(n)print n; n=""} END{if(n)print n}' "$lock" | tr -d '"')
  # Some jobs build into the shared base .cargo/config.toml names, some into
  # the classic crates/<crate>/target, so clean both.
  for build_dir in "" "$PWD/$dir/target"; do
    for profile in dev release; do
      env ${build_dir:+CARGO_BUILD_BUILD_DIR="$build_dir"} \
        cargo clean --quiet --manifest-path "$dir/Cargo.toml" --profile "$profile" ${1:+--target "$1"} "${own[@]}"
    done
  done
done

echo "after:"; report
