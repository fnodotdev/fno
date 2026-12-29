"""Contract tests for the review skill's active-instruction preflight."""

from __future__ import annotations

from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[3]
REVIEW_SKILL = ROOT / "skills" / "review" / "SKILL.md"


def test_active_skill_freshness_runs_before_review_router() -> None:
    text = REVIEW_SKILL.read_text(encoding="utf-8")
    probe = 'fno doctor plugin-file "$SKILL_DIR/SKILL.md"'
    router = "## Step 1: Resolve the mode"

    assert probe in text
    assert "PLUGIN_FILE_STALE" in text
    assert text.index(probe) < text.index(router)


def test_stale_skill_warns_and_continues(tmp_path: Path) -> None:
    text = REVIEW_SKILL.read_text(encoding="utf-8")
    preflight = text.split("```bash\n", 1)[1].split("\n```", 1)[0]
    fake = tmp_path / "fno"
    fake.write_text("#!/bin/sh\necho 'PLUGIN_FILE_STALE active_sha256=old source_sha256=new'\nexit 3\n", encoding="utf-8")
    fake.chmod(0o755)
    result = subprocess.run(
        ["/bin/sh", "-c", preflight + '\nprintf "review continued\\n"'],
        env={"PATH": str(tmp_path), "SKILL_DIR": str(tmp_path)},
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0
    assert "review warning" in result.stdout
    assert "active_sha256=old source_sha256=new" in result.stdout
    assert result.stdout.count("review warning") == 1
    assert "review continued" in result.stdout
