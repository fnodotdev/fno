"""The prod tripwire's graph-store probe.

find_leaks diffs paths, so an in-place write into the operator's pre-existing
graph.db was invisible to the session-finish guard. The probe reads node rows
for session tokens instead. Tests are hermetic: every store here is a tmp
sqlite file the test seeds itself; the operator's live store is never opened.
"""

import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from prod_tripwire import _like_escape, graph_store_leaks  # noqa: E402

MARKER = "/var/folders/xx/pytest-of-bb16/pytest-7"


def _seed(db: Path, rows: list[tuple]) -> None:
    db.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(db)
    connection.execute(
        "CREATE TABLE nodes (id TEXT, slug TEXT, title TEXT, cwd TEXT,"
        " description TEXT, completion_note TEXT, plan_path TEXT)"
    )
    for row in rows:
        connection.execute(
            "INSERT INTO nodes VALUES (?, ?, ?, ?, ?, ?, ?)", row
        )
    connection.commit()
    connection.close()


def test_probe_finds_a_leaked_row(tmp_path):
    db = tmp_path / "graph.db"
    _seed(db, [("x-leak", "leaked-node", "A fixture node", MARKER, "", "", "")])
    hits = graph_store_leaks(db, {MARKER})
    assert len(hits) == 1, hits
    assert "x-leak" in hits[0]
    assert MARKER in hits[0]


def test_probe_silent_on_a_clean_store(tmp_path):
    db = tmp_path / "graph.db"
    _seed(db, [("x-ok", "real-work", "Operator work", "/Users/bb16/code", "", "", "")])
    assert graph_store_leaks(db, {MARKER}) == []


def test_probe_passes_a_missing_store(tmp_path):
    assert graph_store_leaks(tmp_path / "absent" / "graph.db", {MARKER}) == []


def test_probe_treats_like_metacharacters_as_literals(tmp_path):
    db = tmp_path / "graph.db"
    token = "pytest_7%tight"
    _seed(
        db,
        [
            ("x-meta", "meta", "h", f"a{token}b", "", "", ""),
            ("x-clean", "clean", "h", "/a/pytestX7Xtightb", "", "", ""),
        ],
    )
    # The underscore token is not a wildcard here: pytestX7Xtight must stay unblamed.
    assert len(graph_store_leaks(db, {token})) == 1


def test_like_escape_pins_the_clause():
    assert _like_escape("a_b%c\\d") == "a\\_b\\%c\\\\d"
