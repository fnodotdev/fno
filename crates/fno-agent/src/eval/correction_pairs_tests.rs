use super::*;

fn closed(t: &mut PairTracker) -> Vec<Value> {
    let mut out = Vec::new();
    t.close("s1", "claude", &mut out);
    out
}

#[test]
fn a_pair_needs_all_four_parts_and_no_sensitive_turn() {
    let mut t = PairTracker::default();
    t.note_typed("add the flag");
    t.open(
        "u1",
        None,
        ("I added --force", "Bash: cargo run"),
        "no, use --dry-run",
        false,
    );
    t.assistant("Switched to --dry-run.");
    t.call("Bash: cargo run -- --dry-run".into(), false);
    let rows = closed(&mut t);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["context"], "add the flag");
    assert_eq!(rows[0]["user_words"], "no, use --dry-run");
    assert_eq!(
        rows[0]["accepted"]["calls"][0],
        "Bash: cargo run -- --dry-run"
    );

    t.open("u2", None, ("tried", ""), "no, wrong file", false);
    assert!(closed(&mut t).is_empty(), "no accepted act: dropped");

    t.open("u3", None, ("tried", ""), "no, wrong file", false);
    t.call("Read: .env".into(), true);
    assert!(closed(&mut t).is_empty(), "sensitive call: dropped");
}

#[test]
fn a_session_lands_whole_in_one_split() {
    let sessions: Vec<String> = (0..200).map(|i| format!("session-{i}")).collect();
    let held = sessions.iter().filter(|s| split_of(s) == "heldout").count();
    assert!(
        (20..=60).contains(&held),
        "about one in five held out: {held}"
    );
    assert_eq!(split_of("session-7"), split_of("session-7"));
    assert_eq!(
        iso_week("2026-12-15T21:47:18Z").as_deref(),
        Some("2026-W51")
    );
}

fn line(kind: &str, uuid: &str, ts: &str, content: Value) -> Value {
    json!({"type": kind, "uuid": uuid, "timestamp": ts, "entrypoint": "cli",
           "message": {"role": kind, "content": content}})
}

#[test]
fn a_typed_correction_in_a_transcript_exports_as_one_scrubbed_pair() {
    let root = std::env::temp_dir().join(format!("fno-pairs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("projects/-repo")).unwrap();
    let rows = [
        line(
            "user",
            "u0",
            "2026-12-14T10:00:00Z",
            json!("fix the parser"),
        ),
        line(
            "assistant",
            "a1",
            "2026-12-14T10:00:05Z",
            json!([
                {"type": "text", "text": "Patching the lexer."},
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo fmt"}}
            ]),
        ),
        line(
            "user",
            "u1",
            "2026-12-14T10:00:30Z",
            json!("no, the bug is in the parser, mail me at a@b.example"),
        ),
        line(
            "assistant",
            "a2",
            "2026-12-14T10:00:40Z",
            json!([{"type": "text", "text": "Moving to the parser."}]),
        ),
        line("user", "u2", "2026-12-14T10:01:00Z", json!("thanks")),
    ];
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(root.join("projects/-repo/s-pair.jsonl"), body).unwrap();
    let sources: Vec<Box<dyn TranscriptSource>> = vec![Box::new(crate::provenance::ClaudeSource {
        projects_dir: root.join("projects"),
        roots: None,
    })];
    let mut ctx = ExportCtx {
        bus: crate::provenance::BusIndex::empty(),
        witness: crate::operator_witness::SubmitIndex::empty(),
        now: 0,
        eval_target: 0,
    };
    let out = root.join("pairs.jsonl");
    let summary = export_pairs(&sources, 0, &mut ctx, &out).unwrap();
    assert_eq!(summary["pairs"], 1);
    assert_eq!(summary["sessions_in_both_splits"], 0);
    assert_eq!(summary["clean_pairs_per_week"]["2026-W51"], 1);
    let text = std::fs::read_to_string(&out).unwrap();
    let pair: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(pair["context"], "fix the parser");
    assert_eq!(pair["rejected"]["text"], "Patching the lexer.");
    assert!(pair["user_words"]
        .as_str()
        .unwrap()
        .starts_with("no, the bug"));
    assert!(
        !text.contains("a@b.example"),
        "the email never reaches disk"
    );
    assert_eq!(pair["accepted"]["text"], "Moving to the parser.");
    assert_eq!(pair["split"], split_of("s-pair"));
}
