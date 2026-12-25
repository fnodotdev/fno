//! Characterization against the deleted Python watchdog, captured to
//! tests/golden/watchdog/verdicts.json before the Python leg was deleted.

use super::*;

fn golden() -> Value {
    serde_json::from_str(include_str!("../../../tests/golden/watchdog/verdicts.json"))
        .expect("golden parses")
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn fixture_facts(spec: &Value, now: f64) -> Option<TailFacts> {
    if spec.is_null() {
        return None;
    }
    let epoch = spec.get("age").and_then(Value::as_f64).map(|age| now - age);
    let body = text(spec, "text").unwrap_or("").to_string();
    let records = epoch.map_or(Vec::new(), |e| vec![(Some(e), body.clone())]);
    Some(TailFacts {
        records,
        last_event_epoch: epoch,
        tail_text: if epoch.is_some() {
            body.clone()
        } else {
            String::new()
        },
        last_role: Some("assistant".to_string()),
        last_text: body,
        pr_polls: Vec::new(),
        api_error_text: (spec["api_error"].as_bool() == Some(true))
            .then(|| text(spec, "text").unwrap_or("").to_string()),
    })
}

fn fixture_row(id: &str, spec: &Value, name: &str) -> FleetRow {
    FleetRow {
        row_id: id.to_string(),
        name: name.to_string(),
        state: text(spec, "state").unwrap_or("").to_string(),
        node: text(spec, "node").map(str::to_string),
        cwd: text(spec, "cwd").unwrap_or("").to_string(),
        agent: text(spec, "agent").unwrap_or("claude").to_string(),
        stopped_at: None,
        pid: None,
        pid_start_time: None,
        mux: None,
        substrate: text(spec, "substrate").map(str::to_string),
    }
}

#[test]
fn every_verdict_equals_the_python_oracle() {
    let golden = golden();
    let now = golden["extra"]["now"].as_f64().expect("now");
    for case in golden["cases"].as_array().expect("cases") {
        let name = text(case, "name").expect("name");
        let env = &case["env"];
        let row = fixture_row(&format!("s-{name}"), &case["row"], &format!("n-{name}"));
        let peer = env.get("peer").is_some();
        let mut rows = vec![row.clone()];
        if peer {
            rows.push(fixture_row(
                "peer",
                &json!({"state": "working", "cwd": row.cwd}),
                "peer",
            ));
        }
        let own = fixture_facts(&case["facts"], now);
        let row_id = row.row_id.clone();
        let transcript_for = |sid: &str| -> Option<TailFacts> {
            if sid == row_id {
                own.clone()
            } else {
                fixture_facts(&json!({"age": 30, "text": "busy"}), now)
            }
        };
        let claim_for = |_node: &str| -> Result<ClaimView, String> {
            let claim = env.get("claim");
            Ok(ClaimView {
                state: claim
                    .and_then(|c| text(c, "state"))
                    .unwrap_or("live")
                    .to_string(),
                holder: Some(
                    claim
                        .and_then(|c| text(c, "holder"))
                        .unwrap_or("h")
                        .to_string(),
                ),
            })
        };
        let node_state_for =
            |_node: &str| -> Result<Option<Value>, String> { Ok(env.get("node").cloned()) };
        let worktree_check = |_cwd: &str| peer;
        let pr_state_for = |_cwd: &str, _n: i64| -> Option<String> { None };
        let commit_count = |_cwd: &str| env.get("commits").and_then(Value::as_i64);
        let seams = Seams {
            transcript_for: &transcript_for,
            claim_for: &claim_for,
            node_state_for: &node_state_for,
            worktree_check: &worktree_check,
            pr_state_for: &pr_state_for,
            commit_count: &commit_count,
        };
        let out = verdicts(&rows, &seams, now, None);
        let actual = serde_json::to_value(&out[0]).expect("verdict serializes");
        assert_eq!(actual, case["verdict"], "case {name}");
    }
}

/// The sandbox verdict scans through the SHARED distress parser, so a tag
/// illustrated inside a fenced code block is blanked there and reads as no
/// distress - the same rule the stop hook applies (AC5-ERR). A plain tag
/// still fires (AC5-HP).
#[test]
fn a_code_fenced_help_tag_never_fires_the_sandbox_verdict() {
    let plain = "I hit a wall: <help reason=\"stuck\" evidence=\"touch .git/index: Operation not permitted\">";
    let mut facts = TailFacts::default();
    facts.last_role = Some("assistant".to_string());
    facts.last_text = plain.to_string();
    let verdict = sandbox_denial_text(Some(&facts));
    assert!(verdict.is_some(), "a plain git-denial tag still fires");
    assert!(verdict.unwrap().starts_with("<help"));

    let fenced =
        format!("the tag looks like this:\n```\n{plain}\n```\nso it is prose, not distress");
    facts.last_text = fenced;
    assert!(
        sandbox_denial_text(Some(&facts)).is_none(),
        "a code-fenced tag is blanked and must not fire"
    );
}

fn stranded_verdict(agent: &str, age: f64, text: &str, flagged: bool, in_quorum: bool) -> String {
    let now = 1_800_000_000.0;
    let mut row = fixture_row("s-x", &json!({"state": "working", "agent": agent}), "n-x");
    row.node = Some("x-1".to_string());
    let facts = fixture_facts(
        &json!({"age": age, "text": text, "api_error": flagged}),
        now,
    );
    let transcript_for = |_: &str| facts.clone();
    let claim_for = |_: &str| {
        Ok(ClaimView {
            state: "live".to_string(),
            holder: Some("h".to_string()),
        })
    };
    let node_state_for = |_: &str| Ok(None);
    let worktree_check = |_: &str| false;
    let pr_state_for = |_: &str, _: i64| -> Option<String> { None };
    let commit_count = |_: &str| None;
    let seams = Seams {
        transcript_for: &transcript_for,
        claim_for: &claim_for,
        node_state_for: &node_state_for,
        worktree_check: &worktree_check,
        pr_state_for: &pr_state_for,
        commit_count: &commit_count,
    };
    let outages = in_quorum.then(|| json!({"breakers": [{"row_ids": ["s-x"]}]}));
    verdicts(&[row], &seams, now, outages.as_ref())
        .first()
        .map(|verdict| verdict.verdict.clone())
        .unwrap_or_default()
}

/// A reset-less terminal 429 strands a claude row only when it has gone quiet
/// and no quorum lane owns it. The flag is structural: the specimen's 429 is
/// followed by role-less records, and prose about rate limits is never one.
#[test]
fn a_resetless_terminal_429_strands_only_a_quiet_unowned_claude_row() {
    let err = "API Error: Request rejected (429) [1302] Rate limit reached";
    let day = 4.0 * 3600.0;
    assert_eq!(stranded_verdict("claude", day, err, true, false), STRANDED);
    let note = super::stranded::lead_note_args("lead", "moved");
    let automatic = note.windows(2).any(|w| w == ["--origin", "scheduler"]);
    assert!(automatic, "a pause must hold it: {note:?}");
    assert_eq!(stranded_verdict("claude", 300.0, err, true, false), LEAVE);
    assert_eq!(stranded_verdict("claude", day, err, true, true), LEAVE);
    assert_eq!(stranded_verdict("codex", day, err, true, false), LEAVE);
    assert_eq!(stranded_verdict("claude", day, err, false, false), LEAVE);
    let entries = [
        json!({"type": "assistant", "timestamp": "2026-12-16T16:42:07.916Z", "error": "rate_limit", "isApiErrorMessage": true,
               "message": {"role": "assistant", "content": [{"type": "text", "text": err}]}}),
        json!({"type": "queue-operation", "timestamp": "2026-12-16T16:42:08Z"}),
        json!({"type": "user", "timestamp": "2026-12-16T16:42:09Z", "message": {"role": "user", "content": "<task-notification>"}}),
        json!({"type": "cost-state"}),
        json!({"type": "api-request-route", "provider": "zai"}),
    ];
    let facts = tail::facts_from_entries(Some(&entries[..]), 60).expect("facts");
    assert_eq!(facts.api_error_text.as_deref(), Some(err));
    let answered = vec![
        entries[0].clone(),
        json!({"type": "assistant", "message": {"role": "assistant", "content": "ok"}}),
    ];
    let facts = tail::facts_from_entries(Some(&answered[..]), 60).expect("facts");
    assert_eq!(facts.api_error_text, None);
}
