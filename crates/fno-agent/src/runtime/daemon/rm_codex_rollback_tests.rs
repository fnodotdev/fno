use super::*;

#[test]
fn capture_takes_only_the_rows_lines_and_restore_puts_them_back() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index = tmp.path().join("session_index.jsonl");
    std::fs::write(
        &index,
        concat!(
            "{\"session_id\":\"aaa\",\"path\":\"a.jsonl\"}\n",
            "{\"session_id\":\"bbb\",\"path\":\"b.jsonl\"}\n",
            "not json at all\n",
        ),
    )
    .unwrap();

    let captured = read_matching_lines(&index, "bbb");
    assert_eq!(captured.len(), 1, "only the matching line is captured");
    assert!(captured[0].contains("bbb"));

    // The cascade drops the line; the restore re-appends it verbatim.
    std::fs::write(&index, "{\"session_id\":\"aaa\",\"path\":\"a.jsonl\"}\n").unwrap();
    let restore = CodexIndexCapture { lines: captured };
    restore.restore_inner(&index);
    let text = std::fs::read_to_string(&index).unwrap();
    assert!(text.contains("\"bbb\""), "the line is back: {text}");
    assert!(text.contains("\"aaa\""), "the untouched line stays: {text}");
}
