use super::super::merge_evidence::{resolve_merge_evidence_with, PrReadError};
use super::*;

fn rollup() -> Rollup {
    Rollup {
        session_id: Some("ledger-session".into()),
        cost_usd: Some(1.5),
        cost_sessions: vec![json!({"session_id": "s1", "timestamp": "t1", "cost_usd": 1.5})],
        points: Some(json!(3)),
    }
}

#[test]
fn a_rollup_fills_only_what_is_empty_and_dedupes_cost_rows() {
    let mut row = json!({"id": "x-1", "session_id": "kept", "points": 9});
    let tags = apply_rollup(&mut row, &rollup(), Some("env"), false);
    assert_eq!(row["session_id"], "kept");
    assert_eq!(row["points"], 9);
    assert_eq!(row["cost_usd"], 1.5);
    assert_eq!(tags, vec!["$1.50".to_string()]);
    assert!(apply_rollup(&mut row, &rollup(), Some("env"), false).is_empty());
}

fn rich(pr_url: Option<&str>, repo: Option<&str>) -> DoneArgs {
    let mut args = super::super::workflows::parse_done_args(&[]);
    args.pr_url = pr_url.map(str::to_string);
    args.repo = repo.map(str::to_string);
    args
}

#[test]
fn the_stamp_refuses_a_mismatched_url_and_a_doubled_repo() {
    let node = json!({"id": "x-1"});
    let url = "https://github.com/o/r/pull/8";
    assert_eq!(
        pr_url_to_stamp(7, &rich(Some(url), None), None, &node),
        Err(2)
    );
    assert_eq!(
        pr_url_to_stamp(8, &rich(Some(url), Some("o/r")), None, &node),
        Err(2)
    );
    assert_eq!(
        pr_url_to_stamp(8, &rich(Some(url), None), None, &node),
        Ok(url.to_string())
    );
}

#[test]
fn repo_alone_aims_the_merge_read_at_the_named_repo() {
    // A pr_number recorded without a url, its PR merged in a repo the
    // checkout cannot name: --repo alone must aim the gate read there.
    let node = json!({"id": "ab-11111111", "pr_number": 7});
    let refs = gate_refs_with_repo(&node, None, Some("fork/widget"));
    assert_eq!(
        refs,
        vec![(7, Some("https://github.com/fork/widget/pull/7".to_string()))]
    );
    let saw = RefCell::new(None);
    let ev = resolve_merge_evidence_with(
        &refs,
        None,
        &|n: i64, repo: Option<&str>, _cwd: Option<&str>| {
            *saw.borrow_mut() = repo.map(str::to_string);
            match repo {
                Some("fork/widget") => Ok((
                    "MERGED".to_string(),
                    Some(format!("https://github.com/fork/widget/pull/{n}")),
                )),
                _ => Err(PrReadError::new("PR not found in that repo", "not_found")),
            }
        },
    );
    assert_eq!(ev.outcome, Outcome::Merged);
    assert_eq!(saw.into_inner().as_deref(), Some("fork/widget"));
}

#[test]
fn a_recorded_url_keeps_precedence_over_repo() {
    // The recorded url is the node's own evidence; --repo fills only the
    // url-less refs, on both the recorded-refs and explicit --pr arms.
    let node = json!({
        "id": "ab-11111111",
        "pr_number": 7,
        "pr_url": "https://github.com/acme/widget/pull/7",
    });
    let refs = gate_refs_with_repo(&node, None, Some("fork/widget"));
    assert_eq!(
        refs,
        vec![(7, Some("https://github.com/acme/widget/pull/7".to_string()))]
    );
    let explicit = gate_refs_with_repo(&node, Some(7), Some("fork/widget"));
    assert_eq!(explicit, refs);
}
