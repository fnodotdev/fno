// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use crate::loopcheck::plan_fidelity::{
    body_guard_verdict, bounded_spawn, compute_plan_fidelity_from, GateInputs,
};

// Hermetic characterization of the native plan-fidelity gate, replayed
// against goldens captured from the Python leg (`fno do plan fidelity`,
// crates/fno-agent/tests/golden/plan_fidelity/) before that leg deleted.
// The two readers (stop gate + merge gate) share the decision; one suite
// serves both.

const GOLDEN_DIR: &str = "tests/golden/plan_fidelity";

/// The capture clock, pinned so the 180-day window never drifts the fixture
/// rows out of it.
fn pinned_now() -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone;
    chrono::Local
        .with_ymd_and_hms(2026, 11, 15, 12, 0, 0)
        .single()
        .unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    // The joined paths the GateInputs borrows, so the borrows outlive
    // `inputs()` instead of pointing at temporaries it created.
    repo: std::path::PathBuf,
    runs_journal: std::path::PathBuf,
    graph: std::path::PathBuf,
}

fn run_rows() -> Vec<serde_json::Value> {
    use serde_json::json;
    vec![
        json!({"type": "plan", "plan_path": "/x/plans/only-shipped.md", "project": "widget", "session_id": "sess-ship", "completed": "2026-10-30T10:00:00+00:00", "termination_reason": "DonePRGreen"}),
        json!({"type": "plan", "plan_path": "/x/plans/unjoined.md", "project": "widget", "session_id": "sess-u1", "completed": "2026-10-30T10:00:00+00:00"}),
        json!({"type": "plan", "plan_path": "/x/plans/unjoined.md", "project": "widget", "session_id": "sess-u2", "completed": "2026-10-30T11:00:00+00:00"}),
        json!({"type": "plan", "plan_path": "/x/plans/joined.md", "project": "widget", "session_id": "sess-j1", "completed": "2026-10-30T10:00:00+00:00", "termination_reason": "DonePRGreen"}),
        json!({"type": "plan", "plan_path": "/x/plans/forbid.md", "project": "widget", "session_id": "sess-f1", "completed": "2026-10-30T10:00:00+00:00"}),
    ]
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        run(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widget.git",
        ]);
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        crate::loopcheck::seed_run_rows(&dir.path().join("state/events.jsonl"), &run_rows());
        std::fs::write(dir.path().join("state/graph.json"), "[]").unwrap();
        let plans = dir.path().join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        std::fs::write(plans.join("only-shipped.md"), "# plan only-shipped\n").unwrap();
        std::fs::write(plans.join("unjoined.md"), "# plan unjoined\n").unwrap();
        std::fs::write(plans.join("joined.md"), "# plan joined\n").unwrap();
        std::fs::write(
            plans.join("forbid.md"),
            "---\ncarveouts: forbidden\nnode: x-forb\n---\n# plan forbid\n",
        )
        .unwrap();
        Fixture {
            repo: dir.path().join("repo"),
            runs_journal: dir.path().join("state/events.jsonl"),
            graph: dir.path().join("state/graph.json"),
            dir,
        }
    }

    fn root(&self) -> std::path::PathBuf {
        self.dir.path().to_path_buf()
    }

    fn inputs<'a>(
        &'a self,
        plan: &'a str,
        read_body: &'a dyn Fn(u64) -> Option<String>,
        script: Option<&'a std::path::Path>,
    ) -> GateInputs<'a> {
        GateInputs {
            plan_path: plan,
            cwd: &self.repo,
            runs_journal: &self.runs_journal,
            graph_path: &self.graph,
            since_days: 180,
            now: pinned_now(),
            read_body,
            oos_script: script,
        }
    }

    fn no_body(_: u64) -> Option<String> {
        None
    }
}

fn golden(name: &str, root: &std::path::Path) -> serde_json::Value {
    let raw = std::fs::read_to_string(format!("{GOLDEN_DIR}/{name}.json")).unwrap();
    let substituted = raw.replace("__CASE_DIR__", &root.to_string_lossy());
    serde_json::from_str(&substituted).unwrap()
}

fn assert_golden(name: &str, fix: &Fixture, decision: serde_json::Value) {
    let want = golden(name, &fix.root());
    assert_eq!(
        decision, want,
        "{name}: native gate diverged from the Python golden"
    );
}

#[test]
fn golden_replay_unreadable_plan_refuses() {
    let fix = Fixture::new();
    let plan = fix.root().join("plans/nope.md");
    let decision =
        compute_plan_fidelity_from(&fix.inputs(&plan.to_string_lossy(), &Fixture::no_body, None));
    assert_golden("missing", &fix, decision);
}

#[test]
fn a_delivery_joins_its_plan_by_path_or_by_node() {
    use serde_json::json;
    let fix = Fixture::new();
    let plan = fix.root().join("plans/joined.md");
    let decision =
        compute_plan_fidelity_from(&fix.inputs(&plan.to_string_lossy(), &Fixture::no_body, None));
    assert_golden("joined", &fix, decision);

    // A shipped row with a node id and no plan path: the graph is the only
    // link to the plan. An unreadable graph is read again on the next call.
    let plan = fix.root().join("plans/named.md");
    std::fs::write(&plan, "# plan named\n").unwrap();
    let plan = plan.to_string_lossy().into_owned();
    crate::loopcheck::seed_run_rows(
        &fix.runs_journal,
        &[
            json!({"type": "plan", "plan_path": plan, "project": "widget", "session_id": "sess-n1", "completed": "2026-10-30T10:00:00+00:00"}),
            json!({"type": "execution", "plan_path": null, "graph_node_id": "x-0a01", "project": "widget", "session_id": "sess-n2", "completed": "2026-10-30T11:00:00+00:00", "termination_reason": "DonePRGreen"}),
        ],
    );
    let decide = || compute_plan_fidelity_from(&fix.inputs(&plan, &Fixture::no_body, None));
    let db = crate::backlog::database_path(&fix.graph);
    std::fs::write(&db, "not a database, and long enough to say so").unwrap();
    let blind = decide();
    assert_eq!(blind.pointer("/planned"), Some(&json!(1)), "{blind}");
    assert_eq!(blind.pointer("/delivered"), Some(&json!(0)), "{blind}");
    std::fs::remove_file(&db).unwrap();
    // The fixture's `[]` is no graph root, and a seed refuses to retire it.
    std::fs::remove_file(&fix.graph).unwrap();

    let node = |id: &str, plan_path: &str, pr: i64| {
        json!({"id": id, "slug": id, "title": id, "type": "feature", "status": "in_review",
               "priority": "p2", "project": "widget", "plan_path": plan_path, "pr_number": pr,
               "pr_url": format!("https://github.com/acme/widget/pull/{pr}"),
               "merge_status": "merged"})
    };
    crate::graph_store::seed_rows(
        &fix.graph,
        &[
            node("x-0a01", &plan, 7),
            node("x-0a02", "/x/plans/other.md", 8),
        ],
    )
    .unwrap();
    let seen = decide();
    assert_eq!(seen.pointer("/delivered"), Some(&json!(1)), "{seen}");
    assert_eq!(seen.pointer("/refused"), Some(&json!(false)), "{seen}");
}

fn stub_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

#[test]
fn body_guard_timeout_is_named_not_silent() {
    let fix = Fixture::new();
    let slow = stub_script(&fix.root(), "slow.sh", "#!/bin/bash\nsleep 5\n");
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(&slow).current_dir(fix.root().join("repo"));
    let out = bounded_spawn(cmd, std::time::Duration::from_millis(200)).unwrap();
    let reason = body_guard_verdict(&out).unwrap();
    assert!(
        reason.contains("carve-out check unreadable (timeout)"),
        "{reason}"
    );
}
