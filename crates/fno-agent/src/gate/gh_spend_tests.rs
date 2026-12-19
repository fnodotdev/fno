use super::*;

#[test]
fn spend_report_aggregates_a_journal_and_survives_an_empty_one() {
    // AC2-HP: three core rows from one caller, one conditional row from
    // another, one row 2h old - hours 1 drops the old row and ranks
    // by core.
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("github-request-spend.jsonl");
    let now = 1_760_000_000_000i64;
    let row = |ts_ms: i64, caller: &str, bucket: &str, cond: bool, verdict: &str| {
        json!({
            "ts_ms": ts_ms,
            "caller": caller,
            "shape": "api repos/{repo}/pulls/N",
            "bucket": bucket,
            "conditional": cond,
            "points": 1,
            "verdict": verdict,
            "cause": Value::Null,
        })
        .to_string()
    };
    let old_ts = now - 2 * 3_600_000;
    std::fs::write(
        &journal,
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            row(now - 1000, "fno do pr info", "core", false, "admitted"),
            row(now - 2000, "fno do pr info", "core", false, "admitted"),
            row(now - 3000, "fno do pr info", "core", false, "admitted"),
            row(
                now - 4000,
                "authorized-merge status-wait review",
                "core",
                true,
                "admitted"
            ),
            row(old_ts, "fno do pr info", "core", false, "admitted"),
        ),
    )
    .unwrap();

    let report = spend_report_at(&journal, now, 1, None);
    assert_eq!(report["rows"], 4, "the 2h-old row is excluded");
    assert_eq!(report["admitted"]["core"], 3);
    assert_eq!(report["admitted"]["core_conditional"], 1);
    let callers = report["by_caller"].as_array().unwrap();
    assert_eq!(callers[0]["caller"], "fno do pr info");
    assert_eq!(callers[0]["core"], 3);
    assert_eq!(
        report["by_shape"].as_array().unwrap().len(),
        2,
        "conditional and unconditional shapes rank separately"
    );
    assert!(report["blind_spots"].as_str().is_some());

    // AC2-EDGE: no journal file reads as an empty report, not an error.
    let absent = tmp.path().join("absent.jsonl");
    let report = spend_report_at(&absent, now, 1, None);
    assert_eq!(report["rows"], 0);
    assert_eq!(
        report["by_caller"].as_array().unwrap().len(),
        0,
        "empty lists, exit 0"
    );
    assert!(report["github"].is_null(), "no probe, no github key");

    // The github arm: the exempt probe's account-wide `used` minus this
    // journal's window rows (conditional rows subtract too) names the
    // outside spend as a lower bound.
    let report = spend_report_at(
        &journal,
        now,
        1,
        Some(Ok(json!({
            "resources": {
                "core": {"limit": 5000, "used": 400, "remaining": 100, "reset": now / 1000 + 600}
            }
        }))),
    );
    assert_eq!(report["github"]["window_core_admitted"], 3);
    assert_eq!(
        report["github"]["outside_ledger_core_min"], 396,
        "400 used - 3 unconditional - 1 conditional"
    );
}

#[test]
fn one_poller_folds_to_one_label_and_one_shape() {
    // A head_sha query value folds like a route sha, so a per-head
    // runs poller ranks as one shape, not one row per commit.
    let sha = "3e67cecbb23a9628b9b333bfa08d9ce46aac3f45";
    let argv = |p: &str| vec!["api".to_string(), p.to_string()];
    assert_eq!(
        shape(&argv(&format!(
            "repos/o/r/actions/runs?head_sha={sha}&per_page=100"
        ))),
        "api repos/{repo}/actions/runs?head_sha=SHA&per_page=100"
    );

    // A flag value or free text never extends the label, so the
    // poll-class match the core reserve keys on stays exact; a real
    // subcommand word still does.
    let label = |argv: &[&str]| {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        caller_label_from_at(1, &|pid| (pid == 1).then(|| (argv.clone(), 0)))
    };
    let heal = label(&[
        "fno-agent",
        "pr-heal",
        "--all",
        "--apply",
        "/Users/x/code/repo",
    ]);
    assert_eq!(heal, "pr-heal");
    assert!(is_poll_class(&heal));
    let checkin = label(&[
        "fno-agent",
        "lead-checkin",
        "3984 queued; the dead claim respawns",
    ]);
    assert_eq!(checkin, "lead-checkin");
    assert!(is_poll_class(&checkin));
    assert_eq!(
        label(&["fno-agent", "backlog", "reconcile"]),
        "backlog reconcile"
    );

    // The status line's spender read: callers ranked by unconditional
    // core, and the top unconditional core shape beside them.
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("github-request-spend.jsonl");
    let now = 1_760_000_000_000i64;
    let row = |caller: &str, shape: &str, cond: bool| {
        json!({"ts_ms": now - 1000, "caller": caller, "shape": shape, "bucket": "core",
                   "conditional": cond, "points": 1, "verdict": "admitted", "cause": Value::Null})
        .to_string()
    };
    let lines = [
        row("pr-heal", "api repos/{repo}/pulls/N [conditional]", true),
        row("pr-heal", "api repos/{repo}/pulls/N [conditional]", true),
        row(
            "pr-heal",
            "api repos/{repo}/check-runs/N/annotations",
            false,
        ),
        row("do pr", "api repos/{repo}/pulls/N", false),
        row("do pr", "api repos/{repo}/pulls/N", false),
    ];
    std::fs::write(&journal, lines.join("\n") + "\n").unwrap();
    let top = top_spenders(&journal, now, 1);
    assert_eq!(top["callers"].as_array().unwrap().len(), 1);
    assert_eq!(top["callers"][0]["caller"], "do pr");
    assert_eq!(top["top_core_shape"]["shape"], "api repos/{repo}/pulls/N");
}
