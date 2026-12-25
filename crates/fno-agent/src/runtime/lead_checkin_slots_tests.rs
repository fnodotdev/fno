use super::*;
use serde_json::{json, Value};

/// The gate's answer with some fields replaced.
fn gate(replaced: Value) -> GatePayload {
    let mut answer = json!({
        "verdict": "accepted", "effective": 32, "effective_ceiling": 32,
        "slots": 3, "headroom": 29, "leads": 4,
        "dropped": {"total": 16, "reported_done": 16},
        "slot_rows": [
            {"kind": "registry", "name": "t-a", "node": "x-1111", "provider": "anthropic"},
            {"kind": "registry", "name": "t-b", "node": null, "provider": "anthropic"},
            {"kind": "reservation", "name": "once-1", "holder": "h", "state": "live"}
        ],
        "lanes": {
            "anthropic": {"cap": null, "live": 14, "quota": "clear"},
            "studio64": {"cap": 4, "live": 4, "quota": "unmeasured"},
            "zai": {"cap": 2, "live": 0, "quota": "capped (resets 2026-12-26T00:00:00Z)"},
            "quota_source": "snapshot"
        }
    });
    if let (Some(answer), Value::Object(replaced)) = (answer.as_object_mut(), replaced) {
        answer.extend(replaced);
    }
    super::super::de::parse(&answer)
}

#[test]
fn the_slot_lines_give_one_free_number_one_cap_and_every_holder() {
    let gate = gate(json!({}));
    assert_eq!(
        slot_lines(&gate),
        [
            "slots: 29 free, 3 held, cap 32 (agents.max_live); 4 lead(s) take none",
            "  held by: t-a on x-1111, t-b (no node), once-1 (reserved)",
            "  a held slot frees when its worker reports done or its session ends, a reserved one when its claim ends; 16 worker(s) reported done and hold none",
        ]
    );
    // An uncapped lane has the fleet's room. A full lane and a lane at its
    // quota have none.
    assert_eq!(
        lanes_text(&gate),
        "anthropic 29 free (14 live, no lane cap) clear, \
         studio64 0 free (4 live, lane cap 4) unmeasured, \
         zai 0 free (0 live, lane cap 2) capped (resets 2026-12-26T00:00:00Z)"
    );
}

#[test]
fn a_count_the_gate_did_not_make_reads_unknown_never_free() {
    // An unreadable registry answers zero slots and full headroom. The
    // missing tally is its one mark.
    let unread = gate(json!({"dropped": null, "slots": 0, "headroom": 32}));
    assert_eq!(
        slot_lines(&unread),
        ["slots: unknown (the gate could not read the registry)"]
    );
    assert!(lanes_text(&unread).starts_with("anthropic unknown free (14 live"));

    let early = gate(json!({
        "verdict": "refused", "reason": "fleet-stop", "dropped": null, "lanes": null
    }));
    assert_eq!(
        slot_lines(&early),
        ["slots: unknown (the gate refused on fleet-stop before it counted)"]
    );
    assert_eq!(lanes_text(&early), "unknown (lanes unreadable)");
}

#[test]
fn a_cap_below_max_live_and_a_cpu_hold_are_named() {
    let held = gate(json!({
        "effective": 14, "headroom": 0, "slot_rows": [],
        "headroom_note": "cpu admission hold, headroom capped at 0"
    }));
    assert_eq!(
        slot_lines(&held).first().map(String::as_str),
        Some(
            "slots: 0 free (cpu admission hold, headroom capped at 0), 3 held, \
             cap 14 (in force under agents.max_live 32); 4 lead(s) take none"
        )
    );
}
