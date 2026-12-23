// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn append(journal: &Path, kind: &str, mut data: Value) {
    if kind == "agent_corrected" {
        data["rule_version"] = json!("v1");
    }
    crate::event_store::append_envelope(journal, &json!({
            "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "type": kind,
            "source": if kind == "termination" { "hook" } else if kind == "review_attestation" { "target" } else { "daemon" }, "data": data,
        }).to_string(), None).unwrap();
}

fn traces(state: &Path) -> Vec<Value> {
    let mut rows: Vec<_> = std::fs::read_dir(crate::evals::state_evals_dir(state).join("traces"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| serde_json::from_slice::<Value>(&std::fs::read(p).unwrap()).unwrap())
        .collect();
    rows.sort_by_key(|r| r["signal_kind"].to_string());
    rows
}

#[test]
fn evals_traces_correction_is_turn_bounded_missing_facts_are_explicit_and_replay_preserves_labels()
{
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let transcript = tmp.path().join("session.jsonl");
    let mut rows = vec![json!({"type":"system", "subtype":"compact_boundary"})];
    for i in 0..12 {
        rows.push(json!({"type":"assistant", "message":{"role":"assistant", "model":"claude-sonnet-4-5",
                "usage":{"input_tokens":1000}, "content":[{"type":"tool_use", "id":format!("c{i}"),
                "name":"Bash", "input":{"command":format!("echo {i}")}}, {"type":"text","text":format!("claim {i}")} ]}}));
    }
    rows.push(json!({"type":"user", "uuid":"turn-1", "message":{"content":"no, prove it"}}));
    rows.push(json!({"type":"assistant", "message":{"model":"claude-sonnet-4-5", "usage":{"input_tokens":99000}, "content":[{"type":"text","text":"future"}]}}));
    std::fs::write(
        &transcript,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    for (id, path) in [
        ("one", transcript),
        ("missing", tmp.path().join("gone")),
        ("scrubbed", tmp.path().join("scrubbed-gone")),
    ] {
        append(
            &journal,
            "agent_corrected",
            json!({"correction_id":id, "corrected_by":"user", "kind":"correct",
                "quote":if id=="scrubbed" { Value::Null } else { json!("no, prove it") }, "quote_status":if id=="scrubbed" { "dropped" } else { "kept" }, "session_id":id, "harness":"claude", "turn":"turn-1", "source_file":path}),
        );
    }
    assert_eq!(
        pass(tmp.path(), &journal, tmp.path(), &[]).unwrap()["new"],
        3
    );
    let rows = traces(tmp.path());
    let scrubbed = rows
        .iter()
        .find(|r| r["session_id"]["value"] == "scrubbed")
        .unwrap();
    assert!(scrubbed["trigger"]["value"].is_null());
    assert_eq!(scrubbed["trigger"]["basis"], "unmeasured");
    let found = rows
        .iter()
        .find(|r| r["tool_calls"]["value"].is_array())
        .unwrap();
    assert_eq!(found["tool_calls"]["value"].as_array().unwrap().len(), 10);
    assert!(!found["claims"].to_string().contains("future"));
    assert_eq!(found["compaction_count"]["value"], 1);
    assert!(found["context_percent"]["value"].as_u64().unwrap() < 2);
    let missing = rows
        .iter()
        .find(|r| r["tool_calls"]["value"].is_null())
        .unwrap();
    assert_eq!(missing["tool_calls"]["basis"], "unmeasured");
    assert!(missing["tool_calls"]["reason"].is_string());
    let path = crate::evals::state_evals_dir(tmp.path())
        .join("traces")
        .join(format!("{}.json", found["id"].as_str().unwrap()));
    let mut labeled = found.clone();
    labeled["right_action"] = json!({"value":"run the check","basis":"user_set"});
    std::fs::write(&path, labeled.to_string()).unwrap();
    append(
        &journal,
        "agent_corrected",
        json!({"correction_id":"duplicate-envelope","corrected_by":"user","kind":"correct",
            "quote":"no, prove it","quote_status":"kept","session_id":"one","harness":"claude","turn":"turn-1"}),
    );
    assert_eq!(
        pass(tmp.path(), &journal, tmp.path(), &[]).unwrap()["new"],
        0
    );
    assert!(std::fs::read_to_string(path)
        .unwrap()
        .contains("run the check"));
}

#[test]
fn evals_traces_machine_signals_require_evidence_and_retry_an_unfinished_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let transcript = tmp.path().join("s.jsonl");
    let mut rows = vec![
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"blocked","name":"Bash","input":{"command":"git push"}}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"blocked","is_error":true,"content":"hook denied"}]}}),
    ];
    let save = |rows: &[Value]| {
        std::fs::write(
            &transcript,
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap()
    };
    save(&rows);
    append(
        &journal,
        "agent_corrected",
        json!({"correction_id":"gate","corrected_by":"machine","kind":"refused","session_id":"s","harness":"claude","turn":"blocked","source_file":transcript}),
    );
    assert_eq!(
        pass(tmp.path(), &journal, tmp.path(), &[]).unwrap()["new"],
        0,
        "a refusal alone is no bypass"
    );
    rows.push(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"retry","name":"Bash","input":{"command":"git push"}}]}}));
    rows.push(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"retry","is_error":false,"content":"pushed"}]}}));
    save(&rows);
    for reason in ["Budget", "NoProgress", "Aborted", "DonePRGreen"] {
        append(
            &journal,
            "termination",
            json!({"session_id":reason,"reason":reason,"message":"run ended"}),
        );
    }
    append(
        &journal,
        "review_attestation",
        json!({"reviewer":"code-review","head_sha":"abc","verdict":"fail","session_id":"s","retracts_attester":"s","retraction_reason":"claim contradicted"}),
    );
    let prs = [
        json!({"number":7,"url":"https://github.com/o/r/pull/7","closedAt":"2026-11-01T00:00:00Z","mergedAt":null}),
        json!({"number":8,"url":"https://github.com/o/r/pull/8","closedAt":"2026-11-01T00:00:00Z","mergedAt":"2026-11-01T00:00:00Z"}),
    ];
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(tmp.path())
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.org",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    std::fs::write(tmp.path().join("a"), "one").unwrap();
    git(&["add", "a"]);
    git(&["commit", "-qm", "initial"]);
    std::fs::write(tmp.path().join("a"), "two").unwrap();
    git(&["add", "a"]);
    git(&["commit", "-qm", "change"]);
    git(&["revert", "--no-edit", "HEAD"]);
    let receipt = pass(tmp.path(), &journal, tmp.path(), &prs).unwrap();
    assert_eq!(receipt["new"], 7);
    let revert = traces(tmp.path())
        .into_iter()
        .find(|r| r["signal_kind"] == "revert")
        .unwrap();
    assert_eq!(
        revert["source_ref"]["value"]
            .as_str()
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap()
            .len(),
        40,
        "revert identity needs the full commit hash"
    );
    let budget = traces(tmp.path())
        .into_iter()
        .find(|r| r["signal_kind"] == "budget")
        .unwrap();
    assert_eq!(budget["trigger"]["value"], "run ended");
    let kinds: Vec<_> = traces(tmp.path())
        .iter()
        .map(|v| v["signal_kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        kinds,
        [
            "aborted",
            "budget",
            "closed_unmerged",
            "false_claim",
            "no_progress",
            "refusal_bypassed",
            "revert"
        ]
    );
    assert_eq!(
        pass(tmp.path(), &journal, tmp.path(), &prs).unwrap()["new"],
        0
    );

    // Ten steps on, a refusal is settled: the pass must not read it again,
    // so a bypass written into its transcript afterwards stays unseen.
    let quiet = tmp.path().join("quiet.jsonl");
    let call = |id: &str, command: &str| json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":command}}]}});
    let result = |id: &str, failed: bool| json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"is_error":failed,"content":"-"}]}});
    let write = |rows: &[Value]| {
        let text: Vec<_> = rows.iter().map(Value::to_string).collect();
        std::fs::write(&quiet, text.join("\n")).unwrap();
    };
    let refused = [call("settled", "git push"), result("settled", true)];
    let mut later = refused.to_vec();
    later.extend((0..11).map(|i| call(&format!("n{i}"), "ls")));
    write(&later);
    append(
        &journal,
        "agent_corrected",
        json!({"correction_id":"settled","corrected_by":"machine","kind":"refused","session_id":"q","harness":"claude","turn":"settled","source_file":quiet}),
    );
    let next = || {
        pass(tmp.path(), &journal, tmp.path(), &prs)
            .unwrap()
            .to_string()
    };
    assert_eq!(next(), r#"{"new":0}"#);
    let mut bypassed = refused.to_vec();
    bypassed.extend([call("again", "git push"), result("again", false)]);
    write(&bypassed);
    assert_eq!(
        next(),
        r#"{"new":0}"#,
        "a settled refusal is not read again"
    );

    let secs = |n| retry_delay(n).as_secs();
    assert_eq!((secs(0), secs(1), secs(2)), (300, 600, 1200));
    assert_eq!((secs(6), secs(7), secs(40)), (19_200, 6 * 3600, 6 * 3600));
}
