use super::*;
use tempfile::TempDir;

fn minimal_state() -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("session_id".into(), json!("tid-1"));
    s
}

fn write_manifest(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("target-state.md");
    std::fs::write(&p, body).unwrap();
    p
}

/// Hold the env lock and clear the two env reads build_entry makes, so a
/// developer's exported TARGET_SUMMARY_PATH / TARGET_ABORT_REASON cannot
/// leak into a fixture.
struct EntryEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EntryEnv {
    fn clean() -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for key in ["TARGET_SUMMARY_PATH", "TARGET_ABORT_REASON"] {
            std::env::remove_var(key);
        }
        Self { _lock: lock }
    }
}

impl Drop for EntryEnv {
    fn drop(&mut self) {
        for key in ["TARGET_SUMMARY_PATH", "TARGET_ABORT_REASON"] {
            std::env::remove_var(key);
        }
    }
}

#[test]
fn parse_target_state_parses_frontmatter_gates_and_body_node() {
    let dir = TempDir::new().unwrap();
    let body = concat!(
        "---\n",
        "session_id: s1\n",
        "input: \"a quoted input\"\n",
        "no_ship: true\n",
        "iteration: 3\n",
        "model: null\n",
        "---\n",
        "# Target Session State\n",
        "completion_gates:\n",
        "think: done\n",
        "review: pending\n",
        "graph_node_id: ab-1234\n"
    );
    let p = write_manifest(dir.path(), body);
    let state = parse_target_state(&p).unwrap();
    assert_eq!(state["session_id"], "s1");
    assert_eq!(state["input"], "a quoted input");
    assert_eq!(state["no_ship"], Value::Bool(true));
    assert_eq!(state["iteration"], "3");
    assert_eq!(state["model"], Value::Null);
    let gates = state["_gates"].as_object().unwrap();
    assert_eq!(gates["think"], "done");
    assert_eq!(gates["review"], "pending");
    assert_eq!(state["graph_node_id"], "ab-1234");
}

#[test]
fn parse_target_state_rejects_parenthetical_node_id() {
    let dir = TempDir::new().unwrap();
    let body = concat!(
        "---\n",
        "session_id: s1\n",
        "---\n",
        "# Target Session State\n",
        "graph_node_id: x (deprecated)\n",
        "graph_node_id: ab-testnode\n"
    );
    let p = write_manifest(dir.path(), body);
    let state = parse_target_state(&p).unwrap();
    assert!(state.get("graph_node_id").is_none());
}

#[test]
fn derive_phases_ports_the_python_shape() {
    let mut state = minimal_state();
    let (completed, skipped) = derive_phases(&state, None);
    // Bare input: think/plan ran in-session.
    assert_eq!(completed, vec!["execute", "think", "plan"]);
    assert!(skipped.is_empty());

    // A bound plan skips think/plan.
    state.insert("plan_path".into(), json!("plans/x/"));
    let (completed, skipped) = derive_phases(&state, None);
    assert_eq!(completed, vec!["execute"]);
    assert_eq!(skipped, vec!["think", "plan"]);

    // A bare node-shaped input binds planning the same way.
    state.remove("plan_path");
    state.insert("input".into(), json!("ab-1234"));
    let (completed, skipped) = derive_phases(&state, Some(7));
    assert_eq!(completed, vec!["execute", "review", "ship"]);
    assert_eq!(skipped, vec!["think", "plan"]);

    // Trailing prose after the id does not bind: the Python pattern is
    // start- and end-anchored, so only a whole-input node id counts.
    state.insert("input".into(), json!("ab-1234 ship the thing"));
    let (completed, skipped) = derive_phases(&state, Some(7));
    assert_eq!(
        completed,
        vec!["execute", "think", "plan", "review", "ship"]
    );
    assert!(skipped.is_empty());

    // no_ship + optional-phase flags skip without a PR.
    let mut state = minimal_state();
    state.insert("no_ship".into(), Value::Bool(true));
    state.insert("no_external".into(), Value::Bool(true));
    let (completed, skipped) = derive_phases(&state, None);
    assert_eq!(completed, vec!["execute", "think", "plan"]);
    assert_eq!(skipped, vec!["ship", "external"]);
}

#[test]
fn build_entry_minimal_run_reads_done_and_unresolved_sessions() {
    let _env = EntryEnv::clean();
    let dir = TempDir::new().unwrap();
    // The truly minimal run: no manifest identity and no transcript id,
    // so sessions degrades to the unresolved marker instead of listing
    // the empties (the Python leg stores [transcript_uuid, target_sid]
    // when they are present, and only the all-empty case reads
    // unresolved).
    let entry = build_entry(dir.path(), &Map::new(), "", None, None);
    assert_eq!(entry["type"], "execution");
    assert_eq!(entry["status"], "done");
    assert_eq!(entry["title"], "Untitled");
    assert_eq!(entry["sessions"], json!(["unresolved:no-harness-session"]));
    assert_eq!(
        entry["phases_completed"],
        json!(["execute", "think", "plan"])
    );
    assert_eq!(entry["phases_skipped"], json!([]));
    // Non-repo tempdir: git metadata degrades to null.
    assert_eq!(entry["branch"], Value::Null);
    assert_eq!(entry["root_path"], Value::Null);
    assert_eq!(entry["pr_number"], Value::Null);
    assert_eq!(entry["cost_usd"], Value::Null);
    assert_eq!(entry["model"], Value::Null);
    assert_eq!(entry["iterations"], json!(1));
    assert_eq!(entry["fno_id"], Value::Null);
    assert_eq!(entry["session_id"], Value::Null);
    // No provider key: manifest_provider (absent) == harness (absent), so
    // the lane fallback never fires.
    assert!(entry.get("provider").is_none());
}

#[test]
fn build_entry_cost_json_wins_over_manifest() {
    let _env = EntryEnv::clean();
    let dir = TempDir::new().unwrap();
    let mut state = minimal_state();
    state.insert("total_cost".into(), json!("99.99"));
    state.insert("total_tokens".into(), json!("111"));
    let cost = json!({
        "cost_usd": 1.234,
        "tokens": {"total": 100, "cache_read": 10},
        "duration_minutes": 5.0,
        "compactions": 0,
        "primary_model": "m-1",
    });
    let entry = build_entry(dir.path(), &state, "tid", None, Some(&cost));
    assert_eq!(entry["cost_usd"], json!(1.23));
    assert_eq!(entry["tokens_total"], json!(100));
    assert_eq!(entry["cache_read_tokens"], json!(10));
    assert_eq!(entry["duration_minutes"], json!(5.0));
    assert_eq!(entry["compactions"], json!(0));
    assert_eq!(entry["model"], "m-1");
}

#[test]
fn build_entry_status_resolution_ports_the_python_chain() {
    let _env = EntryEnv::clean();
    let dir = TempDir::new().unwrap();

    // ABORTED with no reason resolves to "unspecified".
    let mut state = minimal_state();
    state.insert("status".into(), json!("ABORTED"));
    let entry = build_entry(dir.path(), &state, "tid", None, None);
    assert_eq!(entry["status"], "aborted");
    assert_eq!(entry["reason"], "unspecified");

    // TARGET_ABORT_REASON overrides the manifest. The EntryEnv guard
    // above already holds the env lock, and a std Mutex is not
    // re-entrant: set the var directly instead of taking it again.
    std::env::set_var("TARGET_ABORT_REASON", "operator-cancelled");
    let entry = build_entry(dir.path(), &state, "tid", None, None);
    std::env::remove_var("TARGET_ABORT_REASON");
    assert_eq!(entry["reason"], "operator-cancelled");

    // An unknown status preserves the raw value.
    let mut state = minimal_state();
    state.insert("status".into(), json!("WEIRD"));
    let entry = build_entry(dir.path(), &state, "tid", None, None);
    assert_eq!(entry["status"], "unknown");
    assert_eq!(entry["raw_status"], "WEIRD");
}

fn seed_ledger(path: &Path, entries: Value) {
    std::fs::write(path, serde_json::to_string_pretty(&entries).unwrap() + "\n").unwrap();
}

fn read_ledger(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn append_dedup_skips_a_second_write() {
    let dir = TempDir::new().unwrap();
    let ledger = dir.path().join("ledger.json");
    seed_ledger(
        &ledger,
        json!({"entries": [{"fno_id": "t1", "termination_reason": "Budget"}]}),
    );
    let entry = json!({"fno_id": "t1", "termination_reason": "Budget", "cost_usd": 5.0});
    append_to_tasks_json(&ledger, &entry).unwrap();
    let doc = read_ledger(&ledger);
    let entries = doc["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["termination_reason"], "Budget");
    // The skip must not have layered the new row's fields onto the old one.
    assert!(entries[0].get("cost_usd").is_none());
}

#[test]
fn append_promotes_a_delivered_terminal_and_collapses_backstop() {
    let dir = TempDir::new().unwrap();
    let ledger = dir.path().join("ledger.json");
    seed_ledger(
        &ledger,
        json!({"entries": [
            {"fno_id": "t1"},
            {"backstop": true, "graph_node_id": "ab-node"}
        ]}),
    );
    let entry = json!({
        "fno_id": "t1",
        "graph_node_id": "ab-node",
        "termination_reason": "DonePRGreen",
        "sessions": ["u2"],
    });
    append_to_tasks_json(&ledger, &entry).unwrap();
    let doc = read_ledger(&ledger);
    let entries = doc["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "backstop row collapsed: {doc}");
    assert_eq!(entries[0]["fno_id"], "t1");
    assert_eq!(entries[0]["termination_reason"], "DonePRGreen");
    assert_eq!(entries[0]["sessions"], json!(["u2"]));
}

#[test]
fn append_corrupt_ledger_backed_up_and_reset() {
    let dir = TempDir::new().unwrap();
    let ledger = dir.path().join("ledger.json");
    std::fs::write(&ledger, "not json").unwrap();
    let entry = json!({"fno_id": "t3"});
    append_to_tasks_json(&ledger, &entry).unwrap();
    assert!(dir.path().join("ledger.json.bak").exists(), "backup made");
    let doc = read_ledger(&ledger);
    assert_eq!(doc["entries"].as_array().unwrap().len(), 1);
}

#[test]
fn sum_plan_points_sums_sorted_md_files() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("01-a.md"), "estimated_points: 2\n").unwrap();
    std::fs::write(
        dir.path().join("02-b.md"),
        "intro\nestimated_points: 3\nmore\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "estimated_points: 9\n").unwrap();
    assert_eq!(sum_plan_points(Some(dir.path().to_str().unwrap())), Some(5));
    assert_eq!(sum_plan_points(None), None);
    assert_eq!(sum_plan_points(Some("/nonexistent-dir")), None);
}

#[test]
fn slug_from_remote_parses_every_git_form() {
    assert_eq!(
        slug_from_remote("git@github.com:o/r.git"),
        Some("o/r".into())
    );
    assert_eq!(
        slug_from_remote("https://github.com/o/r"),
        Some("o/r".into())
    );
    assert_eq!(
        slug_from_remote("ssh://git@github.com:22/o/r.git"),
        Some("o/r".into())
    );
    assert_eq!(
        slug_from_remote("https://github.com/o/r/"),
        Some("o/r".into())
    );
    assert_eq!(slug_from_remote("https://gitlab.com/o/r.git"), None);
}

#[test]
fn pr_url_for_uses_the_loose_origin_regex_first() {
    let dir = TempDir::new().unwrap();
    let url = pr_url_for(dir.path(), Some(358), "git@github.com:o/r.git");
    assert_eq!(url, Some("https://github.com/o/r/pull/358".to_string()));
}

#[test]
fn mirror_origin_stamps_the_mirror_slug_never_the_canonical_name() {
    let https = "https://github.com/fnodotdev/fno-workshop.git";
    let ssh = "git@github.com:fnodotdev/fno-workshop.git";
    assert_eq!(
        slug_from_remote(https),
        Some("fnodotdev/fno-workshop".into())
    );
    assert_eq!(slug_from_remote(ssh), Some("fnodotdev/fno-workshop".into()));
    // The ledger stamp builds the PR url from the checkout origin's slug, so
    // reconcile reads that same url back on the repo the PR lives on.
    let dir = TempDir::new().unwrap();
    assert_eq!(
        pr_url_for(dir.path(), Some(4800), https),
        Some("https://github.com/fnodotdev/fno-workshop/pull/4800".to_string())
    );
    // The shared builders round-trip the mirror slug: what the bind step
    // stamps, the readers parse back unchanged, with no canonical rewrite.
    let built = crate::backlog::pr_link::pr_url_from_slug("fnodotdev/fno-workshop", 4800);
    assert_eq!(
        crate::backlog::pr_link::repo_slug_from_url(Some(&built)),
        Some("fnodotdev/fno-workshop".to_string())
    );
    // The checkout resolver answers the origin remote before any gh-side
    // resolution, so a mirror-origin checkout never resolves to another repo.
    let repo = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .expect("git")
    };
    assert!(run(&["init", "-q"]).success());
    assert!(run(&["remote", "add", "origin", https]).success());
    assert_eq!(
        crate::backlog::pr_link::resolve_current_repo_slug(repo.path().to_str()),
        Some("fnodotdev/fno-workshop".to_string())
    );
}

#[test]
fn started_row_lands_and_terminal_supersedes_it() {
    let dir = TempDir::new().unwrap();
    let ledger = dir.path().join("ledger.json");
    // The started row lands.
    let _ = append_to_tasks_json(&ledger, &json!({"fno_id": "t1", "status": "started"}));
    let doc = read_ledger(&ledger);
    assert_eq!(doc["entries"].as_array().unwrap().len(), 1);
    let first = j_field(&doc, "entries").as_array().and_then(|a| a.first());
    assert_eq!(first.and_then(|e| j_str(e, "status")), Some("started"));
    // A re-init is idempotent: the second started row skips.
    let _ = append_to_tasks_json(&ledger, &json!({"fno_id": "t1", "status": "started"}));
    let doc = read_ledger(&ledger);
    assert_eq!(doc["entries"].as_array().unwrap().len(), 1);
    // The terminal row supersedes the started row: one row, terminal wins.
    let _ = append_to_tasks_json(
        &ledger,
        &json!({"fno_id": "t1", "status": "done", "termination_reason": "Budget"}),
    );
    let doc = read_ledger(&ledger);
    assert_eq!(doc["entries"].as_array().unwrap().len(), 1);
    let first = j_field(&doc, "entries").as_array().and_then(|a| a.first());
    assert_eq!(first.and_then(|e| j_str(e, "status")), Some("done"));
}

#[test]
fn count_loop_fires_counts_session_scoped_fires() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("wt");
    std::fs::create_dir_all(root.join(".fno")).unwrap();
    std::fs::write(
        root.join(".fno").join("events.jsonl"),
        concat!(
            "{\"type\":\"loop_check\",\"data\":{\"session_id\":\"s1\"}}\n",
            "{\"type\":\"loop_check\",\"data\":{\"session_id\":\"s1\"}}\n",
            "{\"type\":\"loop_check\",\"data\":{\"session_id\":\"s2\"}}\n",
            "not json\n",
        ),
    )
    .unwrap();
    assert_eq!(
        count_loop_fires(root.to_str().unwrap(), "s1"),
        Some(2),
        "two fires for s1, the s2 fire and any malformed line never count"
    );
    assert_eq!(count_loop_fires("/nonexistent-root", "s1"), None);
}

#[test]
fn started_row_envelope_passes_the_events_schema() {
    let envelope = run_recorded_envelope(
        STARTED_ROW_SOURCE,
        &json!({"fno_id": "t1", "status": "started"}),
    );
    let verdict = crate::event_store::validate::validate_envelope(
        envelope.as_object().expect("envelope is an object"),
    );
    assert_eq!(
        verdict,
        Ok(()),
        "init's started row must not refuse at append"
    );
}
