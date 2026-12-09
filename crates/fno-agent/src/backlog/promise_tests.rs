use super::*;

#[test]
fn plan_promise_gate_reads_or_fails_closed() {
    // No plan_path: nothing promised, the gate passes without gh io.
    let node = serde_json::json!({"id": "ab-1234abcd", "status": "in_progress"});
    let v = resolve_promise_evidence(&node, None, &[], None);
    assert!(v.satisfied());
    assert!(v.warning.is_none());

    // Unreadable plan: Unmet, naming the path and the force remedy.
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "plan_path": "/nonexistent/plan-promise-test/plan.md",
    });
    let v = resolve_promise_evidence(&node, None, &[], None);
    assert!(!v.satisfied());
    assert_eq!(v.exit_code(), 6);
    let reason = v.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("cannot read plan"), "{reason}");
    assert!(reason.contains("--force --reason"), "{reason}");

    // Malformed frontmatter: Unmet, naming the parse error.
    let dir = std::env::temp_dir().join(format!(
        "promise-gate-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let plan = dir.join("bad-plan.md");
    std::fs::write(
        &plan,
        "---\ntitle: t\n  orphan: continuation without a parent key\n---\nbody\n",
    )
    .expect("write test plan");
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "plan_path": plan.to_string_lossy().into_owned(),
    });
    let v = resolve_promise_evidence(&node, None, &[], None);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!v.satisfied());
    assert_eq!(v.exit_code(), 6);
    let reason = v.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("cannot parse plan"), "{reason}");
    assert!(reason.contains("Malformed frontmatter"), "{reason}");
}

fn verdict(outcome: PromiseOutcome) -> PromiseVerdict {
    PromiseVerdict {
        outcome,
        reason: (outcome != PromiseOutcome::Ok).then(|| "promised N; only M merged".into()),
        warning: None,
    }
}

#[test]
fn the_rollup_hold_gates_only_plan_having_candidates() {
    let candidates = vec![
        serde_json::json!({"id": "ab-planless", "pr_number": 1}),
        serde_json::json!({"id": "ab-planned", "plan_path": "plans/multi.md", "pr_number": 3606}),
    ];
    let mut asked: Vec<String> = Vec::new();
    let held = rollup_hold_set(&candidates, &mut |node| {
        asked.push(node["id"].as_str().unwrap_or("").to_string());
        verdict(PromiseOutcome::Unmet)
    });
    // The plan-less candidate never reaches the gate: has_own_plan_work
    // keeps holding plan-less-PR parents, so gating it would double-hold.
    assert_eq!(asked, vec!["ab-planned".to_string()]);
    assert!(held.contains_key("ab-planned"));
    assert!(!held.contains_key("ab-planless"));
}

#[test]
fn split_hold_keeps_the_node_open_until_every_listed_pr_merges() {
    // The recorded incident shape: the primary merged while an
    // additional_prs entry was still open. The first merge closes
    // nothing.
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "pr_number": 3658,
        "pr_url": "https://github.com/owner/repo/pull/3658",
        "additional_prs": [{"number": 3708}],
    });
    let v = resolve_promise_evidence_with(&node, None, &[], None, &|pr, _, _| {
        if pr == 3658 {
            Ok(("MERGED".into(), None))
        } else {
            Ok(("OPEN".into(), None))
        }
    });
    assert!(!v.satisfied());
    assert_eq!(v.exit_code(), 6);
    let reason = v.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("split across 2 PRs"), "{reason}");
    assert!(reason.contains("#3708"), "{reason}");
    assert!(reason.contains("--force --reason"), "{reason}");

    // A PR closed unmerged beside a merged sibling is superseded (a stack
    // collapsed into one PR): the hold lifts.
    let v = resolve_promise_evidence_with(&node, None, &[], None, &|pr, _, _| {
        if pr == 3658 {
            Ok(("MERGED".into(), None))
        } else {
            Ok(("CLOSED".into(), None))
        }
    });
    assert!(v.satisfied(), "{:?}", v.reason);

    // Nothing merged: closed PRs still hold, the split is not delivered.
    let v = resolve_promise_evidence_with(&node, None, &[], None, &|_, _, _| {
        Ok(("CLOSED".into(), None))
    });
    assert!(!v.satisfied());
    assert!(v.reason.as_deref().unwrap_or_default().contains("#3708"));

    // Every listed PR merged: the hold lifts, and the plan-less node
    // closes with no other condition firing.
    let v = resolve_promise_evidence_with(&node, None, &[], None, &|_, _, _| {
        Ok(("MERGED".into(), None))
    });
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn child_prs_count_toward_an_umbrellas_promised_ships() {
    let entries = vec![
        serde_json::json!({"id": "ab-1", "pr_number": 37}),
        serde_json::json!({"id": "ab-2", "parent": "ab-0", "pr_number": 50,
                "pr_url": "https://github.com/o/r/pull/50"}),
        serde_json::json!({"id": "ab-3", "parent": "ab-0", "pr_number": 76,
                "additional_prs": [{"number": 37}]}),
        serde_json::json!({"id": "ab-4", "parent": "ab-9", "pr_number": 99}),
    ];
    let own = vec![(37, None)];
    let kids = child_refs_in(&entries, "ab-0", &own);
    let nums: Vec<i64> = kids.iter().map(|(n, _)| *n).collect();
    assert_eq!(nums, vec![50, 76]);
}

#[test]
fn named_repo_fills_a_urlless_split_before_the_hold_reads() {
    // A split recorded by number alone (no urls) plus a named repo: the
    // hold reads both refs in that repo. Without the fill the reads
    // fall back to the checkout's repo and the split can never verify.
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "pr_number": 3658,
        "additional_prs": [{"number": 3708}],
    });
    let v =
        resolve_promise_evidence_with(&node, None, &[], Some("fork/widget"), &|_pr, repo, _cwd| {
            match repo {
                Some("fork/widget") => Ok(("MERGED".into(), None)),
                _ => Err(PrReadError::new("PR not found in that repo", "not_found")),
            }
        });
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn split_with_a_foreign_org_docs_pr_closes_once_both_merge() {
    // x-d945's shape: a code PR in this repo plus a docs twin in
    // footnote-sh/fno-web. The stub answers like GitHub: only the docs
    // repo's live name has the PR, the old org 404s. Both spellings of the
    // stored url must read the live name, never the org as written.
    let dir = tempfile::tempdir().unwrap();
    let gh = |pr: i64, repo: Option<&str>, _cwd: Option<&str>| {
        let slug = crate::backlog::pr_link::canonical_repo(dir.path(), repo.unwrap_or(""));
        match (pr, slug.as_str()) {
            (777, "fnodotdev/fno") | (351, "footnote-sh/fno-web") => Ok(("MERGED".into(), None)),
            _ => Err(PrReadError::new("Not Found", "not_found")),
        }
    };
    for docs_url in [
        "https://github.com/footnote-sh/fno-web/pull/351",
        "https://github.com/fnodotdev/fno-web/pull/351",
    ] {
        let node = serde_json::json!({
            "id": "x-d945",
            "status": "in_progress",
            "pr_number": 777,
            "pr_url": "https://github.com/fnodotdev/fno/pull/777",
            "additional_prs": [{"number": 351, "url": docs_url, "note": "docs"}],
        });
        let v = resolve_promise_evidence_with(&node, None, &[], None, &gh);
        assert!(v.satisfied(), "{docs_url}: {:?}", v.reason);
    }
}
