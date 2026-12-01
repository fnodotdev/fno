use super::*;

/// The expected set comes from the workflow files: push-to-main with no
/// path filter joins it; a path-filtered, tag-only or PR-only one never
/// does. A green token missing one reads pending and names it; a token
/// with every expected workflow passed stays green and lists them.
#[test]
fn green_needs_every_expected_workflow_at_head() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
    write(
        "a.yml",
        "name: guards\non:\n  push:\n    branches: [main]\n",
    );
    write(
        "b.yml",
        "name: rust-ci\non:\n  push:\n    branches: [main]\n  pull_request:\n",
    );
    write("c.yml", "name: CodeQL\non: [push]\n");
    write(
        "d.yml",
        "name: docs\non:\n  push:\n    branches: [main]\n    paths: [docs/**]\n",
    );
    write("e.yml", "name: release\non:\n  push:\n    tags: ['v*']\n");
    write("f.yml", "name: pr-only\non:\n  pull_request:\n");
    let expected = expected_workflows(dir.path());
    assert_eq!(expected, ["CodeQL", "guards", "rust-ci"]);

    let mut token = json!({"verdict": "green", "workflows": ["guards", "rust-ci"]});
    require_expected(&mut token, &expected, &["guards", "rust-ci"]);
    assert_eq!(token.pointer("/verdict"), Some(&json!("pending")));
    assert_eq!(token.pointer("/missing"), Some(&json!(["CodeQL"])));
    let line = main_ci_render(Some(&token));
    assert!(line.contains("no run at head: CodeQL"), "{line}");

    let mut token = json!({"verdict": "green", "workflows": ["CodeQL", "guards", "rust-ci"]});
    require_expected(&mut token, &expected, &["CodeQL", "guards", "rust-ci"]);
    assert_eq!(token.pointer("/verdict"), Some(&json!("green")));
    assert_eq!(
        main_ci_render(Some(&token)),
        "green (CodeQL, guards, rust-ci)"
    );
}

/// The workflow-run rows an `/actions/runs` page carries, in the fields
/// the reducer reads; row order is free.
fn wf_run(name: &str, sha: &str, status: &str, conclusion: &str, created: &str) -> Value {
    wf_run_event(name, sha, status, conclusion, created, "push")
}

/// The same row with an explicit trigger event: push rows set the
/// verdict, anything else (the nightly's `schedule`) never does.
fn wf_run_event(
    name: &str,
    sha: &str,
    status: &str,
    conclusion: &str,
    created: &str,
    event: &str,
) -> Value {
    serde_json::json!({
        "name": name, "head_sha": sha, "status": status,
        "conclusion": conclusion, "created_at": created, "event": event,
    })
}

/// The same row with an explicit `workflow_id`: the stable id a
/// non-push row must match before it can supersede an already-seeded
/// workflow's newest completed run - two different workflow files can
/// share a display `name`, so the id is what tells them apart.
fn wf_run_with_id(
    name: &str,
    sha: &str,
    status: &str,
    conclusion: &str,
    created: &str,
    event: &str,
    workflow_id: u64,
) -> Value {
    let mut run = wf_run_event(name, sha, status, conclusion, created, event);
    run.as_object_mut()
        .expect("wf_run_event builds an object")
        .insert("workflow_id".into(), serde_json::json!(workflow_id));
    run
}

/// The reducer at the tests' fixed clock, 2026-09-30T12:00:00Z, so the
/// stale window's boundary never drifts under a hardcoded date.
fn token_at(head_sha: &str, at_sha: &[Value], on_main: &[Value]) -> Value {
    main_ci_token_from_pages(
        head_sha,
        at_sha,
        on_main,
        chrono::DateTime::parse_from_rfc3339("2026-09-30T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc),
    )
}

/// The filed bug's shape: the branch page led with a stale green from
/// five days before the head while the newer cli-ci run had failed.
/// Row position is never trusted, so the stale-first page still reads
/// red; the position-trusting reader read green here.
#[test]
fn main_ci_reads_red_when_the_branch_page_leads_with_a_stale_green() {
    let on_main = vec![
        wf_run(
            "cli-ci",
            "stale",
            "completed",
            "success",
            "2026-09-23T05:52:00Z",
        ),
        wf_run(
            "guards",
            "stale",
            "completed",
            "success",
            "2026-09-23T05:52:00Z",
        ),
        wf_run(
            "cli-ci",
            "fresh",
            "completed",
            "failure",
            "2026-09-28T07:30:00Z",
        ),
    ];
    assert_eq!(
        token_at("fresh", &[], &on_main),
        serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "fresh"})
    );
}

/// The filed slow-e2e bug: cli-ci's push run at the head was
/// green, then its schedule run at the same sha went red on a job the
/// push event skips (`slow-e2e` runs only on schedule or dispatch). The
/// schedule completion superseded the green and main read red, holding
/// every merge while head push CI was green. A non-push completion
/// replaces only a cancelled push run, so the verdict stays green here.
#[test]
fn a_schedule_failure_of_a_seeded_workflow_never_overwrites_a_push_green() {
    let at_sha = vec![wf_run_with_id(
        "cli-ci",
        "head",
        "completed",
        "success",
        "2026-10-31T08:00:00Z",
        "push",
        42,
    )];
    let on_main = vec![
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        ),
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "failure",
            "2026-10-31T09:21:00Z",
            "schedule",
            42,
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &on_main),
        serde_json::json!({"verdict": "green", "workflows": ["cli-ci"]})
    );
}

/// The evidence contract: a green verdict names every workflow whose
/// completed head run passed, sorted, so a green claim can be checked
/// against the workflows at the head instead of trusted.
#[test]
fn a_green_verdict_names_the_workflows_that_passed() {
    let at_sha = vec![
        wf_run(
            "cli-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:00:00Z",
        ),
        wf_run(
            "rust-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:01:00Z",
        ),
        wf_run(
            "docs-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:02:00Z",
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &[]),
        serde_json::json!({"verdict": "green", "workflows": ["cli-ci", "docs-ci", "rust-ci"]})
    );
}

/// A promoted previous-head red names the head still in flight, so the
/// lead sees main moved to a new commit. The red line keeps its shape.
#[test]
fn a_promoted_pending_line_names_the_head_in_flight() {
    let promoted = serde_json::json!({
        "verdict": "pending", "workflow": "cli-ci", "sha": "a3a0f06c2c",
        "in_flight": "6782f71106",
    });
    assert_eq!(
        main_ci_render(Some(&promoted)),
        "pending (cli-ci at a3a0f06c2c; head 6782f71 in flight)".to_string()
    );
    let red = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
    assert_eq!(main_ci_render(Some(&red)), "red (cli-ci at a1)".to_string());
}

/// The render carries the evidence set on the green line.
#[test]
fn the_green_line_renders_its_workflow_evidence() {
    let line = main_ci_render(Some(&serde_json::json!({
        "verdict": "green",
        "workflows": ["cli-ci", "rust-ci"],
    })));
    assert_eq!(line, "green (cli-ci, rust-ci)");
}

/// The pending-rerun case: cli-ci's newest completed run at the head is
/// a cancel and its newer rerun on the same sha is still queued. The
/// cancel is no verdict on its own and the queued rerun holds the
/// verdict pending besides - never red on the cancelled predecessor.
#[test]
fn a_cancelled_run_with_a_pending_rerun_on_the_same_sha_reads_pending() {
    let at_sha = vec![
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "cancelled",
            "2026-10-18T13:00:00Z",
            "push",
            42,
        ),
        wf_run_with_id(
            "cli-ci",
            "head",
            "queued",
            "",
            "2026-10-18T14:00:00Z",
            "push",
            42,
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &[]),
        serde_json::json!({"verdict": "pending"})
    );
}

/// The filed reverse case (2026-11-10): cli-ci's push run failed at
/// 16:51, its schedule run at the same sha passed at 17:06, and main
/// still read red off the older run. A newer pass answers an older
/// failure of the same workflow at the same sha regardless of trigger.
#[test]
fn a_newer_schedule_pass_answers_a_push_failure_at_the_same_sha() {
    let at_sha = vec![wf_run_with_id(
        "cli-ci",
        "head",
        "completed",
        "failure",
        "2026-10-31T08:00:00Z",
        "push",
        42,
    )];
    let on_main = vec![
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "failure",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        ),
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:15:00Z",
            "schedule",
            42,
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &on_main),
        serde_json::json!({"verdict": "green", "workflows": ["cli-ci"]})
    );
}

/// The timeout specimen 2026-11-11: CodeQL's rust leg died at its own
/// 30-minute job timeout, GitHub stamped the job "cancelled", and the
/// run read cancelled at a head nothing re-tests. A cancelled head run
/// is unmeasured, never red and never green: the verdict reads pending
/// and names the newest settled run as the floor, and the merge gate's
/// accessor reads no red.
#[test]
fn a_cancelled_head_run_is_unmeasured_and_falls_back_to_the_newest_settled() {
    let at_sha = vec![
        wf_run(
            "CodeQL",
            "head",
            "completed",
            "cancelled",
            "2026-09-30T10:30:00Z",
        ),
        wf_run(
            "guards",
            "head",
            "completed",
            "success",
            "2026-09-30T10:31:00Z",
        ),
    ];
    let on_main = vec![wf_run(
        "CodeQL",
        "prev",
        "completed",
        "success",
        "2026-09-30T10:00:00Z",
    )];
    let token = token_at("head", &at_sha, &on_main);
    // The floor is the newest settled run, here the green sibling at the
    // head itself (10:31), not the older sha's green (10:00).
    assert_eq!(
        token,
        serde_json::json!({
            "verdict": "pending",
            "last_settled": {
                "verdict": "green", "workflow": "guards", "sha": "head",
                "created_at": "2026-09-30T10:31:00Z", "age": "1h old",
            },
        })
    );
    assert_eq!(main_ci_red_run(&token), None);
}

/// The guard direction: a non-push cancel is no verdict, so it never
/// answers a push failure. The verdict stays red on the push run.
#[test]
fn a_newer_schedule_cancel_never_answers_a_push_failure() {
    let at_sha = vec![wf_run_with_id(
        "cli-ci",
        "head",
        "completed",
        "failure",
        "2026-10-31T08:00:00Z",
        "push",
        42,
    )];
    let on_main = vec![
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "failure",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        ),
        wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "cancelled",
            "2026-10-31T08:15:00Z",
            "schedule",
            42,
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &on_main),
        serde_json::json!({
            "verdict": "red", "workflow": "cli-ci", "sha": "head"
        })
    );
}

/// The pending specimen: cli-ci failed at 40bde08 (the previous head)
/// and the newer head 6889efa is still running. The verdict is pending
/// and the line names the previous head's red instead of leaving it to
/// archaeology, while the merge gate still reads no red.
#[test]
fn a_red_run_on_the_previous_head_rides_the_pending_line_while_the_head_runs() {
    let at_sha = vec![wf_run_with_id(
        "cli-ci",
        "6889efa",
        "in_progress",
        "",
        "2026-09-30T11:30:00Z",
        "push",
        42,
    )];
    let on_main = vec![
        wf_run_with_id(
            "cli-ci",
            "40bde08",
            "completed",
            "failure",
            "2026-09-30T11:05:00Z",
            "push",
            42,
        ),
        wf_run_with_id(
            "cli-ci",
            "6889efa",
            "in_progress",
            "",
            "2026-09-30T11:30:00Z",
            "push",
            42,
        ),
    ];
    let token = token_at("6889efa", &at_sha, &on_main);
    assert_eq!(
        token,
        serde_json::json!({
            "verdict": "pending", "workflow": "cli-ci", "sha": "40bde08",
            "in_flight": "6889efa",
        })
    );
    assert_eq!(main_ci_red_run(&token), None);
}

/// Promotion moves the NEWEST failure onto the line and leaves the rest
/// to the stale list: the previous head's red is live, the older one is
/// archaeology with its own age line.
#[test]
fn the_pending_line_promotes_the_newest_failure_and_leaves_the_rest_stale() {
    let at_sha = vec![wf_run_with_id(
        "cli-ci",
        "head",
        "queued",
        "",
        "2026-09-30T10:00:00Z",
        "push",
        42,
    )];
    let on_main = vec![
        wf_run_event(
            "release",
            "old1",
            "completed",
            "failure",
            "2026-09-28T08:00:00Z",
            "workflow_dispatch",
        ),
        wf_run_with_id(
            "cli-ci",
            "prev",
            "completed",
            "failure",
            "2026-09-30T08:00:00Z",
            "push",
            42,
        ),
    ];
    assert_eq!(
        token_at("head", &at_sha, &on_main),
        serde_json::json!({
            "verdict": "pending", "workflow": "cli-ci", "sha": "prev",
            "in_flight": "head",
            "stale": [{
                "workflow": "release", "sha": "old1",
                "created_at": "2026-09-28T08:00:00Z",
            }],
        })
    );
}

/// The rendered line names the workflow and sha; a plain verdict is the
/// word alone, legacy string tokens pass through untouched, and a live
/// platform incident rides the explanation beside the verdict. The
/// casualty discrimination feeding the attachment lives here too: only a
/// cancelled, never-started, runnerless job set is a casualty - a
/// started job (manual or timeout cancel), a failure conclusion, and an
/// empty job set are causes.
#[test]
fn main_ci_render_names_the_failed_workflow_and_sha() {
    let red = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
    assert_eq!(main_ci_render(Some(&red)), "red (cli-ci at a1)".to_string());
    assert_eq!(
        main_ci_render(Some(&serde_json::json!({"verdict": "green"}))),
        "green".to_string()
    );
    assert_eq!(
        main_ci_render(Some(&Value::String("green".into()))),
        "green".to_string()
    );
    assert_eq!(main_ci_render(None), "-".to_string());
    let casualty = serde_json::json!({
        "name": "cargo audit", "status": "completed", "conclusion": "cancelled",
        "runner_name": null, "started_at": null, "completed_at": "2026-10-05T19:48:00Z",
    });
    assert!(crate::gh_incident::cancelled_no_runner(&[casualty.clone()]));
    let ran_then_cancelled = serde_json::json!({
        "name": "cli-ci", "status": "completed", "conclusion": "cancelled",
        "runner_name": null, "started_at": "2026-10-05T19:27:00Z",
    });
    assert!(!crate::gh_incident::cancelled_no_runner(&[
        ran_then_cancelled
    ]));
    let test_failure = serde_json::json!({
        "name": "rollup", "status": "completed", "conclusion": "failure",
        "runner_name": null, "started_at": "2026-10-05T19:27:00Z",
    });
    assert!(!crate::gh_incident::cancelled_no_runner(&[test_failure]));
    assert!(!crate::gh_incident::cancelled_no_runner(&[]));
    let incidents = serde_json::json!([
        {"name": "Incident with Actions", "status": "investigating",
         "created_at": "2026-10-05T19:11:58Z", "updated_at": "2026-10-05T21:32:31Z"},
    ]);
    let mut with_incident = red.as_object().unwrap().clone();
    with_incident.insert("platform_incident".into(), incidents.clone());
    assert_eq!(
        main_ci_render(Some(&Value::Object(with_incident))),
        "red (cli-ci at a1) GitHub Actions incident: investigating since 2026-10-05T21:32:31Z"
            .to_string()
    );
    assert_eq!(
        crate::gh_incident::incident_line(&Value::Array(vec![])),
        "GitHub Actions incident: unknown since unknown"
    );
}

/// The merge gate's main-verdict read is the TTL-cached one: a fresh row
/// answers (with the freshness stamp) and no live gh read runs behind it,
/// the red-run shape is read in one accessor, and an expired row is a
/// miss for the row op. The row store rides `FNO_GH_FACTS_DIR` so no
/// test touches a real state root; the variable is process-global but
/// nothing else in this binary reads it.
#[test]
fn the_merge_gates_main_verdict_read_is_ttl_cached() {
    let root = std::env::temp_dir().join(format!("fno-main-ci-cache-{}", std::process::id()));
    std::env::set_var("FNO_GH_FACTS_DIR", &root);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let slug = crate::finalize::slug_from_git_remote(repo).expect("crate lives in a repo");
    let token = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
    assert!(crate::gh_cache::write_row(
        &root,
        "main-ci",
        &slug,
        None,
        &json!({ "token": token })
    ));
    let got = main_ci_reading_cached(repo).unwrap();
    assert_eq!(got["verdict"], json!("red"));
    assert_eq!(got["workflow"], json!("cli-ci"));
    assert_eq!(got["sha"], json!("a1"));
    assert!(crate::gh_cache::write_row(
        &root,
        "main-ci",
        &slug,
        None,
        &json!({ "token": json!("green") })
    ));
    assert_eq!(main_ci_reading_cached(repo).unwrap(), json!("green"));
    assert_eq!(
        main_ci_red_run(&got),
        Some(("cli-ci".to_string(), "a1".to_string()))
    );
    assert_eq!(main_ci_red_run(&Value::String("pending".into())), None);
    let kind_dir = root.join("main-ci");
    let path = std::fs::read_dir(&kind_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut row = serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
    row["ts"] = json!(0.0);
    std::fs::write(&path, row.to_string()).unwrap();
    assert_eq!(
        crate::gh_cache::read_row(
            &root,
            "main-ci",
            &slug,
            None,
            Some(60),
            crate::gh_cache::now_secs()
        )["row"],
        Value::Null
    );
    std::env::remove_var("FNO_GH_FACTS_DIR");
    std::fs::remove_dir_all(&root).ok();
}

/// `pr status main` reads every workflow at the head sha. The filed
/// trap: a newest-run probe returned a passing sibling and stayed
/// silent while rust-ci was red. A queued sibling with no check run
/// yet holds the verdict pending, never green. A failed read exits 4.
#[test]
fn status_main_reads_red_when_one_workflow_fails_beside_green_ones() {
    let mut runs = vec![wf_run(
        "rust-ci",
        "h",
        "completed",
        "failure",
        "2026-09-30T10:00:00Z",
    )];
    for name in ["cli-ci", "guards", "internal-refs", "stacked-base-guard"] {
        runs.push(wf_run(
            name,
            "h",
            "completed",
            "success",
            "2026-09-30T10:05:00Z",
        ));
    }
    let (receipt, code) = status_main_receipt(Ok(token_at("h", &runs, &[])));
    assert_eq!((receipt["verdict"].as_str(), code), (Some("red"), 1));
    assert_eq!(receipt["main_ci"], "red (rust-ci at h)");

    runs[0] = wf_run("rust-ci", "h", "queued", "", "2026-09-30T10:00:00Z");
    let (receipt, code) = status_main_receipt(Ok(token_at("h", &runs, &[])));
    assert_eq!((receipt["verdict"].as_str(), code), (Some("pending"), 2));

    let (receipt, code) = status_main_receipt(Err("gh api failed".into()));
    assert_eq!((receipt["verdict"].as_str(), code), (Some("error"), 4));
}
