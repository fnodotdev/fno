use super::*;

#[derive(Deserialize, Default)]
struct Row {
    #[serde(default, deserialize_with = "opt_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "opt_u64")]
    count: Option<u64>,
    #[serde(default, deserialize_with = "opt_value_present")]
    unreadable: Option<Value>,
}

#[test]
fn a_mistyped_field_reads_none_and_its_neighbors_survive() {
    let row: Row = parse(&serde_json::json!({"name": 7, "count": "3"}));
    assert_eq!(row.name, None);
    assert_eq!(row.count, None);
}

#[test]
fn a_present_null_field_counts_as_present() {
    let row: Row = parse(&serde_json::json!({"unreadable": null}));
    assert!(row.unreadable.is_some());
    let absent: Row = parse(&serde_json::json!({}));
    assert!(absent.unreadable.is_none());
}

#[test]
fn a_non_object_parses_as_the_all_empty_struct() {
    let row: Row = parse(&serde_json::json!("scalar"));
    assert_eq!(row.name, None);
}
