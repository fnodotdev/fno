use super::*;
use serde_json::json;
use std::io::Write;

#[test]
fn scan_pr_and_branch_nodes_bind_the_node_a_pr_or_branch_names() {
    let entries = vec![
        json!({"id": "x-a", "pr_number": 4061, "pr_url": "https://github.com/fnodotdev/fno/pull/4061",
                   "additional_prs": [4107, {"url": "https://github.com/fnodotdev/fno/pull/4101"}]}),
        json!({"id": "x-b", "pr_number": 4170, "pr_url": "https://github.com/bllshttng/fno/pull/4170"}),
        json!({"id": "x-c", "pr_number": 4107, "pr_url": "https://github.com/other/repo/pull/4107"}),
    ];
    let aliases = BTreeMap::from([("bllshttng/fno".to_string(), "fnodotdev/fno".to_string())]);
    let slug = Some("fnodotdev/fno");
    assert_eq!(scan_pr_nodes(&entries, 4107, slug, &aliases), ["x-a"]);
    assert_eq!(scan_pr_nodes(&entries, 4101, slug, &aliases), ["x-a"]);
    assert_eq!(scan_pr_nodes(&entries, 4170, slug, &aliases), ["x-b"]);
    assert!(scan_pr_nodes(&entries, 4170, slug, &BTreeMap::new()).is_empty());

    let branch_entries = vec![
        json!({"id": "x-aaaa", "status": "done"}),
        json!({"id": "x-bbbb", "pr_number": 4100}),
    ];
    assert_eq!(
        scan_branch_nodes(&branch_entries, "feature/x-aaaa-reap-rows"),
        ["x-aaaa"]
    );
    assert!(scan_branch_nodes(&branch_entries, "feature/x-cccc-gone").is_empty());
    assert!(scan_branch_nodes(&branch_entries, "main").is_empty());
}

fn stamps() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// The home root sits one level below its own parent, so the tick
/// journal's global mirror lands inside this test's temp tree too.
fn temp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-merge-reap-{tag}-{}-{}",
        std::process::id(),
        stamps()
    ));
    let home_dir = p.join("home");
    std::fs::create_dir_all(&home_dir).unwrap();
    AgentsHome::at(&home_dir)
}

fn request_line(ts: &str, id: &str, merged_at: Option<&str>, nodes: Value) -> String {
    let mut data = json!({
        "request_id": id,
        "repo": "/repo",
        "pr": 42,
        "branch": "feature/x",
        "worktree": "/repo/wt",
        "node_ids": nodes,
    });
    if let Some(at) = merged_at {
        data["merged_at"] = json!(at);
    }
    json!({
        "ts": ts,
        "type": "merge_cleanup_requested",
        "source": "python",
        "data": data,
    })
    .to_string()
}

fn write_events(home: &AgentsHome, lines: &[String]) {
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(home.events_jsonl(), lines.join("\n") + "\n").unwrap();
}

/// A stamp `minutes` before now, RFC3339 seconds. The production scan
/// reads a windowed tail (twice the expiry window behind now), so a
/// fixture minted from a fixed past date would never answer a scan;
/// every envelope in these fixtures is minted relative to the clock.
fn minutes_ago(minutes: i64) -> String {
    chrono::Utc::now()
        .checked_sub_signed(chrono::Duration::minutes(minutes))
        .expect("a stamp 60 days back is representable")
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[test]
fn fold_rows() {
    let home = temp_home("fold");
    write_events(
        &home,
        &[request_line(
            &minutes_ago(180),
            "merge-cleanup-1",
            None,
            json!(["x-1"]),
        )],
    );
    assert_eq!(pending_merge_cleanup_requests(&home, "/repo").len(), 1);
    assert!(merge_cleanup_requested(&home, "/repo"));

    let completed = json!({
        "ts": minutes_ago(120),
        "type": "merge_cleanup_completed",
        "source": "daemon",
        "data": {"request_id": "merge-cleanup-1", "repo": "/repo", "pr": 42, "reclaimed_bytes": 12}
    });
    std::fs::OpenOptions::new()
        .append(true)
        .open(home.events_jsonl())
        .unwrap()
        .write_all(format!("{}\n", completed).as_bytes())
        .unwrap();
    assert!(pending_merge_cleanup_requests(&home, "/repo").is_empty());
    assert!(!merge_cleanup_requested(&home, "/repo"));
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    let home = temp_home("expired");
    write_events(
        &home,
        &[request_line(
            &minutes_ago(180),
            "merge-cleanup-1",
            None,
            json!(["x-1"]),
        )],
    );
    let expired = json!({
        "ts": minutes_ago(60),
        "type": "merge_cleanup_expired",
        "source": "daemon",
        "data": {"request_id": "merge-cleanup-1", "repo": "/repo", "pr": 42, "reason": "expired"}
    });
    std::fs::OpenOptions::new()
        .append(true)
        .open(home.events_jsonl())
        .unwrap()
        .write_all(format!("{}\n", expired).as_bytes())
        .unwrap();
    assert!(pending_merge_cleanup_requests(&home, "/repo").is_empty());
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC2-HP: a request that rotated into the .1 generation stays pending,
    // and a tombstone in the active file still settles it.
    let home = temp_home("rotation-span");
    let rotated = std::path::PathBuf::from(format!("{}.1", home.events_jsonl().display()));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(
        &rotated,
        request_line(&minutes_ago(180), "merge-cleanup-1", None, json!(["x-1"])) + "\n",
    )
    .unwrap();
    write_events(
        &home,
        &[request_line(
            &minutes_ago(120),
            "merge-cleanup-2",
            None,
            json!(["x-2"]),
        )],
    );
    // Production rotation ingests a generation before the rename, so the
    // store already holds the rotated row when the reader runs.
    crate::event_store::sync(&home.events_jsonl()).unwrap();
    let ids: Vec<String> = pending_merge_cleanup_requests_all(&home)
        .into_iter()
        .map(|r| r.request_id)
        .collect();
    assert!(ids.contains(&"merge-cleanup-1".to_string()), "{ids:?}");
    assert!(ids.contains(&"merge-cleanup-2".to_string()), "{ids:?}");

    let completed = json!({
        "ts": minutes_ago(60),
        "type": "merge_cleanup_completed",
        "source": "daemon",
        "data": {"request_id": "merge-cleanup-1", "repo": "/repo", "pr": 42, "reclaimed_bytes": 0}
    });
    std::fs::OpenOptions::new()
        .append(true)
        .open(home.events_jsonl())
        .unwrap()
        .write_all(format!("{}\n", completed).as_bytes())
        .unwrap();
    let ids: Vec<String> = pending_merge_cleanup_requests_all(&home)
        .into_iter()
        .map(|r| r.request_id)
        .collect();
    assert_eq!(ids, vec!["merge-cleanup-2".to_string()]);
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC3-HP: a request and its completion committed to the store only.
    let home = temp_home("store-committed");
    std::fs::create_dir_all(home.root()).unwrap();
    let requested = request_line(&minutes_ago(180), "store-req-1", None, json!(["x-1"]));
    crate::event_store::append_envelope(&home.events_jsonl(), &requested, None).unwrap();
    assert_eq!(
        pending_merge_cleanup_requests(&home, "/repo").len(),
        1,
        "the request alone is pending"
    );
    let completed = json!({
        "ts": minutes_ago(60),
        "type": "merge_cleanup_completed",
        "source": "daemon",
        "data": {"request_id": "store-req-1", "repo": "/repo", "pr": 42, "reclaimed_bytes": 0}
    })
    .to_string();
    crate::event_store::append_envelope(&home.events_jsonl(), &completed, None).unwrap();
    assert!(
        pending_merge_cleanup_requests(&home, "/repo").is_empty(),
        "the store-only tombstone settles the store-only request"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC2-FOLD: the merge mint (worktree set, empty ids, earlier merged_at)
    // and the ritual mint (worktree null, ids named) share one request id;
    // the fold keeps the union, the first non-empty worktree and the
    // earliest merged_at, instead of the last envelope winning.
    let home = temp_home("fold-dup");
    // One stamp: two clock reads can straddle a second and differ by one.
    let earliest = minutes_ago(120);
    let merge_mint = json!({
        "ts": earliest,
        "type": "merge_cleanup_requested",
        "source": "python",
        "data": {
            "request_id": "merge-cleanup-1",
            "repo": "/repo",
            "pr": 42,
            "branch": "feature/x",
            "worktree": "/repo/wt",
            "node_ids": [],
            "merged_at": earliest,
        }
    })
    .to_string();
    let ritual_mint = json!({
        "ts": minutes_ago(115),
        "type": "merge_cleanup_requested",
        "source": "python",
        "data": {
            "request_id": "merge-cleanup-1",
            "repo": "/repo",
            "pr": 42,
            "branch": "feature/x",
            "worktree": null,
            "node_ids": ["x-1"],
            "merged_at": minutes_ago(115),
        }
    })
    .to_string();
    write_events(&home, &[merge_mint, ritual_mint]);
    let pending = pending_merge_cleanup_requests_all(&home);
    assert_eq!(pending.len(), 1);
    let request = &pending[0];
    assert_eq!(request.worktree.as_deref(), Some("/repo/wt"));
    assert_eq!(request.node_ids, vec!["x-1".to_string()]);
    assert_eq!(
        request.merged_at,
        crate::tick_ledger::parse_rfc3339_unix(&earliest).map(|v| v as i64)
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC2-ROOTS: a repo whose only request rotated into .1 stays in the
    // reaper's roots (its worktree sweep keeps the apply gate).
    let home = temp_home("roots");
    let repo_dir = home.root().parent().unwrap().join("repo-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let line = json!({
        "ts": minutes_ago(180),
        "type": "merge_cleanup_requested",
        "source": "python",
        "data": {
            "request_id": "merge-cleanup-1",
            "repo": repo_dir.display().to_string(),
            "pr": 42,
            "branch": "feature/x",
            "node_ids": ["x-1"],
        }
    })
    .to_string();
    let rotated = std::path::PathBuf::from(format!("{}.1", home.events_jsonl().display()));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(&rotated, line + "\n").unwrap();
    // Production rotation ingests a generation before the rename.
    crate::event_store::sync(&home.events_jsonl()).unwrap();
    assert!(merge_cleanup_request_repos(&home).contains(&repo_dir.display().to_string()));
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();
}

#[test]
fn hold_rows() {
    // AC3-HP: an unrecorded merge_status is not a contradiction; a done
    // node passes the doneness read and the request settles.
    let home = temp_home("null-merge-status");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    write_registry(&home, &[]);
    let mut states = HashMap::new();
    states.insert("x-1".to_string(), ("done".to_string(), None, 0));
    states.insert(
        "x-2".to_string(),
        ("done".to_string(), Some("merged".to_string()), 0),
    );
    let mut request = settled_request("/repo/wt");
    request.worktree = None;
    request.node_ids = vec!["x-1".to_string(), "x-2".to_string()];
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        Some(&states),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 0);
    assert!(
        !held,
        "no recorded merge_status passes the doneness re-read"
    );
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(
        events.contains("\"type\":\"merge_cleanup_completed\""),
        "the request must settle: {events}"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC3-ERR: a done node whose merge_status is recorded and not
    // `merged` holds naming merge-status:<value>:<id>, not node-open.
    let home = temp_home("merge-status-hold");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    write_registry(&home, &[]);
    let mut states = HashMap::new();
    states.insert(
        "x-1".to_string(),
        ("done".to_string(), Some("open".to_string()), 0),
    );
    let mut request = settled_request("/repo/wt");
    request.worktree = None;
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        Some(&states),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 0);
    assert!(held, "a recorded non-merged status holds the request");
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(
        events.contains("merge-status:open:x-1"),
        "the hold must name the recorded merge_status: {events}"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // The doneness gate honors the same keep as the retire sweep: a
    // done+merged node whose additional_prs record one still open holds
    // the request under additional-pr-open:<node>; no row, no tree.
    let home = temp_home("additional-pr-open");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    write_registry(&home, &[]);
    let mut states = HashMap::new();
    states.insert(
        "x-1".to_string(),
        ("done".to_string(), Some("merged".to_string()), 1),
    );
    let mut request = settled_request("/repo/wt");
    request.worktree = None;
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        Some(&states),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 0);
    assert!(held, "an open additional PR holds the request");
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(
        events.contains("additional-pr-open:x-1"),
        "the hold must name the open additional PR: {events}"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // A second repository in the tree holds it, tracked or not, and so does a
    // git that gives no answer. Ordinary files and an ignored copy do not.
    use crate::git_test_helpers::{git_init, git_run};
    let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    for (case, inner, tracked, hold) in [
        ("listed", "inner", true, Some("tree-held:nested-repo")),
        ("untracked", "inner", false, Some("tree-held:nested-repo")),
        ("ignored", "build/inner", false, None),
        ("no-git", "", false, Some("tree-held:git-unreadable")),
    ] {
        let home = temp_home(&format!("second-repo-{case}"));
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        write_registry(&home, &[]);
        let tree = home.root().parent().unwrap().join("tree");
        std::fs::create_dir_all(tree.join("work")).unwrap();
        std::fs::write(tree.join("work/new.txt"), "x").unwrap();
        std::fs::write(tree.join(".gitignore"), "/build/\n").unwrap();
        if case == "no-git" {
            std::fs::write(tree.join(".git"), "gitdir: gone\n").unwrap();
        } else {
            let repo = tree.join(inner);
            std::fs::create_dir_all(&repo).unwrap();
            assert!(git_init(&tree) && git_init(&repo));
            let commit = ["commit", "-q", "--allow-empty", "-m", "inner"];
            let made = git_run(&[&id[..], &commit].concat(), &repo).unwrap();
            assert!(made.status.success());
            if tracked {
                assert!(git_run(&["add", inner], &tree).unwrap().status.success());
            }
        }
        let taken = std::cell::Cell::new(false);
        let seams = RequestSeams {
            transcripts: &|_| None,
            finished: &|_entry| true,
            stop: &|_entry| Ok("abc123".to_string()),
            surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
            mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
            take_tree: &|_wt, _root| {
                taken.set(true);
                true
            },
            tree_busy: &|_wt| Ok(false),
            second_repo: &holds_second_repo,
        };
        let (_, held) = run_request(
            &home,
            &emitter,
            &settled_request(tree.to_str().unwrap()),
            "/repo",
            merged_states().as_ref(),
            None,
            1_000_000,
            &seams,
            None,
        );
        assert_eq!(
            (held, taken.get()),
            (hold.is_some(), hold.is_none()),
            "{case}"
        );
        let events = crate::events::committed_journal_text(&home.events_jsonl());
        assert!(
            events.contains(hold.unwrap_or("worktree_removed")),
            "{case}: {events}"
        );
        std::fs::remove_dir_all(home.root().parent().unwrap()).ok();
    }

    let home = temp_home("grace-anchor");
    // The request was WRITTEN 30 minutes ago, but merged_at is 12 minutes
    // old: the clock that matters is the merge's. The pins read the same
    // strings back through the parser instead of fixed epochs.
    let written = minutes_ago(30);
    let merged = minutes_ago(12);
    write_events(
        &home,
        &[request_line(
            &written,
            "merge-cleanup-1",
            Some(&merged),
            json!(["x-1"]),
        )],
    );
    let request = &pending_merge_cleanup_requests(&home, "/repo")[0];
    assert_eq!(
        request.merged_at,
        crate::tick_ledger::parse_rfc3339_unix(&merged).map(|v| v as i64)
    );
    assert_eq!(
        request.ts_unix,
        crate::tick_ledger::parse_rfc3339_unix(&written).expect("fixture stamp parses") as i64
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // AC2-WINDOW: the scan floor hides a request minted past twice the
    // expiry window behind now. It answers no scan and its repo stays
    // out of the reaper's roots. The envelope is committed to the store,
    // where the floor applies: a raw journal with no store reads through
    // the family fallback, which ignores the window by contract (the
    // degrade is never shorter than the store's answer). The helper's
    // envelope names one repo, so this home holds only the dead request;
    // the homes above already prove a fresh one answers.
    let home = temp_home("scan-window");
    std::fs::create_dir_all(home.root()).unwrap();
    crate::event_store::append_envelope(
        &home.events_jsonl(),
        &request_line(
            &minutes_ago(72 * 60),
            "merge-cleanup-dead",
            None,
            json!(["x-2"]),
        ),
        None,
    )
    .unwrap();
    assert!(pending_merge_cleanup_requests_all(&home).is_empty());
    assert!(merge_cleanup_request_repos(&home).is_empty());
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();
}

/// An expiry names the reason of its last hold, so a
/// benign expiry (a branch with no worktree) stops reading like one that
/// stranded a real tree.

/// The same expiry against a PRE-WIDENING stamp file (a bare timestamp,
/// no reason) reads `last_hold: "none"`: old stamp files still parse and
/// an unknown hold never masquerades as a named one.

/// A registry with one claude candidate row (plus, optionally, one
/// teamed row the reaper must name and keep).
fn write_registry(home: &AgentsHome, entries: &[Value]) {
    std::fs::create_dir_all(home.root()).unwrap();
    let registry = json!({"schema_version": 10, "agents": entries});
    std::fs::write(
        home.registry_json(),
        serde_json::to_string(&registry).unwrap(),
    )
    .unwrap();
}

fn claude_row(name: &str, teamed: bool) -> Value {
    let mut row = json!({
        "name": name,
        "cwd": "/repo/wt",
        "status": "exited",
        "created_at": "2026-09-06T00:00:00Z",
        "harness": "claude",
        "harness_session_id": format!("sess-{name}"),
        "short_id": "abc123",
        "origin": "spawn",
    });
    if teamed {
        row["role_level"] = json!(1);
    }
    row
}

fn merged_states() -> Option<HashMap<String, (String, Option<String>, usize)>> {
    let mut states = HashMap::new();
    states.insert(
        "x-1".to_string(),
        ("done".to_string(), Some("merged".to_string()), 0),
    );
    Some(states)
}

fn settled_request(worktree: &str) -> MergeCleanupRequest {
    MergeCleanupRequest {
        request_id: "merge-cleanup-1".to_string(),
        repo: "/repo".to_string(),
        pr: 42,
        branch: Some("feature/x".to_string()),
        worktree: Some(worktree.to_string()),
        node_ids: vec!["x-1".to_string()],
        candidate_row_names: Vec::new(),
        merged_at: None,
        ts_unix: 0,
        session_id: None,
        harness: None,
    }
}

#[test]
fn pass_rows() {
    // The operator's naming convention mints t-, bp-, lead- and target-
    // rows; the join must read all four from the node hex. The cwd leg
    // stays out of the way: no row's cwd matches the request worktree.
    let home = temp_home("prefixes");
    write_registry(
        &home,
        &[
            claude_row("t-aaaa-idle-glm", false),
            claude_row("bp-aaaa-arm-timeout", false),
            claude_row("lead-aaaa", false),
            claude_row("target-x-aaaa-worker", false),
            // Another node's worker: never a candidate.
            claude_row("t-docs-3prs-glm", false),
        ],
    );
    let mut request = settled_request("/elsewhere");
    request.node_ids = vec!["x-aaaa".to_string()];
    let rows = merge_cleanup_rows(&home, &request);
    let names: Vec<String> = rows.iter().map(|e| e.name.clone()).collect();
    for expected in [
        "t-aaaa-idle-glm",
        "bp-aaaa-arm-timeout",
        "lead-aaaa",
        "target-x-aaaa-worker",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "the merge trigger must match {expected}: {names:?}"
        );
    }
    assert!(
        !names.iter().any(|n| n == "t-docs-3prs-glm"),
        "another node's row is not a candidate: {names:?}"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // The outcome test the node demands: the registry delta itself, with
    // the untouched row as the positive control in the SAME read.
    let home = temp_home("outcome");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let mut busy = claude_row("t-ffff-busy-glm", false);
    busy["short_id"] = json!("fff001");
    write_registry(&home, &[claude_row("t-aaaa-idle-glm", false), busy]);
    let mut states = HashMap::new();
    states.insert(
        "x-aaaa".to_string(),
        ("done".to_string(), Some("merged".to_string()), 0),
    );
    states.insert("x-ffff".to_string(), ("in_progress".to_string(), None, 0));
    let mut request = settled_request("/no-such-worktree");
    request.node_ids = vec!["x-aaaa".to_string()];
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let before = state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .len();
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        Some(&states),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 1, "one row removed");
    assert!(!held, "the request completed");
    let after = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(
        after.entries.len(),
        before - 1,
        "the count dropped by exactly one"
    );
    assert!(
        !after.entries.iter().any(|e| e.name == "t-aaaa-idle-glm"),
        "the finished row is gone BY NAME"
    );
    assert!(
        after.entries.iter().any(|e| e.name == "t-ffff-busy-glm"),
        "the positive control is still present BY NAME"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // The killed hypothesis, as a test: a request holding on an open
    // node never gates a sibling request's removal in the same pass.
    let home = temp_home("independence");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let mut open_row = claude_row("t-cccc-open-glm", false);
    open_row["short_id"] = json!("cccc01");
    write_registry(&home, &[open_row, claude_row("t-aaaa-idle-glm", false)]);
    let mut states = HashMap::new();
    states.insert(
        "x-aaaa".to_string(),
        ("done".to_string(), Some("merged".to_string()), 0),
    );
    states.insert("x-cccc".to_string(), ("in_progress".to_string(), None, 0));
    let mut holding = settled_request("/no-such-worktree");
    holding.node_ids = vec!["x-cccc".to_string()];
    let mut clean = settled_request("/no-such-worktree");
    clean.node_ids = vec!["x-aaaa".to_string()];
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted_a, held_a) = run_request(
        &home,
        &emitter,
        &holding,
        "/repo",
        Some(&states),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted_a, 0, "the holding request removes nothing");
    assert!(held_a, "the open node holds its own request");
    let (acted_b, held_b) = run_request(
        &home,
        &emitter,
        &clean,
        "/repo",
        Some(&states),
        None,
        1_000_001,
        &seams,
        None,
    );
    assert_eq!(
        acted_b, 1,
        "the clean request removes its row in the same pass"
    );
    assert!(!held_b, "the clean request completes");
    let after = state::load_registry(&home.registry_json()).unwrap();
    assert!(
        after.entries.iter().any(|e| e.name == "t-cccc-open-glm"),
        "the holding request's row is untouched"
    );
    assert!(
        !after.entries.iter().any(|e| e.name == "t-aaaa-idle-glm"),
        "the clean request's row is gone"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // Change 2's arm: a worker that wrote moments ago with no terminal
    // roster state stays, the stop is never attempted, and the request
    // holds instead of completing.
    let home = temp_home("writing");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    write_registry(&home, &[claude_row("t-1-writing-glm", false)]);
    let states = merged_states();
    let request = settled_request("/no-such-worktree");
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let stop_calls = std::rc::Rc::clone(&calls);
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| false,
        stop: &|_entry| {
            stop_calls.borrow_mut().push("stop".to_string());
            Ok("abc123".to_string())
        },
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        states.as_ref(),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 0, "nothing removed");
    assert!(held, "the request holds for the writing worker");
    let after = state::load_registry(&home.registry_json()).unwrap();
    assert!(
        after.entries.iter().any(|e| e.name == "t-1-writing-glm"),
        "the writing worker's row stays"
    );
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(
        !events.contains("merge_cleanup_completed"),
        "no completion tombstones a held request: {events}"
    );
    assert!(
        events.contains("still_writing"),
        "the hold names the kept row: {events}"
    );
    assert!(
        calls.borrow().is_empty(),
        "the stop is never attempted on a writing worker"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();

    // Change 3's honest arm: a request whose join finds no row completes
    // with the positive marker, not an ambiguous empty list.
    let home = temp_home("none-present");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    write_registry(&home, &[]);
    let request = settled_request("/no-such-worktree");
    let seams = RequestSeams {
        transcripts: &|_| None,
        finished: &|_entry| true,
        stop: &|_entry| Ok("abc123".to_string()),
        surface_removal: &|_entry| crate::daemon::CascadeOutcome::Removed,
        mux_member: &|_entry| crate::daemon::CascadeOutcome::NotApplicable,
        take_tree: &|_wt, _root| true,
        tree_busy: &|_wt| Ok(false),
        second_repo: &|_wt| Ok(false),
    };
    let (acted, held) = run_request(
        &home,
        &emitter,
        &request,
        "/repo",
        merged_states().as_ref(),
        None,
        1_000_000,
        &seams,
        None,
    );
    assert_eq!(acted, 0);
    assert!(!held);
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(
        events.contains("\"rows\":\"none-present\""),
        "the completion names the zero honestly: {events}"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();
}

// -- the mint (ported fno.agents.events helpers) ------------------------
