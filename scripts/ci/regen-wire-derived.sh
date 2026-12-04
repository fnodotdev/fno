#!/usr/bin/env bash
# scripts/ci/regen-wire-derived.sh
#
# Regenerates every file that copies the mux wire number, from the sources
# that own it: crates/fno-proto/src/lib.rs (PROTO_VERSION) and the crate
# version in crates/fno-proto/Cargo.toml.
#
#   crates/fno-proto/schema/mux-wire.schema.json   gen-schema
#   crates/fno-proto/schema/ts/*                   gen-ts
#   crates/{fno,fno-agent,fno-app,fno-proto}/Cargo.lock   the fno-proto version line
#
# Run by .github/workflows/wire-regen.yml on a PR branch, which commits the
# result. A person never has to run it: scripts/ci/resolve-wire-derived-conflict.sh
# settles the conflicts a wire bump on main leaves behind, and this job puts the
# right values back. Safe to run anywhere cargo works; it only writes the files
# above.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

proto=crates/fno-proto
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

cargo run --quiet --manifest-path "$proto/Cargo.toml" --features schema \
    --example gen-schema > "$tmp/mux-wire.schema.json"
cp "$tmp/mux-wire.schema.json" "$proto/schema/mux-wire.schema.json"

cargo run --quiet --manifest-path "$proto/Cargo.toml" --features ts \
    --example gen-ts -- "$proto/schema/ts" > /dev/null

# `cargo metadata` rewrites a lockfile whose workspace-member version moved,
# and nothing else without a dependency change. No --locked: that would refuse
# the very drift this step exists to repair.
for crate in fno fno-agent fno-app fno-proto; do
    cargo metadata --manifest-path "crates/$crate/Cargo.toml" --format-version 1 > /dev/null
done

git status --short -- "$proto/schema" crates/*/Cargo.lock
