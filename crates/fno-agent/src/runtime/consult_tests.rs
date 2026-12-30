use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
// The slice drops the two leader tokens the builder always emits, so
// argv[2..] is in bounds by construction.
#[allow(clippy::indexing_slicing)]
fn the_consult_spawn_line_respects_the_positional_boundary() {
    let argv = consult_spawn_argv(
        "consult me",
        Path::new("/tmp"),
        &ReaderRoute::pinned("claude", "m"),
    )
    .expect("the packaged claude row measures a tool-bearing form");
    let prompt_at = argv
        .iter()
        .position(|a| a == "consult me")
        .expect("prompt rides");
    assert_eq!(
        argv.get(prompt_at + 1),
        Some(&"--".to_string()),
        "the prompt sits directly before the fence: {argv:?}"
    );
    assert_eq!(
        crate::spawn_bare::boundary_rewrite(&argv[2..]),
        crate::spawn_bare::Boundary::Keep,
        "the seam must admit the consult's own line (law d-3244): {argv:?}"
    );
}

fn deps<'a>(
    dir: &Path,
    spawner: &'a (dyn Fn(&[String], u64) -> Result<(i32, String, String), String> + Sync),
) -> Deps<'a> {
    Deps {
        journal: dir.join("events.jsonl"),
        registry: dir.join("registry.json"),
        graph: None,
        transcript: None,
        lane: None,
        cwd: dir.to_path_buf(),
        spawner,
    }
}

fn ask_run<'a>(d: &Deps<'a>, session: &str, question: &str, dry: bool) -> i32 {
    ask(
        d,
        "claude",
        session,
        &Ask {
            question,
            node: None,
            json: false,
            dry_run: dry,
        },
    )
}

fn envelope(out: &str) -> String {
    json!({
        "result": out,
        "usage": {"input_tokens": 11, "output_tokens": 7},
        "total_cost_usd": 0.02
    })
    .to_string()
}

fn calls(journal: &Path) -> Vec<Value> {
    crate::event_store::query_events(
        journal,
        &EventQuery {
            types: vec!["consult_call".into()],
            ..EventQuery::default()
        },
    )
    .unwrap_or_default()
    .iter()
    .filter_map(|r| serde_json::from_str::<Value>(r.line.trim()).ok())
    .collect()
}

fn silent_ok(a: &[String], _t: u64) -> Result<(i32, String, String), String> {
    let _ = a;
    Ok((0, envelope("ok"), String::new()))
}

/// The allowed-lane Deps: a temp config naming `lane-x`, the lane seam
/// set to match, and the spawner handed in as a `dyn` reference.
fn allowed_deps<'a>(
    spawner: &'a (dyn Fn(&[String], u64) -> Result<(i32, String, String), String> + Sync),
    transcript: Option<PathBuf>,
) -> (tempfile::TempDir, Deps<'a>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[agents.consult]\nlanes = [\"lane-x\"]\n",
    )
    .unwrap();
    crate::agents_config::read_as_machine_file(&dir.path().join(".fno/config.toml"));
    let mut d = deps(dir.path(), spawner);
    d.lane = Some("lane-x".into());
    d.transcript = transcript;
    (dir, d)
}

fn bare_ok(a: &[String], _t: u64) -> Result<(i32, String, String), String> {
    let _ = a;
    Ok((0, "{\"result\":\"bare\"}".to_string(), String::new()))
}

#[test]
fn the_cap_refuses_and_spawns_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[agents.consult]\nlanes = [\"lane-x\"]\n",
    )
    .unwrap();
    crate::agents_config::read_as_machine_file(&dir.path().join(".fno/config.toml"));
    let calls_n = Arc::new(AtomicUsize::new(0));
    let counter = calls_n.clone();
    let spawner = move |_: &[String], _: u64| -> Result<(i32, String, String), String> {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok((0, envelope("ok"), String::new()))
    };
    let mut d = deps(dir.path(), &spawner);
    d.lane = Some("lane-x".into());
    let emitter = crate::events::EventEmitter::new(&d.journal, "consult");
    for _ in 0..2 {
        let mut m = Map::new();
        m.insert("session_id".into(), json!("sess-cap"));
        m.insert("harness".into(), json!("claude"));
        m.insert("model".into(), json!("opus"));
        m.insert("question_chars".into(), json!(3));
        m.insert("context_bytes".into(), json!(400_000));
        m.insert("input_tokens".into(), json!(1));
        m.insert("output_tokens".into(), json!(1));
        m.insert("cost_usd".into(), json!(0.01));
        m.insert("exit".into(), json!(0));
        emitter.emit_fields("consult_call", m).unwrap();
    }
    let code = ask_run(&d, "sess-cap", "why", false);
    assert_eq!(code, EXIT_CAP);
    assert_eq!(calls_n.load(Ordering::SeqCst), 0);
}

#[test]
fn a_call_records_its_envelope_usage_or_unknown() {
    let (dir, d) = allowed_deps(&silent_ok, None);
    let transcript = dir.path().join("t.jsonl");
    std::fs::write(
        &transcript,
        json!({"type": "user", "message": {"content": "fix the drawer"}}).to_string(),
    )
    .unwrap();
    let mut d2 = d;
    d2.transcript = Some(transcript);
    let code = ask_run(&d2, "sess-use", "why", false);
    assert_eq!(code, 0);
    let rows = calls(&d2.journal);
    assert_eq!(rows.len(), 1);
    let data = &rows[0]["data"];
    assert_eq!(data["input_tokens"], json!(11));
    assert_eq!(data["output_tokens"], json!(7));
    assert_eq!(data["cost_usd"], json!(0.02));
    assert_eq!(data["question_chars"], json!(3));
    // A bare envelope records unknown, never 0.
    let (dir2, mut d3) = allowed_deps(&bare_ok, None);
    let transcript2 = dir2.path().join("t.jsonl");
    std::fs::write(
        &transcript2,
        json!({"type": "user", "message": {"content": "q"}}).to_string(),
    )
    .unwrap();
    d3.transcript = Some(transcript2);
    let code = ask_run(&d3, "sess-bare", "why", false);
    assert_eq!(code, 0);
    let rows = calls(&d3.journal);
    assert_eq!(rows.len(), 1);
    let data = &rows[0]["data"];
    assert_eq!(data["input_tokens"], json!("unknown"));
    assert_eq!(data["output_tokens"], json!("unknown"));
    assert_eq!(data["cost_usd"], json!("unknown"));
}

#[test]
fn report_with_no_events_prints_two_zero_arms_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let d = deps(dir.path(), &silent_ok);
    let code = run_report_with(&["--json".to_string()], &d);
    assert_eq!(code, 0);
    let report = report_json(&d, None);
    assert_eq!(report["arms"]["consult"]["stuck_nodes"], json!(0));
    assert_eq!(report["arms"]["baseline"]["stuck_nodes"], json!(0));
    assert_eq!(report["arms"]["consult"]["green_without_rescue"], json!(0));
    assert_eq!(report["arms"]["baseline"]["mean_cost_usd"], Value::Null);
}

#[test]
fn an_unresolvable_transcript_refuses_with_exit_4() {
    let (_dir, d) = allowed_deps(&silent_ok, None);
    let code = ask_run(&d, "sess-z1", "why", false);
    // The lane gate passes (lane-x allowed), so the refusal is the
    // transcript resolver's own: zcode has no transcript layout.
    assert_eq!(code, EXIT_NO_TRANSCRIPT);
    assert!(calls(&d.journal).is_empty());
}

#[test]
fn dry_run_prints_the_cap_and_spawns_nothing() {
    let (_dir, d) = allowed_deps(&silent_ok, None);
    let code = ask_run(&d, "sess-dry", "probe", true);
    assert_eq!(code, 0);
    assert_eq!(calls(&d.journal).is_empty(), true);
}

/// The consult config with `lane-claude` allowed; `model_rows` carries
/// the `[[routing.models]]` rows verbatim.
fn lane_config(dir: &Path, model_rows: &str) {
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::fs::write(
        dir.join(".fno/config.toml"),
        format!("[agents.consult]\nlanes = [\"lane-claude\"]\n\n{model_rows}"),
    )
    .unwrap();
    crate::agents_config::read_as_machine_file(&dir.join(".fno/config.toml"));
}

fn seed_registry(path: &Path, entries: Vec<Value>) {
    let registry = json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "entries": entries,
    });
    crate::registry_store::replace_document(path, registry);
}

/// The registry row a dispatch-spawned worker carries: harness and
/// session, `model` only when the spawn stamped one. `cwd` and
/// `log_path` are the loader's required fields; a row without them
/// fails validation and the whole registry reads as unreadable.
fn dispatch_row(session: &str, model: Option<&str>) -> Value {
    let mut row = json!({
        "name": "t-worker",
        "harness": "claude",
        "harness_session_id": session,
        "status": "live",
        "cwd": "/tmp",
        "log_path": "",
    });
    if let Some(model) = model {
        if let Some(fields) = row.as_object_mut() {
            fields.insert("model".to_string(), json!(model));
        }
    }
    row
}

const ONE_CLAUDE_ROW: &str =
    "[[routing.models]]\nname = \"lane-claude\"\nharness = \"claude\"\nmodel = \"opus\"\n";

#[test]
fn a_model_less_row_admits_through_one_declared_harness_lane() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-lane", None)],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-lane"),
        LaneResolution::Admitted("lane-claude".to_string()),
        "the single declared harness row admits the model-less dispatch row"
    );
}

#[test]
fn two_declared_harness_lanes_leave_a_model_less_row_unresolved() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(
            dir.path(),
            "[[routing.models]]\nname = \"lane-claude\"\nharness = \"claude\"\nmodel = \"opus\"\n\n[[routing.models]]\nname = \"lane-claude-2\"\nharness = \"claude\"\nmodel = \"sonnet\"\n",
        );
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-lane", None)],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-lane"),
        LaneResolution::NoLane {
            model: String::new()
        },
        "two candidate harness rows are ambiguous without a model"
    );
}

#[test]
fn an_exact_model_match_still_names_the_declared_lane() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-lane", Some("opus"))],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-lane"),
        LaneResolution::Admitted("lane-claude".to_string()),
        "the harness+model match wins without the fallback"
    );
}

#[test]
fn a_nonempty_model_missing_every_declared_row_stays_unresolved() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-lane", Some("gpt-6"))],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-lane"),
        LaneResolution::NoLane {
            model: "gpt-6".to_string()
        },
        "the single-harness fallback never fires for a named model"
    );
}

#[test]
fn an_absent_registry_reads_as_empty_and_answers_no_row() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-ghost"),
        LaneResolution::NoRow,
        "a fresh install has no rows, so the honest answer is the row-miss case"
    );
}

#[test]
fn a_row_that_fails_validation_reads_as_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![json!({
            "name": "t-broken",
            "harness": "claude",
            "harness_session_id": "sess-broken",
            "status": "live",
        })],
    );
    let d = deps(dir.path(), &silent_ok);
    assert!(
        matches!(
            session_lane(&d, "claude", "sess-broken"),
            LaneResolution::Unreadable(_)
        ),
        "a row that fails the loader's validation reads as unreadable, never as a row claim"
    );
}

#[test]
fn a_row_missing_from_the_registry_is_its_own_unresolved_cause() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-other", None)],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        session_lane(&d, "claude", "sess-ghost"),
        LaneResolution::NoRow,
        "a readable registry without the session's row is distinct from no matching lane"
    );
}

#[test]
fn the_lane_refusal_lines_name_their_causes_distinctly() {
    let empty = lane_refusal_line(
        true,
        &LaneResolution::Admitted("lane-x".to_string()),
        "claude",
        "s1",
    );
    assert_eq!(
        empty, "consult: agents.consult.lanes is empty; the action is off",
        "the off-by-default text survives verbatim"
    );
    let unlisted = lane_refusal_line(
        false,
        &LaneResolution::Admitted("lane-x".to_string()),
        "claude",
        "s1",
    );
    assert_eq!(
        unlisted,
        "consult: lane lane-x is not in agents.consult.lanes"
    );
    let no_row = lane_refusal_line(false, &LaneResolution::NoRow, "claude", "s1");
    assert!(
        no_row.contains("s1") && no_row.contains("claude") && !no_row.contains("empty"),
        "the missing-row line names the session and never claims empty lanes: {no_row}"
    );
    let unreadable = lane_refusal_line(
        false,
        &LaneResolution::Unreadable("boom".to_string()),
        "claude",
        "s1",
    );
    assert!(
        unreadable.contains("could not be read")
            && unreadable.contains("boom")
            && !unreadable.contains("empty"),
        "the unreadable line names the registry and its cause: {unreadable}"
    );
    let no_lane = lane_refusal_line(
        false,
        &LaneResolution::NoLane {
            model: String::new(),
        },
        "claude",
        "s1",
    );
    assert!(
        no_lane.contains("claude") && no_lane.contains("\"\"") && !no_lane.contains("empty"),
        "the unresolved line names the harness and model searched: {no_lane}"
    );
}

#[test]
fn a_model_less_dispatch_row_consults_through_the_declared_lane() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(dir.path(), ONE_CLAUDE_ROW);
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-dispatch", None)],
    );
    let transcript = dir.path().join("t.jsonl");
    std::fs::write(
        &transcript,
        json!({"type": "user", "message": {"content": "q"}}).to_string(),
    )
    .unwrap();
    let mut d = deps(dir.path(), &silent_ok);
    d.transcript = Some(transcript);
    assert_eq!(
        ask_run(&d, "sess-dispatch", "why", false),
        0,
        "the gate admits the model-less dispatch row end to end"
    );
}

#[test]
fn a_row_no_declared_lane_admits_refuses_with_exit_5() {
    let dir = tempfile::tempdir().unwrap();
    lane_config(
            dir.path(),
            "[[routing.models]]\nname = \"lane-claude\"\nharness = \"claude\"\nmodel = \"opus\"\n\n[[routing.models]]\nname = \"lane-claude-2\"\nharness = \"claude\"\nmodel = \"sonnet\"\n",
        );
    seed_registry(
        &dir.path().join("registry.json"),
        vec![dispatch_row("sess-ambig", None)],
    );
    let d = deps(dir.path(), &silent_ok);
    assert_eq!(
        ask_run(&d, "sess-ambig", "why", false),
        EXIT_LANE_REFUSED,
        "the ambiguous model-less row refuses at the gate"
    );
    assert!(calls(&d.journal).is_empty(), "nothing spawns");
}
