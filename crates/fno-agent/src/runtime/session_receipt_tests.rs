use super::*;

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|r| format!("{r}\n")).collect()
}

#[test]
fn a_relay_turn_counts_its_edits_and_its_classifier_denial() {
    // AC3-HP
    let edit = |id: &str, path: &str| {
        json!({"type": "assistant", "timestamp": "2026-10-25T10:01:00Z",
                   "message": {"role": "assistant", "id": id, "content": [
                       {"type": "tool_use", "id": id, "name": "Edit",
                        "input": {"file_path": path, "old_string": "a", "new_string": "b\nc"}}]}})
    };
    let rows = [
        json!({"type": "user", "timestamp": "2026-10-25T09:00:00Z",
                   "message": {"role": "user", "content": "hello"}}),
        json!({"type": "assistant", "timestamp": "2026-10-25T09:00:05Z",
                   "message": {"role": "assistant", "stop_reason": "end_turn", "content": []}}),
        json!({"type": "user", "timestamp": "2026-10-25T10:00:00Z",
                   "message": {"role": "user", "content": "<fno_mail from=\"henry\">go</fno_mail>"}}),
        edit("m1", "a.rs"),
        edit("m2", "b.rs"),
        json!({"type": "assistant", "timestamp": "2026-10-25T10:02:00Z",
                   "message": {"role": "assistant", "id": "m3", "content": [
                       {"type": "tool_use", "id": "t3", "name": "Bash", "input": {"command": "gh pr create"}}]}}),
        json!({"type": "user", "timestamp": "2026-10-25T10:02:01Z",
                   "message": {"role": "user", "content": [
                       {"type": "tool_result", "tool_use_id": "t3", "is_error": true,
                        "content": "Permission for this action was denied by the Claude Code auto mode classifier. Reason: [External System Writes]."}]}}),
    ];
    let now = turn_ts_epoch(&rows[2]).unwrap() + 240.0;
    let r = from_text("claude", "s1", &lines(&rows), false, now, None);
    let lt = &r["last_turn"];
    assert_eq!(lt["provenance"], "relay_fno_mail", "{r}");
    assert_eq!(lt["woke_by"], "machine");
    assert_eq!(lt["edits"]["files"], 2);
    assert_eq!(lt["tool_calls"], 3);
    assert_eq!(lt["age_s"], 240);
    assert_eq!(lt["in_progress"], true);
    assert_eq!(r["denied"]["last_turn"]["permission_denied"], 1);
    assert_eq!(r["denied"]["trailing"]["window"], 1);
    assert_eq!(r["recent_turns"].as_array().unwrap().len(), 2);
    let text = render_lines(&r).join("\n");
    assert!(
        text.contains("woke by relay_fno_mail (machine): 3 calls, 2 files"),
        "{text}"
    );
    assert!(text.contains("1 classifier, 0 user, 0 hook"), "{text}");
}

#[test]
fn an_unchanged_transcript_is_folded_once_and_its_age_still_moves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let turn = |text: &str| {
        json!({"type": "user", "timestamp": "2026-10-25T10:00:00Z",
               "message": {"role": "user", "content": text}})
    };
    let recent = |r: &Value| {
        r.pointer("/recent_turns")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    let age = |r: &Value| r.pointer("/last_turn/age_s").and_then(Value::as_u64);
    std::fs::write(&path, lines(&[turn("one"), turn("two")])).unwrap();
    let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
    let start = turn_ts_epoch(&turn("one")).unwrap();
    let read = |now: f64| file_receipt("claude", "s-held", &path, None, now);
    let first = read(start + 60.0);
    assert_eq!(age(&first), Some(60), "{first}");
    assert_eq!(recent(&first), 2);

    // Same size and time over other bytes: only a second parse could tell.
    let len = std::fs::metadata(&path).unwrap().len() as usize;
    std::fs::write(&path, " ".repeat(len)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let held = read(start + 90.0);
    assert_eq!(age(&held), Some(90), "{held}");
    assert_eq!(recent(&held), 2);

    std::fs::write(&path, lines(&[turn("one"), turn("two"), turn("three")])).unwrap();
    assert_eq!(recent(&read(start + 90.0)), 3);
}
