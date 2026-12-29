#!/usr/bin/env bash
# scripts/ci/regen-generated-docs.sh
#
# Regenerates every generated-artifacts.tsv doc row whose regen runs a compiled
# binary, from a build of THIS checkout:
#
#   docs/architecture/help-routing.md                          HELP_ROUTING_BLESS=1 cargo test
#   docs/harnesses/{capability,command}-matrix.md              harness-matrix --write
#   skills/agent/references/launch-*.md                        harness-matrix --write
#   docs/loops.md                                              loops table --markdown
#   docs/configuration-guide.md, docs/config.example.toml,
#   crates/fno/config.example.toml                             fno doctor schema --write
#   crates/fno/tests/golden/config_schema/*                    regen-config-schema-goldens.sh
#
# Run by .github/workflows/docs-regen.yml on a PR branch, which commits the
# result, so an agent worker that may not run cargo still lands a doc row edit:
# it edits the source, pushes, and CI writes the page. Safe to run anywhere
# cargo works; it only writes the files above.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

cargo build --quiet --manifest-path crates/fno-agent/Cargo.toml --bin fno-agent
cargo build --quiet --manifest-path crates/fno/Cargo.toml --bin fno

agent=crates/fno-agent/target/debug/fno-agent
fno=crates/fno/target/debug/fno

HELP_ROUTING_BLESS=1 cargo test --quiet --manifest-path crates/fno-agent/Cargo.toml \
    --lib checked_in_routing_page_matches_the_renderer

"$agent" harness-matrix --write --root "$PWD"
FNO_FRONT_DOOR=1 "$agent" loops table --markdown > docs/loops.md

# An empty home keeps the schema render independent of the runner's own config.
FNO_HOME="$(mktemp -d)" FNO_AGENT_HOME="$(mktemp -d)" "$fno" doctor schema --markdown --write
FNO_HOME="$(mktemp -d)" FNO_AGENT_HOME="$(mktemp -d)" "$fno" doctor schema --toml --write

# The goldens render from the fno just built, so it leads PATH.
PATH="$PWD/crates/fno/target/debug:$PATH" bash scripts/ci/regen-config-schema-goldens.sh

git status --short -- docs skills/agent/references crates/fno/config.example.toml \
    crates/fno/tests/golden/config_schema
