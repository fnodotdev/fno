use super::*;
use std::fs;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kvi-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn entry(id: &str, parent: &str, created_at: &str, extra: Value) -> Value {
    let mut v = serde_json::json!({"id": id, "type": "feature", "project": "fno"});
    if !parent.is_empty() {
        v["parent"] = Value::String(parent.to_string());
    }
    if !created_at.is_empty() {
        v["created_at"] = Value::String(created_at.to_string());
    }
    if let Value::Object(map) = extra {
        for (k, val) in map {
            v[k] = val;
        }
    }
    v
}

fn pinned_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1789500000, 0).unwrap()
}

fn write_manifest(dir: &Path, scope: &str) -> PathBuf {
    let path = dir.join(format!("leads/{scope}.md"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "---\nscope: x\nshape: pass\nfno_id: kd-test\ncreated_at: 2026-09-10T00:00:00Z\n\
             harness_session_id: sess-k\nmax_iterations: 40\n---\n",
    )
    .unwrap();
    path
}

/// Snapshot-and-restore scope for env vars a test pins; the original
/// value (or its absence) is put back on drop, panic included.
struct EnvPin(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl EnvPin {
    fn take(vars: &[&'static str]) -> Self {
        Self(
            vars.iter()
                .map(|var| (*var, std::env::var_os(var)))
                .collect(),
        )
    }
}

impl Drop for EnvPin {
    fn drop(&mut self) {
        for (var, saved) in &self.0 {
            match saved {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// The graph store the resolver reads lives at `$FNO_HOME/graph.json`
/// (SQLite beside it); `paths.graph_json` no longer redirects it.
fn pin_home(dir: &Path) -> EnvPin {
    let pin = EnvPin::take(&["FNO_HOME"]);
    std::env::set_var("FNO_HOME", dir.join("home"));
    pin
}

fn generation_setup(dir: &Path, registry_rows: &[Value]) -> (PathBuf, PathBuf) {
    let manifest = dir.join("leads/x-root.md");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        &manifest,
        "---\nscope: x-root\nshape: pass\nfno_id: kd-test\n\
             created_at: 2026-09-18T20:48:22Z\nharness: claude\nharness_session_id: sess-k\n---\n",
    )
    .unwrap();

    fs::create_dir_all(dir.join(".fno")).unwrap();
    let graph = dir.join("home/graph.json");
    fs::create_dir_all(graph.parent().unwrap()).unwrap();
    fs::write(
        dir.join(".fno/config.toml"),
        format!(
            "[paths]\ngraph_json = {:?}\n[[work.workspaces.t.projects]]\nname = \"fno\"\n",
            graph.display()
        ),
    )
    .unwrap();
    crate::graph_store::seed_rows(
        &graph,
        &[
            entry(
                "x-root",
                "",
                "2026-09-18T01:00:00Z",
                serde_json::json!({"type": "epic", "project": "fno"}),
            ),
            entry(
                "x-delivery",
                "x-root",
                "2026-09-18T01:14:01Z",
                serde_json::json!({"project": "fno", "status": "ready"}),
            ),
        ],
    )
    .unwrap();
    let registry = dir.join("registry.json");
    fs::write(
        &registry,
        serde_json::json!({"schema_version": 11, "agents": registry_rows}).to_string(),
    )
    .unwrap();
    (manifest, registry)
}

fn inherited_holder_row(created_at: &str) -> Value {
    serde_json::json!({
        "name": "lead",
        "cwd": "/tmp",
        "status": "busy",
        "created_at": created_at,
        "harness": "claude",
        "harness_session_id": "sess-k",
        "spawned_by_session": "grantor-session",
        "role_level": 2,
        "role_scope": "x-root",
        "role_grantor": "spawn"
    })
}

#[test]
fn a_missing_manifest_refuses() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // This test holds the env lock; declare() takes it too, so the
    // held variant is the one that cannot deadlock.
    let _root = crate::paths::DeclaredRoot::declare_held("kvi");
    let dir = tmp("no-manifest");
    let err = resolve_verdict_inputs(
        &dir,
        Some("x-root"),
        None,
        &dir.join("registry.json"),
        pinned_now,
    )
    .expect_err("no manifest exists");
    assert!(err.contains("manifest not found"), "{err}");
}

#[test]
fn delivery_split_starts_at_the_holder_generation() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("FNO_CONFIG");
    let dir = tmp("holder-generation-start");
    let (manifest, registry) =
        generation_setup(&dir, &[inherited_holder_row("2026-09-17T22:47:08Z")]);
    let _home = pin_home(&dir);
    let inputs =
        resolve_verdict_inputs(&dir, Some("x-root"), Some(&manifest), &registry, pinned_now)
            .expect("the holder generation makes the split measurable");
    assert_eq!(inputs.generation_start, "2026-09-17T22:47:08Z");
    assert_eq!(inputs.generation_start_source, "registry");
    assert_eq!(inputs.team_inherited, Some(true));
    assert_eq!(inputs.team_from_session.as_deref(), Some("grantor-session"));
    assert_eq!(inputs.inherited_undelivered, 0);
    assert_eq!(inputs.filed_undelivered, 2);
}

#[test]
fn a_corrupt_graph_refuses_instead_of_reading_zero() {
    // Same discipline as the ceiling test: lock held, dangling
    // FNO_CONFIG cleared, the config anchors on this test's own cwd.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("FNO_CONFIG");
    let dir = tmp("corrupt-graph");
    let manifest = write_manifest(&dir, "x-root");
    let graph = dir.join("graph.json");
    fs::write(&graph, "{not json").unwrap();
    // Point the graph read at the corrupt file through the cwd-anchored
    // config: no env pin, no race with a parallel test's resolution.
    fs::create_dir_all(dir.join(".fno")).unwrap();
    fs::write(
        dir.join(".fno/config.toml"),
        format!("[paths]\ngraph_json = {:?}\n", graph.display()),
    )
    .unwrap();
    let err = resolve_verdict_inputs(
        &dir,
        Some("x-root"),
        Some(&manifest),
        &dir.join("registry.json"),
        pinned_now,
    )
    .expect_err("a corrupt graph must never read as drained");
    assert!(
        err.contains("unreadable") || err.contains("corrupt"),
        "{err}"
    );
}

fn write_registry(dir: &Path, rows: Value) -> PathBuf {
    let path = dir.join("registry.json");
    crate::registry_store::seed_raw(
        &path,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": rows,
        })
        .to_string(),
    );
    path
}

fn teamed_row(extra: Value) -> Value {
    let mut row = serde_json::json!({
        "name": "lead-a792",
        "cwd": "/tmp/x",
        "created_at": "2026-09-01T00:00:00Z",
        "status": "idle",
        "harness": "claude",
        "harness_session_id": "ses-team-001",
        "role_level": 2,
        "role_scope": "probe fleet",
    });
    if let Value::Object(map) = extra {
        for (k, v) in map {
            row[k] = v;
        }
    }
    row
}

/// Identity env for the caller, with every vendor marker cleared so the
/// canonical markers win unambiguously. Callers hold the env lock.
fn with_teamed_identity<T>(f: impl FnOnce() -> T) -> T {
    for (marker, _) in crate::claims::HARNESS_SESSION_MARKERS
        .iter()
        .chain(crate::claims::LEGACY_HARNESS_SESSION_MARKERS.iter())
    {
        std::env::remove_var(marker);
    }
    std::env::set_var("FNO_HARNESS_NAME", "claude");
    std::env::set_var("FNO_HARNESS_SESSION_ID", "ses-team-001");
    let out = f();
    std::env::remove_var("FNO_HARNESS_NAME");
    std::env::remove_var("FNO_HARNESS_SESSION_ID");
    out
}

/// The measured 2026-11-03 refusal: the sweep stamped `exited` over a
/// live lead (`pid_proven` on a stale row pid) and the check-in refused
/// a session that was mid-turn running the command. A transcript moving
/// inside the attention window is the served harness fact (law
/// d-10a72d88: a session never ends, harness facts are served), so it
/// outranks the stored word at BOTH terminal arms; a quiet transcript
/// keeps the stored word's veto.
#[test]
fn a_transcript_moving_inside_the_window_overrides_a_stored_terminal_word() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tmp("served-live");
    let exited = teamed_row(serde_json::json!({
        "status": "exited",
        "exited_at": "2026-11-03T12:00:22Z",
    }));
    let path = write_registry(&dir, serde_json::json!([exited]));
    let fresh = |_: &str| Some(30);
    let quiet = |_: &str| Some(10_000);
    with_teamed_identity(|| {
        let scope = resolve_scope_in(None, &path, &grants(&dir, vec![]), &fresh).expect("writing");
        assert_eq!(scope, crate::territory::canonical_scope("probe fleet"));
    });
    with_teamed_identity(|| {
        let err = resolve_scope_in(None, &path, &grants(&dir, vec![]), &quiet)
            .expect_err("a quiet transcript keeps the stored word's veto");
        assert!(err.contains("terminal"), "{err}");
    });
    fs::remove_dir_all(&dir).expect("tmp cleaned");
}

fn grants(dir: &Path, laws: Vec<Value>) -> Grants<'static> {
    let root: &'static Path = Box::leak(dir.join("spaces").into_boxed_path());
    let laws: &'static dyn Fn() -> Result<crate::decision_index::Index, String> =
        Box::leak(Box::new(move || {
            Ok(crate::decision_index::Index {
                rows: laws.clone(),
                damaged: 0,
            })
        }));
    Grants {
        spaces_root: root,
        laws,
        role_of: &|scope: &str| Some((2, scope.to_string())),
        vacated_at: &|_: &str| None,
        promoted_at: &|_: &str| None,
    }
}

/// The seam most refusal tests want: no transcript resolves, so a stored
/// terminal word keeps its veto (the pre-fix behavior).
fn no_transcript(session: &str) -> Option<i64> {
    let _ = session;
    None
}

/// The user said "promote lead-a792 over fno-books" in chat and the agent
/// recorded it: the next check-in stamps the row. A bare chat row with no
/// words, or one naming another handle, stamps nothing.
#[test]
fn unstamped_row_heals_from_the_users_chat_grant() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tmp("chat-grant");
    let _home = pin_home(&dir);
    let mut row = teamed_row(serde_json::json!({}));
    row.as_object_mut().unwrap().remove("role_scope");
    row.as_object_mut().unwrap().remove("role_level");
    let law = |decision: &str, rationale: &str| {
        serde_json::json!({
            "decision_id": "d-1", "subject": "role-grant:fno-books", "decision": decision,
            "authority_source": "chat_attested", "rationale": rationale,
            "ts": "2026-10-28T12:00:00Z",
        })
    };
    let path = write_registry(&dir, serde_json::json!([row.clone()]));
    for refused in [
        law("lead-a792", ""),
        law("ses-tean on host-1", "user in chat: promote"),
        law("ses-tea on host-1", "user in chat: promote"),
        law("ses-team on host-1 or another", "user in chat: promote"),
        law("someone-else", "user in chat: promote someone-else"),
    ] {
        with_teamed_identity(|| {
            resolve_scope_in(
                None,
                &path,
                &grants(&dir, vec![refused.clone()]),
                &no_transcript,
            )
            .expect_err("no grant names this row");
            resolve_scope_in(
                Some("fno-books"),
                &path,
                &grants(&dir, vec![refused]),
                &no_transcript,
            )
            .unwrap();
        });
        assert_eq!(
            crate::state::load_registry(&path)
                .unwrap()
                .entries
                .first()
                .expect("ungranted registry row")
                .role_level,
            None
        );
    }
    for (decision, explicit) in [
        ("lead-a792", None),
        ("ses-team on host-1", Some("fno-books")),
    ] {
        let path = write_registry(&dir, serde_json::json!([row.clone()]));
        let granted = law(decision, "user in chat: promote lead-a792 over fno-books");
        with_teamed_identity(|| {
            let scope = resolve_scope_in(
                explicit,
                &path,
                &grants(&dir, vec![granted]),
                &no_transcript,
            )
            .expect("heals");
            assert_eq!(scope, crate::territory::canonical_scope("fno-books"));
        });
        let healed = crate::state::load_registry(&path).unwrap();
        assert_eq!(healed.entries[0].role_level, Some(2));
    }
    for requested in ["fno", "fno,fno-books"] {
        let path = write_registry(&dir, serde_json::json!([row.clone()]));
        with_teamed_identity(|| {
            resolve_scope_in(
                Some(requested),
                &path,
                &grants(&dir, vec![law("lead-a792", "user in chat: promote")]),
                &no_transcript,
            )
            .unwrap();
        });
        let refused = crate::state::load_registry(&path).unwrap();
        let ungranted = refused.entries.first().expect("ungranted registry row");
        assert_eq!(ungranted.role_level, None);
        assert_eq!(ungranted.role_scope, None);
    }
    // After `org done` vacates the role, the same grant is spent.
    let spent = write_registry(&dir, serde_json::json!([row]));
    let later = |_: &str| parse_ts("2026-10-28T13:00:00Z");
    let mut after_done = grants(&dir, vec![law("lead-a792", "user in chat: promote")]);
    after_done.vacated_at = &later;
    with_teamed_identity(|| {
        resolve_scope_in(None, &spent, &after_done, &no_transcript)
            .expect_err("a vacated role stays vacated");
    });
    fs::remove_dir_all(&dir).ok();
}

/// A valid chat grant still does not stamp an unstamped row when another
/// live row already holds the same scope: a real rival is a conflict to
/// raise, never a dropped stamp to heal silently over, and healing would
/// mint a second holder of one territory.
#[test]
fn a_live_holder_still_blocks_the_chat_grant_heal() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tmp("chat-grant-rival");
    let _home = pin_home(&dir);
    let mut row = teamed_row(serde_json::json!({}));
    row.as_object_mut().unwrap().remove("role_scope");
    row.as_object_mut().unwrap().remove("role_level");
    let rival = teamed_row(serde_json::json!({
        "name": "lead-rival",
        "harness_session_id": "ses-rival-001",
        "status": "idle",
        "role_level": 2,
        "role_scope": "fno-books",
    }));
    let law = serde_json::json!({
        "decision_id": "d-1", "subject": "role-grant:fno-books", "decision": "lead-a792",
        "authority_source": "chat_attested", "rationale": "user in chat: promote lead-a792 over fno-books",
        "ts": "2026-10-28T12:00:00Z",
    });
    let path = write_registry(&dir, serde_json::json!([row, rival]));
    with_teamed_identity(|| {
        resolve_scope_in(None, &path, &grants(&dir, vec![law]), &no_transcript)
            .expect_err("a live rival holder refuses the heal, valid chat grant or not");
    });
    let after = crate::state::load_registry(&path).unwrap();
    let unstamped = after
        .entries
        .iter()
        .find(|r| r.name == "lead-a792")
        .expect("unstamped row");
    assert_eq!(unstamped.role_level, None, "the row stays unstamped");
    assert_eq!(unstamped.role_scope, None);
    let rival_after = after
        .entries
        .iter()
        .find(|r| r.name == "lead-rival")
        .expect("rival row");
    assert_eq!(rival_after.role_level, Some(2), "the rival keeps its role");
    fs::remove_dir_all(&dir).ok();
}

/// A role event can land in the agents store or in the state root's. Both
/// count, with no raw file beside either. A `holder_dead` row is stored under
/// the type's alias and is not the session giving its role up.
#[test]
fn role_history_reads_both_stores_and_only_what_the_session_gave_up() {
    let dir = tmp("role-history");
    let journals = [dir.join("agents/events.jsonl"), dir.join("events.jsonl")];
    let commit = |journal: &Path, ts: &str, kind: &str, source: &str, data: Value| {
        let row = serde_json::json!({"ts": ts, "type": kind, "source": source, "data": data});
        crate::event_store::append_envelope(journal, &row.to_string(), None).unwrap();
    };
    let gave_up = |cause: &str| serde_json::json!({"scope": "fno", "cause": cause, "holder_session": "ses-a"});
    let [agents, root] = &journals;
    let vacated = "agent_role_vacated";
    commit(
        agents,
        "2026-12-01T00:00:00Z",
        vacated,
        "agents",
        gave_up("stepped_down"),
    );
    commit(
        root,
        "2026-12-02T00:00:00Z",
        vacated,
        "agents",
        gave_up("succession"),
    );
    commit(
        agents,
        "2026-12-03T00:00:00Z",
        "agent_team_vacated",
        "daemon",
        gave_up("holder_dead"),
    );
    commit(
        root,
        "2026-12-04T00:00:00Z",
        "agent_promoted",
        "agents",
        serde_json::json!({"name": "lead-a"}),
    );
    assert!(journals.iter().all(|journal| !journal.exists()));

    assert_eq!(
        newest_vacate(&journals, "ses-a"),
        parse_ts("2026-12-02T00:00:00Z")
    );
    assert_eq!(newest_vacate(&journals, "ses-b"), None);
    assert_eq!(
        newest_promote(&journals, "lead-a"),
        parse_ts("2026-12-04T00:00:00Z")
    );
    fs::remove_dir_all(&dir).ok();
}

fn scope_ids() -> std::collections::HashSet<String> {
    ["x-root".to_string(), "x-kid".to_string()]
        .into_iter()
        .collect()
}

fn close_row(id: &str, created_at: &str, extra: Value) -> Value {
    let mut v = entry(
        id,
        "",
        created_at,
        serde_json::json!({
            "status": "done",
            "completed_at": "2026-10-26T04:00:00+00:00",
        }),
    );
    if let (Value::Object(map), Value::Object(base)) = (&extra, &mut v) {
        for (k, val) in map {
            base.insert(k.clone(), val.clone());
        }
    }
    v
}

#[test]
fn an_inherited_close_still_counts_and_a_filerless_row_counts_as_filed() {
    let rows = [
        // created before generation_start, no filer recorded: inherited
        // close that still counts (old undated backlog behavior kept).
        close_row("x-root", "2026-10-03T22:26:33+00:00", serde_json::json!({})),
        // filed after generation_start, no filer recorded: counts as a
        // filed close - an absence of a filer is not the lead's own hand.
        close_row("x-kid", "2026-10-25T23:00:30+00:00", serde_json::json!({})),
    ];
    let (inherited_open, filed_open, inherited_closed, filed_closed) = scope_split(
        &scope_ids(),
        &rows,
        "2026-10-25T20:13:46+00:00",
        "2026-10-26T01:51:00+00:00",
    );
    assert_eq!(inherited_open, 0);
    assert_eq!(filed_open, 0);
    assert_eq!(inherited_closed, 1);
    assert_eq!(filed_closed, 1);
}

#[test]
fn a_close_three_hours_back_is_inside_the_default_close_window() {
    // 2026-11-25: verdict at 12:42Z, last close 09:30Z, 55m interval.
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-25T12:42:00+00:00").unwrap();
    let start = now - chrono::Duration::seconds(close_window_secs(DEFAULT_CHECKIN_SECS));
    let rows = [close_row(
        "x-root",
        "2026-11-04T02:22:22+00:00",
        serde_json::json!({"completed_at": "2026-11-25T09:30:40+00:00"}),
    )];
    let (_, _, inherited_closed, filed_closed) = scope_split(
        &scope_ids(),
        &rows,
        "2026-11-25T03:57:41+00:00",
        &start.to_rfc3339(),
    );
    assert_eq!(inherited_closed + filed_closed, 1);
}
