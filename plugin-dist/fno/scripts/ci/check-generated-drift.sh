#!/usr/bin/env bash
# check-generated-drift.sh - run the regen script's --check at push time.
#
# The pre-push hook relays here: hooks/ starts no Python (the
# no-user-python guard counts every start under hooks/), and the
# interpreter probe lives with the dev tooling it serves. Skips loudly,
# exit 0, when the manifest or the script is absent, or when no
# YAML-capable interpreter exists; CI's build.rs panic remains the
# backstop. Exit non-zero only on real drift.
set -u
cd "$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0
[ -f generated-artifacts.tsv ] && [ -f scripts/regen-generated-copies.py ] || {
    echo "regen drift check skipped (generated-artifacts.tsv or the regen script is absent)" >&2
    exit 0
}
pyrun=""
if python3 -c 'import yaml' >/dev/null 2>&1; then
    pyrun="python3"
elif command -v uv >/dev/null 2>&1; then
    pyrun="uv run --no-project --with pyyaml python3"
fi
if [ -z "$pyrun" ]; then
    echo "regen drift check skipped (no PyYAML and no uv)" >&2
    exit 0
fi
exec $pyrun scripts/regen-generated-copies.py --check
