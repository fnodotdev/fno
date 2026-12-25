"""`cleanup --merged` goes through a long list over several passes.

The daemon bounds each pass. A pass that always starts at the top never judges
the end of a list longer than its bound, so each pass starts after the last
tree the one before it judged. What a dead job of fno left goes first.
"""
import os
import subprocess
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
LIFECYCLE = REPO_ROOT / "scripts" / "lib" / "worktree-lifecycle.sh"
ARCHIVE = REPO_ROOT / "scripts" / "setup" / "archive-worktree.sh"


def _git(cwd: Path, *args: str) -> str:
    r = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)
    assert r.returncode == 0, f"git {' '.join(args)} failed: {r.stderr}"
    return r.stdout


def _repo(tmp: Path, names: list[str]) -> Path:
    origin, repo = tmp / "origin.git", tmp / "repo"
    _git(tmp, "init", "-q", "--bare", "-b", "main", str(origin))
    _git(tmp, "clone", "-q", str(origin), str(repo))
    _git(repo, "config", "user.email", "t@example.com")
    _git(repo, "config", "user.name", "t")
    _git(repo, "checkout", "-q", "-B", "main")
    _git(repo, "commit", "-q", "--allow-empty", "-m", "seed")
    _git(repo, "push", "-q", "origin", "main")
    for name in names:
        _git(repo, "worktree", "add", "-q", "-b", name, str(tmp / name))
    return repo


def _cleanup(repo: Path, tmp: Path, *args: str) -> list[str]:
    """Every tree is kept: the stand-in gate answers no, one line per path."""
    gate = tmp / "gate"
    gate.write_text(
        "#!/bin/sh\n"
        '[ "$2" = "--batch" ] || { echo "single" >> "$0.singles"; exit 2; }\n'
        "while IFS= read -r p; do\n"
        "  echo \"$p\" >> \"$0.asked\"\n"
        "  printf '%s\\treapable=no reason=modified-tracked\\n' \"$p\"\n"
        "done\n"
    )
    gate.chmod(0o755)
    env = {**os.environ, "FNO_AGENT_BIN": str(gate), "TMPDIR": str(tmp)}
    r = subprocess.run(
        ["bash", str(LIFECYCLE), "cleanup", "--merged", *args],
        cwd=repo, env=env, capture_output=True, text=True, timeout=90,
    )
    assert r.returncode == 0, r.stderr
    assert not (tmp / "gate.singles").exists(), "the list was asked one by one"
    return r.stdout.splitlines()


def test_a_pass_starts_after_the_last_judged_tree(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    repo = _repo(tmp, ["a", "b", "c", "d"])
    position = tmp / "state" / "cleanup.position"

    def judged(lines: list[str]) -> list[str]:
        return [x.split()[-2].rsplit("/", 1)[-1] for x in lines if x.startswith("kept")]

    first = _cleanup(repo, tmp, "--position-file", str(position))
    assert judged(first) == ["a", "b", "c", "d"]
    asked = tmp / "gate.asked"
    assert asked.read_text().splitlines() == [str(tmp / n) for n in "abcd"]
    assert position.read_text() == f"{tmp / 'd'}\n"

    # The stored tree is gone, and the order still holds.
    position.write_text(f"{tmp / 'bb'}\n")
    resumed = _cleanup(repo, tmp, "--position-file", str(position))
    assert judged(resumed) == ["c", "d", "a", "b"]

    # A pass with no time left says so and moves nothing. It asks the judge
    # about no tree: the judge reads a tree only when the loop reaches it.
    asked.unlink()
    stopped = _cleanup(repo, tmp, "--position-file", str(position), "--stop-after", "0")
    assert not asked.exists(), asked.read_text()
    assert judged(stopped) == []
    assert "enumerated 4 judged 0" in stopped[-1]
    assert "stopped at 0 of 4" in stopped[-1]
    assert position.read_text() == f"{tmp / 'b'}\n"


def test_a_stuck_judge_costs_one_bound_then_each_tree_is_asked_alone(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    repo = _repo(tmp, ["a", "b", "c"])
    gate = tmp / "gate"
    gate.write_text(
        "#!/bin/sh\n"
        'if [ "$2" = "--batch" ]; then sleep 8; exit 0; fi\n'
        'echo "$3" >> "$0.singles"\n'
        "echo 'reapable=no reason=modified-tracked'\n"
        "exit 1\n"
    )
    gate.chmod(0o755)
    env = {**os.environ, "FNO_AGENT_BIN": str(gate), "TMPDIR": str(tmp), "FNO_WT_ASK_WAIT_S": "1"}
    started = time.monotonic()
    r = subprocess.run(
        ["bash", str(LIFECYCLE), "cleanup", "--merged"],
        cwd=repo, env=env, capture_output=True, text=True, timeout=60,
    )
    assert r.returncode == 0, r.stderr
    # Under the judge's 8 s sleep, which must also end before the leak census.
    assert time.monotonic() - started < 6, "the sweep waited on the stuck judge"
    kept = [x.split()[-2].rsplit("/", 1)[-1] for x in r.stdout.splitlines() if x.startswith("kept")]
    assert kept == ["a", "b", "c"]
    singles = (tmp / "gate.singles").read_text().splitlines()
    assert [s.rsplit("/", 1)[-1] for s in singles] == ["a", "b", "c"]


def test_only_a_dead_and_old_job_checkout_is_a_leftover(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    repo = _repo(tmp, ["a"])
    done = subprocess.Popen(["true"])
    done.wait()
    old, now = (time.time_ns() - 2 * 3600 * 10**9, time.time_ns())
    elsewhere = tmp / "elsewhere"
    elsewhere.mkdir()
    jobs = tmp / "fno-short"
    jobs.mkdir()
    dead = tmp / f"fno-probe-root-{done.pid}-{old}"
    also_dead = [jobs / f"fno-probe-root-{done.pid}-{old + 1}", jobs / "fno-bank-pr-old"]
    kept = [
        tmp / f"fno-probe-root-{os.getpid()}-{old}",
        tmp / f"fno-probe-root-{done.pid}-{now}",
        tmp / f"fno-probe-root-{done.pid}-{old}-x",
        elsewhere / f"fno-probe-root-{done.pid}-{old}",
        elsewhere / "fno-bank-pr-old-too",
    ]
    ours = [jobs / f"fno-probe-root-{os.getpid()}-{old + 1}", jobs / "fno-bank-pr-new", jobs / "ref-main"]
    for tree in [dead, *also_dead, *kept, *ours]:
        _git(repo, "worktree", "add", "-q", "--detach", str(tree))
    two_days_ago = time.time() - 2 * 86400
    for tree in [also_dead[1], kept[-1], ours[-1]]:
        os.utime(tree / ".git", (two_days_ago, two_days_ago))
    # What a killed `git worktree add` leaves: a locked entry and no folder.
    _git(repo, "worktree", "lock", "--reason", "initializing", str(dead))
    subprocess.run(["/bin/rm", "-r", str(dead)], check=True)

    dry = _cleanup(repo, tmp)
    leftovers = [x.split()[-1] for x in dry if "job leftover" in x]
    assert sorted(leftovers) == sorted(map(str, [dead, *also_dead]))
    asked = (tmp / "gate.asked").read_text().splitlines()
    for tree in ours:
        assert [x for x in dry if x.startswith("kept (permanent)") and str(tree) in x]
        assert str(tree) not in asked
    assert str(dead) in _git(repo, "worktree", "list")

    _cleanup(repo, tmp, "--apply")
    listed = _git(repo, "worktree", "list", "--porcelain").splitlines()
    for tree in [dead, *also_dead]:
        assert f"worktree {tree}" not in listed
    for tree in [*kept, *ours]:
        assert f"worktree {tree}" in listed


def _archive(tree: Path, tmp: Path, receipt: str, *args: str) -> subprocess.CompletedProcess:
    """The gate answers `receipt`, the state file is in a space, `fno` reads its claim."""
    bin_dir, manifest = tmp / "bin", tmp / "space" / "target-state.md"
    bin_dir.mkdir(exist_ok=True)
    manifest.parent.mkdir(exist_ok=True)
    manifest.write_text('graph_node_id: x-aaaa\ntarget_claim_key: "node:x-aaaa"\n')
    gate, fno = bin_dir / "gate", bin_dir / "fno"
    gate.write_text(
        "#!/bin/sh\n"
        f'[ "$1" = worktree-reapable ] && {{ echo "{receipt}"; exit 0; }}\n'
        f'[ "$1 $2" = "state path" ] && {{ echo "{manifest}"; exit 0; }}\n'
        "exit 2\n"
    )
    fno.write_text(f'#!/bin/sh\ncat "{tmp}/claim" 2>/dev/null || exit 1\n')
    gate.chmod(0o755)
    fno.chmod(0o755)
    env = {**os.environ, "FNO_AGENT_BIN": str(gate), "PATH": f"{bin_dir}:{os.environ['PATH']}"}
    return subprocess.run(
        ["bash", str(ARCHIVE), str(tree), "--yes", *args],
        cwd=tree.parent / "repo", env=env, capture_output=True, text=True, timeout=90,
    )


def test_a_changed_tree_goes_only_after_its_save_reads_back(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    repo = _repo(tmp, [])
    (repo / "f").write_text("one\n")
    (repo / "g").write_text("one\n")
    _git(repo, "add", "f", "g")
    _git(repo, "commit", "-q", "-m", "files")
    _git(repo, "push", "-q", "origin", "main")
    (tmp / "claim").write_text('{"state": "free"}')
    receipt = "reapable=yes reason=done-node recoverable_deletions=0 discounted=0 prune_done=aggressive"
    saved, stuck = tmp / "saved", tmp / "stuck"
    for tree in (saved, stuck):
        _git(repo, "worktree", "add", "-q", "-b", tree.name, str(tree))
    (saved / "f").write_text("staged\n")
    _git(saved, "add", "f")
    (saved / "f").write_text("edited\n")

    r = _archive(saved, tmp, receipt, "--done-node")
    assert r.returncode == 0, r.stderr
    assert not saved.exists()
    assert _git(repo, "show", "refs/fno/salvage/x-aaaa:f") == "edited\n"
    assert _git(repo, "show", "refs/fno/salvage/x-aaaa^2:f") == "staged\n"

    # Git cannot save an index that holds an unmerged entry.
    (stuck / "f").write_text("theirs\n")
    _git(stuck, "commit", "-q", "-am", "theirs")
    (repo / "f").write_text("ours\n")
    _git(repo, "commit", "-q", "-am", "ours")
    subprocess.run(["git", "merge", "-q", "main"], cwd=stuck, capture_output=True)
    (stuck / "g").write_text("edited\n")
    r = _archive(stuck, tmp, receipt, "--done-node")
    assert r.returncode == 5, r.stderr
    assert "cannot save the tracked diff: f: needs merge" in r.stderr
    assert (stuck / "g").read_text() == "edited\n"


def test_a_held_claim_named_by_the_space_state_file_keeps_the_tree(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    _repo(tmp, ["parked"])
    receipt = "reapable=yes reason=clean recoverable_deletions=0 discounted=0"
    (tmp / "claim").write_text('{"state": "suspect"}')
    r = _archive(tmp / "parked", tmp, receipt)
    assert r.returncode == 2, r.stderr
    assert "live node claim" in r.stderr
    # No answer about the claim counts as held.
    (tmp / "claim").unlink()
    assert _archive(tmp / "parked", tmp, receipt).returncode == 2
    assert (tmp / "parked").is_dir()

    (tmp / "claim").write_text('{"state": "free"}')
    r = _archive(tmp / "parked", tmp, receipt)
    assert r.returncode == 0, r.stderr
    assert not (tmp / "parked").exists()
