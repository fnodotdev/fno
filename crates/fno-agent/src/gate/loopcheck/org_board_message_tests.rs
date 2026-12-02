use super::*;
use serde_json::json;

#[test]
fn the_final_block_names_queues_that_were_not_read() {
    let board = crate::lead_termination::parse_org_board_value(&json!({
        "actionable": 3,
        "queues": [
            {"name": "unplanned", "status": "unreadable", "actionable": true,
             "error": "truth probe timed out", "rows": []},
            {"name": "mergeable_pr", "status": "ok", "actionable": true,
             "rows": [{"number": 2398}]},
        ],
    }))
    .unwrap();
    assert_eq!(
            org_board_block_message(&board),
            "3 actionable; next: mergeable_pr:2398; not read: unplanned is unreadable: truth probe timed out"
        );
}
