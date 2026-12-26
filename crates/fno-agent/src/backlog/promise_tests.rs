use super::*;
use crate::prove_it_verdicts::VerdictRows;

/// A verdict read with no open FAIL on any node.
fn no_fails() -> SharedVerdicts<'static> {
    fn none() -> VerdictRows {
        Ok(Vec::new())
    }
    SharedVerdicts::new(&none)
}

#[test]
fn a_sweep_reads_the_verdicts_once_and_still_holds_the_failed_node() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, "---\ntitle: t\n---\nbody\n").unwrap();
    let reads = std::cell::Cell::new(0);
    let read = || -> VerdictRows {
        reads.set(reads.get() + 1);
        Ok(vec![serde_json::json!({
            "node": "ab-failed", "open": true, "report": "r.md", "claim": "it works",
        })])
    };
    let verdicts = SharedVerdicts::new(&read);
    let judge = |id: &str| {
        let node = serde_json::json!({
            "id": id, "status": "in_progress", "plan_path": plan.to_string_lossy(),
        });
        resolve_promise_in_sweep(&node, None, &verdicts)
    };
    assert!(judge("ab-clean").satisfied());
    let held = judge("ab-failed").reason.unwrap_or_default();
    assert!(held.contains("prove-it FAIL"), "{held}");
    assert!(judge("ab-other").satisfied());
    assert_eq!(reads.get(), 1);
}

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

#[test]
fn the_promise_gate_finds_a_dangling_plan_by_name_in_the_project_plans_folder() {
    // The same fault, and the same remedy, as the merge gate's architect
    // reader: a node's bound plan_path names a path only the writing
    // machine has, but every plan lands under one `plans/` folder.
    let dir = tempfile::tempdir().unwrap();
    let plans = dir.path().join("plans");
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        dir.path().join(".claude/settings.local.json"),
        serde_json::to_vec(&serde_json::json!({"plansDirectory": plans.to_string_lossy()}))
            .unwrap(),
    )
    .unwrap();
    std::fs::write(plans.join("x-ac99.md"), "---\ntitle: t\n---\nbody\n").unwrap();
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "plan_path": "/Users/other-machine/.fno/spaces/foo/plans/x-ac99.md",
    });
    let v = resolve_promise_evidence(&node, dir.path().to_str(), &[], None);
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn the_fallback_anchors_at_the_nodes_local_project_root_not_its_foreign_recorded_cwd() {
    // The close door forwards the node's RECORDED cwd (the writing
    // machine's own path) as `cwd` verbatim (done_rich.rs). Anchoring the
    // plans-folder lookup at that string directly asks a foreign path for
    // a local answer; `gate_cwd_for`'s project remap must answer instead.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let local_root = tempfile::tempdir().unwrap();
    let plans = local_root.path().join("plans");
    std::fs::create_dir_all(local_root.path().join(".claude")).unwrap();
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        local_root.path().join(".claude/settings.local.json"),
        serde_json::to_vec(&serde_json::json!({"plansDirectory": plans.to_string_lossy()}))
            .unwrap(),
    )
    .unwrap();
    std::fs::write(plans.join("x-ac99.md"), "---\ntitle: t\n---\nbody\n").unwrap();

    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = cfg_dir.path().join("settings.yaml");
    std::fs::write(
        &cfg,
        format!(
            "work:\n  projects:\n    fno-promise-test:\n      path: {}\n",
            local_root.path().display()
        ),
    )
    .unwrap();
    let prior = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &cfg);

    let foreign_cwd = "/Users/other-machine/code/fnodotdev/fno";
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "project": "fno-promise-test",
        "cwd": foreign_cwd,
        "plan_path": "/Users/other-machine/.fno/spaces/foo/plans/x-ac99.md",
    });
    let v = resolve_promise_evidence(&node, Some(foreign_cwd), &[], None);

    match prior {
        Some(val) => std::env::set_var("FNO_CONFIG", val),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn close_probes_run_against_the_plan_found_by_name_not_the_dangling_literal_path() {
    let dir = tempfile::tempdir().unwrap();
    let plans = dir.path().join("plans");
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        dir.path().join(".claude/settings.local.json"),
        serde_json::to_vec(&serde_json::json!({"plansDirectory": plans.to_string_lossy()}))
            .unwrap(),
    )
    .unwrap();
    // Condition B hands decide_probe_run the resolved path, never the
    // literal: fed the dangling path instead, the probe runner cannot
    // read it and the close refuses.
    std::fs::write(
        plans.join("x-ac99.md"),
        "---\ntitle: t\nclose_probes:\n  - \"echo probe-passed\"\n---\n\n# doc\n",
    )
    .unwrap();
    let node = serde_json::json!({
        "id": "ab-1234abcd",
        "status": "in_progress",
        "plan_path": "/Users/other-machine/.fno/spaces/foo/plans/x-ac99.md",
    });
    let v = resolve_promise_evidence(&node, dir.path().to_str(), &[], None);
    assert!(v.satisfied(), "{:?}", v.reason);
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
    let v = resolve_promise_evidence_with(&node, None, &[], None, &no_fails(), &|pr, _, _| {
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
    let v = resolve_promise_evidence_with(&node, None, &[], None, &no_fails(), &|pr, _, _| {
        if pr == 3658 {
            Ok(("MERGED".into(), None))
        } else {
            Ok(("CLOSED".into(), None))
        }
    });
    assert!(v.satisfied(), "{:?}", v.reason);

    // Nothing merged: closed PRs still hold, the split is not delivered.
    let v = resolve_promise_evidence_with(&node, None, &[], None, &no_fails(), &|_, _, _| {
        Ok(("CLOSED".into(), None))
    });
    assert!(!v.satisfied());
    assert!(v.reason.as_deref().unwrap_or_default().contains("#3708"));

    // Every listed PR merged: the hold lifts, and the plan-less node
    // closes with no other condition firing.
    let v = resolve_promise_evidence_with(&node, None, &[], None, &no_fails(), &|_, _, _| {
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
    let v = resolve_promise_evidence_with(
        &node,
        None,
        &[],
        Some("fork/widget"),
        &no_fails(),
        &|_pr, repo, _cwd| match repo {
            Some("fork/widget") => Ok(("MERGED".into(), None)),
            _ => Err(PrReadError::new("PR not found in that repo", "not_found")),
        },
    );
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn split_with_a_foreign_org_docs_pr_reads_that_org_as_recorded() {
    // x-d945's shape: a code PR in this repo plus a docs twin recorded at
    // footnote-sh/fno-web. The stub answers like GitHub: only that exact
    // slug has PR 351, so a gate that rewrote the org (to the old
    // fnodotdev/fno-web, which 404s) would hold the node open.
    let gh = |pr: i64, repo: Option<&str>, _cwd: Option<&str>| match (pr, repo) {
        (777, Some("fnodotdev/fno")) | (351, Some("footnote-sh/fno-web")) => {
            Ok(("MERGED".into(), None))
        }
        _ => Err(PrReadError::new("Not Found", "not_found")),
    };
    let node = serde_json::json!({
        "id": "x-d945",
        "status": "in_progress",
        "pr_number": 777,
        "pr_url": "https://github.com/fnodotdev/fno/pull/777",
        "additional_prs": [{
            "number": 351,
            "url": "https://github.com/footnote-sh/fno-web/pull/351",
            "note": "docs",
        }],
    });
    let v = resolve_promise_evidence_with(&node, None, &[], None, &no_fails(), &gh);
    assert!(v.satisfied(), "{:?}", v.reason);
}

#[test]
fn merged_delivery_settled_finds_a_dangling_plan_by_name_in_the_plans_folder() {
    // The gc-sweep reaper's own side of the same delivery rule the close
    // gate runs: it must not disagree with the close gate about whether a
    // node bound on another machine can be read here.
    let dir = tempfile::tempdir().unwrap();
    let plans = dir.path().join("plans");
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        dir.path().join(".claude/settings.local.json"),
        serde_json::to_vec(&serde_json::json!({"plansDirectory": plans.to_string_lossy()}))
            .unwrap(),
    )
    .unwrap();
    std::fs::write(plans.join("x-ac99.md"), "---\ntitle: t\n---\nbody\n").unwrap();
    assert!(
        merged_delivery_settled(
            1,
            Some("/Users/other-machine/.fno/spaces/foo/plans/x-ac99.md"),
            dir.path().to_str(),
        ),
        "a plan found by name must settle a single-ship promise on its recorded merge"
    );
}
