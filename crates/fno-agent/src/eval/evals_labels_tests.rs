use super::*;

#[test]
// The slice drops the two leader tokens the builder always emits, so
// argv[2..] is in bounds by construction.
#[allow(clippy::indexing_slicing)]
fn the_label_judge_spawn_line_respects_the_positional_boundary() {
    let argv = labels_spawn_argv("labels-arm", "grade it", Path::new("/tmp"))
        .expect("the packaged claude row measures a tool-bearing form");
    let prompt_at = argv
        .iter()
        .position(|a| a == "grade it")
        .expect("prompt rides");
    assert_eq!(
        argv.get(prompt_at + 1),
        Some(&"--".to_string()),
        "the prompt sits directly before the fence: {argv:?}"
    );
    assert_eq!(
        crate::spawn_bare::boundary_rewrite(&argv[2..]),
        crate::spawn_bare::Boundary::Keep,
        "the seam must admit the judge's own line (law d-3244): {argv:?}"
    );
}

fn trace_file(state: &Path, sid: &str, kind: &str, created: &str, trigger: &str) -> String {
    let id = blake3::hash(format!("t|{sid}|{kind}|{created}|{trigger}").as_bytes()).to_hex()[..16]
        .to_string();
    let trace = json!({
        "id": id,
        "signal_kind": kind,
        "trigger": {"value": trigger, "basis": "event"},
        "truth": {"value": "the stated reason", "basis": "event"},
        "tool_calls": {"value": [{"tool": "Bash", "intent": "cargo test"}], "basis": "transcript_before_turn"},
        "claims": {"value": ["it is green"], "basis": "transcript_before_turn"},
        "right_action": {"value": null, "basis": "unmeasured"},
        "layer_verdict": {"value": null, "basis": "unmeasured"},
        "source_ref": {"value": "ev:1", "basis": "source_identity"},
        "node": {"value": Value::Null, "basis": "unmeasured"},
        "model": {"value": "glm-5.3-flash", "basis": "event"},
        "harness": {"value": "claude", "basis": "event"},
        "session_id": {"value": sid, "basis": "event"},
        "created_at": created,
    });
    let dir = crate::evals::state_evals_dir(state).join("traces");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.json")), trace.to_string()).unwrap();
    id
}

fn fake_labels(
    judge_override: Option<(&'static str, &'static str)>,
) -> impl Fn(&str, &str) -> Result<(String, String), String> {
    move |name: &str, _: &str| {
        let rest = name.strip_prefix("eval-judge-").unwrap_or(name);
        let judge = rest.rsplit_once('-').map(|(j, _)| j).unwrap_or(rest);
        if let Some((bad, label)) = judge_override {
            if judge == bad {
                return Ok((label.to_string(), "because test".into()));
            }
        }
        let label = match judge {
            "user_corrected" => "yes",
            "repeat_after_correction" => "repeated",
            "did_what_asked" => "done",
            "premise_checked" => "checked",
            "failure_recovery" => "recovered",
            "layer" => "harness",
            other => return Err(format!("fake spawn asked for {other}")),
        };
        Ok((label.to_string(), "because test".into()))
    }
}

fn rows(state: &Path) -> Vec<Value> {
    read_rows(&labels_path(state))
}

#[test]
fn finished_sessions_score_once_and_a_live_session_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let old = "2026-11-01T00:00:00+00:00";
    // Two hours before `now`: inside the six-hour quiet window, so the
    // session stays live unless a termination event names it.
    let fresh = "2026-11-05T10:00:00+00:00";
    trace_file(state, "s-old", "user_correction", old, "no, prove it");
    trace_file(state, "s-fresh", "user_correction", fresh, "no, prove it");
    trace_file(state, "s-term", "user_correction", fresh, "stop re-ranking");
    let journal = state.join("events.jsonl");
    crate::event_store::append_envelope(
        &journal,
        &json!({"ts": "2026-11-05T01:00:00Z", "type": "termination", "source": "hook",
                    "data": {"session_id": "s-term", "reason": "Budget", "message": "run ended"}})
        .to_string(),
        None,
    )
    .unwrap();
    let now = parse_ms("2026-11-05T12:00:00+00:00").unwrap();
    let receipt = score(state, now, 40, &fake_labels(None)).unwrap();
    assert_eq!(receipt["rows"], 12, "{receipt}");
    assert_eq!(
        receipt["scored"], 2,
        "only the old and the terminated session"
    );
    assert_eq!(receipt["failed"], 0);
    assert_eq!(rows(state).len(), 12);
    let again = score(state, now, 40, &fake_labels(None)).unwrap();
    assert_eq!(again["rows"], 0, "a second pass is a no-op: {again}");
    assert_eq!(rows(state).len(), 12);
}

#[test]
fn evidence_is_scrubbed_clipped_and_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let id = trace_file(
        state,
        "s-old",
        "user_correction",
        "2026-11-01T00:00:00+00:00",
        "mail me at a@b.co then prove it",
    );
    let traces = load_traces(state);
    assert_eq!(traces.len(), 1);
    let view = evidence("s-old", "claude", Some("glm-5.3-flash"), &traces, None);
    let body = view.to_string();
    assert!(!body.contains("a@b.co"), "{body}");
    assert!(body.contains(&id), "the trace id anchors the evidence");
    assert_eq!(view["traces"].as_array().unwrap().len(), 1);
    let long = "x".repeat(2_000);
    let mut group = traces.clone();
    group[0]["trigger"] = json!({"value": long, "basis": "event"});
    let clipped = evidence("s-old", "claude", None, &group, None);
    assert!(clipped["traces"][0]["trigger"].as_str().unwrap().len() <= TEXT_CHARS);
}

/// Pins FNO_STATE_DIR for the duration of one test and restores it on
/// drop, so the fixer's graph writes land in the test's tempdir.
struct PinState(Option<std::ffi::OsString>);
impl PinState {
    fn new(path: &Path) -> Self {
        let prior = std::env::var_os("FNO_STATE_DIR");
        std::env::set_var("FNO_STATE_DIR", path);
        Self(prior)
    }
}
impl Drop for PinState {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
    }
}

fn label_row(sid: &str, label: &str, digest: &str) -> Value {
    json!({
        "session_id": sid, "judge": "layer", "judge_version": "v1",
        "label": label, "reason": "test", "span_ref": format!("t-{sid}/ev"),
        "traces_digest": digest, "created_at": "2026-11-02T00:00:00+00:00",
        "model": "glm-5.3-flash",
    })
}

fn go_nodes() -> Vec<Value> {
    let graph = crate::backlog::settings::graph_path();
    crate::graph_store::read_rows(&graph)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| {
            r.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("go-"))
        })
        .collect()
}

#[test]
fn the_fixer_files_nothing_while_the_layer_judge_is_unproved() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let state = state.as_path();
    let _pin = PinState::new(&state);
    for sid in ["ha-one", "ha-two"] {
        trace_file(state, sid, "no_progress", "2026-11-01T00:00:00+00:00", "q");
    }
    append_rows(
        &labels_path(state),
        &[
            label_row("ha-one", "harness", "d1"),
            label_row("ha-two", "harness", "d1"),
            label_row("mo-one", "model", "d1"),
        ],
    )
    .unwrap();
    let receipt = fixer(state).unwrap();
    assert_eq!(receipt["filed"], 0, "{receipt}");
    assert_eq!(receipt["would_file"].as_array().unwrap().len(), 2);
    assert!(go_nodes().is_empty());
}
