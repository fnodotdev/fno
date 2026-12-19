use super::*;

fn row(guard: Value) -> Value {
    json!({"decision_id": "d-test0001", "subject": "s", "guard": guard})
}

#[test]
fn date_guard_expires_only_after_its_instant() {
    let r = row(json!({"kind": "date", "at": "2026-11-03T00:00:00+00:00"}));
    assert_eq!(
        guard_verdict(&r, None, "2026-11-02T00:00:00+00:00"),
        Verdict::Ok
    );
    assert!(matches!(
        guard_verdict(&r, None, "2026-11-04T00:00:00+00:00"),
        Verdict::Expired(_)
    ));
}

#[test]
fn until_grammar_parses_each_kind_and_refuses_count() {
    use crate::law_match::parse_guard;
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-03T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        parse_guard("for:30m", now).unwrap()["at"],
        json!("2026-11-03T00:30:00+00:00")
    );
    assert_eq!(
        parse_guard("date:2026-11-04", now).unwrap()["kind"],
        json!("date")
    );
    assert_eq!(
        parse_guard("event:x-aaaa", now).unwrap()["node_id"],
        json!("x-aaaa")
    );
    assert_eq!(
        parse_guard("set:x-aaaa,x-bbbb", now).unwrap()["node_ids"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(parse_guard("count:10", now).is_err());
    assert!(parse_guard("soon", now).is_err());
}
