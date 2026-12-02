use super::*;

/// The ported `fno.cost._session_cost` parse, characterized end to end on
/// a small transcript: usage accumulation, (message id, requestId) dedup,
/// subagent and user-vs-mail classification, the context-size halving
/// compaction rule, and the duration bookends.
#[test]
fn parse_transcript_accumulates_dedups_and_classifies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let a1 = json!({
        "type": "assistant", "uuid": "u1", "requestId": "r1",
        "timestamp": "2026-06-07T10:00:00.000Z",
        "message": {"id": "msg_1", "model": "m1",
                    "usage": {"input_tokens": 100, "output_tokens": 10,
                              "cache_read_input_tokens": 200,
                              "cache_creation_input_tokens": 50}},
    });
    let dup = json!({
        "type": "assistant", "uuid": "u2", "requestId": "r1",
        "timestamp": "2026-06-07T10:01:00.000Z",
        "message": {"id": "msg_1", "model": "m1",
                    "usage": {"input_tokens": 100, "output_tokens": 10,
                              "cache_read_input_tokens": 200,
                              "cache_creation_input_tokens": 50}},
    });
    let side = json!({
        "type": "assistant", "uuid": "u3", "requestId": "r2",
        "timestamp": "2026-06-07T10:02:00.000Z", "isSidechain": true,
        "message": {"id": "msg_2", "model": "m1",
                    "usage": {"input_tokens": 900, "output_tokens": 5,
                              "cache_read_input_tokens": 0,
                              "cache_creation_input_tokens": 0}},
    });
    let halve = json!({
        "type": "assistant", "uuid": "u4", "requestId": "r3",
        "timestamp": "2026-06-07T10:03:00.000Z",
        "message": {"id": "msg_3", "model": "m2",
                    "usage": {"input_tokens": 40, "output_tokens": 5,
                              "cache_read_input_tokens": 60,
                              "cache_creation_input_tokens": 0}},
    });
    let user_turn = json!({
        "type": "user", "uuid": "u5", "timestamp": "2026-06-07T10:04:00.000Z",
        "message": {"content": "please look at this"},
    });
    let mail_turn = json!({
        "type": "user", "uuid": "u6", "timestamp": "2026-06-07T10:05:00.000Z",
        "message": {"content": "<fno_mail from=\"lead\">body</fno_mail>"},
    });
    let mut body = String::new();
    for line in [&a1, &dup, &side, &halve, &user_turn, &mail_turn] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    std::fs::write(&path, body).unwrap();

    let mut seen: HashSet<DedupKey> = HashSet::new();
    let metrics = parse_transcript(&path, "sid-x", None, None, &mut seen);
    // The duplicate content-block line skipped its usage and its count.
    assert_eq!(metrics.assistant_messages, 3, "deduped msg_1 twice-counted");
    assert_eq!(metrics.input_tokens, 100 + 900 + 40);
    assert_eq!(metrics.output_tokens, 10 + 5 + 5);
    assert_eq!(metrics.cache_read_tokens, 200 + 0 + 60);
    assert_eq!(metrics.cache_create_tokens, 50 + 0 + 0);
    assert_eq!(metrics.subagent_messages, 1);
    assert_eq!(metrics.user_messages, 1);
    assert_eq!(metrics.mail_messages, 1);
    // 360 (100+200+50) -> 100 (40+60) is a >2x drop: one compaction.
    assert_eq!(metrics.compaction_count, 1);
    assert_eq!(metrics.primary_model(), "m1");
    // 10:00 to 10:05.
    let out = metrics_json(&metrics);
    assert_eq!(out["duration_minutes"], json!(5.0));
    // Unpriced model: null cost, never a fallback tier.
    assert_eq!(out["cost_usd"], serde_json::Value::Null);
    assert_eq!(out["unpriced_model"], "m1");
}

/// The incremental backfill's decision and cost guard, one table: a
/// measured entry keeps instead of re-parsing; a missing cost or token
/// count recomputes; the write never replaces a measured cost with
/// null. Covers `backfill_entry_decision` and `preserved_backfill_cost`
/// on the same rows a real pass sees.
#[test]
fn backfill_decision_and_cost_preserve_table() {
    assert!(
        matches!(
            backfill_entry_decision(Some(6.72), Some(1_000.0)),
            BackfillEntry::Keep(cost) if cost == 6.72
        ),
        "a measured entry keeps instead of re-parsing"
    );
    for (cost, tokens) in [(None, None), (Some(6.72), None), (None, Some(10.0))] {
        assert!(
            matches!(
                backfill_entry_decision(cost, tokens),
                BackfillEntry::Recompute
            ),
            "a missing cost or token count recomputes: {cost:?}/{tokens:?}"
        );
    }
    // A priced recompute writes the new dollars; an unpriced recompute
    // keeps the measured ones; unpriced over unmeasured stays null,
    // never a zero.
    assert_eq!(preserved_backfill_cost(Some(6.72), Some(9.5)), json!(9.5));
    assert_eq!(preserved_backfill_cost(Some(6.72), None), json!(6.72));
    assert_eq!(preserved_backfill_cost(None, None), Value::Null);
}
