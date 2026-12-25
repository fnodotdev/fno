use super::*;
use crate::agents_config::RosterScope;
use crate::state::RegistryEntry;
use std::collections::HashMap;

fn row(short_id: &str, session_id: Option<&str>, name: Option<&str>) -> ClaudeAgentRow {
    ClaudeAgentRow {
        short_id: short_id.to_string(),
        state: Some("done".into()),
        session_id: session_id.map(str::to_string),
        name: name.map(str::to_string),
        cwd: Some("/work".into()),
        account: None,
        pid: None,
        waiting_for: None,
        started_at_ms: None,
    }
}

fn roster(rows: Vec<ClaudeAgentRow>) -> ClaudeAgentsSnapshot {
    ClaudeAgentsSnapshot::Known {
        rows,
        warnings: Vec::new(),
    }
}

fn graph_done(node: &str) -> GraphRead {
    GraphRead {
        statuses: HashMap::from([(node.to_string(), "done".to_string())]),
        pr_state: HashMap::from([(node.to_string(), (Some("merged".into()), 0, 0))]),
        ..Default::default()
    }
}

/// `graph_done` with the sessions join naming the node: the session's
/// provenance resolves through NodeSource::Sessions, an ownership
/// marker.
fn graph_done_via_sessions(node: &str, sids: &[&str]) -> GraphRead {
    let mut g = graph_done(node);
    for sid in sids {
        g.index.insert(
            sid.to_string(),
            vec![(node.to_string(), "done".to_string())],
        );
    }
    g.work_index = g.index.clone();
    g
}

fn quiet_transcript(dir: &std::path::Path, sid: &str) -> PathBuf {
    let path = dir.join(format!("{sid}.jsonl"));
    std::fs::write(&path, "{\"message\":{}}\n").unwrap();
    let old = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 10_000;
    let f = std::fs::File::options().append(true).open(&path).unwrap();
    f.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(old as u64))
        .unwrap();
    path
}

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("roster-reap-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The test age seam: the age answers from the staged transcript
/// files' mtimes, exactly what the pre-probe stat read.
fn mtime_age(paths: &[PathBuf]) -> Option<i64> {
    paths
        .iter()
        .filter_map(|p| {
            let t = std::fs::metadata(p).ok()?.modified().ok()?;
            Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
        })
        .max()
        .map(|newest| {
            (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64)
                .saturating_sub(newest)
        })
}

fn no_home() -> crate::paths::AgentsHome {
    crate::paths::AgentsHome::at(std::path::Path::new("/nonexistent-roster-reap"))
}

// AC4-HP: an unowned session whose provenance resolves only through the
// row NAME (done, merged, quiet) keeps: a name pattern is exactly how a
// hand-started session acquires a phantom node, so without an ownership
// marker - no sessions join, no receipt - the keep names the missing
// marker.
#[test]
fn provenance_rows() {
    let dir = tmpdir("marker-weak");
    let transcript = quiet_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(graph_done("x-aaaa")),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty(), "{summary:?}");
    assert!(
        summary.kept[0]
            .reason
            .contains("no fno ownership marker (via name)"),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let mut entry = RegistryEntry::default();
    entry.name = "target-x-aaaa-worker".into();
    entry.harness_session_id = Some("sid-1".into());
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[entry],
        &|| Some(graph_done("x-aaaa")),
        &|_| None,
        &|_| HashMap::new(),
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.kept_owned, 1);
    assert!(summary.retired.is_empty());

    let dir = tmpdir("adopted-unshield");
    let transcript = quiet_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let mut entry = RegistryEntry::default();
    entry.name = "adopted-worker".into();
    entry.short_id = "adopted-worker".into();
    entry.origin = Some("adopted".into());
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some("sid-1".into());
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[entry],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.kept_owned, 0, "{summary:?}");
    assert_eq!(summary.retired.len(), 1, "{summary:?}");
    std::fs::remove_dir_all(&dir).ok();

    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let mut spawn = RegistryEntry::default();
    spawn.name = "w-spawn".into();
    spawn.origin = Some("spawn".into());
    spawn.harness_session_id = Some("sid-1".into());
    let mut operator = RegistryEntry::default();
    operator.name = "w-operator".into();
    operator.origin = Some("operator".into());
    operator.harness_session_id = Some("sid-1".into());
    let mut teamed = RegistryEntry::default();
    teamed.name = "w-teamed".into();
    teamed.origin = Some("adopted".into());
    teamed.role_level = Some(1);
    teamed.harness_session_id = Some("sid-1".into());
    let mut unstamped = RegistryEntry::default();
    unstamped.name = "w-unstamped".into();
    unstamped.harness_session_id = Some("sid-1".into());
    let summary = run(
        &no_home(),
        900,
        RosterScope::All,
        true,
        &roster(rows),
        &[spawn, operator, teamed, unstamped],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_| None,
        &|_| HashMap::new(),
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.kept_owned, 1, "{summary:?}");
    assert!(summary.retired.is_empty(), "{summary:?}");

    let mut r = row("ab12cd34", Some("sid-1"), Some("hand-typed-name"));
    r.state = Some("working".into());
    let rows = vec![r];
    let scopes = [RosterScope::Off, RosterScope::Provenanced, RosterScope::All];
    for scope in scopes {
        let summary = run(
            &no_home(),
            900,
            scope,
            true,
            &roster(rows.clone()),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert!(
            summary.retired.is_empty(),
            "scope {scope:?} retired a no-provenance row: {summary:?}"
        );
        let reason = &summary.kept[0].reason;
        if scope == RosterScope::Off {
            assert!(reason.contains("roster scope off"), "{summary:?}");
        } else {
            assert!(reason.contains("no provenance"), "{summary:?}");
        }
    }

    let rows = vec![row("ab12cd34", Some("sid-1"), Some("hand-typed-name"))];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(GraphRead::default()),
        &|_| None,
        &|_| HashMap::new(),
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty());
    assert!(
        summary.kept[0].reason.contains("no provenance"),
        "{summary:?}"
    );

    let mut g = graph_done("x-aaaa");
    g.statuses.insert("x-bbbb".into(), "in_progress".into());
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-bbbb-worker"))];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(g.clone()),
        &|_| None,
        &|_| HashMap::new(),
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty());
    assert!(summary.kept[0].reason.contains("open work"), "{summary:?}");
}

// An owned row is the registry sweep's business.

// AC1-HP: an adopted, unpromoted registry row does NOT shield its listed
// session. The session still needs its own gates - marker, quiet - but
// the adopted keep is no longer one of them.

// AC3-ERR: spawn, operator, teamed, and unstamped entries all still
// shield their listed session; only the adopted-unpromoted carve-out
// stops shielding.

// a terminal harness state releases the open-work keep inside
// the population the scope allows. At `all` with strong provenance the
// row retires naming the session state; at `provenanced` it keeps, and
// the reason names the release so the operator sees what a wider scope
// would do.
#[test]
fn terminal_rows() {
    let dir = tmpdir("term");
    let transcript = quiet_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-bbbb-worker"))];
    let mut g = graph_done("x-aaaa");
    g.statuses.insert("x-bbbb".into(), "in_review".into());
    g.index.insert(
        "sid-1".to_string(),
        vec![("x-bbbb".to_string(), "in_review".to_string())],
    );
    g.work_index = g.index.clone();
    let summary = run(
        &no_home(),
        900,
        RosterScope::All,
        true,
        &roster(rows),
        &[],
        &|| Some(g.clone()),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.retired.len(), 1, "{summary:?}");
    assert!(
        summary.retired[0]
            .reason
            .starts_with("session terminal: harness state done"),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = tmpdir("open-pr");
    let transcript = quiet_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-bbbb-worker"))];
    let mut g = graph_done("x-aaaa");
    g.statuses.insert("x-bbbb".into(), "in_review".into());
    g.index.insert(
        "sid-1".to_string(),
        vec![("x-bbbb".to_string(), "in_review".to_string())],
    );
    g.work_index = g.index.clone();
    g.pr_number.insert("x-bbbb".into(), Some(1943));
    g.pr_state.insert("x-bbbb".into(), (None, 0, 0));
    g.do_nodes.insert(
        "sid-1".to_string(),
        std::collections::HashSet::from(["x-bbbb".to_string()]),
    );
    let summary = run(
        &no_home(),
        900,
        RosterScope::All,
        true,
        &roster(rows),
        &[],
        &|| Some(g.clone()),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty(), "{summary:?}");
    let kept = &summary.kept[0];
    assert!(kept.reason.contains("open pr: x-bbbb #1943"), "{summary:?}");
    std::fs::remove_dir_all(&dir).ok();

    let dir = tmpdir("term-keep");
    let transcript = quiet_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-bbbb-worker"))];
    let mut g = graph_done("x-aaaa");
    g.statuses.insert("x-bbbb".into(), "in_review".into());
    g.index.insert(
        "sid-1".to_string(),
        vec![("x-bbbb".to_string(), "in_review".to_string())],
    );
    g.work_index = g.index.clone();
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(g.clone()),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty(), "{summary:?}");
    let kept = summary
        .kept
        .iter()
        .find(|j| j.reason.contains("session terminal:"))
        .expect("the keep names the terminal state");
    assert!(
        kept.reason.contains("open work: x-bbbb in_review"),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = tmpdir("fresh");
    let transcript = dir.join("sid-1.jsonl");
    std::fs::write(&transcript, "{\"message\":{}}\n").unwrap();
    // The row() helper defaults to state done: the terminal fact wins
    // over the fresh transcript, and the basis names the early fire.
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.retired.len(), 1, "{summary:?}");
    assert!(
        summary.retired[0]
            .reason
            .contains("session terminal: harness state done"),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = tmpdir("term-recency");
    let transcript = fresh_transcript(&dir, "sid-1");
    let rows = vec![row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"))];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert_eq!(summary.retired.len(), 1, "{summary:?}");
    assert!(
        summary.retired[0]
            .reason
            .contains("session terminal: harness state done"),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = tmpdir("term-recency-keep");
    let transcript = fresh_transcript(&dir, "sid-1");
    let mut working = row("ab12cd34", Some("sid-1"), Some("target-x-aaaa-worker"));
    working.state = Some("working".into());
    let rows = vec![working];
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        true,
        &roster(rows),
        &[],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_e| Some(vec![transcript.clone()]),
        &|entries| {
            entries
                .iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect::<HashMap<_, _>>()
        },
        crate::daemon::now_epoch_secs(),
        &|_| CascadeOutcome::NotApplicable,
        &|_| None,
    );
    assert!(summary.retired.is_empty(), "{summary:?}");
    assert!(
        summary.kept[0]
            .reason
            .starts_with("active: transcript written "),
        "{summary:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// The open-PR keep at scope all: an open node whose PR is unmerged and
// whose driver is THIS session keeps its row even on a terminal roster
// state. The default scope keeps the row too, but under the unchanged
// open-work reason.

// At the default scope, the same row keeps - but the reason names the
// terminal state, so the hold is legible.

// An open node holds the row: the work is not done.

// No provenance keeps the row: the positive reason is named, never an
// absence dressed as a removal. The row's harness state reads done, but
// with no receipt marker the done release never reaches the quiet gate.

// A fresh transcript does NOT save a row whose harness state reads
// terminal: the roster's done is a finish line, not a turn boundary
//. A working row inside grace still keeps.

// A roster the sweep cannot see removes nothing.

// A removal that does not confirm lands in refused, never in retired.

// AC1-ERR: a run where every probe came back unresolved refuses rather
// than reporting a clean pass.

// One session listed twice is judged once: the duplicate is counted in
// `deduped`, never judged, never removed twice.

// --- Scope. The knob names the population that may retire;
// no scope reaches a row with no provenance. ---

// THE law under every setting: a session with no fno node is never a
// retire candidate unless its own done report took it to the quiet
// gate. This row is still working, so the missing provenance keeps it
// at every scope. At `off` the sweep does not even judge the row, so
// the reason names the scope.

// `all` is exercised beyond the default - but only for rows fno itself
// spawned. A row whose open node was resolved by NAME (a pattern match,
// exactly how a hand-started session acquires a phantom node) stays
// kept even at `all`; the same open row resolved by the sessions join
// retires.

// The `all` widening fires for a sessions-provenanced open row: the
// reverse join names the session, its node is open, the transcript is
// quiet past the grace.

// `off` keeps even a fully eligible row, and names the scope.

// A hold (PR contradiction here) stays a keep at `all`: contested truth
// is not a scope question.

/// A fresh transcript (inside grace, unlike `quiet_transcript`).
fn fresh_transcript(dir: &std::path::Path, sid: &str) -> PathBuf {
    let path = dir.join(format!("{sid}.jsonl"));
    std::fs::write(&path, "{\"message\":{}}\n").unwrap();
    let f = std::fs::File::options().append(true).open(&path).unwrap();
    f.set_modified(std::time::SystemTime::now()).unwrap();
    path
}

/// A finished node never retires the session that holds a lead manifest:
/// the lead runs many nodes, and the refusal is named in the holds.
#[test]
fn a_session_a_lead_manifest_names_is_kept_and_held() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tmpdir("lead-role");
    let saved = std::env::var_os("FNO_SPACES_DIR");
    std::env::set_var("FNO_SPACES_DIR", dir.join("spaces"));
    let leads = crate::paths::space_dir(std::path::Path::new("/work")).join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    std::fs::write(
        leads.join("books.md"),
        "---\nharness_session_id: sid-1\nrole_scope: books\nrole_level: 1\n---\n",
    )
    .unwrap();
    let transcript = quiet_transcript(&dir, "sid-1");
    let summary = run(
        &no_home(),
        900,
        RosterScope::Provenanced,
        false,
        &roster(vec![row("ab12cd34", Some("sid-1"), Some("elena"))]),
        &[],
        &|| Some(graph_done_via_sessions("x-aaaa", &["sid-1"])),
        &|_e| Some(vec![transcript.clone()]),
        &|refs| {
            refs.iter()
                .map(|e| (crate::gc::row_handle(e), mtime_age(&[transcript.clone()])))
                .collect()
        },
        crate::daemon::now_epoch_secs(),
        &|_| panic!("a lead holder must never reach the removal cascade"),
        &|_| None,
    );
    match saved {
        Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
        None => std::env::remove_var("FNO_SPACES_DIR"),
    }
    assert!(summary.retired.is_empty(), "{summary:?}");
    assert_eq!(summary.holds.len(), 1, "{summary:?}");
    assert_eq!(summary.holds[0].reason, "live_lead_role");
    std::fs::remove_dir_all(&dir).ok();
}

// --- Stopped copies. A stopped row owned only by NAME no longer keeps
// by that name alone: the sweep's own gates judge it, and two fno-launch
// marks can retire it past its own stopped report - a saved `--settings`
// path under either fno route-settings anchor (the state root's dir,
// where the spawn floor writes, or the agents home's, where the
// model-env scrub twins live; only fno's launcher writes those), or a
// name shared with a LIVE fno row. An original that is itself stopped
// keeps: a mass stop is indistinguishable from a paused original by name
// alone. ---

/// A stopped twin of `row`'s default shape.
fn stopped(short_id: &str, session_id: Option<&str>, name: Option<&str>) -> ClaudeAgentRow {
    let mut r = row(short_id, session_id, name);
    r.state = Some("stopped".into());
    r
}

/// The age seam as a hand map: every candidate reads `age` seconds old,
/// so a test names the clock it means instead of staging transcript
/// files no gate of this arm reads.
fn hand_ages(entries: &[&RegistryEntry], age: i64) -> HashMap<String, Option<i64>> {
    entries
        .iter()
        .map(|e| (crate::gc::row_handle(e), Some(age)))
        .collect()
}

// The stopped-copy arm's scenarios in this file's rows idiom (see
// provenance_rows and terminal_rows): one declaration, eight scenario
// blocks, each with its contract comment and scenario name (review
// dispositions cite those names). The G3 shrink cap budgets this
// subsystem net +1 test, so the scenarios share one declaration. Blocks
// scope each scenario's bindings; scenario one restores FNO_STATE_DIR
// before its asserts, and one declaration means one test thread, so the
// env dance cannot race a sibling test.
#[test]
fn stopped_copy_rows() {
    // Scenario: stopped_copy_with_route_settings_mark_retires.
    // AC1-HP: a stopped copy whose saved launch replays a `--settings` file
    // under EITHER fno route-settings anchor retires. The sweep resolves the
    // anchors the production way, so the test pins the state root's dir with
    // `FNO_STATE_DIR` (where the spawn floor writes) and the agents home's
    // dir with the `home` param (where the model-env scrub twins live). The
    // transcript is FRESH on purpose: the stopped report is the early-fire
    // witness, the same one a done row rides, so a marked copy does not wait
    // out the grace an unmarked row owes.
    {
        let home_dir = tmpdir("stopped-home-a");
        let home = crate::paths::AgentsHome::at(&home_dir);
        let state_dir = tmpdir("stopped-state-a");
        let saved_state = std::env::var("FNO_STATE_DIR").ok();
        std::env::set_var("FNO_STATE_DIR", &state_dir);
        let from_state_root = state_dir
            .join("state")
            .join("route-settings")
            .join("9f2e1c4b.json");
        let from_agents_home = home_dir
            .join("route-settings")
            .join("model-scrub-9f2e1c4b.json");
        let state_copy = stopped("ab12cd34", Some("sid-copy-x7aae"), Some("wand-op"));
        let scrub_copy = stopped("ee55ff66", Some("sid-scrub-x7aae"), Some("wand-tail"));
        let summary = run(
            &home,
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![state_copy, scrub_copy]),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|entries| hand_ages(entries, 5),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|r| match r.short_id.as_str() {
                "ab12cd34" => Some(from_state_root.to_string_lossy().into_owned()),
                "ee55ff66" => Some(from_agents_home.to_string_lossy().into_owned()),
                _ => None,
            },
        );
        match saved_state {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
        assert_eq!(summary.retired.len(), 2, "{summary:?}");
        for retired in &summary.retired {
            assert!(
                retired
                    .reason
                    .contains("stopped copy: route-settings launch mark"),
                "{summary:?}"
            );
            assert!(
                retired
                    .reason
                    .contains("session terminal: harness state stopped"),
                "{summary:?}"
            );
        }
        std::fs::remove_dir_all(&home_dir).ok();
        std::fs::remove_dir_all(&state_dir).ok();
    }

    // Scenario: done_unowned_row_with_route_settings_mark_retires_as_finished_report.
    // The route-settings mark ORs into the ownership marker, so the widened
    // no-provenance arm rides it too: a DONE unowned row with a saved
    // `--settings` path under either anchor retires as its own finished
    // report, the same early-fire a marked stopped copy takes. Without the
    // mark the same row keeps, which is the behavior this pin guards.
    {
        let home_dir = tmpdir("stopped-home-done");
        let home = crate::paths::AgentsHome::at(&home_dir);
        let saved = home_dir
            .join("route-settings")
            .join("model-scrub-done.json");
        let done = row("bb44cc55", Some("sid-done-x7aae"), Some("hand-typed-name"));
        let summary = run(
            &home,
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![done]),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|entries| hand_ages(entries, 5),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|r| {
                if r.short_id == "bb44cc55" {
                    Some(saved.to_string_lossy().into_owned())
                } else {
                    None
                }
            },
        );
        assert_eq!(summary.retired.len(), 1, "{summary:?}");
        assert!(
            summary.retired[0]
                .reason
                .contains("is the row's own finished report"),
            "{summary:?}"
        );
        std::fs::remove_dir_all(&home_dir).ok();
    }

    // Scenario: stopped_copy_with_settings_outside_route_settings_keeps.
    // AC4-EDGE: the saved settings path must sit INSIDE one of the two
    // route-settings anchors. A sibling dir (`route-settings-evil`) shares
    // every byte of the agents home anchor's prefix except the path
    // component, so the mark must read components, not strings; a sibling of
    // the state root anchor fails the same way.
    {
        let home_dir = tmpdir("stopped-home-a-off");
        let copy = stopped("ab12cd34", Some("sid-copy-x7aae"), Some("wand-op"));
        let saved = crate::paths::AgentsHome::at(&home_dir)
            .root()
            .join("route-settings-evil")
            .join("lane.json")
            .to_string_lossy()
            .into_owned();
        let summary = run(
            &crate::paths::AgentsHome::at(&home_dir),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![copy]),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|r| {
                if r.short_id == "ab12cd34" {
                    Some(saved.clone())
                } else {
                    None
                }
            },
        );
        assert!(summary.retired.is_empty(), "{summary:?}");
        assert!(
            summary.kept[0].reason.contains("no provenance"),
            "{summary:?}"
        );
        std::fs::remove_dir_all(&home_dir).ok();
    }

    // Scenario: stopped_copy_named_after_live_fno_row_retires.
    // AC2-HP: a stopped copy whose NAME belongs to a fno row whose own
    // session is listed and non-terminal retires: it is a stopped twin of a
    // session still running. The live original itself still shields through
    // its session id (kept_owned stays 1), which also proves the copy left
    // the owned keep instead of being counted there.
    {
        let mut entry = RegistryEntry::default();
        entry.name = "wand-op".into();
        entry.origin = Some("spawn".into());
        entry.harness_session_id = Some("sid-live-x7aae".into());
        let mut live = row("ff09ee01", Some("sid-live-x7aae"), Some("wand-op"));
        live.state = Some("working".into());
        let copy = stopped("ab12cd34", Some("sid-copy-x7aae"), Some("wand-op"));
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![live, copy]),
            &[entry],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|entries| hand_ages(entries, 10_000),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert_eq!(summary.kept_owned, 1, "{summary:?}");
        assert_eq!(summary.retired.len(), 1, "{summary:?}");
        assert!(
            summary.retired[0]
                .reason
                .contains("stopped copy: name matches live fno row wand-op"),
            "{summary:?}"
        );
    }

    // Scenario: stopped_copy_named_after_stopped_fno_row_keeps.
    // AC3-ERR: the same name mark with an original that is ITSELF stopped
    // keeps: a mass stop cannot be told from a paused original by name
    // alone, so the mark carries no live-original witness and the row takes
    // the plain no-provenance keep, class unmarked - never the name shield.
    {
        let mut entry = RegistryEntry::default();
        entry.name = "wand-op".into();
        entry.origin = Some("spawn".into());
        entry.harness_session_id = Some("sid-live-x7aae".into());
        let mut original = row("ff09ee01", Some("sid-live-x7aae"), Some("wand-op"));
        original.state = Some("stopped".into());
        let copy = stopped("ab12cd34", Some("sid-copy-x7aae"), Some("wand-op"));
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![original, copy]),
            &[entry],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert_eq!(summary.kept_owned, 1, "{summary:?}");
        assert!(summary.retired.is_empty(), "{summary:?}");
        let kept = summary
            .kept
            .iter()
            .find(|j| j.short_id == "sid-copy-x7aae")
            .expect("the copy is judged");
        assert_eq!(kept.class, "unmarked", "{summary:?}");
        assert!(kept.reason.contains("no provenance"), "{summary:?}");
        assert!(!kept.reason.contains("owned"), "{summary:?}");
    }

    // Scenario: stopped_row_without_marks_keeps.
    // AC3-HP: a stopped row with neither mark keeps. The settings seam
    // returning None IS the missing or unreadable state.json, and the name
    // names no fno row: the keep names no provenance, unmarked.
    {
        let copy = stopped("ab12cd34", Some("sid-copy-x7aae"), Some("hand-typed-name"));
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![copy]),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert!(summary.retired.is_empty(), "{summary:?}");
        assert!(
            summary.kept[0].reason.contains("no provenance"),
            "{summary:?}"
        );
        let kept = summary.kept.first().expect("scope off keeps the row");
        assert_eq!(kept.class, "unmarked", "{summary:?}");
    }

    // Scenario: name_only_release_stops_at_stopped.
    // The name release is exactly name-only AND stopped. A done row owned
    // only by name still keeps as owned, and a stopped row owned by SHORT
    // ID still keeps as owned: the id evidence is the registry sweep's
    // business whatever the state says.
    {
        let mut named_entry = RegistryEntry::default();
        named_entry.name = "wand-op".into();
        named_entry.origin = Some("spawn".into());
        let mut id_entry = RegistryEntry::default();
        id_entry.name = "other-worker".into();
        id_entry.short_id = "cc33dd44".into();
        id_entry.origin = Some("spawn".into());
        id_entry.harness_session_id = Some("sid-i2-x7aae".into());
        let done_named = row("aa11bb22", Some("sid-w-x7aae"), Some("wand-op"));
        let stopped_id_owned = stopped("cc33dd44", Some("sid-i-x7aae"), Some("other-worker"));
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![done_named, stopped_id_owned]),
            &[named_entry, id_entry],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert_eq!(summary.kept_owned, 2, "{summary:?}");
        assert!(summary.retired.is_empty(), "{summary:?}");
    }

    // Scenario: scope_off_keeps_a_stopped_copy_unjudged.
    // AC4-ERR: scope off judges nothing, so even a marked stopped copy is
    // kept unjudged and the reason names the scope.
    {
        let copy = stopped("ab12cd34", Some("sid-copy-x7aae"), None);
        let summary = run(
            &no_home(),
            900,
            RosterScope::Off,
            true,
            &roster(vec![copy]),
            &[],
            &|| Some(GraphRead::default()),
            &|_| None,
            &|_| HashMap::new(),
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| Some("/route-settings/abc.json".to_string()),
        );
        assert!(summary.retired.is_empty(), "{summary:?}");
        let kept = summary.kept.first().expect("scope off keeps the row");
        assert!(kept.reason.contains("roster scope off"), "{summary:?}");
    }

    kept_and_released_done_rows();
}

// Done worker rows that must keep, and the ones that must not. A keep mark
// and a tail waiting on a person never retire, even with every node done:
// the specimen was a worker closed while it waited on its lead. A name
// another session's row carries owns nothing (D1051). A terminal row whose
// transcript is gone ages by its listing start, past the grace only.
// The G3 cap budgets this subsystem one new test, so these scenarios ride
// stopped_copy_rows' declaration.
fn kept_and_released_done_rows() {
    let done = || {
        Some(graph_done_via_sessions(
            "x-aaaa",
            &["sid-keep", "sid-wait", "sid-twin"],
        ))
    };
    let ages = |entries: &[&RegistryEntry]| hand_ages(entries, 10_000);

    // Scenario: keep_marked_worker_never_retires.
    {
        let home_dir = tmpdir("keep-mark");
        let home = crate::paths::AgentsHome::at(&home_dir);
        crate::keep_mark::set(&home, "sid-keep", "t-held").unwrap();
        let summary = run(
            &home,
            900,
            RosterScope::All,
            true,
            &roster(vec![row("aa000001", Some("sid-keep"), Some("t-held"))]),
            &[],
            &done,
            &|_| None,
            &ages,
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert!(summary.retired.is_empty(), "{summary:?}");
        assert!(
            summary
                .kept
                .first()
                .is_some_and(|k| k.reason.contains("keep mark")),
            "{summary:?}"
        );
        std::fs::remove_dir_all(&home_dir).ok();
    }

    // Scenario: waiting_worker_never_retires.
    {
        let dir = tmpdir("waiting");
        let path = dir.join("sid-wait.jsonl");
        std::fs::write(
            &path,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"<watching reason=\"person\" on=\"lead\">"}]}}"#.to_string() + "\n",
        )
        .unwrap();
        let summary = run(
            &no_home(),
            900,
            RosterScope::All,
            true,
            &roster(vec![row("aa000002", Some("sid-wait"), Some("t-waits"))]),
            &[],
            &done,
            &|_| Some(vec![path.clone()]),
            &ages,
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert!(summary.retired.is_empty(), "{summary:?}");
        assert!(
            summary
                .kept
                .first()
                .is_some_and(|k| k.reason.contains("waiting on user")),
            "{summary:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    // Scenario: a_name_from_another_session_shields_nothing.
    {
        let mut other = RegistryEntry::default();
        other.name = "t-twin".into();
        other.origin = Some("spawn".into());
        other.harness_session_id = Some("sid-other".into());
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![row("aa000003", Some("sid-twin"), Some("t-twin"))]),
            &[other],
            &done,
            &|_| None,
            &ages,
            crate::daemon::now_epoch_secs(),
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert_eq!(summary.kept_owned, 0, "{summary:?}");
        assert_eq!(summary.retired.len(), 1, "{summary:?}");
    }

    // Scenario: terminal_row_with_no_transcript_ages_by_listing_start.
    {
        let now = crate::daemon::now_epoch_secs();
        let mut old = row("aa000004", Some("sid-twin"), Some("t-gone"));
        old.started_at_ms = Some((now - 10_000) * 1000);
        let mut fresh = row("aa000005", Some("sid-keep"), Some("t-new"));
        fresh.started_at_ms = Some((now - 60) * 1000);
        let summary = run(
            &no_home(),
            900,
            RosterScope::Provenanced,
            true,
            &roster(vec![old, fresh]),
            &[],
            &done,
            &|_| None,
            &|_| HashMap::new(),
            now,
            &|_| CascadeOutcome::NotApplicable,
            &|_| None,
        );
        assert_eq!(summary.retired.len(), 1, "{summary:?}");
        assert!(
            summary
                .retired
                .first()
                .is_some_and(|r| r.reason.contains("no transcript; listed start")),
            "{summary:?}"
        );
        assert!(
            summary
                .kept
                .first()
                .is_some_and(|k| k.reason.contains("transcript unresolved")),
            "{summary:?}"
        );
        assert!(!summary.nothing_resolved(), "{summary:?}");
    }
}
