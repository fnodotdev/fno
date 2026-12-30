#!/usr/bin/env bash
# tests/ci/test_main_exact_head_correctness.sh
#
# Contract for the two external-correctness capabilities that must run on
# every pull request and every main head. This intentionally does not enforce
# parity with the historical PR check count: PR-only metadata, formatting,
# packaging, and harness checks remain deliberately scoped to PRs or releases.

set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

python3 - <<'PY'
import os
import pathlib
import re
import subprocess
import sys
import tempfile

try:
    import yaml
except ImportError:
    sys.exit("SKIP-AS-FAIL: PyYAML not installed (pip install pyyaml); "
             "this workflow contract must not silently pass")


def load(path):
    with open(path) as handle:
        return yaml.safe_load(handle)


def event_map(workflow):
    # PyYAML 1.1 parses the YAML 1.2 key `on` as True.
    return workflow.get("on", workflow.get(True, {})) or {}


fails = []


def check(condition, message):
    if condition:
        print(f"  ok: {message}")
    else:
        print(f"  FAIL: {message}")
        fails.append(message)


guards = load(".github/workflows/guards.yml")
guards_events = event_map(guards)
guards_jobs = guards["jobs"]
guards_pull = guards_events.get("pull_request") or {}
guards_push = guards_events.get("push") or {}

check("pull_request" in guards_events and "paths" not in guards_pull,
      "guards pull_request is unfiltered")
check(guards_push.get("branches") == ["main"] and "paths" not in guards_push,
      "guards push runs on every main head without paths")
check("guards-pr" in guards_jobs and
      guards_jobs["guards-pr"].get("if") == "github.event_name == 'pull_request'",
      "guards-pr remains PR-only")
check("check-pr-node-closure" in guards_jobs and
      guards_jobs["check-pr-node-closure"].get("if") == "github.event_name == 'pull_request'",
      "check-pr-node-closure (folded from pr-node-closure.yml) remains PR-only")

guards_steps = guards_jobs.get("guards", {}).get("steps") or []
guards_run = "\n".join(str(step.get("run", "")) for step in guards_steps)
check("bash scripts/ci/check-no-internal-refs.sh" in guards_run,
      "guards job runs the folded internal-refs check")
check(guards_jobs.get("guards", {}).get("if") in (None, ""),
      "guards job has no job-level if; it runs on PR and main")

static = guards_jobs.get("main-python-static")
check(static is not None, "named Python static-correctness job exists")
if static is not None:
    check(static.get("name") == "Python static correctness (495 sources)",
          "Python static-correctness check has its visible name")
    # The exact number is tuning (the job-level budget was raised 5 -> 15
    # when steps were re-bounded); the contract is that the lane is bounded.
    check(static.get("timeout-minutes") is not None,
          "Python static-correctness job carries a timeout")
    steps = static.get("steps") or []
    setup = [step for step in steps if step.get("uses") == "./.github/actions/guards-setup"]
    check(bool(setup), "Python static-correctness job uses guards-setup")
    run = "\n".join(str(step.get("run", "")) for step in steps)
    check("bash scripts/ci/check-python-static.sh" in run,
          "Python static-correctness runs the one shared static script")
    check(static.get("if") in (None, ""),
          "Python static-correctness is eligible on PR and main events")

# The pinned commands live in the shared script CI, fno doctor test, and the
# merge-result probe all run; pin them there.
script = open("scripts/ci/check-python-static.sh").read()
check("set -euo pipefail" in script,
      "static script stops before its success marker on failure")
RUFF_CMD = "${RUFF:-uvx ruff} check --no-respect-gitignore --color=never --output-format=concise"
check(RUFF_CMD in script,
      "static script runs the exact Ruff command")
ruff_at = script.index(RUFF_CMD) if RUFF_CMD in script else -1
marker = "python-static: checked"
marker_at = script.index(marker) if marker in script else -1
count_guard = 'if [ "$python_files" -eq 0 ]; then'
count_guard_at = script.index(count_guard) if count_guard in script else -1
check(ruff_at >= 0 and marker_at > ruff_at,
      "Python success marker follows Ruff")
check(bool(re.search(r"find\s+\..*-name ['\"]\*\.py['\"]", script)) and
      count_guard_at >= 0 and count_guard_at < ruff_at and
      "exit 1" in script[count_guard_at:ruff_at],
      "static script refuses a zero Python-file count")

rust = load(".github/workflows/rust-ci.yml")
rust_events = event_map(rust)
rust_jobs = rust["jobs"]
rust_push = rust_events.get("push") or {}
rust_pull = rust_events.get("pull_request") or {}
check(rust_push.get("branches") == ["main"] and "paths" not in rust_push,
      "rust-ci push runs on every main head without paths")
check("paths" in rust_pull and rust_pull["paths"],
      "rust-ci pull_request keeps its existing path filter")
check(str((rust.get("concurrency") or {}).get("cancel-in-progress", "")) ==
      "${{ github.event_name == 'pull_request' }}",
      "rust-ci never cancels a running main run")
for name in ("audit",):
    check(name in rust_jobs and rust_jobs[name].get("if") in (None, ""),
          f"rust-ci {name} is not PR-only")
check(rust_jobs.get("fmt", {}).get("if") == "github.event_name == 'pull_request'",
      "rust-ci pinned formatting is explicitly PR-only")

cli = load(".github/workflows/cli-ci.yml")
cli_events = event_map(cli)
cli_push = cli_events.get("push") or {}
check(cli_push.get("branches") == ["main"] and cli_push.get("paths"),
      "cli-ci remains scoped to relevant main pushes")
check(str((cli.get("concurrency") or {}).get("cancel-in-progress", "")) ==
      "${{ github.event_name == 'pull_request' }}",
      "cli-ci never cancels a running main run; release.yml reads its push runs")
check("github.event_name == 'push' && 'push:main'" in str((cli.get("concurrency") or {}).get("group", "")),
      "cli-ci main pushes share one group, apart from nightly and manual runs")
codeql_cc = load(".github/workflows/codeql.yml").get("concurrency") or {}
check(codeql_cc.get("cancel-in-progress") is False
      and "github.event_name == 'push' && 'push:main'" in str(codeql_cc.get("group", "")),
      "CodeQL main pushes share one group and never cancel a running analysis")
check("github.sha" in str((rust.get("concurrency") or {}).get("group", "")),
      "rust-ci keeps a run for every main commit; release.yml picks from those")
check(bool(cli_events.get("schedule")),
      "cli-ci schedules a full run even when main is quiet")
cli_jobs = cli["jobs"]
for name in ("tests-py", "smoke-rest"):
    job_if = str(cli_jobs.get(name, {}).get("if", ""))
    check("needs.pr-affected.outputs.python_full" in job_if
          and "!cancelled()" in job_if,
          f"cli-ci {name} is eligible when the non-PR selector says full")
for name in ("test-agents", "test-agents-integration", "test-mux", "test-mux-integration"):
    job_if = str(cli_jobs.get(name, {}).get("if", ""))
    check("needs.pr-affected.outputs.cargo" in job_if
          and "!cancelled()" in job_if,
          f"cli-ci {name} is eligible when the non-PR selector says full")

main_bins = load(".github/workflows/main-binaries.yml")
main_bins_cc = main_bins.get("concurrency") or {}
check(main_bins_cc.get("cancel-in-progress") is False,
      "main-binaries never cancels a build in flight; a merge burst would publish nothing")
check("github.sha" in str(main_bins_cc.get("group", "")),
      "main-binaries groups runs per commit, so no pending run is displaced")

# The publish step runs for real against a fake gh that logs its calls.
upload = next(step["run"] for step in main_bins["jobs"]["publish"]["steps"]
              if "fno-bin-latest.txt" in step.get("run", ""))
FAKE_GH = '''#!/usr/bin/env bash
echo "$*" >> "$CALLS"
case "$*" in
  *"release download"*) echo "oldrev linux-x64" ;;
  *compare*) echo "$REL" ;;
  *"--jq .id"*) echo 1 ;;
esac
'''
for ref, rel, writes in (("refs/heads/feature/x", "ahead", False),
                         ("refs/heads/feature/x", "diverged", False),
                         ("refs/heads/main", "ahead", True),
                         ("refs/heads/main", "diverged", True),
                         ("refs/heads/main", "behind", False)):
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "dist").mkdir()
        (root / "dist/fno-agent-linux-x64.tar.gz").write_text("bin")
        (root / "dist/fno-symbols-linux-x64.tar.gz").write_text("sym")
        (root / "gh").write_text(FAKE_GH)
        (root / "gh").chmod(0o755)
        env = dict(os.environ, PATH=f"{tmp}:{os.environ['PATH']}", CALLS=f"{tmp}/calls",
                   REL=rel, REPO="o/r", REV="newrev", PACK="pack", GITHUB_REF=ref, GITHUB_SHA="sha")
        done = subprocess.run(["bash", "-c", upload], cwd=tmp, env=env,
                              capture_output=True, text=True, check=False)
        uploads = [line for line in (root / "calls").read_text().splitlines()
                   if line.startswith("release upload")]
        check(done.returncode == 0
              and any("fno-bin-newrev-linux-x64.tar.gz" in line for line in uploads)
              and any(line.endswith(" fno-bin-latest.txt") for line in uploads) == writes,
              f"main-binaries on {ref}, {rel}: tarballs go up, manifest {'moves' if writes else 'stays'}")

publish = load(".github/workflows/crates-publish.yml")
publish_jobs = publish["jobs"]
check(publish_jobs.get("dry-run", {}).get("if") == "github.event_name == 'pull_request'",
      "crate dry-runs remain PR-only")
check("publish" not in publish_jobs,
      "crates-publish.yml carries no publish job; publishing lives in release.yml")

# release.yml is the one release workflow: its publish job is the single
# approval click (the release environment) and only ever runs for rc/stable;
# the nightly publishes with no approval and no v* tag.
release = load(".github/workflows/release.yml")
release_events = event_map(release)
release_jobs = release["jobs"]
release_dispatch = (release_events.get("workflow_dispatch") or {}).get("inputs") or {}
check(sorted((release_dispatch.get("channel") or {}).get("options") or []) == ["nightly", "rc", "stable"],
      "release.yml dispatches a channel among nightly, rc and stable")
check("schedule" in release_events,
      "release.yml runs the nightly on a schedule")
check((release_dispatch.get("dry_run") or {}).get("type") == "boolean",
      "release.yml carries the dry_run rehearsal input")
publish_job = release_jobs.get("publish") or {}
check(publish_job.get("environment") == "${{ needs.resolve.outputs.channel == 'stable' && 'release' || 'release-rc' }}",
      "release.yml's publish job puts stable behind the release approval environment and an rc in release-rc")
check((publish_job.get("needs") or []) == ["resolve", "binaries", "replace-waiting-stable"],
      "release.yml's publish job runs after resolve, the binaries build workflow and the waiting-run replace")
# Channel routing resolved through the resolve job's outputs; the group is
# per channel and the nightly-dispatched rc cancels a still-running candidate.
publish_if = str(publish_job.get("if", ""))
check("needs.resolve.outputs.channel != 'nightly'" in publish_if,
      "release.yml's publish job runs only for rc or stable")
check("!cancelled()" in publish_if and "!failure()" not in publish_if
      and "needs.resolve.result == 'success'" in publish_if
      and "needs.binaries.result == 'success'" in publish_if
      and "needs.replace-waiting-stable.result" not in publish_if,
      "release.yml's publish job names its needs' results: resolve and binaries succeed, the replace never gates it")
# A job that needs publish inherits the skipped replace-waiting-stable ancestor
# through the implicit success(), so each names publish's result under a
# status function.
for dependent, dep_job in release_jobs.items():
    if "publish" in (dep_job.get("needs") or []):
        dep_if = str(dep_job.get("if", ""))
        check("!cancelled()" in dep_if and "needs.publish.result == 'success'" in dep_if,
              f"release.yml's {dependent} job names publish's result under a status function")
nightly_if = str((release_jobs.get("publish-nightly") or {}).get("if", ""))
check("needs.resolve.outputs.channel == 'nightly'" in nightly_if,
      "release.yml's nightly job runs only for the nightly channel")
check(str((release.get("concurrency") or {}).get("group", "")) == "release-${{ inputs.channel || 'nightly' }}${{ inputs.channel == 'stable' && format('-{0}', github.run_id) || '' }}"
      and str((release.get("concurrency") or {}).get("cancel-in-progress", "")) == "${{ inputs.channel == 'rc' && inputs.from_nightly == true }}",
      "release.yml serializes rc and nightly per channel, gives each stable run its own group, and the dispatched rc cancels in progress")
check("release-publish-stable" in str((publish_job.get("concurrency") or {}).get("group", ""))
      and (publish_job.get("concurrency") or {}).get("cancel-in-progress") is False,
      "release.yml's publish job serializes approved stable publishes and never cancels one in progress")
replace_job = release_jobs.get("replace-waiting-stable") or {}
replace_if = str(replace_job.get("if", ""))
check(replace_job.get("needs") == ["resolve", "binaries"]
      and "channel == 'stable'" in replace_if and "inputs.dry_run != true" in replace_if
      and (replace_job.get("permissions") or {}).get("actions") == "write",
      "release.yml's replace-waiting-stable job runs for a real stable run after the builds, with actions: write")
check("pending_deployments" not in open(".github/workflows/release.yml").read(),
      "release.yml never touches pending_deployments: the approval stays with a person")

# Build workflows are callable and build-only: release.yml calls them and owns
# every publish leg; stable's legs sit behind the release-environment approval.
for wf_name in ("release-binaries.yml",):
    wf = load(f".github/workflows/{wf_name}")
    wf_events = event_map(wf)
    call_inputs = (wf_events.get("workflow_call") or {}).get("inputs") or {}
    check("version" in call_inputs and "ref" in call_inputs,
          f"{wf_name} is callable with version and ref inputs")
    check("push" not in wf_events,
          f"{wf_name} never fires on a tag or branch push")
    wf_jobs = wf["jobs"]
    check(not any(j in wf_jobs for j in ("release", "publish-pypi", "update-homebrew-tap", "publish")),
          f"{wf_name} carries no publish leg; publishing lives in release.yml")

if fails:
    print(f"{len(fails)} workflow contract assertion(s) failed", file=sys.stderr)
    sys.exit(1)
print("test_main_exact_head_correctness: ALL PASS")
PY
