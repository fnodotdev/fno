use super::*;

#[test]
fn gate_answers_stop_at_the_deadline_when_a_read_hangs() {
    // One stuck gh read must not carry the board past its deadline: the
    // other PRs still answer, and the stuck one comes back unanswered.
    let started = Instant::now();
    let deadline = started + Duration::from_millis(400);
    let answers = gather_gate_answers(&[1, 2, 3, 4, 5, 6], deadline, |n, _| {
        if n == 2 {
            std::thread::sleep(Duration::from_secs(5));
        }
        n
    });
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let numbers: Vec<i64> = answers.iter().map(|(n, _)| *n).collect();
    assert_eq!(numbers, vec![1, 2, 3, 4, 5, 6]);
    for (n, answer) in &answers {
        let want = if *n == 2 { None } else { Some(*n) };
        assert_eq!(*answer, want, "PR {n}");
    }
}

#[test]
fn mergeable_filter_drops_pending_and_failed_but_keeps_a_clean_pr() {
    let cwd = std::env::temp_dir();
    // read_prs shells to gh; the classifer half is exercised through the
    // same helpers the real read uses.
    let check = |status: &str, conclusion: &str| json!({"status": status, "conclusion": conclusion, "name": "ci"});
    assert_eq!(classify_check(&check("IN_PROGRESS", "")), "pending");
    assert_eq!(classify_check(&check("COMPLETED", "SUCCESS")), "pass");
    assert_eq!(classify_check(&check("COMPLETED", "FAILURE")), "fail");
    assert_eq!(classify_check(&check("COMPLETED", "STALE")), "fail");
    let _ = cwd;
}

fn pr_row(number: i64, head: &str, url: &str) -> Value {
    json!({"number": number, "headRefName": head, "url": url})
}

fn pr_row_with_body(number: i64, head: &str, url: &str, body: &str) -> Value {
    let mut row = pr_row(number, head, url);
    row["body"] = json!(body);
    row
}

#[test]
fn binding_reads_the_body_trailer_and_warns_missing_until_the_ref_lands() {
    // AC1: a trailer-only row resolves through the body; without a
    // back-pointer it takes the existing missing warning, with one it
    // binds.
    let entries = vec![json!({"id": "x-eeee"})];
    let rows = vec![pr_row_with_body(
        5,
        "fix/descriptive-name",
        "https://github.com/o/r/pull/5",
        "Summary.\n\nBacklog-Closure: x-eeee\n",
    )];
    let (bound, warnings) = classify_pr_bindings(&rows, &entries);
    assert!(bound.is_empty());
    assert!(warnings
        .iter()
        .any(|w| w.contains("pr_node_binding_missing") && w.contains("x-eeee")));

    let entries = vec![json!({
        "id": "x-eeee", "pr_number": 5,
        "pr_url": "https://github.com/o/r/pull/5",
    })];
    let (bound, warnings) = classify_pr_bindings(&rows, &entries);
    assert_eq!(bound.len(), 1);
    assert_eq!(s_str(&bound[0], "id"), Some("x-eeee"));
    assert!(warnings.is_empty());
}

#[test]
fn binding_refuses_when_two_nodes_carry_the_pr() {
    // AC2/AC6: several reverse hits are ambiguous, never a list-order pick.
    let url = "https://github.com/o/r/pull/1476";
    let entries = vec![
        json!({"id": "x-dddd", "pr_number": 1476, "pr_url": url}),
        json!({"id": "x-aaaa", "pr_number": 1476, "pr_url": url}),
    ];
    let rows = vec![pr_row(1476, "chore/no-node-here", url)];
    let (bound, warnings) = classify_pr_bindings(&rows, &entries);
    assert!(bound.is_empty());
    assert!(warnings
        .iter()
        .any(|w| w.contains("pr_node_binding_ambiguous")
            && w.contains("x-dddd")
            && w.contains("x-aaaa")));
}

#[test]
fn an_unambiguous_backpointer_hands_the_branch_node_away_when_they_disagree() {
    // A retargeted PR inside the recipe's window: the moved-to node
    // carries the back-pointer, the branch still names the just-unbound
    // node, and the body edit has not landed. Explicit graph state beats
    // the stale branch name.
    let url = "https://github.com/o/r/pull/3770";
    let entries = vec![
        json!({"id": "x-aaaa"}),
        json!({"id": "x-bbbb", "pr_number": 3770, "pr_url": url}),
    ];
    let keys = pr_binding_keys(3770, "bugfix/x-aaaa-thing", Some(url), Some(""), &entries);
    assert!(keys.branch.is_empty(), "{:?}", keys.branch);
    assert_eq!(keys.backrefs, vec!["x-bbbb".to_string()]);
    // When the keys agree, nothing moves: the branch still reads.
    let keys = pr_binding_keys(3770, "bugfix/x-bbbb-thing", Some(url), Some(""), &entries);
    assert_eq!(keys.branch, vec!["x-bbbb".to_string()]);
    assert_eq!(keys.backrefs, vec!["x-bbbb".to_string()]);
}
