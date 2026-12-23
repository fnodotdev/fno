"""`cleanup --merged` goes through a long list over several passes.

The daemon bounds each pass. A pass that always starts at the top never judges
the end of a list longer than its bound, so each pass starts after the last
tree the one before it judged. Leftover probe checkouts go first.
"""
import os
import subprocess
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
LIFECYCLE = REPO_ROOT / "scripts" / "lib" / "worktree-lifecycle.sh"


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
    assert position.read_text() == f"{tmp / 'd'}\n"

    # The stored tree is gone, and the order still holds.
    position.write_text(f"{tmp / 'bb'}\n")
    resumed = _cleanup(repo, tmp, "--position-file", str(position))
    assert judged(resumed) == ["c", "d", "a", "b"]

    # A pass with no time left says so and moves nothing.
    stopped = _cleanup(repo, tmp, "--position-file", str(position), "--stop-after", "0")
    assert judged(stopped) == []
    assert "enumerated 4 judged 0" in stopped[-1]
    assert "stopped at 0 of 4" in stopped[-1]
    assert position.read_text() == f"{tmp / 'b'}\n"


def test_only_a_dead_and_old_probe_checkout_is_a_leftover(tmp_path: Path) -> None:
    tmp = tmp_path.resolve()
    repo = _repo(tmp, ["a"])
    done = subprocess.Popen(["true"])
    done.wait()
    old, now = (time.time_ns() - 2 * 3600 * 10**9, time.time_ns())
    elsewhere = tmp / "elsewhere"
    elsewhere.mkdir()
    dead = tmp / f"fno-probe-root-{done.pid}-{old}"
    kept = [
        tmp / f"fno-probe-root-{os.getpid()}-{old}",
        tmp / f"fno-probe-root-{done.pid}-{now}",
        tmp / f"fno-probe-root-{done.pid}-{old}-x",
        elsewhere / f"fno-probe-root-{done.pid}-{old}",
    ]
    for tree in [dead, *kept]:
        _git(repo, "worktree", "add", "-q", "--detach", str(tree))
    # What a killed `git worktree add` leaves: a locked entry and no folder.
    _git(repo, "worktree", "lock", "--reason", "initializing", str(dead))
    subprocess.run(["/bin/rm", "-r", str(dead)], check=True)

    dry = _cleanup(repo, tmp)
    assert [x for x in dry if "probe leftover" in x and str(dead) in x]
    assert str(dead) in _git(repo, "worktree", "list")

    _cleanup(repo, tmp, "--apply")
    listed = _git(repo, "worktree", "list", "--porcelain").splitlines()
    assert f"worktree {dead}" not in listed
    for tree in kept:
        assert f"worktree {tree}" in listed
