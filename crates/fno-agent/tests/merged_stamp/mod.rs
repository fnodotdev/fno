//! The done-node merged-stamp early allow and its fail-open arms.
//!
//! A finished worker must retire its stop-gate fire on the graph store's
//! own stamp; these cases pin the allow, the gates it evaluates first
//! (open findings, shipped work, done probes), and the arms that keep the
//! REST read.

use super::*;

/// The store path the gate reads once the rig has pinned FNO_STATE_DIR at
/// the temp root, so the seed and the finding read land where the gate
/// looks in CI (door pins) and locally alike.
fn stamped_graph_path(cwd: &std::path::Path) -> std::path::PathBuf {
    fno_agent::agents_config::state_dir(cwd)
        .map(|root| fno_agent::state_layout::graph_anchor(&root))
        .unwrap_or_else(|| cwd.join("graph.json"))
}

/// Shared rig for the merged-stamp tests: a manifest bound to `node_id`, a
/// promise transcript, and the node row seeded under a temp state root. The
/// rig pins FNO_STATE_DIR (which outranks FNO_HOME in the store resolution,
/// and which CI's run door also pins) so the seed can never reach the live
/// `~/.fno`. The caller owns both env restores after its fire.
fn stamped_rig(
    node_id: &str,
    session: &str,
    row: serde_json::Value,
) -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path();
    fs::create_dir_all(cwd.join(".fno")).unwrap();
    isolate_settings(cwd);
    let manifest = format!(
        "{}graph_node_id: {node_id}\n",
        new_manifest(session, "2026-06-05T00:00:00Z", true)
    );
    let manifest_path = cwd.join("target-state.md");
    fs::write(&manifest_path, &manifest).unwrap();
    fs::write(cwd.join("transcript.jsonl"), transcript_with_promise()).unwrap();
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    std::env::set_var("FNO_HOME", tmp.path());
    fno_agent::graph_store::seed_rows(&stamped_graph_path(cwd), std::slice::from_ref(&row))
        .unwrap();
    let transcript_path = cwd.join("transcript.jsonl");
    (tmp, manifest_path, transcript_path)
}

/// A done node whose recorded PR reads merged retires the fire on
/// the graph store's own stamp, before the REST read. Under a loaded
/// machine the read is the one thing that can still time out, and each
/// timeout re-blocked a finished worker that never went idle, so its queued
/// mail never landed. The gh mock fails on EVERYTHING including --version:
/// if the gate reaches gh at all, the test fails loudly.
#[test]
fn x0d87_done_node_merged_stamp_allows_without_rest_read() {
    let restore_home = std::env::var_os("FNO_HOME").unwrap_or_default();
    let restore_state = std::env::var_os("FNO_STATE_DIR").unwrap_or_default();
    let (tmp, manifest_path, transcript_path) = stamped_rig(
        "x-stamp",
        "sess-stamp",
        serde_json::json!({
            "id": "x-stamp", "slug": "x-stamp", "title": "n", "type": "feature",
            "status": "done", "priority": "p1",
            "pr_number": 42, "pr_url": "https://github.com/bllshttng/footnote/pull/42",
            "merge_status": "merged"
        }),
    );
    let cwd = tmp.path();

    let gh = make_script(
        tmp.path(),
        "gh",
        r#"echo "unexpected gh invocation: $*" >&2
exit 1"#,
    );
    // The gate's shipping check reads local git state: HEAD equals its push
    // target and the tree is clean.
    let git = make_script(
        tmp.path(),
        "git",
        r#"case "$*" in
  *"@{push}"*) echo sha1111111111111111111111111111111111111111 ;;
  *"rev-parse"*) echo sha1111111111111111111111111111111111111111 ;;
  *"porcelain"*) exit 0 ;;
  *) echo deadbeefdeadbeefdeadbeefdeadbeef00000001 ;;
esac"#,
    );

    let (code, d) = fire(&[
        "loop-check",
        "--state",
        manifest_path.to_str().unwrap(),
        "--transcript",
        transcript_path.to_str().unwrap(),
        "--cwd",
        cwd.to_str().unwrap(),
        "--now",
        "2026-06-05T00:30:00Z",
        &format!("--gh-bin={}", gh.display()),
        &format!("--git-bin={}", git.display()),
    ]);
    // Resolve before the restores: the gate wrote under the rig's state root.
    let events_path = project_events(&cwd);
    std::env::set_var("FNO_HOME", restore_home);
    std::env::set_var("FNO_STATE_DIR", restore_state);

    assert_eq!(code, 0, "exit code must be 0 for allow");
    assert_eq!(
        d.decision, "allow",
        "the merged stamp must retire the fire: {}",
        d.message
    );
    assert_eq!(
        d.termination_reason.as_deref(),
        Some("DonePRGreen"),
        "the early allow carries the same terminal the REST read would produce; got {:?} ({})",
        d.termination_reason,
        d.message
    );
    let events = event_text(&events_path);
    assert!(
        events.contains("retiring the fire without the REST read"),
        "the termination row must name its evidence; events: {events}"
    );
    assert!(
        !events.contains("loop_check_gh_error"),
        "no gh read may run on this path; events: {events}"
    );
}

/// The refusal arm of the stamp: with hosted CI configured, a failed checks
/// read is no evidence of green, so the merged stamp retires the fire as
/// DoneMergedUnsettled, never DonePRGreen.
#[test]
fn unreadable_checks_with_hosted_ci_retire_as_merged_unsettled() {
    let restore_home = std::env::var_os("FNO_HOME").unwrap_or_default();
    let restore_state = std::env::var_os("FNO_STATE_DIR").unwrap_or_default();
    let (tmp, manifest_path, transcript_path) = stamped_rig(
        "x-stamp5",
        "sess-stamp5",
        serde_json::json!({
            "id": "x-stamp5", "slug": "x-stamp5", "title": "n", "type": "feature",
            "status": "done", "priority": "p1",
            "pr_number": 42, "merge_status": "merged"
        }),
    );
    let cwd = tmp.path();
    fs::create_dir_all(cwd.join(".github/workflows")).unwrap();
    fs::write(cwd.join(".github/workflows/ci.yml"), "name: ci\n").unwrap();
    let git = make_script(
        tmp.path(),
        "git",
        r#"case "$*" in
  *"@{push}"*) echo sha1111111111111111111111111111111111111111 ;;
  *"rev-parse"*) echo sha1111111111111111111111111111111111111111 ;;
  *"porcelain"*) exit 0 ;;
  *) echo deadbeefdeadbeefdeadbeefdeadbeef00000001 ;;
esac"#,
    );
    let mock = MockBins::failing_gh();
    let (_, d) = fire(&[
        "loop-check",
        "--state",
        manifest_path.to_str().unwrap(),
        "--transcript",
        transcript_path.to_str().unwrap(),
        "--cwd",
        cwd.to_str().unwrap(),
        "--now",
        "2026-06-05T00:30:00Z",
        &format!("--gh-bin={}", mock.gh.display()),
        &format!("--git-bin={}", git.display()),
    ]);
    std::env::set_var("FNO_HOME", restore_home);
    std::env::set_var("FNO_STATE_DIR", restore_state);

    assert_eq!(d.decision, "allow", "{}", d.message);
    assert_eq!(
        d.termination_reason.as_deref(),
        Some("DoneMergedUnsettled"),
        "unreadable checks must not read as green; got {:?} ({})",
        d.termination_reason,
        d.message
    );
}

/// The early allow must not outrank the shipped-work check: a local commit
/// the push target does not have falls through to the full gate, which on a
/// gh outage blocks exactly as before.
#[test]
fn x0d87_unshipped_local_commit_falls_through() {
    let restore_home = std::env::var_os("FNO_HOME").unwrap_or_default();
    let restore_state = std::env::var_os("FNO_STATE_DIR").unwrap_or_default();
    let (tmp, manifest_path, transcript_path) = stamped_rig(
        "x-stamp4",
        "sess-stamp4",
        serde_json::json!({
            "id": "x-stamp4", "slug": "x-stamp4", "title": "n", "type": "feature",
            "status": "done", "priority": "p1",
            "pr_number": 42, "merge_status": "merged"
        }),
    );
    let cwd = tmp.path();
    let git = make_script(
        tmp.path(),
        "git",
        r#"case "$*" in
  *"@{push}"*) echo sha2222222222222222222222222222222222222222 ;;
  *"rev-parse"*) echo sha1111111111111111111111111111111111111111 ;;
  *"porcelain"*) exit 0 ;;
  *) echo deadbeefdeadbeefdeadbeefdeadbeef00000001 ;;
esac"#,
    );

    let mock = MockBins::failing_gh();
    let (code, d) = fire(&[
        "loop-check",
        "--state",
        manifest_path.to_str().unwrap(),
        "--transcript",
        transcript_path.to_str().unwrap(),
        "--cwd",
        cwd.to_str().unwrap(),
        "--now",
        "2026-06-05T00:30:00Z",
        &format!("--gh-bin={}", mock.gh.display()),
        &format!("--git-bin={}", git.display()),
    ]);
    // Resolve before the restores: the gate wrote under the rig's state root.
    let events_path = project_events(&cwd);
    std::env::set_var("FNO_HOME", restore_home);
    std::env::set_var("FNO_STATE_DIR", restore_state);

    assert_eq!(
        d.decision, "block",
        "unshipped local work must fall through to the full gate: {}",
        d.message
    );
    assert_eq!(code, 0, "a block decision still exits 0");
    let events = event_text(&events_path);
    assert!(
        !events.contains("retiring the fire without the REST read"),
        "no stamp row while local work is unshipped; events: {events}"
    );
}

/// Fail-open: a replacement PR still in flight (an unstamped row above
/// every terminal stamp) holds the early allow, and the fire keeps today's
/// outage behavior.
#[test]
fn x0d87_live_replacement_pr_holds_the_early_allow() {
    let restore_home = std::env::var_os("FNO_HOME").unwrap_or_default();
    let restore_state = std::env::var_os("FNO_STATE_DIR").unwrap_or_default();
    let (tmp, manifest_path, transcript_path) = stamped_rig(
        "x-stamp2",
        "sess-stamp2",
        serde_json::json!({
            "id": "x-stamp2", "slug": "x-stamp2", "title": "n", "type": "feature",
            "status": "done", "priority": "p1",
            "pr_number": 42, "merge_status": "merged",
            "additional_prs": [{"number": 43, "url": "https://github.com/bllshttng/footnote/pull/43"}]
        }),
    );
    let cwd = tmp.path();

    let mock = MockBins::failing_gh();
    let (code, d) = fire(&[
        "loop-check",
        "--state",
        manifest_path.to_str().unwrap(),
        "--transcript",
        transcript_path.to_str().unwrap(),
        "--cwd",
        cwd.to_str().unwrap(),
        "--now",
        "2026-06-05T00:30:00Z",
        &format!("--gh-bin={}", mock.gh.display()),
        &format!("--git-bin={}", mock.git.display()),
    ]);
    // Resolve before the restores: the gate wrote under the rig's state root.
    let events_path = project_events(&cwd);
    std::env::set_var("FNO_HOME", restore_home);
    std::env::set_var("FNO_STATE_DIR", restore_state);

    assert_eq!(code, 0, "a block decision still exits 0");
    assert_eq!(
        d.decision, "block",
        "a live replacement PR must hold the gate: {}",
        d.message
    );
    assert!(
        d.termination_reason.is_none(),
        "no termination while work is in flight"
    );
    let events = event_text(&events_path);
    assert!(
        !events.contains("retiring the fire without the REST read"),
        "no stamp row while a live PR row is open; events: {events}"
    );
}

#[test]
fn deferred_stop_requires_another_author_and_only_closed_prs() {
    let restore_home = std::env::var_os("FNO_HOME").unwrap_or_default();
    let restore_state = std::env::var_os("FNO_STATE_DIR").unwrap_or_default();
    for (author, prs, allow) in [
        (serde_json::json!("lead"), serde_json::json!([]), true),
        (serde_json::json!("remoteless"), serde_json::json!([]), true),
        (serde_json::json!("dirty"), serde_json::json!([]), false),
        (serde_json::json!("unpushed"), serde_json::json!([]), false),
        (
            serde_json::json!("lead"),
            serde_json::json!([{"number":42,"merge_status":"closed"}]),
            true,
        ),
        (
            serde_json::json!("read-closed"),
            serde_json::json!([{"number":42,"url":"https://github.com/acme/widget/pull/42"}]),
            true,
        ),
        (
            serde_json::json!("no-harness"),
            serde_json::json!([]),
            false,
        ),
        (serde_json::json!(null), serde_json::json!([]), false),
        (serde_json::json!(""), serde_json::json!([]), false),
        (serde_json::json!("  "), serde_json::json!([]), false),
        (serde_json::json!(17), serde_json::json!([]), false),
        (serde_json::json!("worker"), serde_json::json!([]), false),
        (
            serde_json::json!("lead"),
            serde_json::json!([{"number":42,"merge_status":"open"}]),
            false,
        ),
        (
            serde_json::json!("lead"),
            serde_json::json!([{"number":42,"merge_status":"merged"}]),
            false,
        ),
        (
            serde_json::json!("lead"),
            serde_json::json!([{"number":42}]),
            false,
        ),
        (serde_json::json!("lead"), serde_json::json!([{}]), false),
        (
            serde_json::json!("lead"),
            serde_json::json!([{"number":42,"merge_status":"closed"},{"number":43,"merge_status":"open","history":true}]),
            false,
        ),
    ] {
        let row = serde_json::json!({
            "id":"x-park", "slug":"x-park", "title":"parked", "type":"bug",
            "status":"deferred", "deferred_at":"2026-06-05T00:00:00Z",
            "deferred_reason":"waiting", "deferred_by":author, "additional_prs":prs
        });
        let (tmp, manifest, transcript) = stamped_rig("x-park", "worker", row);
        if author != "no-harness" {
            let text = fs::read_to_string(&manifest).unwrap().replace(
                "session_id: worker\n",
                "session_id: worker\nharness_session_id: worker\n",
            );
            fs::write(&manifest, text).unwrap();
        }
        let gh = make_script(
            tmp.path(),
            "gh",
            if author == "read-closed" {
                r#"case "$*" in
*search/issues*) echo '{"items":[]}' ;;
*) echo '{"state":"CLOSED","number":42}' ;;
esac"#
            } else {
                "exit 1"
            },
        );
        let git_script = if author == "dirty" {
            r#"case "$*" in
*ls-files*) ;;
*) echo dirty ;;
esac"#
        } else {
            r#"case "$*" in
*porcelain*) ;;
*) echo unpushed ;;
esac"#
        };
        let remoteless_script = r#"case "$*" in
*remote.origin.url*) exit 1 ;;
*porcelain*) ;;
*) echo local-head ;;
esac"#;
        let git = make_script(
            tmp.path(),
            "git",
            if author == "remoteless" {
                remoteless_script
            } else if author == "dirty" || author == "unpushed" {
                git_script
            } else {
                r#"case "$*" in
  *"@{push}"*) exit 1 ;;
  *remote.origin.url*) echo "https://example.test/acme/widget" ;;
  *porcelain*|*rev-list*) ;;
  *) echo deadbeefdeadbeefdeadbeefdeadbeef00000001 ;;
esac"#
            },
        );
        let gh_arg = format!("--gh-bin={}", gh.display());
        let git_arg = format!("--git-bin={}", git.display());
        let args = [
            "loop-check",
            "--state",
            manifest.to_str().unwrap(),
            "--transcript",
            transcript.to_str().unwrap(),
            "--cwd",
            tmp.path().to_str().unwrap(),
            "--now",
            "2026-06-05T00:30:00Z",
            gh_arg.as_str(),
            git_arg.as_str(),
        ];
        let (_, decision) = fire(&args);
        if author == "dirty" {
            assert!(decision.message.contains("open no PR"));
            let mut args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let now_index = args.iter().position(|s| s == "--now").unwrap() + 1;
            for minute in [35, 40, 45, 50] {
                *args.get_mut(now_index).unwrap() = format!("2026-06-05T00:{minute}:00Z");
                let (_, next) = fire(&args.iter().map(String::as_str).collect::<Vec<_>>());
                if minute == 50 {
                    assert_eq!(next.termination_reason.as_deref(), Some("NoProgress"));
                }
            }
        }
        assert_eq!(
            decision.decision == "allow",
            allow,
            "author={author} prs={prs}: {}",
            decision.message
        );
        if allow {
            assert_eq!(decision.termination_reason.as_deref(), Some("DoneAdvisory"));
            assert!(decision.message.contains("deferred by another session"));
        }
    }
    std::env::set_var("FNO_HOME", restore_home);
    std::env::set_var("FNO_STATE_DIR", restore_state);
}
