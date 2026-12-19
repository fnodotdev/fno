use super::*;
use serde_json::json;

#[test]
fn seventy_five_of_hundred_prints_the_design_line() {
    // The named verify: a fixture plan with budget 100 and a 75-line
    // commit prints the 70 percent line.
    let line = build_message(75, 10, 100, "feature/x");
    assert!(line.contains("(75%)"), "{line}");
    assert!(
        line.contains("look for a smaller design for the remaining tasks"),
        "{line}"
    );
    // Under the threshold the advice stays silent; at the cap it names
    // the refactor remedy instead. A payload outside a target session
    // (no manifest under the cwd) is silent the same way.
    assert!(!build_message(30, 5, 100, "feature/x").contains("smaller design"));
    let blown = build_message(120, 0, 100, "feature/x");
    assert!(blown.contains("ship the node whole"), "{blown}");
    assert!(blown.contains("State the overrun"), "{blown}");
    let payload = json!({
        "cwd": std::env::temp_dir().join("fno-diff-budget-test-missing"),
        "tool_input": {"command": "git commit -m x"},
        "tool_response": {"exit_code": 0}
    });
    assert_eq!(budget_line(&payload), None);
}
