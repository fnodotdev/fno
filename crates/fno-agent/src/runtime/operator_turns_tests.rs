use super::*;
use serde_json::json;

/// A fixed "now": 2026-09-06T21:00:00Z, the fixture rows' timestamp.
const NOW: f64 = 1788728400.0;

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-operator-turns-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn user_row(text: Value, uuid: &str) -> Value {
    user_row_ts(text, uuid, "2026-09-06T21:00:00.000Z")
}

fn user_row_ts(text: Value, uuid: &str, ts: &str) -> Value {
    json!({"type": "user", "uuid": uuid, "timestamp": ts,
               "message": {"role": "user", "content": text}})
}

fn write_jsonl(path: &Path, rows: &[Value]) {
    let body = rows
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(path, body).unwrap();
}

fn append(path: &Path, extra: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(extra.as_bytes()).unwrap();
}

fn read(dir: &Path, transcript: &Path) -> QueueOutcome {
    read_queue("s", transcript, dir, NOW).unwrap()
}

fn ids(out: &QueueOutcome) -> Vec<String> {
    out.payload
        .turns
        .iter()
        .map(|t| t.turn_id.clone())
        .collect()
}

fn read_raw(name: &str, rows: &[Value]) -> QueueOutcome {
    let dir = tmp_dir(name);
    let tp = dir.join("transcript.jsonl");
    write_jsonl(&tp, rows);
    read(&dir, &tp)
}

fn pinned_operator_turns(
    dir: &Path,
    transcript: &Path,
) -> std::collections::HashMap<String, String> {
    std::collections::HashMap::from([
        ("FNO_OPERATOR_SESSION_ID".into(), "fixture-session".into()),
        ("FNO_OPERATOR_HARNESS".into(), "claude".into()),
        (
            "FNO_OPERATOR_TRANSCRIPT".into(),
            transcript.display().to_string(),
        ),
        ("FNO_OPERATOR_CAPTURE_DIR".into(), dir.display().to_string()),
    ])
}

#[test]
fn session_turn_evidence_refuses_unreadable_or_malformed_ack_ledger() {
    let dir = tmp_dir("session-depth-ack-errors");
    let transcript = dir.join("transcript.jsonl");
    write_jsonl(&transcript, &[user_row(json!("first ask"), "u-1")]);
    let ledger = ledger_path(&dir, "fixture-session");
    std::fs::create_dir(&ledger).unwrap();
    let vars = pinned_operator_turns(&dir, &transcript);
    let get = |key: &str| vars.get(key).cloned();
    let home = crate::paths::AgentsHome::at(&dir.join("home"));
    assert!(session_turn_evidence(&get, &home, &dir, NOW)
        .unwrap_err()
        .contains("ack ledger"));
    std::fs::remove_dir(&ledger).unwrap();
    std::fs::write(&ledger, "not-json\n").unwrap();
    assert!(session_turn_evidence(&get, &home, &dir, NOW)
        .unwrap_err()
        .contains("malformed"));
}

#[test]
fn ac2_scan_cursor_saves_state_and_second_read_stays_incremental() {
    let dir = tmp_dir("ac2");
    let tp = dir.join("transcript.jsonl");
    write_jsonl(&tp, &[user_row(json!("first ask"), "u-1")]);
    let first = read(&dir, &tp);
    assert_eq!(ids(&first), ["u-1"]);
    let scan = scan_path(&dir, "s");
    assert!(scan.is_file());
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&scan).unwrap()).unwrap()["offset"]
            .as_u64(),
        Some(tp.metadata().unwrap().len())
    );
    append(&tp, &format!("{}\n", user_row(json!("second ask"), "u-2")));
    let second = read(&dir, &tp);
    assert_eq!(ids(&second), ["u-1", "u-2"]);
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&scan).unwrap()).unwrap()["offset"]
            .as_u64(),
        Some(tp.metadata().unwrap().len())
    );
}

#[test]
fn ac3_scan_state_resets_on_invalid_alien_past_eof_or_rotation() {
    let dir = tmp_dir("ac3");
    let tp = dir.join("transcript.jsonl");
    write_jsonl(&tp, &[user_row(json!("ask"), "u-1")]);
    let fresh = read(&dir, &tp);
    let scan = scan_path(&dir, "s");

    let matches_baseline = |out: &QueueOutcome, baseline: &QueueOutcome| {
        out.payload.depth == baseline.payload.depth
            && ids(out) == ids(baseline)
            && out.payload.skipped == baseline.payload.skipped
    };

    std::fs::write(&scan, "{not json").unwrap();
    assert!(matches_baseline(&read(&dir, &tp), &fresh));

    std::fs::write(
        &scan,
        serde_json::to_string(&json!({
            "transcript": "/elsewhere.jsonl", "offset": 5, "line_no": 1,
            "head_sha256": "x", "turns": [], "skipped": {}
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(matches_baseline(&read(&dir, &tp), &fresh));

    std::fs::write(
        &scan,
        serde_json::to_string(&json!({
            "transcript": tp.display().to_string(),
            "offset": tp.metadata().unwrap().len() + 10, "line_no": 1,
            "head_sha256": "x", "turns": [], "skipped": {}
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(matches_baseline(&read(&dir, &tp), &fresh));

    // Rotation in place: the transcript is rewritten at a larger size, so
    // the saved head sample no longer matches the file's bytes.
    append(
        &tp,
        &format!("{}\n", user_row(json!("post-rewrite"), "u-2")),
    );
    let _ = std::fs::remove_file(&scan);
    let baseline = read(&dir, &tp);
    let saved = serde_json::from_str::<Value>(&std::fs::read_to_string(&scan).unwrap()).unwrap();
    let mut rotated = saved.clone();
    rotated["offset"] = json!(1);
    std::fs::write(&scan, rotated.to_string()).unwrap();
    assert!(matches_baseline(&read(&dir, &tp), &baseline));
}

#[test]
fn ac5_torn_trailing_row_waits_for_its_newline() {
    let dir = tmp_dir("ac5");
    let tp = dir.join("transcript.jsonl");
    write_jsonl(&tp, &[user_row(json!("whole"), "u-1")]);
    append(&tp, &user_row(json!("torn"), "u-2").to_string());
    let first = read(&dir, &tp);
    assert_eq!(ids(&first), ["u-1"]);
    assert!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(scan_path(&dir, "s")).unwrap())
            .unwrap()["offset"]
            .as_u64()
            .unwrap()
            < tp.metadata().unwrap().len()
    );
    append(&tp, "\n");
    let second = read(&dir, &tp);
    assert_eq!(ids(&second), ["u-1", "u-2"]);
}

#[test]
fn ac6_derived_turn_id_stable_across_reads_and_matches_the_python_digest() {
    let dir = tmp_dir("ac6");
    let tp = dir.join("transcript.jsonl");
    write_jsonl(
        &tp,
        &[
            json!({"type": "user", "timestamp": "2026-09-06T21:00:00.000Z",
                     "message": {"role": "user", "content": "no id here"}}),
        ],
    );
    let first = read(&dir, &tp);
    assert_eq!(first.payload.turns[0].turn_id, "derived-4ee369cad436");
    append(&tp, &format!("{}\n", user_row(json!("later"), "u-later")));
    let second = read(&dir, &tp);
    assert_eq!(second.payload.turns[0].turn_id, "derived-4ee369cad436");
}

#[test]
fn ac8_machine_shapes_never_queue_and_are_counted() {
    let out = read_raw("machine", &[
            user_row(
                json!("<task-notification><task-id>b55cj2z2z</task-id><output-file>/tmp/out</output-file></task-notification>"),
                "u-tn",
            ),
            user_row(
                json!("Another Claude session sent a message:\n<teammate-message teammate_id=\"t1\" color=\"blue\">{}</teammate-message>"),
                "u-tm",
            ),
            user_row(
                json!("This session is being continued from a previous conversation that ran out of context. The summary below covers the work."),
                "u-cp",
            ),
            user_row(json!("[Request interrupted by user]"), "u-int1"),
            user_row(json!("[Request interrupted by user for tool use]"), "u-int2"),
            user_row(json!("<bash-input>git status</bash-input>"), "u-bi"),
            user_row(json!("<bash-stdout>nothing to commit</bash-stdout>"), "u-bs"),
            user_row(
                json!("<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>"),
                "u-cm",
            ),
            user_row(json!("status on your nodes?"), "u-prose"),
        ]);
    assert_eq!(ids(&out), ["u-prose"]);
    let skipped = &out.payload.skipped;
    assert_eq!(skipped.get("task_notification"), Some(&1));
    assert_eq!(skipped.get("teammate_message"), Some(&1));
    assert_eq!(skipped.get("compaction_preamble"), Some(&1));
    assert_eq!(skipped.get("interrupt_marker"), Some(&2));
    assert_eq!(skipped.get("bash_echo"), Some(&2));
    assert_eq!(skipped.get("command_invocation"), Some(&1));

    // The status half: depth excludes the machine turn and names the skip.
    let dir = tmp_dir("ac8-status");
    let tp = dir.join("transcript.jsonl");
    write_jsonl(
        &tp,
        &[
            user_row_ts(
                json!("<task-notification><task-id>t9</task-id></task-notification>"),
                "u-tn",
                "2026-09-06T20:30:00.000Z",
            ),
            user_row(json!("status on your nodes?"), "u-real"),
        ],
    );
    let out = read(&dir, &tp);
    assert_eq!(out.payload.depth, 1);
    assert_eq!(out.payload.oldest_turn_id.as_deref(), Some("u-real"));
    assert_eq!(out.payload.skipped.get("task_notification"), Some(&1));
}

#[test]
fn prose_turn_queues_and_mail_turn_does_not() {
    let out = read_raw(
        "prose",
        &[
            user_row(json!("please widen the review gate"), "u-prose-1"),
            user_row(
                json!(["<fno_mail from=\"peer\" harness=\"claude\">run the sweep</fno_mail>"]),
                "u-mail-1",
            ),
        ],
    );
    assert_eq!(ids(&out), ["u-prose-1"]);
}

#[test]
fn ac14_err_empty_answer_ref_refuses_and_writes_nothing() {
    let dir = tmp_dir("ac14-err");
    let home = crate::paths::AgentsHome::at(&dir.join("home"));
    let capture = dir.join("capture");
    std::fs::create_dir_all(&capture).unwrap();
    let err = ack_turn(&home, &capture, "s", "u-1", "answer:", "").unwrap_err();
    assert!(err.contains("invalid --outcome"), "{err}");
    assert!(
        !capture.join("s.jsonl").exists(),
        "the refusal writes no ledger"
    );
    let index = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["user_ask_answered"],
    );
    assert!(
        !index.contains("user_ask_answered"),
        "the refusal writes no answered row: {index}"
    );
}

/// An ack names a node, law or capture that exists. A ref that names none
/// is refused, and the refusal names the missing ref.
#[test]
fn ack_refuses_a_node_law_or_capture_ref_that_names_nothing() {
    let dir = tmp_dir("ref-missing");
    let stores = RefStores {
        graph: dir.join("graph.json"),
        decisions: dir.join("decisions.jsonl"),
        inbox: dir.join("inbox.md"),
    };
    for (kind, reference) in [
        ("node", "x-0000"),
        ("law", "d-0000"),
        ("capture", "fu-0000"),
    ] {
        let err = check_ref(kind, reference, &stores).unwrap_err().to_string();
        assert!(err.contains(reference), "{err}");
    }
}

#[test]
fn ack_accepts_a_capture_ref_the_inbox_lists() {
    let dir = tmp_dir("ref-capture");
    let inbox = dir.join("inbox.md");
    std::fs::write(&inbox, "- [ ] fu-abc1 - tighten the ack\n").unwrap();
    let stores = RefStores {
        graph: dir.join("graph.json"),
        decisions: dir.join("decisions.jsonl"),
        inbox,
    };
    assert!(check_ref("capture", "fu-abc1", &stores).is_ok());
    assert!(check_ref("capture", "fu-zzzz", &stores).is_err());
}

/// AC3-ERR: a bad `--since` date or `--top` count refuses with exit 2
/// before any read.
#[test]
fn requests_refuses_a_bad_date_or_count_before_reading() {
    let args = |rest: &[&str]| -> Vec<String> {
        ["--render", "requests", "--json"]
            .iter()
            .chain(rest)
            .map(|s| s.to_string())
            .collect()
    };
    assert_eq!(run(&args(&["--since", "2026-13-01"])), 2);
    assert_eq!(run(&args(&["--top", "0"])), 2);
    assert_eq!(run(&args(&["--all"])), 2);
}
