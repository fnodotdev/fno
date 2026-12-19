use super::*;
use crate::operator_witness::SubmitIndex;
use crate::provenance::{ClaudeSource, CodexSource};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn tmp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-intel-rollup-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
        tag
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn write_lines(path: &Path, lines: &[String]) -> SessionFile {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut raw = String::new();
    for l in lines {
        raw.push_str(l);
        raw.push('\n');
    }
    std::fs::write(path, &raw).unwrap();
    let meta = std::fs::metadata(path).unwrap();
    SessionFile {
        session_id: "s1".to_string(),
        path: path.to_path_buf(),
        mtime: meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        size: meta.len(),
    }
}

fn user_turn(ts: &str, text: &str) -> String {
    json!({"type": "user", "uuid": "u1", "timestamp": ts,
               "message": {"role": "user", "content": text}})
    .to_string()
}

fn assistant(ts: &str, id: &str, out: u64) -> String {
    json!({"type": "assistant", "timestamp": ts,
               "message": {"id": id, "role": "assistant", "content": [],
                           "usage": {"output_tokens": out}}})
    .to_string()
}

fn source(dir: &Path) -> ClaudeSource {
    ClaudeSource {
        projects_dir: dir.to_path_buf(),
        roots: None,
    }
}

fn empty_ctx(bus: BusIndex, witness: SubmitIndex) -> crate::intel::FoldCtx {
    crate::intel::FoldCtx {
        bus,
        join: std::collections::HashMap::new(),
        events: Vec::new(),
        witness,
        days: 30,
        now: 1_800_000_000,
        op_texts: None,
        rollups: None,
    }
}

/// One bus row addressed to s1 whose body, not its id, lands in the
/// transcript: raw (body-only) delivery.
fn bus_with_body_delivery(dir: &Path, body: &str) -> BusIndex {
    let path = dir.join("messages.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"ts": "2026-10-01T11:00:00Z", "id": "fmail-bodyonly1",
                       "body": body,
                       "meta": {"to_session": "s1"}, "word_count": 4})
        ),
    )
    .unwrap();
    BusIndex::load(&path)
}

const T: &str = "2026-10-01T12:00";

/// A transcript with one token-bearing assistant row, two unshaped
/// turns, a second assistant row, an Edit, and a failing tool result.
fn fixture_lines() -> Vec<String> {
    vec![
        assistant(&format!("{T}:00.000Z"), "msg-a", 100),
        user_turn(&format!("{T}:05.000Z"), "typed one"),
        assistant(&format!("{T}:10.000Z"), "msg-b", 50),
        user_turn(&format!("{T}:15.000Z"), "typed two"),
        json!({"type": "assistant", "timestamp": format!("{T}:20.000Z"),
                   "message": {"id": "msg-c", "role": "assistant",
                               "content": [{"type": "tool_use", "name": "Edit",
                                            "input": {"file_path": "a/b.rs",
                                                      "old_string": "one\ntwo",
                                                      "new_string": "one\nx\ny"}}]}})
        .to_string(),
        json!({"type": "user", "timestamp": format!("{T}:25.000Z"),
                   "message": {"role": "user",
                               "content": [{"type": "tool_result", "is_error": true,
                                            "content": "Exit code 1"}]}})
        .to_string(),
    ]
}

#[test]
fn two_pass_fold_equals_one_whole_pass() {
    let dir = tmp_dir("twopass");
    let lines = fixture_lines();
    let joined = |ls: &[String]| ls.iter().map(|l| format!("{l}\n")).collect::<String>();
    let (half, rest) = (&lines[..3], &lines[3..]);
    let path = dir.join("s1.jsonl");
    // The bus row's body is the Edit row's file path, which lands in
    // the second half verbatim; no user turn carries it, so nothing
    // reclassifies, and the row's id never appears. Raw, body-only
    // delivery.
    let bus = bus_with_body_delivery(&dir, "a/b.rs");
    std::fs::write(&path, joined(half)).unwrap();
    let src = source(&dir);
    let mut store = RollupStore::open(dir.join("rollups.json"));
    let meta = std::fs::metadata(&path).unwrap();
    let f1 = SessionFile {
        session_id: "s1".to_string(),
        path: path.clone(),
        mtime: 0,
        size: meta.len(),
    };
    store.advance(&f1, &src, &bus);
    store.save();
    std::fs::write(&path, joined(half) + &joined(rest)).unwrap();
    let meta2 = std::fs::metadata(&path).unwrap();
    let f2 = SessionFile {
        session_id: "s1".to_string(),
        path: path.clone(),
        mtime: 0,
        size: meta2.len(),
    };
    let bytes_after_second = {
        let (e, _) = store.advance(&f2, &src, &bus);
        store.save();
        let (e3, _) = store.advance(&f2, &src, &bus);
        assert_eq!(e.counters, e3.counters);
        e
    };
    // Cold: the body match on the consumed text delivered the row.
    // Warm: the persisted evidence keeps the verdict on an empty tail.
    let mut cold_ctx = empty_ctx(bus.clone(), SubmitIndex::empty());
    let cold = build_row("claude", &bytes_after_second, &f2, &mut cold_ctx, "");
    assert!(cold.relay.iter().all(|r| r.delivered));
    assert_eq!(cold.relay.len(), 1);
    // Warm: a zero-byte advance and an empty tail keep the verdict.
    let (e_warm, tail_warm) = store.advance(&f2, &src, &bus);
    let mut warm_ctx = empty_ctx(bus.clone(), SubmitIndex::empty());
    let warm = build_row("claude", &e_warm, &f2, &mut warm_ctx, &tail_warm);
    assert!(warm.relay.iter().all(|r| r.delivered));
    // The whole-file pass in a fresh store over the same content.
    let dir2 = tmp_dir("whole");
    let whole = write_lines(&dir2.join("s1.jsonl"), &lines);
    let mut whole_store = RollupStore::open(dir2.join("rollups.json"));
    let (we, _) = whole_store.advance(&whole, &source(&dir2), &BusIndex::empty());
    assert_eq!(bytes_after_second.counters, we.counters);
    assert_eq!(bytes_after_second.tokens, we.tokens);
    assert_eq!(bytes_after_second.lines_added, we.lines_added);
    assert_eq!(bytes_after_second.lines_removed, we.lines_removed);
    assert_eq!(bytes_after_second.tool_errors, we.tool_errors);
    assert_eq!(bytes_after_second.languages, we.languages);
    assert_eq!(bytes_after_second.bindable.len(), we.bindable.len());
    assert_eq!(
        bytes_after_second.operator_direct.len(),
        we.operator_direct.len()
    );
    assert_eq!(bytes_after_second.first_ms, we.first_ms);
    assert_eq!(bytes_after_second.last_ms, we.last_ms);

    // Codex parity: a cumulative total survives a token-less tail, and
    // a real zero total replaces it. Presence, not magnitude.
    let cdir = tmp_dir("codexparity");
    let cpath = cdir.join("rollout.jsonl");
    let token_row = |n: u64| {
        json!({"type": "event_msg",
                       "payload": {"type": "token_count",
                                   "info": {"total_token_usage": {
                                       "input_tokens": n, "output_tokens": 0,
                                       "cached_input_tokens": 0}}}})
        .to_string()
    };
    let plain = json!({"type": "event_msg",
                           "payload": {"type": "agent_message",
                                       "message": "no tokens here"}})
    .to_string();
    let csrc = CodexSource {
        sessions_dir: None,
        roots: None,
    };
    let mut cstore = RollupStore::open(cdir.join("rollups.json"));
    let cfile = |size: u64| SessionFile {
        session_id: "r1".to_string(),
        path: cpath.clone(),
        mtime: 0,
        size,
    };
    std::fs::write(&cpath, format!("{}\n", token_row(500))).unwrap();
    let (ce1, _) = cstore.advance(
        &cfile(std::fs::metadata(&cpath).unwrap().len()),
        &csrc,
        &BusIndex::empty(),
    );
    assert_eq!(ce1.tokens.input, 500);
    // A tail with no token_count row keeps the stored total.
    std::fs::write(&cpath, format!("{}\n{}\n", token_row(500), plain)).unwrap();
    let (ce2, _) = cstore.advance(
        &cfile(std::fs::metadata(&cpath).unwrap().len()),
        &csrc,
        &BusIndex::empty(),
    );
    assert_eq!(ce2.tokens.input, 500);
    // A real zero total replaces it, matching the whole-file path where
    // the last token_count row wins.
    std::fs::write(
        &cpath,
        format!("{}\n{}\n{}\n", token_row(500), plain, token_row(0)),
    )
    .unwrap();
    let (ce3, _) = cstore.advance(
        &cfile(std::fs::metadata(&cpath).unwrap().len()),
        &csrc,
        &BusIndex::empty(),
    );
    assert_eq!(ce3.tokens.input, 0);
    let cwhole_path = cdir.join("whole.jsonl");
    let cwhole = write_lines(&cwhole_path, &[token_row(500), plain.clone(), token_row(0)]);
    let mut cwhole_store = RollupStore::open(cdir.join("whole-rollups.json"));
    let (cwe, _) = cwhole_store.advance(&cwhole, &csrc, &BusIndex::empty());
    assert_eq!(ce3.tokens, cwe.tokens);
}
