#!/usr/bin/env bash
# tests/ci/test_cache_writers.sh
#
# Only a run on main may write the Actions cache. A cache saved by a pull
# request is readable by that pull request alone, yet it counts against the
# repo's 10 GB, so a few of them evict every entry main saved and all builds
# start cold. Three rules hold that:
#
#   1. No step uses actions/cache or Swatinem/rust-cache: both save from any
#      ref in a post step. Use cache/restore plus a guarded cache/save, or
#      .github/actions/cargo-deps.
#   2. Every cache/save step names refs/heads/main in its `if`.
#   3. Every cargo-deps name has exactly one writing job. A name nobody writes
#      is always cold, and two writers race for one key.

set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 1

python3 - <<'PY'
import collections
import glob
import sys

try:
    import yaml
except ImportError:
    sys.exit("SKIP-AS-FAIL: PyYAML not installed (pip install pyyaml); "
             "this guard must not silently pass")

fails = []
readers = collections.defaultdict(set)
writers = collections.defaultdict(set)
files = sorted(glob.glob(".github/workflows/*.yml") + glob.glob(".github/actions/*/action.yml"))
for path in files:
    doc = yaml.safe_load(open(path))
    jobs = doc.get("jobs") or {"(action)": doc.get("runs", {})}
    for job, body in jobs.items():
        for step in body.get("steps") or []:
            uses = step.get("uses", "")
            where = f"{path} {job}: {uses}"
            if uses.startswith(("actions/cache@", "Swatinem/rust-cache@")):
                fails.append(f"{where} saves from any ref")
            if uses.startswith("actions/cache/save@") and \
                    "github.ref == 'refs/heads/main'" not in str(step.get("if")):
                fails.append(f"{where} has no main-only `if`")
            if uses == "./.github/actions/cargo-deps":
                args = step["with"]
                side = writers if args.get("save") else readers
                side[args["name"]].add(f"{path} {job}")

for name in sorted(readers.keys() | writers.keys()):
    if len(writers[name]) != 1:
        fails.append(f"cargo-deps name {name!r} has {len(writers[name])} writing jobs, "
                     f"want 1: {sorted(writers[name] or readers[name])}")
if not readers:
    fails.append("no cargo-deps reader found: this guard reads the wrong files")

for f in fails:
    print(f"FAIL: {f}")
print(f"{len(files)} files, {len(readers)} cargo-deps names, {len(fails)} failures")
sys.exit(bool(fails))
PY
