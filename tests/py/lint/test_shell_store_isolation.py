"""Shell tests that write the backlog carry a store-isolation marker.

The sandbox e2e journey pinned FNO_AGENT_HOME, FNO_CLAIMS_ROOT and
FNO_CONFIG but wrote the config empty, so its host-side `backlog idea`
resolved the caller's real store: the loop node landed on the operator's
board. FNO_AGENT_HOME relocates the agents dir; it never moves the backlog.
The sanctioned shell sandbox is a declared state_dir (docs/path-config.md,
"Sandbox a shell reproduction"), optionally with FNO_HOME arming the store
keeper's write fence.

This contract keeps the shell tree honest: a tests/**/*.sh file whose
non-comment lines invoke a backlog write door through a binary must carry
an isolation marker somewhere in the file. A pinned HOME, a declared
state_dir, FNO_HOME, FNO_STATE_DIR, a stubbed binary, or an explicit
--graph/--store path all count. Quoted-prose files are named exemptions;
the list only shrinks.
"""

import re
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]

WRITE_DOOR = re.compile(
    r"(fno|fno-agent)\S*\s+backlog\s+"
    r"(idea|intake|add\b|scoped|plan\b|contain|capture|import"
    r"|update|note|move|done\b|defer|queue|retract|reopen)\b"
)

MARKER = re.compile(
    r"\bHOME="  # a pinned home; _-suffixed names (E2E_HOST_HOME) do not match
    r"|state_dir"
    r"|FNO_HOME="
    r"|FNO_STATE_DIR="
    r"|fno-stub"
    r'|FNO="'
    r"|--graph "
    r"|--store "
    r'|PATH="[^"]*:\$PATH"'  # a stub dir prepended to PATH shadows the real binary
)

# Files that quote a write door without ever exec'ing a binary. The reason
# is the review contract: an entry without a real reason is a bug here.
EXEMPT = {
    "tests/ci/test_check_skill_snippets.sh": (
        "snippet fixtures quote the door inside single-quoted strings; the "
        "file never execs a binary"
    ),
    "tests/skills/test_pr_oos_tracking_contract.sh": (
        "a text check over rendered doc sections, not a call"
    ),
}


def test_shell_backlog_writes_carry_isolation_markers():
    offenders: list[str] = []
    for path in sorted(REPO.joinpath("tests").rglob("*.sh")):
        rel = path.relative_to(REPO).as_posix()
        if rel in EXEMPT:
            continue
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        writes = [ln for ln in lines if not ln.lstrip().startswith("#") and WRITE_DOOR.search(ln)]
        if not writes:
            continue
        if not any(MARKER.search(ln) for ln in lines):
            offenders.append(
                f"{rel}: {len(writes)} write-door line(s), no isolation marker. "
                "Sandbox the store (docs/path-config.md, 'Sandbox a shell "
                "reproduction') or add a named exemption with its reason."
            )
    assert not offenders, "\n".join(offenders)
