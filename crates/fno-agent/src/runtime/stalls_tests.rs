use super::*;

fn ev(ts: &str, event_type: &str, session: Option<&str>, data: Value) -> Value {
    let mut payload = data.as_object().cloned().unwrap_or_default();
    if let Some(s) = session {
        payload.insert("session_id".into(), json!(s));
    }
    json!({"ts": ts, "type": event_type, "data": payload})
}

fn fold_of(values: &[Value]) -> Fold {
    let rows: Vec<Row> = values.iter().map(Row::from_event).collect();
    fold_rows(&rows)
}

#[test]
fn stalls_cause_table_follows_its_contracts() {
    // Cause split with distinct sessions: one session re-firing 2
    // timeouts reads 2 rows / 1 session, the whole point of fix 4.
    let fold = fold_of(&[
        ev(
            "2026-09-20T10:00:00Z",
            "loop_check_gh_error",
            Some("s1"),
            json!({"read": "pr_view", "outcome": "timeout", "stderr_tail": "", "waited_on": "unknown"}),
        ),
        ev(
            "2026-09-20T11:00:00Z",
            "loop_check_gh_error",
            Some("s1"),
            json!({"read": "pr_view", "outcome": "timeout", "stderr_tail": ""}),
        ),
        ev(
            "2026-09-20T12:00:00Z",
            "loop_check_gh_error",
            Some("s2"),
            json!({"read": "pr_info_rest", "outcome": "failed", "stderr_tail": "gh: HTTP 403 secondary rate limit"}),
        ),
        ev(
            "2026-09-20T13:00:00Z",
            "loop_check_gh_error",
            Some("s3"),
            json!({"read": "pr_view", "outcome": "budget_refused"}),
        ),
        ev(
            "2026-09-20T14:00:00Z",
            "loop_check_gh_error",
            Some("s1"),
            json!({"read": "pr_view", "outcome": "failed", "stderr_tail": "exit 1"}),
        ),
    ]);
    assert_eq!(fold.table["gh_timeout"].rows, 2);
    assert_eq!(fold.table["gh_timeout"].sessions.len(), 1);
    assert_eq!(fold.table["gh_timeout"].detail.get("unknown"), Some(&2));
    assert_eq!(fold.table["gh_secondary_limit"].rows, 1);
    assert_eq!(fold.table["gh_budget_refusal"].rows, 1);
    // unattributed is its own row and never folds away.
    assert_eq!(fold.table["unattributed"].rows, 1);
    // NoProgress legacy join: red read from the previous loop_check row.
    let fold = fold_of(&[
        ev(
            "2026-09-20T10:00:00Z",
            "loop_check",
            Some("s1"),
            json!({"ci": "FAILURE:cargo test + schema parity"}),
        ),
        ev(
            "2026-09-20T10:05:00Z",
            "termination",
            Some("s1"),
            json!({"reason": "NoProgress", "message": "fingerprint unchanged"}),
        ),
    ]);
    assert_eq!(fold.table["noprogress_ci_red"].rows, 1);
    assert_eq!(
        fold.table["noprogress_ci_red"]
            .detail
            .get("cargo test + schema parity"),
        Some(&1)
    );
    assert_eq!(fold.noprogress_joined, 1);
    // Own fields beat the join: a NoProgress row carrying ci=SUCCESS
    // counts noprogress_other, never the join.
    let fold = fold_of(&[
        ev(
            "2020-01-01T00:00:00Z",
            "loop_check",
            Some("s1"),
            json!({"ci": "FAILURE:old"}),
        ),
        ev(
            "2026-09-20T10:05:00Z",
            "termination",
            Some("s1"),
            json!({"reason": "NoProgress", "ci": "SUCCESS"}),
        ),
    ]);
    assert_eq!(fold.table["noprogress_ci_red"].rows, 0);
    assert_eq!(fold.table["noprogress_other"].rows, 1);
    assert_eq!(fold.noprogress_joined, 0);
    // Sandbox rows route by their harness field.
    let fold = fold_of(&[ev(
        "2026-10-01T10:00:00Z",
        "sandbox_denial",
        Some("01a0"),
        json!({"harness": "codex", "class": "git_write", "hits": 3}),
    )]);
    assert_eq!(fold.table["codex_sandbox"].rows, 1);
    assert_eq!(
        fold.table["codex_sandbox"].detail.get("codex:git_write"),
        Some(&1)
    );
    // An undated row lands in the table without days.
    let fold = fold_of(&[ev(
        "not-a-timestamp",
        "loop_check_gh_error",
        Some("s1"),
        json!({"outcome": "timeout"}),
    )]);
    assert_eq!(fold.table["gh_timeout"].rows, 1);
    assert_eq!(fold.table["gh_timeout"].first_day, None);
}
