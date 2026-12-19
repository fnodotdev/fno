use super::*;

#[test]
fn a_merge_warning_reaches_cli_streams_without_changing_the_result() {
    let mut flow = FlowResult::new();
    let receipt = json!({"outcome":"merged", "detail":"abc123", "warnings":[
        {"code":"docs_line_missing", "detail":"doc evidence"}
    ]});
    assert_eq!(emit_authorized_outcome(&mut flow, 7, &receipt, "merge"), 0);
    assert_eq!(
        flow.receipt.as_ref().unwrap().get("outcome").unwrap(),
        "merged"
    );
    assert_eq!(
        flow.receipt.as_ref().unwrap().get("warnings"),
        receipt.get("warnings")
    );
    let stdout: Value = flow
        .lines
        .iter()
        .filter(|(err, _)| !err)
        .find_map(|(_, line)| serde_json::from_str(line).ok())
        .expect("actual stdout JSON");
    assert_eq!(stdout.get("warnings"), receipt.get("warnings"));
    assert_eq!(stdout.get("outcome").unwrap(), "merged");
    assert!(flow
        .lines
        .iter()
        .any(|(err, line)| *err && line == "warn: docs_line_missing: doc evidence\n"));
}
