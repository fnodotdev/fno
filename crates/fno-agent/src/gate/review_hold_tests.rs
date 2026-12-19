use super::*;

#[test]
fn ttl_clamps_into_claim_bounds() {
    assert_eq!(resolve_ttl_ms(None), 90 * 60_000);
    assert_eq!(resolve_ttl_ms(Some(0.0)), crate::claims::MIN_TTL_MS);
    assert_eq!(resolve_ttl_ms(Some(1.0)), 60_000);
    assert_eq!(resolve_ttl_ms(Some(1_000_000.0)), crate::claims::MAX_TTL_MS);
    assert_eq!(
        resolve_ttl_ms(Some(f64::NAN)),
        DEFAULT_HOLD_TTL_MINUTES * 60_000
    );
}

#[test]
fn flags_json_parses_and_refuses_non_strings() {
    assert_eq!(
        parse_flags_json(r#"["--verify-fixes"]"#),
        Some(vec!["--verify-fixes".to_string()])
    );
    assert_eq!(parse_flags_json(r#"["--verify-fixes", 1]"#), None);
    assert_eq!(parse_flags_json("not json"), None);
}
