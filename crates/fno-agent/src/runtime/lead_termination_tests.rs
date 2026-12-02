use super::*;
use serde_json::json;
use std::path::PathBuf;

fn refused_probe() -> GateProbe {
    GateProbe {
        verdict: "refused".to_string(),
        reason: Some("provider_cap".to_string()),
        message: Some("every dispatch lane at cap: zai 10/10".to_string()),
    }
}

fn gate_status_stub(dir: &Path) -> PathBuf {
    let payload = json!({
        "verdict": "refused",
        "reason": "max_live",
        "message": "15 live worker slots >= max_live 15",
    });
    crate::write_exec_stub(
        dir,
        "fno",
        &format!("#!/bin/sh\nprintf '%s\\n' '{payload}'\n"),
    )
}

#[test]
fn a_ceiling_full_reading_saturates_and_names_the_running_blueprint() {
    // AC2-HP saturated form: open 0 holds every blueprint row, and the
    // message names the running blueprint by node id.
    let board = parse_org_board_value_with_floor(
        &json!({
            "actionable": 2,
            "queues": [
                {"name": "unplanned", "status": "ok", "actionable": true,
                 "verb": "/fno:blueprint", "rows": [
                    {"id": "x-2", "difficulty": "high"},
                    {"id": "x-3", "difficulty": "high"},
                ]}, // verb-wording: allow
            ],
        }),
        crate::backlog_ready::DEFAULT_BLUEPRINT_FLOOR,
    )
    .unwrap();
    let bp = crate::lead_checkin_blueprint::BlueprintWait {
        running: vec!["x-999".to_string()],
        running_count: 1,
        ceiling: 1,
        open: 0,
    };
    let tmp = tempfile::tempdir().unwrap();
    let fno = accepted_probe_stub(tmp.path());
    let emit = |_: &str, _: Value| {};
    let gate = capacity_gate(
        &board,
        fno.to_str().unwrap(),
        tmp.path(),
        "lead",
        0,
        &emit,
        Some(&bp),
    )
    .expect("a full ceiling must saturate");
    match gate {
        CapacityGate::Saturated {
            blocked, message, ..
        } => {
            assert_eq!(blocked, 2);
            assert!(
                message.contains("blueprint ceiling 1 of 1") && message.contains("x-999"),
                "the running blueprint must be named: {message}"
            );
        }
        other => panic!("expected Saturated, got {other:?}"),
    }
}

#[test]
fn a_refused_split_holds_only_spawn_rows_and_points_at_the_blueprint_row() {
    // The refusal leg holds spawn-routed rows only. A blueprint runs
    // through the session's own subagent surface, spends no spawn share,
    // and starts fine at a full seat count: a blueprint-only board with
    // an open ceiling never saturates on a worker-capacity refusal, and
    // a mixed board keeps the blueprint row as the actionable next row
    // the block points at.
    let blueprint_only = parse_org_board_value_with_floor(
        &json!({
            "actionable": 2,
            "queues": [
                {"name": "unplanned", "status": "ok", "actionable": true,
                 "verb": "/fno:blueprint", "rows": [
                    {"id": "x-1", "difficulty": "high"},
                    {"id": "x-2", "difficulty": "high"},
                ]}, // verb-wording: allow
            ],
        }),
        crate::backlog_ready::DEFAULT_BLUEPRINT_FLOOR,
    )
    .unwrap();
    assert!(saturation_verdict(&blueprint_only, Some(&refused_probe()), None).is_none());
    let board = parse_org_board_value_with_floor(
        &json!({
            "actionable": 3,
            "queues": [
                {"name": "undispatched", "status": "ok", "actionable": true,
                 "verb": "/fno:target", "rows": [{"id": "x-1"}]}, // verb-wording: allow
                {"name": "unplanned", "status": "ok", "actionable": true,
                 "verb": "/fno:blueprint", "rows": [{"id": "x-2", "difficulty": "high"}]}, // verb-wording: allow
                {"name": "mergeable_pr", "status": "ok", "actionable": true,
                 "count": 1, "rows": [{"number": 1702}]},
            ],
        }),
        crate::backlog_ready::DEFAULT_BLUEPRINT_FLOOR,
    )
    .unwrap();
    let verdict =
        saturation_verdict(&board, Some(&refused_probe()), None).expect("blocked with next");
    match verdict {
        SaturationOutcome::BlockedWithNext { next, blocked } => {
            assert_eq!(next, "unplanned:x-2");
            assert_eq!(blocked, 1);
        }
        other => panic!("expected BlockedWithNext, got {other:?}"),
    }
}

fn accepted_probe_stub(dir: &Path) -> PathBuf {
    let payload = json!({
        "verdict": "accepted",
    });
    crate::write_exec_stub(
        dir,
        "fno",
        &format!("#!/bin/sh\nprintf '%s\\n' '{payload}'\n"),
    )
}

#[test]
fn a_blind_board_with_only_spawn_held_rows_is_saturated_blind() {
    let board = parse_org_board_value(&json!({
        "actionable": 2,
        "queues": [
            {"name": "unheld_progress", "status": "ok", "actionable": true,
             "verb": "/fno:target", "rows": [{"id": "x-1"}]},
            {"name": "undriven_pr", "status": "ok", "actionable": true,
             "verb": "/fno:target", "rows": [{"number": 2398}]},
            {"name": "unplanned", "status": "unreadable", "actionable": true,
             "error": "truth probe timed out", "rows": []},
        ],
    }))
    .unwrap();
    let verdict =
        saturation_verdict(&board, Some(&refused_probe()), None).expect("saturated blind");
    match verdict {
        SaturationOutcome::SaturatedBlind { blocked } => assert_eq!(blocked, 2),
        _ => panic!("expected a blind saturation verdict"),
    }
    let tmp = tempfile::tempdir().unwrap();
    let fno = gate_status_stub(tmp.path());
    let emit = |_: &str, _: Value| {};
    let gate = capacity_gate(
        &board,
        fno.to_str().unwrap(),
        tmp.path(),
        "lead",
        0,
        &emit,
        None,
    )
    .expect("the blind saturation remains a gate result");
    match gate {
        CapacityGate::SaturatedBlind {
            message,
            actionable,
        } => {
            assert_eq!(actionable, 2);
            assert!(
                message.contains("not read: unplanned is unreadable"),
                "{message}"
            );
            assert!(message.contains("live workers exiting"), "{message}");
        }
        _ => panic!("expected blind saturation to stay distinct from NoWork"),
    }
}

#[test]
fn the_manifest_ceiling_breaches_budget_on_the_advertised_fire() {
    let b = bound_breached(39, 0, 40, "3 scope nodes still undelivered").expect("breach");
    assert_eq!(b.reason, TerminationReason::Budget);
    assert!(
        b.message.contains("ceiling of 40")
            && b.message.contains("3 scope nodes still undelivered"),
        "{}",
        b.message
    );
    assert_eq!(b.fires, 0);
}

fn board_with_queues(queues: Value) -> Value {
    json!({
        "actionable": 0,
        "queues": queues,
    })
}

fn board_undispatched_only() -> OrgBoard {
    parse_org_board_value(&board_with_queues(json!([
        {"name": "undispatched", "status": "ok", "actionable": true,
         "verb": "/fno:target", "rows": [{"id": "x-1"}, {"id": "x-2"}]},
    ])))
    .unwrap()
}

#[test]
fn an_unreadable_questions_queue_still_blocks_completion() {
    let board = board_with_queues(json!([
        {"name": "operator_question", "status": "unreadable", "error": "exit 1: boom",
         "actionable": true, "rows": []},
    ]));
    let parsed = parse_org_board_value(&board).unwrap();
    assert!(parsed.operator_questions_unreadable);
    assert!(parsed.unreadable_sources);
}

#[test]
fn a_broken_probe_never_allows_the_stop() {
    let board = board_undispatched_only();
    assert!(saturation_verdict(&board, None, None).is_none());
}
