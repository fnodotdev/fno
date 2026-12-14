"""x-c1c7: batch blueprints, up to three per session, one plan per shape.

Static, blocking: the lead skill's dispatch step states the number (a rule
without a number is advice nobody applies). It asserts a positive marker,
never an absence.

The behavioral check lives in `evals/bank/capability-blueprint-batching.yaml`,
graded by a plain awk probe over the worker's `dispatch-plan.md`.
"""
from __future__ import annotations

import re
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[3]
LEAD_SKILL = REPO_ROOT / "skills" / "lead" / "references" / "once.md"


def _section_3d(text: str) -> str:
    match = re.search(
        r"\*\*3d\..*?(?=\n### 4\. Kick off)", text, re.S
    )
    assert match, "3d batching block not found in lead/references/once.md"
    return match.group(0)


def test_3d_states_the_number_three():
    section = _section_3d(LEAD_SKILL.read_text())
    assert re.search(r"\bthree\b|\b3\b", section, re.I), (
        "3d block names no count; a rule without a number is advice nobody applies"
    )


# The unplanned batching note and the undispatched command/note invariants moved
# with build_board into the Rust collector (x-25b8): lead_board.rs
# unplanned_note_names_the_batch_and_undispatched_names_the_target covers them.
