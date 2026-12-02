use super::*;

#[test]
fn only_a_terminal_row_of_the_eval_family_finishes() {
    let finished: HashSet<String> = ["sess-1".to_string()].into_iter().collect();
    assert!(is_finished_eval_row(
        "ev-th-evals-1-2",
        Some("sess-1"),
        Some(&finished)
    ));
    assert!(
        !is_finished_eval_row("ev-th-evals-9-9", Some("sess-2"), Some(&finished)),
        "an eval row whose attempt the ledger never finished keeps under the ordinary gates"
    );
    assert!(
        !is_finished_eval_row("t-worker-1", Some("sess-1"), Some(&finished)),
        "a non-eval row is never finished by the eval ledger"
    );
    assert!(
        !is_finished_eval_row("ev-th-evals-1-2", Some("sess-1"), None),
        "an unreadable ledger never finishes a row"
    );
    assert!(
        !is_finished_eval_row("ev-th-evals-1-2", None, Some(&finished)),
        "a row with no observed session id cannot join the ledger"
    );
    assert!(
        !is_finished_eval_row("ev-th-evals-1-2", Some(""), Some(&finished)),
        "an empty session id joins nothing"
    );
    assert!(terminal_status("graded"));
    assert!(terminal_status("unavailable"));
    assert!(!terminal_status("running"));
    assert!(!terminal_status(""));
}
