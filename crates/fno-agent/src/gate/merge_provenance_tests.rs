use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// The one span-recording contract: the argv grammar, the owner's
/// outcome rows with their lane paths, the proxy and hook request rows,
/// and the has_record read, all against this test's own journal.
#[test]
fn merge_provenance_records_one_span_per_hop() {
    let journal = TestJournal::opt_in();
    // The argv grammar: pr merge and the REST merge endpoint, the bare
    // `pr merge` (gh resolves the number), and strangers.
    assert_eq!(
        merge_request_pr(&argv(&["gh", "pr", "merge", "7"])),
        Some(7)
    );
    assert_eq!(
        merge_request_pr(&argv(&["pr", "merge", "7", "--squash"])),
        Some(7)
    );
    assert_eq!(
        merge_request_pr(&argv(&[
            "gh",
            "api",
            "-X",
            "PUT",
            "repos/o/r/pulls/7/merge"
        ])),
        Some(7)
    );
    assert_eq!(
        merge_request_pr(&argv(&[
            "gh",
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/9/merge"
        ])),
        Some(9)
    );
    assert_eq!(
        merge_request_pr(&argv(&["gh", "api", "repos/o/r/pulls/7/merge"])),
        None
    );
    assert_eq!(merge_request_pr(&argv(&["gh", "pr", "list"])), None);
    assert_eq!(
        merge_request_pr(&argv(&["cd", "/x", "&&", "gh", "pr", "merge", "9"])),
        Some(9)
    );
    assert_eq!(merge_argv(&argv(&["pr", "merge"])), Some(None));
    assert_eq!(merge_argv(&argv(&["pr", "ready", "7"])), None);

    // The owner's outcomes: pr_merge, pr_watch (durable grant), and the
    // finalize arm (Arm with no PR) each land their own lane path.
    let request = Request {
        cwd: PathBuf::from("/tmp"),
        pr: Some(7),
        effect: Effect::Merge,
        approved: Some(true),
        auto_merge_source: None,
        require_checks: false,
        covered_head: None,
        decide_only: false,
        authority: None,
        accept_flake: false,
        supplied_verdict: None,
        supplied_counts: None,
        supplied_rerun_recovered: None,
        supplied_optional_unresolved: None,
        supplied_github_blockers: None,
        supplied_dispatch_hold: None,
        supplied_review_hold: None,
        supplied_facts: None,
        supplied_evals_gate: None,
        supplied_unmeasured: None,
    };
    let facts = PrFacts {
        number: 7,
        head_sha: "abc123".into(),
        head_ref: "feature/x".into(),
        base_ref: "main".into(),
        url: "https://github.com/o/r/pull/7".into(),
        body: None,
        state: "OPEN".into(),
        armed: false,
        comments: Some(0),
    };
    record_outcome(
        &request,
        &facts,
        &Outcome::Merged {
            head: "abc123".into(),
            note: None,
            cleanup_failure: None,
            merge_grant: None,
            warnings: Vec::new(),
        },
    );
    let mut armed = request.clone();
    armed.effect = Effect::Arm;
    armed.pr = None;
    armed.authority = Some("durable_grant".into());
    record_outcome(
        &armed,
        &facts,
        &Outcome::Armed {
            head: "abc123".into(),
            merge_grant: None,
            warnings: Vec::new(),
            queued: false,
        },
    );
    let mut finalize = request.clone();
    finalize.effect = Effect::Arm;
    finalize.pr = None;
    record_outcome(
        &finalize,
        &facts,
        &Outcome::Armed {
            head: "abc123".into(),
            merge_grant: None,
            warnings: Vec::new(),
            queued: false,
        },
    );

    // The gh-side requests: the proxy's normalized argv and the hook
    // door, whose zero-exit gate reads both exit-key spellings.
    let cwd = journal.root().to_string_lossy().into_owned();
    record_request(&argv(&["pr", "merge", "7"]), Some(&cwd), "gh_proxy");
    let payload = json!({
        "merge_provenance": {
            "hook": {
                "cwd": cwd,
                "tool_input": {"command": "gh pr merge 8 --squash"},
                "tool_response": {"exit_code": 0}
            }
        }
    });
    assert_eq!(run_hook_door(&payload)["recorded"], true);
    let refused = json!({
        "merge_provenance": {
            "hook": {
                "cwd": "",
                "tool_input": {"command": "gh pr merge 9"},
                "tool_response": {"exitCode": 1}
            }
        }
    });
    assert_eq!(run_hook_door(&refused)["recorded"], false);
    let plain = json!({
        "merge_provenance": {
            "hook": {
                "cwd": "",
                "tool_input": {"command": "gh pr status 9"},
                "tool_response": {"exit_code": 0}
            }
        }
    });
    assert_eq!(run_hook_door(&plain)["recorded"], false);

    let rows = journal.rows();
    let kind = |r: &Value, k: &str| r["data"]["span_kind"] == k;
    let landed: Vec<_> = rows.iter().filter(|r| kind(r, "merge_landed")).collect();
    // Two rows: the project journal's own span and the global-journal
    // mirror (the feed's store; the test target folds both writes into
    // one file, so the count proves the mirror fired).
    assert_eq!(landed.len(), 2, "{rows:?}");
    for row in &landed {
        assert_eq!(row.pointer("/data/path"), Some(&json!("pr_merge")));
        assert_eq!(row.pointer("/data/pr"), Some(&json!(7)));
        assert_eq!(row.pointer("/data/repo"), Some(&json!("o/r")));
        assert_eq!(row.pointer("/data/head"), Some(&json!("abc123")));
    }
    let armed_rows: Vec<_> = rows.iter().filter(|r| kind(r, "merge_armed")).collect();
    assert_eq!(armed_rows.len(), 2, "{rows:?}");
    let paths: Vec<_> = armed_rows
        .iter()
        .map(|r| r["data"]["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"pr_watch"), "{paths:?}");
    assert!(paths.contains(&"finalize"), "{paths:?}");
    let requested: Vec<_> = rows.iter().filter(|r| kind(r, "merge_requested")).collect();
    assert_eq!(requested.len(), 2, "{rows:?}");
    assert_eq!(requested[0]["data"]["path"], "gh_proxy");
    assert_eq!(requested[0]["data"]["pr"], 7);
    assert_eq!(requested[1]["data"]["path"], "hook");
    assert_eq!(requested[1]["data"]["pr"], 8);

    // has_record: a recorded PR reads true, an unrecorded one false.
    assert!(has_record(&journal.journal(), "unknown-repo", 7));
    assert!(has_record(&journal.journal(), "unknown-repo", 8));
    assert!(!has_record(&journal.journal(), "unknown-repo", 9));
    assert!(!has_record(&journal.journal(), "nothing/here", 1));
}
