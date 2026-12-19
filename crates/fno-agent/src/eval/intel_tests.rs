use super::*;
use std::io::Write;

const CLAUDE_SID: &str = "ccccdddd-1111-2222-3333-444455556666";
const CODEX_SID: &str = "0f0e1d2c-3b4a-4958-8675-3092f4c1b2a3";

fn write_lines(path: &Path, lines: &[Value]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let file = std::fs::File::create(path).unwrap();
    let mut writer = std::io::BufWriter::new(file);
    for line in lines {
        writeln!(writer, "{line}").unwrap();
    }
}

fn user_row(text: &str) -> Value {
    serde_json::json!({
        "type": "user", "uuid": "u1", "timestamp": "2026-09-16T12:00:00.000Z",
        "message": {"role": "user", "content": text}
    })
}

/// One env-pinned fixture: a claude transcript, a codex rollout, a bus
/// log, and an events file carrying a run row.
struct Fixture {
    dir: PathBuf,
    cwd: PathBuf,
}

fn build_fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("fno-intel-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = PathBuf::from("/fixture/project");

    // Claude: 2 typed turns, 1 mail envelope, 1 keepalive, 1 tool call.
    let slug = crate::claude_ask::claude_cwd_slug(&cwd);
    let claude_rows = vec![
        user_row("please widen the review gate"),
        user_row("ship it when green"),
        user_row("<fno_mail from=\"peer\" to=\"me\" id=\"msg-9\">run the sweep</fno_mail>"),
        user_row("[cache-keepalive] Ping 1/4"),
        serde_json::json!({
            "type": "assistant", "timestamp": "2026-09-16T12:01:00.000Z",
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": "ls"}}
            ]}
        }),
    ];
    write_lines(
        &dir.join("claude")
            .join(&slug)
            .join(format!("{CLAUDE_SID}.jsonl")),
        &claude_rows,
    );

    // Codex: 1 typed turn whose body equals the bus row (bus-row relay).
    let codex_rows = vec![serde_json::json!({
        "payload": {"type": "message", "role": "user",
                    "content": "drive the review to merge"},
        "timestamp": "2026-09-16T13:00:00.000Z"
    })];
    write_lines(
        &dir.join("codex")
            .join("sessions")
            .join("2026")
            .join("09")
            .join("16")
            .join(format!("rollout-2026-09-16T13-00-00-{CODEX_SID}.jsonl")),
        &codex_rows,
    );

    // Bus: msg-9 lands verbatim in the claude transcript; a raw body row
    // to the codex session; an undelivered row to the codex session.
    let bus_rows = vec![
        serde_json::json!({
            "v": 1, "id": "msg-9", "ts": "2026-09-16T11:00:00Z",
            "from_session": "dddd0000-0000-0000-0000-000000000000",
            "meta": {"to_session": CLAUDE_SID}, "word_count": 3,
            "body": "run the sweep"
        }),
        serde_json::json!({
            "v": 1, "id": "msg-10", "ts": "2026-09-16T12:30:00Z",
            "from_session": "dddd0000-0000-0000-0000-000000000000",
            "meta": {"to_session": CODEX_SID}, "word_count": 5,
            "body": "drive the review to merge"
        }),
        serde_json::json!({
            "v": 1, "id": "msg-11", "ts": "2026-09-16T12:40:00Z",
            "from_session": "dddd0000-0000-0000-0000-000000000000",
            "meta": {"to_session": CODEX_SID}, "word_count": 4,
            "body": "this body never reached the transcript anywhere"
        }),
    ];
    write_lines(&dir.join("bus").join("messages.jsonl"), &bus_rows);

    // Events: two loop_check fingerprints for the run id -> one commit.
    let events = vec![
        serde_json::json!({
            "type": "loop_check", "ts": "2026-09-16T12:05:00Z",
            "data": {"session_id": "20260916T120000Z-fno-run",
                     "fingerprint": "aaa111|no_pr|pending|"}
        }),
        serde_json::json!({
            "type": "loop_check", "ts": "2026-09-16T12:10:00Z",
            "data": {"session_id": "20260916T120000Z-fno-run",
                     "fingerprint": "bbb222|open|pending|"}
        }),
    ];
    write_lines(&dir.join("events.jsonl"), &events);
    // The store answers once it exists, so the raw rows import first; the
    // run row then joins the claude session to test-node / PR 1234.
    crate::event_store::import_all(&dir.join("events.jsonl")).unwrap();
    crate::loopcheck::seed_run_rows(
        &dir.join("events.jsonl"),
        &[serde_json::json!({
            "session_id": "20260916T120000Z-fno-run",
            "graph_node_id": "test-node", "pr_number": 1234,
            "sessions": [CLAUDE_SID, "20260916T120000Z-fno-run"]
        })],
    );

    // The witness journal: two operator_submit rows 1.1s and 0.4s before
    // the fixture's typed turns, so both bind (AC3-HP).
    let base = ts_secs("2026-09-16T12:00:00.000Z").unwrap() as i64 * 1000;
    let witness = vec![
        serde_json::json!({
            "ts": "2026-09-16T11:59:58Z", "type": "operator_submit",
            "source": "daemon",
            "data": {"mux_session": "main", "pane": 7, "via": "pane",
                     "submit_ms": base - 1100, "resolution": "ok",
                     "harness_session": CLAUDE_SID}
        }),
        serde_json::json!({
            "ts": "2026-09-16T11:59:59Z", "type": "operator_submit",
            "source": "daemon",
            "data": {"mux_session": "main", "pane": 7, "via": "pane",
                     "submit_ms": base - 400, "resolution": "ok",
                     "harness_session": CLAUDE_SID}
        }),
    ];
    write_lines(&dir.join("witness").join("events.jsonl"), &witness);

    Fixture { dir, cwd }
}

/// The fold over the fixture, claude + codex sources. The roots are
/// injected, never env: a full-suite run shares one process, and a
/// set_var here would leak into unrelated tests (the heal suite's
/// hermetic fence panics on a foreign CODEX_HOME).
fn fold_fixture() -> (Fixture, Vec<SessionRow>) {
    // A unique tag per call: parallel tests share the process, and one
    // shared fixture dir would let a rebuild race another test's fold.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = format!(
        "folded-{}",
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let fx = build_fixture(&tag);
    let bus = BusIndex::load(&fx.dir.join("bus").join("messages.jsonl"));
    let mut ctx = FoldCtx {
        bus,
        join: session_join(&fx.dir, &fx.dir.join("spaces")),
        events: read_events(&fx.dir.join("events.jsonl")),
        witness: crate::operator_witness::SubmitIndex::load(
            &fx.dir.join("witness").join("events.jsonl"),
        ),
        days: 30,
        now: 1_800_000_000,
        op_texts: None,
        rollups: None,
    };

    let claude = ClaudeSource {
        projects_dir: fx.dir.join("claude"),
        roots: Some(vec![fx.cwd.clone()]),
    };
    let codex = CodexSource {
        sessions_dir: Some(fx.dir.join("codex").join("sessions")),
        roots: None,
    };
    let sources: [&dyn TranscriptSource; 2] = [&claude, &codex];
    let mut rows = Vec::new();
    for source in sources {
        rows.extend(fold_source(source, &mut ctx));
    }
    (fx, rows)
}

#[test]
fn the_fixture_folds_two_sessions_one_per_harness_with_every_counter() {
    let (fx, rows) = fold_fixture();
    // The events block counts dated journal rows in the window only:
    // the fixture journal holds two loop_check rows on 2026-09-16.
    let journal = fx.dir.join("events.jsonl");
    let counts = events_counts(
        &journal,
        ts_secs("2026-09-16T00:00:00Z").unwrap(),
        ts_secs("2026-09-17T00:00:00Z").unwrap(),
    );
    assert_eq!(counts.get("loop_check"), Some(&2));
    let outside = events_counts(
        &journal,
        ts_secs("2026-09-01T00:00:00Z").unwrap(),
        ts_secs("2026-09-02T00:00:00Z").unwrap(),
    );
    assert!(outside.is_empty(), "rows outside the window count none");
    assert_eq!(rows.len(), 2, "one claude + one codex row");
    let claude = rows.iter().find(|r| r.harness == "claude").unwrap();
    let codex = rows.iter().find(|r| r.harness == "codex").unwrap();
    for row in [claude, codex] {
        for label in Provenance::all_labels() {
            assert!(
                row.counters.contains_key(label),
                "missing counter {label} on {}",
                row.harness
            );
        }
    }
    assert_eq!(claude.counters.get("operator"), Some(&2));
    assert_eq!(
        claude.operator_turns.len(),
        2,
        "both witnessed turns carry their raw timestamps"
    );
    assert_eq!(claude.counters.get("relay_fno_mail"), Some(&1));
    assert_eq!(claude.counters.get("keepalive"), Some(&1));
    assert_eq!(claude.tool_use, 1);
    assert_eq!(claude.node.as_deref(), Some("test-node"));
    assert_eq!(claude.pr_number, Some(1234));
    assert_eq!(claude.commits, 1);
    assert_eq!(codex.counters.get("operator"), Some(&0));
    assert_eq!(codex.counters.get("relay_bus_row"), Some(&1));
}

fn fold_fixture_ctx(fx: &Fixture) -> FoldCtx {
    FoldCtx {
        bus: BusIndex::load(&fx.dir.join("bus").join("messages.jsonl")),
        join: session_join(&fx.dir, &fx.dir.join("spaces")),
        events: read_events(&fx.dir.join("events.jsonl")),
        witness: crate::operator_witness::SubmitIndex::load(
            &fx.dir.join("witness").join("events.jsonl"),
        ),
        days: 30,
        now: 1_800_000_000,
        op_texts: None,
        rollups: None,
    }
}

#[test]
fn a_relay_turn_never_binds_a_submit() {
    let fx = build_fixture("ac3relay");
    let base = ts_secs("2026-09-16T12:00:00.000Z").unwrap() as i64 * 1000;
    // One submit 1s before the transcript's ONLY turn: a mail envelope.
    let witness = vec![serde_json::json!({
        "ts": "2026-09-16T11:59:59Z", "type": "operator_submit",
        "source": "daemon",
        "data": {"mux_session": "main", "pane": 7, "via": "pane",
                 "submit_ms": base - 1000, "resolution": "ok",
                 "harness_session": CLAUDE_SID}
    })];
    write_lines(&fx.dir.join("witness").join("events.jsonl"), &witness);
    let slug = crate::claude_ask::claude_cwd_slug(&fx.cwd);
    write_lines(
        &fx.dir
            .join("claude")
            .join(slug)
            .join(format!("{CLAUDE_SID}.jsonl")),
        &[user_row(
            "<fno_mail from=\"peer\" to=\"me\" id=\"msg-9\">run the sweep</fno_mail>",
        )],
    );
    let mut ctx = fold_fixture_ctx(&fx);
    let claude = ClaudeSource {
        projects_dir: fx.dir.join("claude"),
        roots: Some(vec![fx.cwd.clone()]),
    };
    let rows = fold_source(&claude, &mut ctx);
    let row = rows.iter().find(|r| r.session == CLAUDE_SID).unwrap();
    // The mail turn stays a relay; the submit rows stay unbound.
    assert_eq!(row.counters.get("relay_fno_mail"), Some(&1));
    let receipt = ctx.witness.receipt(0, 0);
    assert_eq!(receipt.bound, 0);
}
