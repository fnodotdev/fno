"""Unit tests for the prod tripwire over fake roots (never the real ones)."""

from __future__ import annotations

import sqlite3
from pathlib import Path

from prod_tripwire import _like_escape, find_leaks, graph_store_leaks, live_roots, snapshot


def test_find_leaks_names_marked_entries_only(tmp_path: Path) -> None:
    root = tmp_path / "watched"
    root.mkdir()
    roots = [(root, 2)]
    basetemp = tmp_path / "pytest-of-u" / "pytest-7"
    markers = {str(basetemp), str(tmp_path / "sandbox")}
    before = snapshot(roots)

    (root / "plan.md").write_text(f"source_doc: {basetemp}/x/plan.md")
    (root / "x-pytest-of-u-pytest-7-y").mkdir()
    (root / "x-pytest-of-u-pytest-8-y").mkdir()
    (root / "stray.txt").write_text("nothing here")
    pruned = root / "worktrees"
    pruned.mkdir()
    (pruned / "x-pytest-of-u-pytest-7-y.md").write_text("x")
    (root / "fno-probe-canary-abc").write_text("x")

    leaks = find_leaks(before, roots, markers)

    assert leaks == [root / "plan.md", root / "x-pytest-of-u-pytest-7-y"]

    # Root selection honors EXPLICIT sandbox declarations only, by canonical
    # path containment: a declared sandbox home is never watched, an
    # undeclared home with a matching layout (even a basename that extends a
    # declared one) stays watched, and an undeclared home keeps today's
    # behavior exactly.
    declared = tmp_path / "fno-test-sandbox-declared"
    (declared / "home" / ".fno").mkdir(parents=True)
    excludes = frozenset({str(declared.resolve())})
    assert live_roots(declared / "home", tmp_path, None, exclude=excludes) == []
    adjacent = tmp_path / "fno-test-sandbox-declaredx"
    (adjacent / "home" / ".fno").mkdir(parents=True)
    adjacent_roots = live_roots(adjacent / "home", tmp_path, None, exclude=excludes)
    assert [path for path, _ in adjacent_roots] == [adjacent / "home" / ".fno"]
    unlabeled = tmp_path / "real-home"
    (unlabeled / ".fno").mkdir(parents=True)
    unlabeled_roots = live_roots(unlabeled, tmp_path, None, exclude=excludes)
    assert [path for path, _ in unlabeled_roots] == [unlabeled / ".fno"]
    # An undeclared home with the sandbox's own layout stays watched: the name
    # alone is never the proof, the runner's declaration is.
    undeclared = tmp_path / "fno-test-sandbox-undeclared"
    (undeclared / "home" / ".fno").mkdir(parents=True)
    undeclared_roots = live_roots(undeclared / "home", tmp_path, None)
    assert [path for path, _ in undeclared_roots] == [undeclared / "home" / ".fno"]


# The graph-store probe: find_leaks diffs paths, so an in-place write into
# the operator's pre-existing graph.db was invisible. The probe reads node
# rows for session tokens instead. Every store here is a tmp sqlite file the
# test seeds itself; the operator's live store is never opened.

_LEAK_MARKER = "/var/folders/xx/pytest-of-bb16/pytest-7"


def _seed_store(db: Path, rows: list[tuple]) -> None:
    connection = sqlite3.connect(db)
    connection.execute(
        "CREATE TABLE nodes (id TEXT, slug TEXT, title TEXT, cwd TEXT,"
        " description TEXT, completion_note TEXT, plan_path TEXT)"
    )
    for row in rows:
        connection.execute("INSERT INTO nodes VALUES (?, ?, ?, ?, ?, ?, ?)", row)
    connection.commit()
    connection.close()


def test_store_probe_finds_a_leaked_row(tmp_path: Path) -> None:
    db = tmp_path / "graph.db"
    _seed_store(db, [("x-leak", "leaked-node", "A fixture node", _LEAK_MARKER, "", "", "")])
    hits = graph_store_leaks(db, {_LEAK_MARKER})
    assert len(hits) == 1, hits
    assert "x-leak" in hits[0]
    assert _LEAK_MARKER in hits[0]


def test_store_probe_silent_on_a_clean_store(tmp_path: Path) -> None:
    db = tmp_path / "graph.db"
    _seed_store(db, [("x-ok", "real-work", "Operator work", "/Users/bb16/code", "", "", "")])
    assert graph_store_leaks(db, {_LEAK_MARKER}) == []


def test_store_probe_passes_a_missing_store(tmp_path: Path) -> None:
    assert graph_store_leaks(tmp_path / "absent" / "graph.db", {_LEAK_MARKER}) == []


def test_store_probe_treats_like_metacharacters_as_literals(tmp_path: Path) -> None:
    db = tmp_path / "graph.db"
    token = "pytest_7%tight"
    _seed_store(
        db,
        [
            ("x-meta", "meta", "h", f"a{token}b", "", "", ""),
            ("x-clean", "clean", "h", "/a/pytestX7Xtightb", "", "", ""),
        ],
    )
    # The underscore token is not a wildcard here: pytestX7Xtight stays unblamed.
    assert len(graph_store_leaks(db, {token})) == 1


def test_like_escape_pins_the_clause() -> None:
    assert _like_escape("a_b%c\\d") == "a\\_b\\%c\\\\d"
