use super::*;
use serde_json::json;

/// Interlocked, restoring env scope: holds the shared env lock and
/// restores the variables these tests pin on drop, so an assert-panic
/// mid-test cannot leak a pin toward a deleted tempdir into every later
/// test in the process.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn take() -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = ["FNO_CONFIG", "FNO_HOME", "FNO_CLAIMS_ROOT"]
            .iter()
            .map(|var| (*var, std::env::var_os(var)))
            .collect();
        Self { _lock: lock, saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (var, saved) in &self.saved {
            match saved {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}

fn env_guard() -> EnvGuard {
    EnvGuard::take()
}

fn write_fixture(
    dir: &Path,
    config: &str,
    graph: Value,
    registry_rows: Value,
) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("config.toml"), config).unwrap();
    crate::graph_store::seed_rows(
        &dir.join("graph.json"),
        graph["entries"].as_array().unwrap(),
    )
    .unwrap();
    let registry_path = dir.join("registry.json");
    crate::registry_store::seed_raw(&registry_path, registry_rows.to_string());
    (dir.to_path_buf(), registry_path)
}

const BASE_CONFIG: &str = "\
[active_backlog]
enabled = true
interval = \"5m\"
failure_limit = 3
max_concurrent = 2
[[work.workspaces.main.projects]]
name = \"alpha\"
path = \"/repo/alpha\"
";

fn graph_fixture() -> Value {
    json!({"entries": [
        {"id": "e-1", "type": "epic", "project": "alpha", "status": "in_progress", "priority": "p1"},
        {"id": "e-1a", "parent": "e-1", "project": "alpha", "status": "ready", "priority": "p1"},
        {"id": "e-loose", "project": "alpha", "status": "ready", "priority": "p1"},
        {"id": "e-outs", "project": "beta", "status": "ready", "priority": "p1"}
    ]})
}

fn registry_fixture() -> Value {
    let mut v = json!({"agents": [
        {"name": "lead-a", "status": "live", "role_scope": "e-1", "role_level": 2,
         "cwd": "/repo/alpha", "harness": "claude", "created_at": "2026-09-07T00:00:00Z"},
        {"name": "w-1", "status": "live", "node": "e-1a", "cwd": "/repo/alpha", "harness": "claude", "created_at": "2026-09-07T00:00:00Z",
         "pid": std::process::id()},
        {"name": "w-2", "status": "exited", "node": "e-1a", "cwd": "/repo/alpha", "harness": "claude", "created_at": "2026-09-07T00:00:00Z"}
    ]});
    v["schema_version"] = json!(crate::state::REGISTRY_SCHEMA_VERSION);
    v
}

fn fixture_env() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    std::env::set_var("FNO_CLAIMS_ROOT", tmp.path());
    let (cwd, registry) =
        write_fixture(tmp.path(), BASE_CONFIG, graph_fixture(), registry_fixture());
    (tmp, cwd, registry)
}

#[test]
fn resolve_returns_teamed_and_leadless_territories_in_scope_order() {
    let _env = env_guard();
    let (_tmp, cwd, registry) = fixture_env();
    let ts = resolve_territories(&cwd, &registry).unwrap();
    let scopes: Vec<&str> = ts.iter().map(|t| t.key.as_str()).collect();
    // The rung-2 team over e-1 (rooted in alpha) plus alpha's loose
    // rung-1 territory: the team rules its descendants, not the
    // project's parentless nodes. Teams come first in scope order, then
    // the leadless loose territories sorted - the recorded Python order.
    assert_eq!(scopes, ["e-1", "alpha"]);
    assert_eq!(ts[0].rung, 2);
    assert!(!ts[0].leadless);
    assert_eq!(ts[0].members, ["e-1"]);
    assert_eq!(ts[0].project, "alpha");
    assert_eq!(ts[1].rung, 1);
    assert!(ts[1].leadless);
    assert_eq!(ts[1].project, "alpha");
    assert_eq!(ts[1].cwd, "/repo/alpha");
}

#[test]
fn an_unreadable_graph_is_unknown_never_an_empty_list() {
    let _env = env_guard();
    let tmp = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    let (_cwd, _) = write_fixture(
        tmp.path(),
        BASE_CONFIG,
        json!({"entries": []}),
        json!({"schema_version": 1, "agents": []}),
    );
    // The registry shares graph.db with its own root, so it lives under
    // a second root here: only the graph reads corrupt.
    let registry = tmp.path().join("registry-root").join("registry.json");
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    crate::registry_store::seed_raw(&registry, registry_fixture().to_string());
    // The store is graph.db beside the anchor name; absent reads as an
    // empty store (open creates it), so unreadable = corrupt db file.
    let db = crate::backlog::database_path(&tmp.path().join("graph.json"));
    std::fs::write(&db, b"not a database").unwrap();
    let err = resolve_territories(&tmp.path().to_path_buf(), &registry).unwrap_err();
    assert!(err.0.contains("graph unreadable"), "{err}");
    crate::paths::pin_test_claims_root(tmp.path());
    let rows = territory_rows(&tmp.path().to_path_buf(), &registry);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["membership"], "unknown");
    assert!(
        rows[0]["reason"]
            .as_str()
            .unwrap()
            .contains("graph unreadable"),
        "{rows:?}"
    );
}

#[test]
fn an_unreadable_registry_is_unknown_never_no_leads() {
    let _env = env_guard();
    let tmp = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    let (_cwd, _registry) = write_fixture(
        tmp.path(),
        BASE_CONFIG,
        graph_fixture(),
        json!({"agents": []}),
    );
    // A MISSING registry reads as an empty one (fail-open, the Python
    // loader's contract); a CORRUPT one is the unknown case.
    crate::registry_store::seed_raw(&tmp.path().join("registry.json"), "{not json");
    let registry = tmp.path().join("registry.json");
    let err = resolve_territories(&tmp.path().to_path_buf(), &registry).unwrap_err();
    assert!(err.0.contains("registry unreadable"), "{err}");
}

#[test]
fn facts_coerce_with_the_python_truth_table() {
    let _env = env_guard();
    let tmp = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::fs::write(
        tmp.path().join("config.toml"),
        r#"[active_backlog]
enabled = "banana"
interval = "0s"
failure_limit = "x"
max_concurrent = 0
"#,
    )
    .unwrap();
    let facts = active_backlog_facts(tmp.path());
    assert_eq!(
        facts.enabled,
        Ok(false),
        "an ambiguous scalar fails safe to off"
    );
    assert_eq!(facts.interval_seconds, None, "an invalid interval disables");
    assert_eq!(facts.failure_limit, 3, "a bad scalar drops to the default");
    assert_eq!(
        facts.max_concurrent, 1,
        "a non-positive cap drops to the default"
    );
}

#[test]
fn territory_rows_project_the_ac7_row_shape() {
    let _env = env_guard();
    let (tmp, cwd, registry) = fixture_env();
    // The live count reads claim lockfiles (the holder of record), so
    // the fixture seeds the claim w-1's registry row implies.
    acquire_node_claim(tmp.path(), "e-1a", Some(std::process::id()), None, false);
    let rows = territory_rows(&cwd, &registry);
    assert_eq!(rows.len(), 2);
    let loose = rows.iter().find(|r| r["scope"] == "alpha").unwrap();
    let teamed = rows.iter().find(|r| r["scope"] == "e-1").unwrap();
    assert_eq!(loose["leadless"], true);
    assert_eq!(loose["rung"], 1);
    assert_eq!(loose["live"], 0);
    assert_eq!(loose["cap"], 4);
    assert_eq!(teamed["holder"], "lead-a");
    assert_eq!(teamed["mission"], "e-1");
    assert_eq!(teamed["live"], 1, "w-1 works e-1a inside the team scope");
}

/// The row's cap binds a per-territory override when the scope is in
/// agents.territory_caps; a territory not in the map keeps the default.
#[test]
fn territory_rows_bind_a_per_territory_override() {
    let _env = env_guard();
    let (tmp, cwd, registry) = fixture_env();
    let config_path = tmp.path().join("config.toml");
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    config.push_str("\n[agents.territory_caps]\nalpha = 2\n");
    std::fs::write(&config_path, config).unwrap();

    let rows = territory_rows(&cwd, &registry);
    let alpha = rows.iter().find(|r| r["scope"] == "alpha").unwrap();
    assert_eq!(
        alpha["cap"], 2,
        "the override binds the alpha loose territory"
    );
    let teamed = rows.iter().find(|r| r["scope"] == "e-1").unwrap();
    assert_eq!(
        teamed["cap"], 4,
        "a territory not in the map keeps the default"
    );
}

fn acquire_node_claim(
    root: &Path,
    node: &str,
    pid: Option<u32>,
    ttl_ms: Option<i64>,
    pid_unavailable: bool,
) -> crate::claims::ClaimRecord {
    match crate::claims::acquire(
        &format!("node:{node}"),
        "target-session:test",
        crate::claims::AcquireOpts {
            pid,
            ttl_ms,
            pid_unavailable,
            root: Some(root.to_path_buf()),
            events_dir: Some(root.to_path_buf()),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Acquired(record) => record,
        other => panic!("node claim fixture failed: {other:?}"),
    }
}

#[test]
fn shared_territory_rows_discard_full_node_payloads() {
    let rows = vec![
        json!({"id": "x-held", "parent": "x-parent", "project": "fno", "status": "in_progress", "sessions": [{"transcript": "large payload"}], "details": "large body"}),
    ];
    let projected = project_rows(&rows);
    assert_eq!(
        projected,
        vec![
            json!({"id": "x-held", "parent": "x-parent", "project": "fno", "status": "in_progress"})
        ]
    );
}
