use super::*;

fn scan(errors: u64, corrections: u64, marks: Vec<(i64, &'static str)>) -> SessionScan {
    let mut s = SessionScan::default();
    for k in SESSION_KINDS {
        s.counts.insert(k, Some(0));
    }
    s.counts.insert("tool_errors", Some(errors));
    s.counts.insert("user_corrections", Some(corrections));
    s.span = marks.first().map(|(t, _)| (*t, *t));
    s.marks = marks;
    s
}

fn session(phase: &str, sid: &str, start: Option<&str>, end: Option<&str>) -> Value {
    json!({"phase": phase, "harness": "claude", "session_id": sid,
               "started_at": start, "ended_at": end})
}

#[test]
fn phase_spans_fold_and_an_open_phase_leaves_the_node_open() {
    let node = json!({"id": "x-1", "sessions": [
        session("think", "a", Some("2026-10-01T00:00:00Z"), Some("2026-10-01T01:00:00Z")),
        session("blueprint", "b", None, Some("2026-10-02T01:00:00Z")),
        session("execute", "c", Some("2026-10-03T00:00:00Z"), None),
    ]});
    let review = json!({"type": "review_attestation", "ts": "2026-10-03T02:00:00Z"});
    let inp = Inputs {
        reviews: vec![review],
        ..Default::default()
    };
    let t = fold(&node, &inp);
    assert_eq!(t["phases"][0]["started_at"], "2026-10-01T00:00:00Z");
    assert_eq!(t["phases"][1]["start_reason"], "no start recorded");
    assert_eq!(t["phases"][2]["open"], true);
    assert_eq!(t["phases"][3]["started_at"], "2026-10-03T02:00:00Z");
    assert_eq!(t["phases"][4]["start_reason"], "no session recorded");
    assert!(t["header"]["ended_at"].is_null());
    assert_eq!(t["header"]["cost_reason"], "no cost recorded");
    assert!(branch_names("feature/x-aaaa-trace", "x-aaaa"));
    assert!(!branch_names("feature/x-aaaa0", "x-aaaa"));
}

#[test]
fn counts_fold_per_phase_and_an_unread_transcript_reads_null() {
    let node = json!({"id": "x-1", "sessions": [
        session("execute", "c", Some("2026-10-03T00:00:00Z"), Some("2026-10-03T05:00:00Z")),
        session("ship", "gone", Some("2026-10-03T05:00:00Z"), Some("2026-10-03T06:00:00Z")),
    ]});
    let at = ms_of("2026-10-03T00:30:00Z").unwrap();
    let mut scans = HashMap::new();
    scans.insert(
        "c".to_string(),
        scan(2, 1, vec![(at, "tool_errors"), (at, "tool_errors")]),
    );
    let red = json!({"type": "friction", "data": {"origin": "ci_failure"}});
    let inp = Inputs {
        events: Ok(vec![red]),
        scans,
        ..Default::default()
    };
    let t = fold(&node, &inp);
    assert_eq!(t["phases"][2]["errors"]["tool_errors"], 2);
    assert_eq!(t["phases"][2]["errors"]["user_corrections"], 1);
    assert_eq!(t["phases"][4]["errors"]["ci_red"], 1);
    // The ship session's transcript is absent: null with a reason.
    assert!(t["phases"][4]["errors"]["tool_errors"].is_null());
    assert_eq!(t["errors"]["unread"]["tool_errors"], "not on this host");
    assert!(t["errors"]["tool_errors"].is_null());
    assert_eq!(t["errors"]["ci_red"], 1);
    assert_eq!(t["errors"]["reopens"], 0);

    // A task window holds both marks; an overlapping pair holds neither.
    let ev = |t: &str, task: &str, ts: &str| json!({"type": t, "task": task, "ts": ts});
    let task = |id: &str| PlanTask {
        id: id.into(),
        title: String::new(),
    };
    let mut inp = Inputs {
        events: Ok(vec![
            ev("task_started", "1", "2026-10-03T00:00:00Z"),
            ev("task_done", "1", "2026-10-03T01:00:00Z"),
        ]),
        tasks: Ok(vec![task("1")]),
        scans: inp.scans,
        ..Default::default()
    };
    assert_eq!(fold(&node, &inp)["tasks"][0]["errors"]["tool_errors"], 2);
    let events = inp.events.as_mut().unwrap();
    events.push(ev("task_started", "2", "2026-10-03T00:10:00Z"));
    events.push(ev("task_done", "2", "2026-10-03T00:40:00Z"));
    inp.tasks = Ok(vec![task("1"), task("2")]);
    let t = fold(&node, &inp);
    assert_eq!(
        t["tasks"][1]["errors"]["unread"]["tool_errors"],
        "parallel tasks share this window"
    );
}
