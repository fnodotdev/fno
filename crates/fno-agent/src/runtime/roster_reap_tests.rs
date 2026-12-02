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
