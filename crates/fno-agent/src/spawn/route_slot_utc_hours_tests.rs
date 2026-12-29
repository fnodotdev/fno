//! The utc_hours lane field: a lane's own UTC clock gate. Out-of-window
//! lanes skip with a receipt before any capacity read; in-window lanes ride
//! an unprobed capacity read. Helpers come from route_slot's own `tests`
//! module.

use super::tests::{chain_of, payload};
use super::*;
use serde_json::json;

#[test]
fn utc_hours_window_rows() {
    // Out of window: the lane skips with a receipt and the walk falls
    // through to the next lane.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [
            {"provider": "flash-x", "utc_hours": "9-10"},
            "sonnet-x",
        ],
        "utc_now_hour": 11,
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["lane"], "sonnet-x");
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l
                == "slot skip agents.profiles.target.lanes[0] outside utc_hours(9-10) now=11z"),
        "chain: {chain:?}"
    );

    // In window: the real lane shape picks - provider names the HARNESS
    // (zcode takes no model), and zcode has no capacity entry, so the
    // window carries it; utc_hours never rides the candidate.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "zcode", "utc_hours": "9-10"}],
        "utc_now_hour": 9,
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["lane"], "agents.profiles.target.lanes[0]");
    assert_eq!(out["candidate"]["harness"], "zcode");
    assert_eq!(out["candidate"]["model"], "");
    let fields = out["candidate"]["lane_fields"].as_object().unwrap();
    assert!(
        !fields.contains_key("utc_hours"),
        "utc_hours must not ride the candidate: {fields:?}"
    );

    // 15-01 spans 15:00-01:00 UTC across midnight: hour 0 inside, hour 2
    // outside (the single lane's walk-out holds as capacity-held).
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "flash-x", "utc_hours": "15-01"}],
        "utc_now_hour": 0,
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["lane"], "agents.profiles.target.lanes[0]");

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "flash-x", "utc_hours": "15-01"}],
        "utc_now_hour": 2,
    })));
    assert_eq!(out["status"], "none");
    assert_eq!(out["verdict"], "capacity-held");
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l
                == "slot skip agents.profiles.target.lanes[0] outside utc_hours(15-01) now=2z"),
        "chain: {chain:?}"
    );

    // The window is the lane's availability model: inside it, an unprobed
    // capacity read does not veto the lane even under on_unknown=skip.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "sonnet-x", "utc_hours": "9-10"}],
        "utc_now_hour": 9,
        "capacity": {"claude": {"state": "unknown"}},
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "skip", "by_difficulty": {}},
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(
        out["candidate"]["evidence"]["capacity"],
        "unknown-permitted"
    );
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l.contains("capacity=unknown-permitted")),
        "chain: {chain:?}"
    );

    // A malformed window refuses as a config fault before the walk.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "flash-x", "utc_hours": "25-01"}],
        "utc_now_hour": 9,
    })));
    assert_eq!(out["status"], "none");
    assert_eq!(out["verdict"], "policy-held");
    let chain = chain_of(&out);
    assert!(
        chain.iter().any(|l| l.contains(".utc_hours must be H-H")),
        "chain: {chain:?}"
    );
}

/// Monday 2026-12-28T08:00:00Z, inside the shipped z.ai window.
const PEAK: u64 = 1_798_444_800;

fn text<'a>(out: &'a serde_json::Value, at: &str) -> Option<&'a str> {
    out.pointer(at).and_then(serde_json::Value::as_str)
}

/// Peak hours skip a held lane only when another lane can take the work.
#[test]
fn peak_hours_move_the_pick_only_when_another_lane_is_free() {
    let out = resolve_slot_payload(&payload(json!({"now_epoch": PEAK})));
    assert_eq!(text(&out, "/candidate/lane"), Some("sonnet-x"));
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l.contains("peak provider=zai off_peak=2026-12-28T10:00Z")),
        "chain: {chain:?}"
    );

    for on_exhausted in ["refuse", "queue"] {
        let out = resolve_slot_payload(&payload(json!({
            "now_epoch": PEAK,
            "lanes_raw": ["flash-x"],
            "profile": {"on_exhausted": on_exhausted, "by_difficulty": {}},
        })));
        assert_eq!(
            text(&out, "/candidate/lane"),
            Some("flash-x"),
            "{on_exhausted}: {out}"
        );
    }

    // Every lane spent, held one included: the profile answers as before.
    let out = resolve_slot_payload(&payload(json!({
        "now_epoch": PEAK,
        "lanes_raw": ["flash-x"],
        "profile": {"on_exhausted": "queue", "by_difficulty": {}},
        "capacity": {"claude": {"state": "ok", "accounts": {"zai-main": "exhausted"},
                                "evidence": {}, "resets": {}}},
    })));
    assert_eq!(text(&out, "/reason_kind"), Some("capacity-queue"), "{out}");
}
