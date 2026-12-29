//! The open-PR reap guard families: a row whose node still carries an open
//! PR and whose session never recorded a termination is kept with a resume
//! task filed, and a reap that does go through on an open-PR node files the
//! alert naming the PR.

use super::*;

/// The guard, two-row marker: the quiet driver with no termination event
/// survives with `reap-keep` filed and `worker_reap_refused` emitted, while
/// the terminated session on an open-PR node still reaps with `reap-alert`
/// filed. Both nodes carry `pr_number` with no recorded merge, so the
/// recorded-graph PR read answers open for both. The same fixture pins the
/// liveness sweeps' busy read beside the guard it extends: a node
/// the session names, with a recorded `pr_number` and no recorded merge,
/// holds the row; a recorded terminal state (merged, or closed unmerged) or
/// a PR-less node does not, and a headless one-shot row is never held.
#[test]
fn gc_sweep_keeps_the_open_pr_driver_without_a_termination_and_alerts_a_terminated_reap() {
    {
        let mut g = graph_read(&[("sess-hold", "N1", "in_review")], &[]).unwrap();
        g.pr_number.insert("N1".into(), Some(4242));
        let e = RegistryEntry::new(
            Some("sess-hold".into()),
            crate::state::Lineage::unproven("row-has-open-pr"),
        );
        assert!(
            crate::gc_open_pr_guard::row_has_open_pr(&g, &e),
            "a recorded pr_number with no recorded merge holds the row"
        );
        g.pr_state
            .insert("N1".into(), (Some("closed".into()), 0, 0));
        assert!(
            !crate::gc_open_pr_guard::row_has_open_pr(&g, &e),
            "a recorded closed PR is terminal: the row settles"
        );
        g.pr_state
            .insert("N1".into(), (Some("merged".into()), 0, 0));
        assert!(
            !crate::gc_open_pr_guard::row_has_open_pr(&g, &e),
            "a recorded merge releases the row"
        );
        g.pr_state.insert("N1".into(), (None, 0, 0));
        g.pr_number.insert("N1".into(), None);
        assert!(
            !crate::gc_open_pr_guard::row_has_open_pr(&g, &e),
            "a node with no recorded PR never holds"
        );
        let mut headless = RegistryEntry::new(
            Some("sess-hold".into()),
            crate::state::Lineage::unproven("row-has-open-pr"),
        );
        headless.substrate = Some("headless".into());
        assert!(
            !crate::gc_open_pr_guard::row_has_open_pr(&g, &headless),
            "a headless one-shot row is never held, even with an open PR"
        );
    }
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let sandbox = tmp_home("gc-open-pr-guard");
    let spaces = sandbox.root().join("spaces");
    let _spaces = crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", spaces.to_str().unwrap());
    let home = AgentsHome::at(sandbox.root().join("agents"));
    home.ensure_root().unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let keep_repo = home.root().join("keep-repo");
    let alert_repo = home.root().join("alert-repo");
    for repo in [&keep_repo, &alert_repo] {
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        // The termination journal resolves through the repo root, so each
        // fixture repo needs its own .git for the walk to stop here.
        assert!(crate::git_test_helpers::git_init(repo));
    }
    // The commit's graph read is the production resolver over the sandbox
    // state root, so the open-PR record must live there, not only in the
    // staged decision graph.
    stage_graph(
        sandbox.root(),
        json!([
            {
                "id": "x-2b1c", "status": "done", "pr_number": 4242,
                "merge_status": null,
                "sessions": [{"session_id": "keep-harness-uuid", "phase": "execute"}],
            },
            {
                "id": "x-2b1d", "status": "done", "pr_number": 4243,
                "merge_status": null,
                "sessions": [{"session_id": "alert-harness-uuid", "phase": "execute"}],
            },
        ]),
    );
    // The dispatch identity each repo's termination read keys on: the keep
    // repo records none (the guard's Absent case), the alert repo records
    // one below (the Found case).
    for (repo, fno_id, node) in [
        (&keep_repo, "target-run-x-2b1c", "x-2b1c"),
        (&alert_repo, "target-run-x-2b1d", "x-2b1d"),
    ] {
        std::fs::write(
            repo.join(".fno/target-state.md"),
            format!("---\nfno_id: {fno_id}\ninput: {node}\nplan_path: \"\"\n---\n"),
        )
        .unwrap();
    }

    let mut keep = bg_claude_row("target-x-2b1c-guard", "keep0001");
    keep.status = AgentStatus::Exited;
    keep.cwd = keep_repo.to_string_lossy().into_owned();
    keep.exited_at = Some("2020-01-01T00:00:00Z".into());
    keep.log_path = Some(stale_log(&keep_repo));
    keep.harness_session_id = Some("keep-harness-uuid".into());
    let mut alert = bg_claude_row("target-x-2b1d-alert", "alert0003");
    alert.status = AgentStatus::Exited;
    alert.cwd = alert_repo.to_string_lossy().into_owned();
    alert.exited_at = Some("2020-01-01T00:00:00Z".into());
    alert.log_path = Some(stale_log(&alert_repo));
    alert.harness_session_id = Some("alert-harness-uuid".into());
    // A helper row keyed to the open-PR node but with no dispatch name and
    // no target manifest: kept by the guard, never handed a resume task.
    let helper_repo = home.root().join("helper-repo");
    std::fs::create_dir_all(helper_repo.join(".fno")).unwrap();
    assert!(crate::git_test_helpers::git_init(&helper_repo));
    let mut helper = bg_claude_row("wake-abcd1234", "wake0009");
    helper.status = AgentStatus::Exited;
    helper.cwd = helper_repo.to_string_lossy().into_owned();
    helper.exited_at = Some("2020-01-01T00:00:00Z".into());
    helper.log_path = Some(stale_log(&helper_repo));
    helper.harness_session_id = Some("wake-harness-uuid".into());
    helper.node = Some("x-2b1c".into());
    state::update_registry(&home.registry_json(), |r| {
        r.entries.push(keep);
        r.entries.push(alert);
        r.entries.push(helper);
    })
    .unwrap();

    // The alert row recorded its dispatch termination in its repo's journal;
    // the keep row's repo holds none.
    let journal = crate::paths::project_journal(&alert_repo);
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    std::fs::write(
        &journal,
        format!(
            r#"{{"ts":"2026-07-24T00:00:00Z","type":"termination","source":"loop","data":{{"session_id":"target-run-x-2b1d","reason":"DonePRGreen","message":"done"}}}}"#
        ),
    )
    .unwrap();

    let mut graph = graph_read(
        &[
            ("keep-harness-uuid", "x-2b1c", "done"),
            ("alert-harness-uuid", "x-2b1d", "done"),
            ("wake-harness-uuid", "x-2b1c", "done"),
        ],
        &[],
    )
    .unwrap();
    graph.pr_number.insert("x-2b1c".into(), Some(4242));
    graph.pr_number.insert("x-2b1d".into(), Some(4243));

    let summary = staged_sweep(
        &home,
        &emitter,
        0,
        Some(graph),
        &|e| {
            e.log_path
                .as_deref()
                .map(|p| vec![std::path::PathBuf::from(p)])
        },
        &|_| (None, None),
    );

    // The keep row never left the registry, and the refusal is named. The
    // retired ids are short_ids, so the keep row's absence reads keep0001.
    assert!(
        summary.retired.iter().all(|(id, _)| id != "keep0001"),
        "the open-PR driver must be kept: {summary:#?}"
    );
    assert!(
        summary
            .kept_no_receipt
            .iter()
            .any(|(id, reason)| id == "keep0001"
                && reason.contains("open pr 4242 with no termination event")),
        "the guard's keep must be named: {summary:#?}"
    );
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert!(reg.entries.iter().any(|e| e.name == "target-x-2b1c-guard"));

    // The resume task and the mechanical trail exist.
    let store = crate::provider_cap::questions_path(&home);
    let tasks = crate::fleet_task::open_tasks(&store).unwrap();
    let keep_task = tasks
        .iter()
        .find(|t| t.lane == "reap-keep" && t.node == "x-2b1c")
        .expect("reap-keep task filed");
    assert!(keep_task.text.contains("PR 4242"), "{}", keep_task.text);
    assert_eq!(keep_task.run, "fno agent session resume keep-harness-uuid");
    let reaps = read_events(&home);
    assert!(
        reaps.iter().any(|e| e["type"] == "worker_reap_refused"
            && e["data"]["pr"] == 4242
            && e["data"]["node"] == "x-2b1c"),
        "worker_reap_refused emitted: {reaps:?}"
    );

    // The helper row is kept under its own reason, with no resume task and
    // no refused event of its own: it has no dispatch loop to resume.
    assert!(
        summary
            .kept_no_receipt
            .iter()
            .any(|(id, reason)| id == "wake0009" && reason.contains("helper row kept")),
        "the helper row must be kept without a resume: {summary:#?}"
    );
    assert_eq!(
        tasks.iter().filter(|t| t.lane == "reap-keep").count(),
        1,
        "only the driver row files a resume task: {tasks:?}"
    );
    assert!(
        !reaps
            .iter()
            .any(|e| e["type"] == "worker_reap_refused" && e["data"]["name"] == "wake-abcd1234"),
        "the helper row emits no refused event: {reaps:?}"
    );

    // The terminated session still reaps, and the alert names its PR.
    assert!(
        summary.retired.iter().any(|(id, _)| id == "alert0003"),
        "the terminated row must retire: {summary:#?}"
    );
    let alert_task = tasks
        .iter()
        .find(|t| t.lane == "reap-alert" && t.node == "x-2b1d")
        .expect("reap-alert task filed");
    assert!(alert_task.text.contains("PR 4243"), "{}", alert_task.text);
    let reaped = reaps
        .iter()
        .find(|e| e["type"] == "agent_row_reaped" && e["data"]["short_id"] == "alert0003")
        .expect("terminated reap event");
    assert_eq!(reaped["data"]["termination_event"], true);
    std::fs::remove_dir_all(home.root()).ok();
}

/// A worker rebound to a new node is judged by that node. The session's row
/// on the old node ended and the old node reads merged; its open row on the
/// new node drives an open PR. Graph order lists the old node first, the
/// order that once released the row through the old node's recorded merge.
#[test]
fn gc_sweep_keeps_a_rebound_worker_on_its_current_node_open_pr() {
    let sandbox = tmp_home("gc-rebound-worker");
    let home = AgentsHome::at(sandbox.root().join("agents"));
    home.ensure_root().unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let repo = home.root().join("rebound-repo");
    std::fs::create_dir_all(repo.join(".fno")).unwrap();
    assert!(crate::git_test_helpers::git_init(&repo));
    stage_graph(
        sandbox.root(),
        json!([
            {
                "id": "x-0ld1", "status": "in_review", "pr_number": 4300,
                "merge_status": "merged",
                "sessions": [{"session_id": "rebound-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-10-01T01:02:37Z",
                    "ended_at": "2026-10-01T03:35:52Z"}],
            },
            {
                "id": "x-0n01", "status": "in_review", "pr_number": 4301,
                "merge_status": null,
                "sessions": [{"session_id": "rebound-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-10-01T04:02:26Z"}],
            },
        ]),
    );
    let mut row = bg_claude_row("t-x0ld1-fix", "rebd0001");
    row.cwd = repo.to_string_lossy().into_owned();
    // Quiet past the grace but inside the idle hour, so the open-PR keep holds.
    row.log_path = Some(
        quiet_transcript(&repo, "transcript.jsonl", 1800)
            .to_string_lossy()
            .into_owned(),
    );
    row.harness_session_id = Some("rebound-uuid".into());
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();

    let mut graph = gc_sweep::read_graph_entries(&home).expect("staged graph reads");
    graph
        .pr_reads
        .insert((repo.to_string_lossy().into_owned(), 4301), Some(true));
    let summary = staged_sweep(
        &home,
        &emitter,
        0,
        Some(graph),
        &|e| {
            e.log_path
                .as_deref()
                .map(|p| vec![std::path::PathBuf::from(p)])
        },
        &|_| (None, None),
    );

    assert!(
        summary.retired.iter().all(|(id, _)| id != "rebd0001"),
        "the rebound worker must not retire on its old node's merge: {summary:#?}"
    );
    assert!(
        summary
            .kept_open_pr
            .iter()
            .any(|(id, node)| id == "rebd0001" && node.contains("x-0n01")),
        "the keep names the current node: {summary:#?}"
    );
    std::fs::remove_dir_all(home.root()).ok();
}

/// A session keeps while any PR on any node it executed reads open, closed
/// execute rows included; one whose PRs all read settled still retires.
/// Both reaped specimens, each an exited row past its exit stamp: the
/// first node's primary merged while its wave-2 additional PR stays open;
/// the second session's ended execute row sits on a node whose primary is
/// open, beside a later node that is done and merged. On a three-wave node
/// only the last wave's worker holds the open PR.
#[test]
fn gc_sweep_keeps_a_session_while_any_pr_on_any_executed_node_is_open() {
    let sandbox = tmp_home("gc-every-executed-pr");
    let home = AgentsHome::at(sandbox.root().join("agents"));
    home.ensure_root().unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let extra_open = "https://github.com/owner/repo/pull/1776";
    let extra_merged = "https://github.com/owner/repo/pull/4401";
    let docs_pr = "https://github.com/owner/docs/pull/510";
    let wave_pr = "https://github.com/owner/repo/pull/4501";
    stage_graph(
        sandbox.root(),
        json!([
            {
                "id": "x-98f8", "status": "in_review", "pr_number": 539,
                "merge_status": "merged",
                "additional_prs": [{"number": 1776, "url": extra_open, "note": "wave 2"}],
                "sessions": [{"session_id": "extra-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-12-25T00:06:01Z"}],
            },
            {
                "id": "x-f5ae", "status": "done", "pr_number": 1807,
                "merge_status": null,
                "additional_prs": [{"number": 510, "url": docs_pr, "note": "docs"}],
                "sessions": [{"session_id": "ended-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-12-25T09:25:46Z",
                    "ended_at": "2026-12-25T12:56:44Z"}],
            },
            {
                "id": "x-a986", "status": "done", "pr_number": 1816,
                "merge_status": "merged",
                "sessions": [{"session_id": "ended-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-12-25T12:57:00Z",
                    "ended_at": "2026-12-25T14:00:23Z"}],
            },
            {
                "id": "x-w4v3", "status": "in_review", "pr_number": 4500,
                "merge_status": "merged",
                "additional_prs": [{"number": 4501, "url": wave_pr}],
                "sessions": [
                    {"session_id": "wave1-uuid", "phase": "execute", "harness": "claude",
                        "started_at": "2026-11-20T01:00:00Z", "ended_at": "2026-11-20T02:00:00Z"},
                    {"session_id": "wave2-uuid", "phase": "execute", "harness": "claude",
                        "started_at": "2026-11-21T01:00:00Z", "ended_at": "2026-11-21T02:00:00Z"},
                    {"session_id": "wave3-uuid", "phase": "execute", "harness": "claude",
                        "started_at": "2026-11-22T01:00:00Z"},
                ],
            },
            {
                "id": "x-f1n1", "status": "done", "pr_number": 4400,
                "merge_status": "merged",
                "additional_prs": [{"number": 4401, "url": extra_merged}],
                "sessions": [{"session_id": "finished-uuid", "phase": "execute",
                    "harness": "claude", "started_at": "2026-12-25T01:00:00Z",
                    "ended_at": "2026-12-25T02:00:00Z"}],
            },
        ]),
    );
    let mut ended_cwd = String::new();
    for (name, short, sid) in [
        ("t-images-show-inline", "extr0001", "extra-uuid"),
        ("t-mux-hq-view", "endd0002", "ended-uuid"),
        ("t-finished-work", "fini0003", "finished-uuid"),
        ("t-wave-one", "wave0001", "wave1-uuid"),
        ("t-wave-two", "wave0002", "wave2-uuid"),
        ("t-wave-three", "wave0003", "wave3-uuid"),
    ] {
        let repo = home.root().join(short);
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        assert!(crate::git_test_helpers::git_init(&repo));
        let mut row = bg_claude_row(name, short);
        row.status = AgentStatus::Exited;
        row.exited_at = Some("2020-01-01T00:00:00Z".into());
        row.cwd = repo.to_string_lossy().into_owned();
        row.log_path = Some(stale_log(&repo));
        row.harness_session_id = Some(sid.into());
        if sid == "ended-uuid" {
            ended_cwd = row.cwd.clone();
        }
        state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();
    }

    let mut graph = gc_sweep::read_graph_entries(&home).expect("staged graph reads");
    graph.pr_reads.insert((ended_cwd, 1807), Some(true));
    graph.extra_reads.insert(extra_open.to_string(), Some(true));
    graph.extra_reads.insert(docs_pr.to_string(), Some(false));
    graph.extra_reads.insert(wave_pr.to_string(), Some(true));
    graph
        .extra_reads
        .insert(extra_merged.to_string(), Some(false));
    let summary = staged_sweep(
        &home,
        &emitter,
        0,
        Some(graph),
        &|e| {
            e.log_path
                .as_deref()
                .map(|p| vec![std::path::PathBuf::from(p)])
        },
        &|_| (None, None),
    );

    let kept = |id: &str, node: &str| {
        summary
            .kept_open_pr
            .iter()
            .any(|(kid, knode)| kid == id && knode == node)
    };
    assert!(
        kept("extr0001", "x-98f8"),
        "an open additional PR holds after the primary merged: {summary:#?}"
    );
    assert!(
        kept("endd0002", "x-f5ae"),
        "a done second node does not release the first node's open PR: {summary:#?}"
    );
    assert!(
        summary.kept_open_pr.iter().all(|(id, _)| id != "fini0003"),
        "a session whose PRs all read settled is not held: {summary:#?}"
    );
    assert!(
        summary.retired.iter().any(|(id, _)| id == "fini0003"),
        "the finished session still retires: {summary:#?}"
    );
    assert!(
        kept("wave0003", "x-w4v3"),
        "the last wave's worker holds its open PR: {summary:#?}"
    );
    for earlier in ["wave0001", "wave0002"] {
        assert!(
            summary.retired.iter().any(|(id, _)| id == earlier),
            "a finished earlier wave is not held for a later wave's PR: {summary:#?}"
        );
    }
    std::fs::remove_dir_all(home.root()).ok();
}

/// The 27 Dec 02:03Z shape: a finished worker adopted back by its lead,
/// node in review with a null merge_status, one ended execute row, and
/// additional_prs naming the primary again plus a docs PR in another repo.
/// The lead parked the node to wait on the user's answer. A park never
/// lifts the open-PR keep or the unread keep; a parked worker whose PRs
/// all settled still leaves.
#[test]
fn gc_sweep_keeps_a_parked_worker_while_its_pr_reads_open_or_unread() {
    let sandbox = tmp_home("gc-parked-open-pr");
    let home = AgentsHome::at(sandbox.root().join("agents"));
    home.ensure_root().unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let cases = [
        ("x-ea9d", 1801, "park0001", "open-uuid", Some(true)),
        ("x-157f", 1800, "park0002", "unread-uuid", None),
        ("x-m3rg", 1790, "park0003", "merged-uuid", Some(false)),
    ];
    let docs = |pr: u64| format!("https://github.com/owner/docs/pull/{pr}");
    let primary = |pr: u64| format!("https://github.com/owner/repo/pull/{pr}");
    let nodes: Vec<Value> = cases
        .iter()
        .map(|(node, pr, _, sid, _)| {
            json!({
                "id": node, "status": "in_review", "pr_number": pr, "merge_status": null,
                "additional_prs": [
                    {"number": 508, "url": docs(*pr), "note": "docs"},
                    {"number": pr, "url": primary(*pr)},
                ],
                "sessions": [{"session_id": sid, "phase": "execute", "harness": "claude",
                    "started_at": "2026-12-25T09:06:12Z", "ended_at": "2026-12-25T12:04:06Z"}],
            })
        })
        .collect();
    stage_graph(sandbox.root(), Value::Array(nodes));
    let mut cwds = Vec::new();
    for (node, _, short, sid, _) in cases {
        let repo = home.root().join(short);
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        assert!(crate::git_test_helpers::git_init(&repo));
        let mut row = bg_claude_row(&format!("app-{node}"), short);
        row.created_at = "2026-12-27T01:53:30Z".into();
        row.cwd = repo.to_string_lossy().into_owned();
        row.log_path = Some(stale_log(&repo));
        row.harness_session_id = Some(sid.into());
        cwds.push(row.cwd.clone());
        state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();
    }

    let mut graph = gc_sweep::read_graph_entries(&home).expect("staged graph reads");
    let mut rulings = Vec::new();
    for ((node, pr, _, _, read), cwd) in cases.iter().zip(cwds) {
        graph.pr_reads.insert((cwd, *pr), *read);
        graph.extra_reads.insert(docs(*pr), Some(false));
        graph.extra_reads.insert(primary(*pr), *read);
        rulings.push(json!({
            "subject": node, "ts": "2026-12-25T17:33:58Z", "decision_id": format!("D-{node}"),
            "decision": "Park: the work is finished and the worker waits for the user's answer",
        }));
    }
    graph.staged_rulings = Some(rulings);
    let summary = staged_sweep(
        &home,
        &emitter,
        0,
        Some(graph),
        &|e| {
            e.log_path
                .as_deref()
                .map(|p| vec![std::path::PathBuf::from(p)])
        },
        &|_| (None, None),
    );

    let kept = |id: &str, node: &str| {
        summary
            .kept_open_pr
            .iter()
            .any(|(kid, knode)| kid == id && knode == node)
    };
    assert!(
        kept("park0001", "x-ea9d"),
        "a park keeps an open PR's worker: {summary:#?}"
    );
    assert!(
        kept("park0002", "x-157f"),
        "a park keeps an unread PR's worker: {summary:#?}"
    );
    assert!(
        summary.retired.iter().any(|(id, _)| id == "park0003"),
        "a parked worker whose PRs all settled still leaves: {summary:#?}"
    );
    std::fs::remove_dir_all(home.root()).ok();
}

/// The 27 Dec 05:26Z specimen, rows as the graph held them: the worker
/// executed and shipped the first node (primary merged, extra open), then
/// shipped a follow-up node filed mid-work whose primary is that extra. It
/// holds while the follow-up PR reads open or unread, and leaves once every
/// PR reads merged or closed. A lead's later ship row on the first node
/// never counts as a later wave.
#[test]
fn gc_sweep_keeps_a_worker_whose_open_pr_sits_on_a_node_it_only_shipped() {
    let (dir, home) = super::staged_graph_home();
    let node = |id: &str, pr: u64, merge: Value, extras: Value, sessions: Value| {
        json!({
            "id": id, "title": id, "slug": id, "type": "feature",
            "status": "in_review", "priority": "p1",
            "created_at": "2026-12-19T10:25:26+00:00",
            "pr_number": pr,
            "pr_url": format!("https://github.com/fnodotdev/fno/pull/{pr}"),
            "merge_status": merge, "additional_prs": extras, "sessions": sessions,
        })
    };
    let row = |phase: &str, started: &str, ended: Value| {
        json!({"phase": phase, "harness": "claude", "session_id": "df2cb0c4",
               "started_at": started, "ended_at": ended})
    };
    let extra_url = "https://github.com/fnodotdev/fno/pull/1876";
    super::stage_graph(
        dir.path(),
        json!([
            node(
                "x-a402",
                1874,
                json!("merged"),
                json!([{"number": 1876, "url": extra_url}]),
                json!([
                    row(
                        "execute",
                        "2026-12-27T01:04:30Z",
                        json!("2026-12-27T01:36:04Z")
                    ),
                    row(
                        "ship",
                        "2026-12-27T01:10:40Z",
                        json!("2026-12-27T01:47:31Z")
                    ),
                    // A lead that links the PR later stamps a ship row: no hand-on.
                    json!({"phase": "ship", "harness": "claude", "session_id": "lead0001",
                           "started_at": "2026-12-27T04:00:00Z", "ended_at": null})
                ])
            ),
            node(
                "x-a5c0",
                1876,
                Value::Null,
                json!([]),
                json!([row("ship", "2026-12-27T01:42:29Z", Value::Null)])
            ),
        ]),
    );
    let graph = gc_sweep::read_graph_entries(&home).expect("staged graph reads");
    assert!(
        graph
            .do_nodes
            .get("df2cb0c4")
            .is_some_and(|nodes| nodes.contains("x-a5c0") && nodes.contains("x-a402")),
        "a ship row alone attributes, and a later ship row never hands on: {:?}",
        graph.do_nodes
    );
    assert!(
        graph
            .open_extras
            .get("x-a402")
            .is_some_and(|e| e.iter().any(|(n, _)| *n == 1876)),
        "another node's open primary still counts as an open extra: {:?}",
        graph.open_extras
    );
    let verdict = |follow_up: Option<bool>| {
        gc_sweep::session_open_pr(
            &graph,
            "df2cb0c4",
            None,
            "/repo",
            &mut |pr, _| if pr == 1876 { follow_up } else { Some(false) },
            &mut |_, _| follow_up,
        )
    };
    assert!(matches!(
        verdict(Some(true)),
        gc_sweep::OpenPrVerdict::Holds { pr: 1876, .. }
    ));
    assert!(matches!(
        verdict(None),
        gc_sweep::OpenPrVerdict::Unread { pr: 1876, .. }
    ));
    assert!(matches!(
        verdict(Some(false)),
        gc_sweep::OpenPrVerdict::Settled { .. }
    ));
}
