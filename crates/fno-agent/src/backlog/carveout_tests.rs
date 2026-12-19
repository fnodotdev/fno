use super::*;

#[test]
fn an_ownerless_row_rides_only_the_default_scope() {
    let rows = vec![
        json!({"id": "a", "session_id": "s1"}),
        json!({"id": "b", "session_id": null}),
        json!({"id": "c", "session_id": "s2"}),
    ];
    let want = ["s1".to_string()];
    let ids =
        |rows: Vec<Value>| -> Vec<String> { rows.iter().map(|r| py_str(r.get("id"))).collect() };
    assert_eq!(ids(scope_rows(rows.clone(), Some(&want), false)), ["a"]);
    assert_eq!(ids(scope_rows(rows, Some(&want), true)), ["a", "b"]);
}
