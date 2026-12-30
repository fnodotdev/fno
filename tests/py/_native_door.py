"""The shared native door: tests that drive this checkout's fno-agent
binary resolve it through the same finder and skip the same way."""
from __future__ import annotations

import os
import subprocess

import pytest


def run_native(*args: str, cwd=None) -> tuple[int, str, str]:
    """Run `fno-agent <args>`; skip when this checkout has no dev build.

    ``cwd`` pins the child's working directory (config candidates start at
    ``cwd/.fno``); None inherits the test process's.
    """
    from _bins import find_dev_binary, resolve_binary

    binary = find_dev_binary() or resolve_binary()
    if binary is None:
        pytest.skip("no fno-agent dev build (cargo build -p fno-agent)")
    proc = subprocess.run(
        [str(binary), *args],
        capture_output=True,
        text=True,
        env={**os.environ, "FNO_TRACKER_BACKEND": "graph", "FNO_FRONT_DOOR": "1"},
        cwd=None if cwd is None else str(cwd),
    )
    return proc.returncode, proc.stdout, proc.stderr
