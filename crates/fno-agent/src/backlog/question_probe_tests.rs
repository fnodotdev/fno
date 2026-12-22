use super::*;
use serde_json::json;

// ---- derive -------------------------------------------------------

#[test]
fn q2806_derives_the_named_run_once() {
    let question = "Approve release run 42700851689 for rc1? https://github.com/fnodotdev/fno/actions/runs/42700851689";
    let data = json!({"question":question});
    assert_eq!(
        derive(&data),
        Some(Probe {
            kind: ProbeKind::Run,
            target: "42700851689".to_string()
        })
    );
    let data = json!({"question":question, "subject":"worker permission ask req"});
    assert_eq!(derive(&data), None);
}

#[test]
fn q3595_derives_the_tailnet_host_with_port_stripped() {
    let data = json!({
        "question": "May the fno-web lead turn Tailscale DNS back on for this laptop? The phone sink posts to demo-box.example-net.ts.net:8443, and that name does not resolve.",
    });
    assert_eq!(
        derive(&data),
        Some(Probe {
            kind: ProbeKind::Host,
            target: "demo-box.example-net.ts.net".to_string()
        })
    );
}

#[test]
fn option_and_context_text_is_never_scanned() {
    // Q3597 names the run only in option and context text; the sentence
    // asks about the stable promote.
    let data = json!({
        "question": "Promote v0.4.8rc1 to stable now?",
        "options": [{"text": "Promote run 42700851689"}],
        "context": {"evidence": "run 42700851689 completed success"},
    });
    assert_eq!(derive(&data), None);
}

#[test]
fn two_distinct_runs_yield_none() {
    let data = json!({
        "question": "Did run 11111111111 finish before run 22222222222 started?",
    });
    assert_eq!(derive(&data), None);
}

#[test]
fn explicit_probe_wins_and_none_disables() {
    let explicit = json!({"question": "nothing mechanical", "probe": "tag:v0.4.8"});
    assert_eq!(
        derive(&explicit),
        Some(Probe {
            kind: ProbeKind::Tag,
            target: "v0.4.8".to_string()
        })
    );
    let none = json!({"question": "approve run 99999999999", "probe": "none"});
    assert_eq!(derive(&none), None);
}

#[test]
fn pr_tag_node_and_worker_never_derive_from_text() {
    let data = json!({
        "question": "Close PR 3212 for worker t-user-docs-background once tag v0.4.1 ships and node x-abc is done?",
    });
    assert_eq!(derive(&data), None);
}

// ---- arm ----------------------------------------------------------

fn tmp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-qprobe-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(p.join("agents"));
    home.ensure_root().unwrap();
    home
}

fn row_raw(qid: &str, question: &str) -> String {
    json!({
        "ts": "2026-11-10T00:00:00Z",
        "type": "operator_question",
        "source": "target",
        "data": {"question_id": qid, "question": question, "cwd": "/no-such-repo"},
    })
    .to_string()
}

fn reader(
    seq: Vec<(ProbeState, String)>,
) -> impl Fn(&Probe, &str, &AgentsHome) -> (ProbeState, String) {
    let cell = std::cell::RefCell::new(seq.into_iter());
    move |probe, _cwd, _home| {
        assert_eq!(probe.kind, ProbeKind::Run);
        cell.borrow_mut()
            .next()
            .unwrap_or((ProbeState::Unread, String::new()))
    }
}

#[test]
fn ac1_second_done_reading_closes_with_the_observed_evidence() {
    let home = tmp_home("ac1");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let raw = row_raw(
            "q-bf79ab2f",
            "Approve release run 42700851689? https://github.com/fnodotdev/fno/actions/runs/42700851689",
        );
    let read = reader(vec![
        (ProbeState::Waiting, "in_progress".to_string()),
        (ProbeState::Done, "completed success".to_string()),
    ]);
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_000, &raw, &read), 0);
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_300, &raw, &read), 1);
    let questions = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["operator_question_closed"],
    );
    assert!(
        questions.contains("q-bf79ab2f")
            && questions.contains("probe-done: run 42700851689 completed success"),
        "{questions}"
    );
}

#[test]
fn ac3_done_on_the_first_reading_sets_the_baseline_and_closes_nothing() {
    let home = tmp_home("ac3");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let raw = row_raw("q-early", "Did release run 99999999999 finish?");
    let read = reader(vec![(ProbeState::Done, "completed success".to_string())]);
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_000, &raw, &read), 0);
    let cache = load_cache(&cache_path_for(&home).unwrap());
    let reading = cache.values().next().expect("baseline row cached");
    assert_eq!(reading.baseline, ProbeState::Done);
    assert_eq!(reading.state, ProbeState::Done);
    let questions = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["operator_question_closed"],
    );
    assert!(!questions.contains("q-early"), "{questions}");
}

#[test]
fn ac4_a_failed_read_is_unread_and_closes_nothing() {
    let home = tmp_home("ac4");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let raw = row_raw("q-err", "Did release run 88888888888 finish?");
    let read = reader(vec![(ProbeState::Unread, String::new())]);
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_000, &raw, &read), 0);
    let cache = load_cache(&cache_path_for(&home).unwrap());
    assert_eq!(
        cache.values().next().map(|r| r.state),
        Some(ProbeState::Unread)
    );
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(events.contains(r#""unread":1"#), "{events}");
    let questions = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["operator_question_closed"],
    );
    assert!(!questions.contains("q-err"), "{questions}");
}

#[test]
fn the_stamp_bounds_the_pass_and_copies_are_skipped() {
    let home = tmp_home("stamp");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let raw = row_raw("q-copy", "Did release run 77777777777 finish?");
    let read = reader(vec![(ProbeState::Done, "completed success".to_string())]);
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_000, &raw, &read), 0);
    // Inside the interval floor the pass is a no-op even for a fresh row.
    let grown = format!(
        "{raw}\n{}",
        row_raw("q-fresh", "Did release run 66666666666 finish?")
    );
    assert_eq!(probe_pass_in(&home, &emitter, 1_000_010, &grown, &read), 0);
    // A machine copy is the owning machine's probe, never ours.
    let all = format!(
        "{grown}\n{}",
        row_raw("q-1234abcd@mac2", "Did release run 55555555555 finish?")
    );
    let probed = std::cell::Cell::new(0);
    let read_copy = |_probe: &Probe, _cwd: &str, _home: &AgentsHome| {
        probed.set(probed.get() + 1);
        (ProbeState::Done, "completed success".to_string())
    };
    probe_pass_in(&home, &emitter, 1_000_300, &all, &read_copy);
    assert_eq!(
        probed.get(),
        2,
        "the copy is skipped; q-copy and q-fresh are probed, the copy never is"
    );
}

// ---- suffix -------------------------------------------------------

fn reading(
    state: ProbeState,
    baseline: ProbeState,
    evidence: &str,
    checked_at: i64,
) -> ProbeReading {
    ProbeReading {
        kind: "run".to_string(),
        target: "42700851689".to_string(),
        baseline,
        state,
        evidence: evidence.to_string(),
        checked_at,
    }
}

#[test]
fn suffix_forms_match_the_contract() {
    let waiting = reading(
        ProbeState::Waiting,
        ProbeState::Waiting,
        "in_progress",
        1_000_000,
    );
    assert_eq!(
        check_suffix(Some(&waiting), 1_000_180),
        "(checked 3m ago: run 42700851689 waiting)"
    );
    let early = reading(
        ProbeState::Done,
        ProbeState::Done,
        "completed success",
        1_000_000,
    );
    assert_eq!(
        check_suffix(Some(&early), 1_000_180),
        "(checked 3m ago: done before first check: run 42700851689 completed success)"
    );
    let unread = reading(ProbeState::Unread, ProbeState::Unread, "", 1_000_000);
    assert_eq!(
        check_suffix(Some(&unread), 1_000_045),
        "(checked 45s ago: unread)"
    );
    assert_eq!(check_suffix(None, 1), "(not machine-checkable)");
}
