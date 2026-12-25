use super::*;

mod watch_projection_tests {
    include!("lead_checkin_watch_tests.rs");
}

include!("lead_checkin_readings_tests.rs");

include!("lead_checkin_attention_ledger_tests.rs");

#[test]
fn many_blueprint_skips_still_journal_a_checkin() {
    let skips: Vec<Value> = (0..500)
        .map(|i| json!({"id": format!("x-{i:04}"), "reason": format!("x-{i:04} is not scoped: --done-means is required; --audience is required {}", "x".repeat(150))}))
        .collect();
    let blueprint = json!({"skips": skips});
    let readings = vec![Reading::took("blueprint", blueprint.clone())];
    let mut data = build_data(&readings, "x-bbbb");
    data.insert("change".into(), json!("no change"));
    let summary = data.get("blueprint_skips").unwrap();
    assert_eq!(summary.get("total"), Some(&json!(500)));
    let missing = summary.get("missing_fields").unwrap();
    assert_eq!(missing.get("done_means"), Some(&json!(500)));
    assert_eq!(missing.get("audience"), Some(&json!(500)));
    assert_eq!(
        summary.get("samples").unwrap().as_array().unwrap().len(),
        10
    );
    assert!(crate::lead_checkin_blueprint::render_lines(&blueprint)
        .iter()
        .any(|line| line.contains("500 skips")));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    assert!(emit_row(&path, "loop", &data));
    let rows = crate::event_store::query_events(&path, &crate::event_store::EventQuery::default())
        .unwrap();
    assert_eq!(rows.len(), 1);
    let event: Value = serde_json::from_str(&rows.first().unwrap().line).unwrap();
    assert_eq!(event.get("type"), Some(&json!("lead_checkin")));
    assert_eq!(event.get("data"), Some(&json!(data)));
}

/// A repo fixture whose escalations dir resolves deterministically through
/// the vault branch: `[project] id` names the project, `[obsidian]`
/// enabled+vault names the vault root under `home`.
fn escalations_fixture(dir_name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let base =
        std::env::temp_dir().join(format!("fno-checkin-esc-{dir_name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join(".fno")).unwrap();
    std::fs::write(
        repo.join(".fno/config.toml"),
        "[project]\nid = \"fno\"\n\n[obsidian]\nenabled = true\nvault = \"vault\"\n",
    )
    .unwrap();
    let dir = base.join("vault/internal/fno/escalations");
    std::fs::create_dir_all(&dir).unwrap();
    (base, repo, dir)
}

/// HOME rides the fixture base for the duration of `f`, restored after.
fn with_fixture_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    let backup = std::env::var_os("HOME");
    std::env::set_var("HOME", home);
    let out = f();
    match backup {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    out
}

#[test]
fn escalations_reading_names_overdue_defaults_and_unreadable_paths() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (base, repo, dir) = escalations_fixture("overdue");
    with_fixture_home(&base, || {
        let past = "2026-09-01T00:00:00Z";
        std::fs::write(
            dir.join("20260901-0900-a.md"),
            escalation_note("x-1", "money-security", "take-recommended", 2, past),
        )
        .unwrap();
        std::fs::write(
            dir.join("20260901-0901-b.md"),
            escalation_note("x-2", "irreversible", "wait", 1, past),
        )
        .unwrap();
        // Out of scope: counted and printed by neither.
        std::fs::write(
            dir.join("20260901-0902-c.md"),
            escalation_note("x-outside", "money-security", "wait", 1, past),
        )
        .unwrap();
        // A malformed note (take-recommended, no recommend) reads as a
        // wait, never "take option 0".
        let malformed = escalation_note("x-3", "money-security", "take-recommended", 2, past)
            .replace("recommend: 2\n", "");
        std::fs::write(dir.join("20260901-0903-d.md"), malformed).unwrap();
        let folded = Ok(json!({
            "fold": {"nodes": [{"id": "x-1"}, {"id": "x-2"}, {"id": "x-3"}]}
        }));
        let reading = r_escalations(&repo, &folded).unwrap();
        assert_eq!(reading["open"], 3);
        assert_eq!(reading["overdue"], 3);
        let rows = reading["rows"].as_array().unwrap();
        assert!(
            rows.iter().any(|r| r["state"]
                .as_str()
                .unwrap()
                .contains("take option 2 and record it")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r["state"].as_str().unwrap() == "overdue: waits (irreversible)"),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r["state"].as_str().unwrap() == "overdue: waits (on_silence wait)"),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r["state"].as_str().unwrap().contains("option 0")),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r["title"].as_str().unwrap().contains("outside")),
            "out-of-scope notes print no row: {rows:?}"
        );
    });
    let _ = std::fs::remove_dir_all(&base);

    let (base, repo, dir) = escalations_fixture("unreadable");
    with_fixture_home(&base, || {
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "not a directory").unwrap();
        let folded = Ok(json!({"fold": {"nodes": []}}));
        let err = r_escalations(&repo, &folded).unwrap_err();
        assert!(err.starts_with("unreadable ("), "{err}");
    });
    let _ = std::fs::remove_dir_all(&base);

    // The review-board reading: newest slug on the scope or a child, else the remedy line.
    let note = |ts: &str, text: &str| json!({"ts": ts, "text": text});
    let boards = vec![
        json!({"id": "x-epic", "progress_notes": [note("2026-11-01", "Review board: old")]}),
        json!({"id": "x-kid", "progress_notes": [note("2026-11-02", "Review board: new")]}),
    ];
    let line = |scope, kids: &[&str]| {
        let members = kids.iter().map(|k| k.to_string()).collect();
        let value = review_board::reading(&boards, scope, &members);
        review_board::lines(&[Reading::took("review_board", value)])
    };
    assert_eq!(
        line("x-epic", &["x-kid"]),
        vec!["review_board: new".to_string()]
    );
    assert!(line("x-none", &[])
        .first()
        .is_some_and(|l| l.starts_with("review_board: none: make one from the Gus or Lara")));
}

/// One escalation note's frontmatter plus stub sections.
fn escalation_note(
    node: &str,
    class: &str,
    on_silence: &str,
    recommend: usize,
    deadline: &str,
) -> String {
    format!(
            "---\nclass: {class}\nstatus: open\nnode: {node}\nraised_by: lead\nraised_at: 2026-09-01T00:00:00Z\ndeadline: {deadline}\nrecommend: {recommend}\non_silence: {on_silence}\n---\n# t\n\n## What is being decided\nd\n\n## Why it matters now\nw\n\n## Options\n1. A. What happens next: n.\n2. B. What happens next: m.\n\n## Recommendation\nr\n\n## If no answer by the deadline\nx\n"
        )
}

/// The fixture payloads most render tests share, named once here.
fn board7() -> Value {
    json!({"open_prs": 7, "free_claim_no_driver": 1, "blocked": 2, "blocked_on": []})
}
fn org4() -> Value {
    json!({"active_nodes": 4, "total_nodes": 6, "rows": []})
}
fn cap_ok() -> Value {
    json!({"footprint": "admit", "gate": "admit", "disagree": false, "unparsed_lines": 0})
}
fn workers3() -> Value {
    json!({"live_workers": 3, "oldest_worker_seen": "90s w1"})
}

fn sample_readings(board: Value, org: Value, cap: Value, workers: Value) -> Vec<Reading> {
    vec![
        Reading::took("user_notes", Value::Null),
        Reading::took("board", board),
        Reading::took(
            "blueprint",
            json!({
                "running": 0,
                "ceiling": 1,
                "ceiling_source": "one per lead",
                "plans_ready": 0,
                "slots": 4,
                "starts": [],
                "skips": [],
            }),
        ),
        Reading::took("escalations", json!({"open": 0, "overdue": 0})),
        Reading::took("blocked_child", json!([{"node": "x-1"}])),
        Reading::took("org", org),
        Reading::took("territory", json!([])),
        Reading::took("capacity", cap),
        Reading::took("workers", workers),
        Reading::took("subagents", json!({"held_idle": 0, "held": []})),
        Reading::took(
            "team",
            json!({"total": 2, "splits": 0, "disagreements": 0, "anomalies": []}),
        ),
        Reading::took(
            "refusal_rate",
            json!({"rate": 0.05, "refused": 5, "total": 100, "window": 100}),
        ),
        Reading::took(
            "wake_meter",
            json!({"machine": 12, "user": 10, "ratio": 1.2, "over": false,
                       "tokens_since": 0, "tokens_session": 0}),
        ),
        Reading::took("drain", json!(9)),
        Reading::took("held", json!({"open": 0, "rows": []})),
        Reading::took("watch_expiry", json!({"rows": []})),
        Reading::took("answered", json!({"rows": []})),
        Reading::took("quiet_workers", json!({"quiet": 0, "read": 0, "rows": []})),
        Reading::took("main_ci", json!("green")),
        Reading::took("control_plane", json!({"attention": []})),
        Reading::took(
            "self_hold",
            json!({"clock_live": false, "clock_until": null, "delivery_policy": null}),
        ),
        Reading::took("parked", json!({"open": 0, "rows": []})),
        Reading::took("boot_revival", json!({"failed": 0, "rows": []})),
        Reading::took(
            "operator_turns",
            json!({"depth": 0, "oldest_age_s": null, "oldest_excerpt": null}),
        ),
    ]
}

/// Swap in the fixture row that carries `r.name`. A name the fixture
/// lacks fails the test rather than growing the set.
fn set_reading(readings: &mut [Reading], r: Reading) {
    let i = readings
        .iter()
        .position(|x| x.name == r.name)
        .unwrap_or_else(|| panic!("fixture has no {} reading", r.name));
    readings[i] = r;
}

// AC2: the handoff signal reads the true beat-to-beat direction. Two
// consecutive rises trip it; one rise, flat, or falling does not; and the
// baseline advances with every measured beat, so beats whose row never
// journaled can never pin the comparison to a stale pair.
#[test]
fn refusal_rows() {
    // Two rises: 0.05 -> 0.10 -> 0.20 trips the signal.
    let mut data: Map<String, Value> = Map::new();
    data.insert("refusal_rate".into(), json!(0.20));
    mark_refusal_rate_trend(&mut data, Some((0.10, false)), Some((0.05, false)));
    assert_eq!(data.get("refusal_rate_rising"), Some(&json!(true)));
    assert_eq!(
        data.get("refusal_rate_trend_unmeasured"),
        Some(&json!(false))
    );

    // One rise only: 0.10 -> 0.10 -> 0.20 (flat, then up).
    mark_refusal_rate_trend(&mut data, Some((0.10, false)), Some((0.10, false)));
    assert_eq!(data.get("refusal_rate_rising"), Some(&json!(false)));

    // Falling into the current beat: 0.05 -> 0.30 -> 0.20.
    mark_refusal_rate_trend(&mut data, Some((0.30, false)), Some((0.05, false)));
    assert_eq!(data.get("refusal_rate_rising"), Some(&json!(false)));

    // Missing history reads unmeasured, never a false positive.
    mark_refusal_rate_trend(&mut data, None, None);
    assert_eq!(data.get("refusal_rate_rising"), Some(&json!(false)));
    assert_eq!(
        data.get("refusal_rate_trend_unmeasured"),
        Some(&json!(true))
    );

    // The filed defect: a falling series of unjournalled beats. Each
    // beat's record advances the baseline, so the label follows the
    // true direction instead of the same stale pair.
    let dir = tempfile::tempdir().unwrap();
    let trend = dir.path();
    for (n, current) in [0.175, 0.165, 0.150].iter().enumerate() {
        let (p1, p2) = crate::refusal_trend::priors(trend, "x-bbbb");
        let mut data: Map<String, Value> = Map::new();
        data.insert("refusal_rate".into(), json!(current));
        mark_refusal_rate_trend(&mut data, p1, p2);
        assert_eq!(
            data.get("refusal_rate_rising"),
            Some(&json!(false)),
            "beat {n}: a falling series must not read RISING"
        );
        crate::refusal_trend::record(
            trend,
            "x-bbbb",
            &format!("2026-09-15T10:0{n}:00Z"),
            *current,
            false,
        );
    }

    let readings = sample_readings(board7(), org4(), cap_ok(), workers3());
    let mut data = build_data(&readings, "x-bbbb");
    assert_eq!(data.get("refusal_rate"), Some(&json!(0.05)));
    data.insert("refusal_rate_rising".into(), json!(true));
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    let line = lines
        .iter()
        .find(|l| l.starts_with("refusal_rate:"))
        .unwrap();
    assert_eq!(
        line,
        "refusal_rate: 5.0% (5/100 last 100 calls) - RISING (handoff signal)"
    );

    // A missing prior pair is stated on the line, never silently blank.
    let mut data = build_data(&readings, "x-bbbb");
    data.insert("refusal_rate_trend_unmeasured".into(), json!(true));
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    let line = lines
        .iter()
        .find(|l| l.starts_with("refusal_rate:"))
        .unwrap();
    assert_eq!(
        line,
        "refusal_rate: 5.0% (5/100 last 100 calls) - UNMEASURED (needs two prior beats)"
    );

    // A trend that crosses the machine-load discount reads unmeasured,
    // never rising: the two rates count different refusal sets.
    let mut data: Map<String, Value> = Map::new();
    data.insert("refusal_rate".into(), json!(0.20));
    data.insert("load_discounted".into(), json!(true));
    mark_refusal_rate_trend(&mut data, Some((0.10, false)), Some((0.05, false)));
    assert_eq!(data.get("refusal_rate_rising"), Some(&json!(false)));
    assert_eq!(
        data.get("refusal_rate_trend_unmeasured"),
        Some(&json!(true))
    );

    // While the discount holds, the line names it.
    let readings = sample_readings(board7(), org4(), cap_ok(), workers3());
    let mut data = build_data(&readings, "x-bbbb");
    data.insert("load_discounted".into(), json!(true));
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    let line = lines
        .iter()
        .find(|l| l.starts_with("refusal_rate:"))
        .unwrap();
    assert!(
        line.contains("(load-free: timeouts and gate refusals dropped)"),
        "the discount names itself: {line}"
    );

    // An unmeasured harness prints unmeasured, never a zero percent.
    let readings = sample_readings(board7(), org4(), cap_ok(), workers3());
    let mut readings = readings;
    set_reading(
        &mut readings,
        Reading::took(
            "refusal_rate",
            json!({"unmeasured": "no transcript store reader for harness pi"}),
        ),
    );
    let data = build_data(&readings, "x-bbbb");
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    let line = lines
        .iter()
        .find(|l| l.starts_with("refusal_rate:"))
        .unwrap();
    assert_eq!(
        line,
        "refusal_rate: unmeasured (no transcript store reader for harness pi)"
    );

    // The pushback line renders beside the refusal rate.
    let readings = sample_readings(board7(), org4(), cap_ok(), workers3());
    let mut readings = readings;
    readings.push(Reading::took(
        "pushback",
        json!({
            "asks": 3, "routes": 2, "answered_self": 1,
            "escalated": 1, "overturned": 1, "score": 0.5,
        }),
    ));
    let data = build_data(&readings, "x-bbbb");
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    let line = lines.iter().find(|l| l.starts_with("pushback:")).unwrap();
    assert_eq!(
        line,
        "pushback: 1/2 routes overturned (1 self, 1 escalate, 3 asks) = 50.0%"
    );

    let mut data: Map<String, Value> = Map::new();
    data.insert("refusal_rate_rising".into(), json!(true));
    let change = derive_change(None, &data, "");
    assert!(
        change.starts_with("attention: refusal rate rising"),
        "change: {change}"
    );
}

/// An idle scope holding unplanned work is never "no change": the
/// derived line names the children and the free slots, and any leg
/// missing keeps the ordinary derivation. The baseline carries the full
/// diff-key set so the legs measure only the three scope keys.
#[test]
fn idle_scope_attention_and_the_held_park_stamp_read_their_derivations() {
    let legs: [(&str, u64, u64, u64); 4] = [
        ("attention", 0, 76, 4),
        ("worker alive", 2, 76, 4),
        ("queue clean", 0, 0, 4),
        ("no free slot", 0, 76, 0),
    ];
    for (name, workers, children, slots) in legs {
        let mut data = Map::new();
        data.insert("scope_live_workers".into(), json!(workers));
        data.insert("scope_idea_children".into(), json!(children));
        data.insert("blueprint_slots".into(), json!(slots));
        let previous = json!({
            "open_prs": 3,
            "free_claim_no_driver": 0,
            "blocked": 1,
            "escalations_open": 0,
            "escalations_overdue": 0,
            "owned_active": 2,
            "live_workers": 9,
            "undelivered": 0,
            "held_open": 0,
            "blueprint_running": 0,
            "blueprint_ceiling": 4,
        });
        let expected = if name == "attention" {
            "attention: scope idle with 76 unplanned idea children under its epics and 4 free build slots".to_string()
        } else {
            "no change".to_string()
        };
        assert_eq!(
            derive_change(Some(&previous), &data, ""),
            expected,
            "leg {name}: {data:?}"
        );
    }
    // The held-park stamp reads the same derived-state class: it fires
    // only when every idle input read clean and questions hold the
    // scope, and refuses on a busy board, live workers, or a failed
    // held read. The attention fixtures pin FNO_AGENT_HOME so
    // held_open_ids reads the same pages the beat's held reading did.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join(".fno").join("agents");
    // attention_dir folds under the state root, the agents home's
    // parent, so the index lands beside agents/, not inside it.
    let attention = dir.path().join(".fno").join("state").join("attention");
    std::fs::create_dir_all(&attention).unwrap();
    let qdir = dir.path().join("questions");
    std::fs::create_dir_all(&qdir).unwrap();
    std::fs::write(
            qdir.join("q-park-1.md"),
            "---\nquestion_id: q-park-1\nstatus: open\nteam: x-bbbb\nasked_at: 2026-11-21T02:00:00Z\ntitle: hold\n---\nbody\n",
        )
        .unwrap();
    let as_of = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        attention.join("items.json"),
        format!(
            "{{\"as_of\": {}, \"questions_dir\": \"{}\", \"items\": []}}",
            as_of,
            qdir.display()
        ),
    )
    .unwrap();
    let prior = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    // Idle inputs: no PRs, no startable work, no live workers; two due
    // and one quiet question hold the scope.
    let mut readings = sample_readings(
        json!({"open_prs": 0, "free_claim_no_driver": 0, "blocked": 0, "blocked_on": []}),
        org4(),
        cap_ok(),
        json!({"live_workers": 0, "oldest_worker_seen": null}),
    );
    set_reading(
        &mut readings,
        Reading::took(
            "blueprint",
            json!({"running": 0, "ceiling": 1, "ceiling_source": "one per lead",
                       "plans_ready": 0, "slots": 4, "starts": [], "skips": [],
                       "target_ready": 0}),
        ),
    );
    readings.push(Reading::took("scope_live_workers", json!(0)));
    set_reading(
        &mut readings,
        Reading::took("held", json!({"open": 2, "quiet": 1, "rows": []})),
    );
    let data = build_data(&readings, "x-bbbb");
    match prior {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    let beat = de::BeatData::snapshot(&data);
    assert_eq!(beat.held_park, Some(true), "{:?}", beat.held_park);
    assert_eq!(beat.held_park_open, Some(3));
    assert_eq!(
        beat.held_park_qs,
        Some(vec!["q-park-1".to_string()]),
        "the quiet question is in the stamped set"
    );
    // A busy board (open PRs) refuses the stamp; the fixture scope is
    // never parked while PRs are open.
    let busy = sample_readings(board7(), org4(), cap_ok(), workers3());
    let data = build_data(&busy, "x-bbbb");
    let beat = de::BeatData::snapshot(&data);
    assert_eq!(beat.held_park, None, "open PRs hold the park off");
    // A failed held read refuses the stamp even with idle inputs.
    let mut unread = sample_readings(
        json!({"open_prs": 0, "free_claim_no_driver": 0, "blocked": 0, "blocked_on": []}),
        org4(),
        cap_ok(),
        json!({"live_workers": 0, "oldest_worker_seen": null}),
    );
    set_reading(&mut unread, Reading::failed("held", "arm down".into()));
    let data = build_data(&unread, "x-bbbb");
    let beat = de::BeatData::snapshot(&data);
    assert_eq!(beat.held_park, None, "a failed held read stamps nothing");
}

fn pause_row(arm: &str) -> crate::tick_ledger::ArmStatus {
    let mut r = crate::tick_ledger::ArmStatus {
        arm: arm.to_string(),
        scheduler: Some(crate::tick_ledger::SCHED_LAUNCHD.to_string()),
        last_ts: Some("2026-09-17T22:30:00Z".to_string()),
        age_s: Some(600),
        acted: Some(0),
        skip_reason: None,
        detail: None,
        interval_s: 900,
        producer_evidence: crate::tick_ledger::ProducerEvidence::Observed,
        stale: false,
        failing: false,
        failing_for_s: None,
        cause: None,
        line: String::new(),
        repair: None,
        heal: None,
        upstream: None,
        arm_key: None,
        arm_value: None,
        reader: None,
        starved: false,
        retries: Vec::new(),
    };
    r.cause = Some("fleet_stop".to_string());
    r.line = format!(
        "{} cause=fleet_stop (fleet incident stopped at generation 5: two cargo runs; \
             held on purpose; wait for the breaker to clear)",
        crate::tick_ledger::render_row(&r)
    );
    r
}

// AC9-HP: a paused tier leads the attention list with one breaker
// summary, and no line prescribes a refresh.
#[test]
fn pause_rows() {
    use crate::loops_pause::DispatchPause;
    let rows: Vec<crate::tick_ledger::ArmStatus> =
        ["lead_wake", "watchdog", "pr_watch_merge", "notify_watch"]
            .iter()
            .map(|a| pause_row(a))
            .collect();
    let trace = crate::tick_ledger::TickTrace {
        pause: Some(DispatchPause::FleetIncident {
            generation: 5,
            reason: "two cargo runs".to_string(),
            holds: vec!["spawns".to_string(), "tests".to_string()],
        }),
        ..crate::tick_ledger::TickTrace::default()
    };
    let out = control_plane_attention(&rows, &trace, &[], 1800);
    assert_eq!(out.len(), 1, "lines: {out:?}");
    assert!(out[0].contains("generation 5"), "line: {}", out[0]);
    assert!(
        out[0].contains("fno agent audit incident status"),
        "line: {}",
        out[0]
    );
    assert!(
        out[0].starts_with("4 arms paused on purpose:"),
        "line: {}",
        out[0]
    );
    // The reach is read, not claimed: holds from the record, and merges
    // named as proceeding while they are not in the hold list.
    assert!(
        out[0].contains("the breaker holds spawns, tests"),
        "line: {}",
        out[0]
    );
    assert!(
        out[0].contains("merges and loops proceed"),
        "line: {}",
        out[0]
    );
    assert!(
        out.iter()
            .all(|l| !l.contains("merges and dispatch are held")),
        "the false claim must be gone: lines {out:?}"
    );
    assert!(
        out.iter().all(|l| !l.contains("tick_overdue")),
        "lines: {out:?}"
    );
    assert!(
        out.iter().all(|l| !l.contains("pr watch refresh")),
        "lines: {out:?}"
    );

    let rows: Vec<crate::tick_ledger::ArmStatus> = ["lead_wake", "watchdog"]
        .iter()
        .map(|a| pause_row(a))
        .collect();
    let trace = crate::tick_ledger::TickTrace {
        pause: Some(DispatchPause::Manual {
            state: "paused".to_string(),
            detail: "loops paused by op".to_string(),
        }),
        ..crate::tick_ledger::TickTrace::default()
    };
    let out = control_plane_attention(&rows, &trace, &[], 1800);
    assert_eq!(out.len(), 1, "lines: {out:?}");
    assert!(
        out[0].contains("loop dispatch is held; merges proceed"),
        "line: {}",
        out[0]
    );
    assert!(
        out[0].contains("fno agent loop control status"),
        "line: {}",
        out[0]
    );

    let mut kw = crate::tick_ledger::ArmStatus {
        arm: "lead_wake".to_string(),
        scheduler: Some(crate::tick_ledger::SCHED_LAUNCHD.to_string()),
        last_ts: Some("2026-09-17T22:30:00Z".to_string()),
        age_s: Some(2400),
        acted: Some(0),
        skip_reason: None,
        detail: None,
        interval_s: 900,
        producer_evidence: crate::tick_ledger::ProducerEvidence::Observed,
        stale: true,
        failing: false,
        failing_for_s: None,
        cause: None,
        line: String::new(),
        repair: None,
        heal: None,
        upstream: None,
        arm_key: None,
        arm_value: None,
        reader: None,
        starved: false,
        retries: Vec::new(),
    };
    kw.cause = Some("tick_overdue".to_string());
    kw.line = format!(
        "{} cause=tick_overdue (no tick stamp inside 2x interval)",
        crate::tick_ledger::render_row(&kw)
    );
    let rows = vec![kw];
    let out = control_plane_attention(&rows, &crate::tick_ledger::TickTrace::default(), &[], 1800);
    assert_eq!(out.len(), 1, "lines: {out:?}");
    assert!(out[0].starts_with("lead_wake"), "line: {}", out[0]);
    assert!(out[0].contains("tick_overdue"), "line: {}", out[0]);
}

#[test]
fn drain_line_counts_open_nodes_not_mail() {
    let readings = sample_readings(board7(), org4(), cap_ok(), workers3());
    let data = build_data(&readings, "x-bbbb");
    let lines = render_lines("x-bbbb", &readings, &data, &None, "", "no change");
    assert!(
        lines.iter().any(|l| l == "open nodes: 9"),
        "lines: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("undelivered")),
        "lines: {lines:?}"
    );
}

#[test]
fn lone_change_appends_to_a_fresh_beat_and_refuses_a_stale_or_drifted_one() {
    let now: chrono::DateTime<chrono::Utc> = "2026-10-26T17:44:00Z".parse().unwrap();
    let row = |ts: &str, drifted: bool| json!({"ts": ts, "data": {"scope": "fleet", "posture_drifted": drifted, "change": "old"}});
    let fresh = appended_change_data(&row("2026-10-26T17:41:00Z", false), now, "did x").unwrap();
    assert_eq!(fresh.get("change"), Some(&json!("did x")));
    assert_eq!(fresh.get("scope"), Some(&json!("fleet")));
    assert_eq!(
        fresh.get("change_appended_to"),
        Some(&json!("2026-10-26T17:41:00Z"))
    );
    assert!(appended_change_data(&row("2026-10-26T17:30:00Z", false), now, "did x").is_none());
    assert!(appended_change_data(&row("2026-10-26T17:41:00Z", true), now, "no change").is_none());
    assert!(appended_change_data(&row("2026-10-26T17:41:00Z", true), now, "did x").is_some());
    let chained = json!({"ts": "2026-10-26T17:43:00Z", "data": fresh});
    assert!(appended_change_data(&chained, now, "again").is_some());
    let late: chrono::DateTime<chrono::Utc> = "2026-10-26T17:47:00Z".parse().unwrap();
    assert!(appended_change_data(&chained, late, "again").is_none());
}

#[test]
fn explicit_checkin_heals_a_manifest_grant_before_resolving_the_level() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let session = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    let _home = crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", dir.path().to_str().unwrap());
    let spaces = dir.path().join("spaces");
    let _spaces = crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", spaces.to_str().unwrap());
    let _identity: Vec<_> = crate::claims::AMBIENT_IDENTITY_NAMES
        .iter()
        .map(|name| crate::claims::EnvVarGuard::unset(name))
        .collect();
    let _session = crate::claims::EnvVarGuard::set("CLAUDE_SESSION_ID", session);
    let leads = spaces.join("fixture/leads");
    std::fs::create_dir_all(&leads).unwrap();
    std::fs::write(leads.join("fno.md"), format!(
        "---\nscope: fno\nharness_session_id: {session}\nrole_level: 2\nrole_scope: fno\nrole_grantor: human\n---\n"
    )).unwrap();
    let home = crate::paths::AgentsHome::from_env();
    for explicit in [true, false] {
        crate::registry_store::seed_raw(&home.registry_json(), json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{"name": "grant-probe", "cwd": "/tmp", "created_at": "2026-12-22T00:00:00Z",
                "status": "live", "harness": "claude", "harness_session_id": session}]
        }).to_string());
        let mut scope = if explicit {
            "fno".into()
        } else {
            String::new()
        };
        let mut level = None;
        resolve_missing_team_inputs(&mut scope, &mut level, &mut None, dir.path()).unwrap();
        assert_eq!(scope, "fno");
        assert_eq!(level, Some(2));
        let registry = crate::state::load_registry(&home.registry_json()).unwrap();
        assert_eq!(
            registry
                .entries
                .first()
                .expect("fixture registry row")
                .role_scope
                .as_deref(),
            Some("fno")
        );
    }
}
