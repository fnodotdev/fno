use super::*;

#[test]
fn a_down_reader_refuses_the_tap_ask_and_a_fresh_one_lets_it_through() {
    let down = Ok(json!({"status": "down", "detail": "reader absent from the registry"}));
    let refusal = tap_ask_refusal(&down).expect("a down reader refuses");
    assert!(refusal.contains("reader absent"), "{refusal}");
    assert!(refusal.contains("ensure-reader.sh spawn"), "{refusal}");
    assert!(tap_ask_refusal(&Err("ensure-reader.sh not found".into())).is_some());
    let fresh = Ok(json!({"status": "fresh", "detail": "reader fresh"}));
    assert_eq!(tap_ask_refusal(&fresh), None);
}

#[test]
fn the_probe_maps_exit_to_fresh_or_down() {
    assert_eq!(
        visual_log_verdict(0, "reader fresh: last activity 120s ago (bound 1200s)\n"),
        json!({"status": "fresh", "detail": "reader fresh: last activity 120s ago (bound 1200s)"})
    );
    assert_eq!(
        visual_log_verdict(1, "reader absent from the registry; repair: spawn\n"),
        json!({"status": "down", "detail": "reader absent from the registry; repair: spawn"})
    );
    assert_eq!(
        visual_log_verdict(
            1,
            "reader stale: last activity 9000s ago (bound 1200s); repair: resume\n"
        ),
        json!({"status": "down", "detail": "reader stale: last activity 9000s ago (bound 1200s); repair: resume"})
    );
    assert_eq!(
        visual_log_verdict(
            1,
            "reader present but its last activity is unreadable; check with: peek\n"
        ),
        json!({"status": "down", "detail": "reader present but its last activity is unreadable; check with: peek"})
    );
}

#[test]
fn an_empty_probe_output_never_renders_or_refuses_with_an_empty_detail() {
    assert_eq!(
        visual_log_verdict(5, ""),
        json!({"status": "down", "detail": "ensure-reader.sh check exited 5 with no verdict line"})
    );
    let refusal = tap_ask_refusal(&Ok(json!({"status": "down", "detail": ""})))
        .expect("a down reader refuses");
    assert!(refusal.contains("reader down"), "{refusal}");
    assert!(!refusal.contains(": ;"), "{refusal}");
}

#[test]
fn the_down_line_names_the_tap_rule_and_fresh_says_nothing_extra() {
    assert_eq!(
        line(&json!({"status": "fresh", "detail": "reader fresh: last activity 120s ago"})),
        "visual log reader: fresh: last activity 120s ago"
    );
    assert_eq!(
            line(&json!({"status": "down", "detail": "reader absent from the registry; repair: spawn"})),
            "visual log reader: absent from the registry; repair: spawn; do not ask the user for a tap until the repair ran"
        );
}
