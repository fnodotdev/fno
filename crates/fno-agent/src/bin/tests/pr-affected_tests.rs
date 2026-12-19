use super::{select_jobs, Selection};

fn paths(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn full(skill_bundles: bool) -> Selection {
    Selection {
        skill_bundles,
        ..Selection::lanes(true, true, true)
    }
}

#[test]
fn a_light_only_diff_skips_the_full_lanes() {
    for changed in [
        paths(&["docs/usage.md", "README.md", "docs/img/flow.png"]),
        paths(&["skills/target/SKILL.md", "skills/target/scripts/x.sh"]),
        paths(&["hooks/context-nudge.sh"]),
    ] {
        let sel = select_jobs("pull_request", Some(&changed), Some(&[]));
        assert_eq!(sel, Selection::lanes(false, false, false), "{changed:?}");
    }
}

#[test]
fn a_crates_only_diff_runs_every_lane() {
    // A menu surface (the command table) and a shared lib live under
    // crates/ too: their change reaches the fno crate's cap tests and
    // the Python suite through the native doors, so the narrow
    // fno-agent-only selection that used to skip the mux lanes and the
    // full Python shards is gone.
    for changed in [
        paths(&["crates/fno-agent/src/lib.rs"]),
        paths(&["crates/fno-agent/src/pr_steward_prompt.md", "docs/usage.md"]),
        paths(&["crates/fno/src/main.rs"]),
        paths(&["crates/fno-agent/src/lib.rs", "crates/fno/src/main.rs"]),
        paths(&["crates/fno-agent/Cargo.lock"]),
        paths(&["crates/fno/command-names.tsv"]),
    ] {
        let sel = select_jobs("pull_request", Some(&changed), Some(&[]));
        assert_eq!(sel, Selection::lanes(true, true, true), "{changed:?}");
    }
}

#[test]
fn any_other_code_or_lane_input_runs_every_lane() {
    for changed in [
        paths(&["docs/usage.md", "cli/tests/unit/test_example.py"]),
        paths(&["crates/fno-agent/src/lib.rs", "cli/src/fno/paths.py"]),
        paths(&["crates/fno-agent/src/paths.rs"]),
        paths(&["tests/fixtures/report.md"]),
        paths(&["docs/env-vars.md"]),
        paths(&["docs/architecture/background-processes.md"]),
        paths(&["docs/architecture/decision-record.md"]),
        paths(&["docs/config.example.toml"]),
        paths(&["docs/configuration-guide.md"]),
        paths(&["docs/mux-key-reference.md"]),
        paths(&["skills/x/SKILL.md", "scripts/ci/check.sh"]),
        paths(&[]),
    ] {
        let sel = select_jobs("pull_request", Some(&changed), Some(&[]));
        assert_eq!(sel, full(changed.is_empty()), "{changed:?}");
    }
    for event in ["push", "schedule", "workflow_dispatch"] {
        assert_eq!(select_jobs(event, None, None), full(false), "{event}");
    }
    assert_eq!(select_jobs("pull_request", None, Some(&[])), full(true));
}

#[test]
fn a_changed_bundled_canonical_script_selects_the_freshness_check() {
    // The 2026-09-28 specimen (fixture-date-ok: names a real historical
    // drift event, not a live fixture value): scripts/validate-plan.sh is a
    // source named in skill-bundles.yaml; skills/blueprint and
    // skills/execute carry the destinations it drifted.
    let watched = paths(&[
        "scripts/validate-plan.sh",
        "skills/blueprint/scripts/validate-plan.sh",
        "skills/execute/scripts/validate-plan.sh",
    ]);
    let changed = paths(&["scripts/validate-plan.sh"]);
    let sel = select_jobs("pull_request", Some(&changed), Some(&watched));
    assert!(
        sel.skill_bundles,
        "a source change must select the freshness check"
    );
    let changed = paths(&["docs/usage.md", "skills/blueprint/scripts/validate-plan.sh"]);
    let sel = select_jobs("pull_request", Some(&changed), Some(&watched));
    assert!(
        sel.skill_bundles,
        "a destination change must select the freshness check"
    );
}

#[test]
fn an_unreadable_manifest_fails_the_freshness_job_on() {
    let changed = paths(&["docs/usage.md"]);
    let sel = select_jobs("pull_request", Some(&changed), None);
    assert!(sel.skill_bundles);
}

#[test]
fn bad_git_revision_fails_closed() {
    let Some(paths) = super::changed_paths("missing-pr-base", "missing-pr-head") else {
        assert_eq!(select_jobs("pull_request", None, Some(&[])), full(true));
        return;
    };
    assert!(!paths.is_empty());
    panic!("an invalid revision range unexpectedly produced changed paths");
}
