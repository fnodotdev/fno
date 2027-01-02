use super::*;

#[test]
fn cksum_matches_the_posix_tool() {
    assert_eq!(posix_cksum(&b"123456789"[..]), Some((930_766_865, 9)));
    assert_eq!(posix_cksum(&b""[..]), Some((4_294_967_295, 0)));
}

fn row(v: Value) -> AgentRow {
    serde_json::from_value(v).unwrap()
}

#[test]
fn orphan_buckets_partition_by_served_liveness_and_link() {
    let rows = vec![
        row(
            json!({"name": "lead", "harness_session_id": "me", "role_level": 1, "role_scope": "x-epic", "role_grantor": "grantor-sid"}),
        ),
        row(json!({"name": "a", "spawned_by_session": "me", "liveness": "alive"})),
        row(json!({"name": "d", "spawned_by_session": "me", "liveness": "dead"})),
        row(json!({"name": "u", "spawned_by_session": "me", "liveness": "unmeasured"})),
        row(json!({"name": "n", "spawned_by_session": "me"})),
        row(json!({"name": "loose", "liveness": "alive"})),
        row(json!({"name": "loose-q"})),
        row(json!({"name": "op", "origin": "operator", "liveness": "alive"})),
        row(json!({"name": "owned", "liveness": "alive", "spawn_provenance": {"kind": "team"}})),
        row(json!({"name": "peer", "role_level": 1, "role_scope": "other", "liveness": "alive"})),
        row(
            json!({"name": "grantor", "session_id": "grantor-sid", "role_level": 0, "liveness": "alive"}),
        ),
        row(json!({"name": "boss", "role_level": 0, "role_scope": "all", "liveness": "alive"})),
    ];
    let b = Buckets::of(&rows, "me");
    assert_eq!(b.linked.names(), "a");
    assert_eq!(b.unknown.names(), "u, n");
    assert_eq!(b.unlinked.names(), "loose");
    assert_eq!(b.unlinked_unknown.names(), "loose-q");
    assert!(level_present(&my_row(&rows, "me").unwrap().role_level));
    assert_eq!(rollup(&rows, "x-epic"), " 1 peer lead(s) also in flight.");
    assert_eq!(
        rollup(&rows, "other/x"),
        " 2 peer lead(s) also in flight. A lead above holds your scope."
    );
    let reason = orphan_reason("x-epic", &b);
    assert!(
        reason.contains("Linked count: 1. 2 spawned worker row(s) have unresolved liveness (u, n)")
    );
    assert!(reason.contains("'fno agent spawn -k \"x-epic\" \"<seed prompt>\"'"));

    let named = vec![
        row(
            json!({"name": "lead", "harness_session_id": "me", "role_level": 1, "role_scope": "x-epic", "role_grantor": "vellum"}),
        ),
        row(json!({"name": "vellum", "harness_session_id": "v-sid", "liveness": "alive"})),
    ];
    let b = Buckets::of(&named, "me");
    assert!(b.unlinked.0.is_empty() && b.unlinked_unknown.0.is_empty());
}

#[test]
fn operator_capture_reads_the_depth_object_past_a_preamble() {
    let payload = "note {not json} then {\"depth\": 2, \"oldest_age_s\": 40, \"oldest_excerpt\": \"hi\", \"skipped\": {\"b\": 1, \"a\": 2, \"c\": \"x\"}}";
    let text = operator_capture_text(payload).unwrap();
    assert!(text.starts_with("## Operator capture: 2 undispositioned operator turn(s), oldest 40s old\n\nSkipped at capture: 3 machine turn(s) (a=2, b=1)\n\nDisposition each"));
    assert!(text.ends_with("\n\nOldest: hi"));
    assert_eq!(operator_capture_text("{\"depth\": 0}"), None);
    assert_eq!(operator_capture_text("no braces"), None);
    assert!(operator_capture_text("{\"queue\": 1}")
        .unwrap()
        .contains("no depth key"));
}

#[test]
fn a_local_window_fires_only_on_the_capacity_branch() {
    let at = |used: u64| Probe {
        used_pct: Some(60),
        used_tokens: Some(used),
        window_tokens: Some(262_144),
        band: String::new(),
    };
    assert!(!at(162_144).fire(40).0, "100K free is past no trigger");
    assert!(at(192_144).fire(40).0, "70K free is the capacity branch");
}
