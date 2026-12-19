use super::*;

fn manifest(created_at: Option<&str>, term: Option<&str>) -> LeadManifest {
    LeadManifest {
        fno_id: "20260916T000000Z-kg1-abcdef".to_string(),
        scope: "x-test".to_string(),
        created_at: created_at.map(str::to_string),
        term: term.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn compactions_term_with_no_transcript_is_unreadable_never_within() {
    let now = Utc::now();
    let m = manifest(Some(&now.to_rfc3339()), Some("compactions:12"));
    let r = reading(&m, now, None);
    assert!(matches!(r.state, TermState::Unreadable(_)));
}

#[test]
fn parse_spec_rejects_zero_span_and_unknown_unit_naming_legal_forms() {
    for bad in ["span:0", "weeks:2", "compactions:0", "compactions:abc"] {
        let err = parse_spec(bad).unwrap_err();
        assert!(
            err.contains("legal forms"),
            "{bad} named legal forms: {err}"
        );
    }
}
