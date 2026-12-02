use super::*;
use crate::claims::EnvVarGuard;
use serde_json::json;

const A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const B: &str = "bbbbbbbb-2222-4222-8222-222222222222";

/// One hermetic store and config per test. The guards restore the env
/// on drop; the lock holds every env reader out while they are set.
struct Fixture {
    _lock: std::sync::MutexGuard<'static, ()>,
    _env: Vec<EnvVarGuard>,
    _dir: tempfile::TempDir,
    graph: std::path::PathBuf,
}

fn fixture(style_off: bool) -> Fixture {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.yaml");
    std::fs::write(&settings, "schema_version: 1\n").unwrap();
    let mut env = vec![
        EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", settings.to_str().unwrap()),
        EnvVarGuard::set("FNO_CONFIG", settings.to_str().unwrap()),
    ];
    env.push(EnvVarGuard::set(
        "FNO_STYLE_ENFORCE",
        if style_off { "0" } else { "1" },
    ));
    let graph = dir.path().join("graph.json");
    let node = json!({"id": "zz-0001", "slug": "slug-zz-0001", "title": "seed node",
                          "status": "ready", "priority": "p2"});
    crate::graph_store::seed_rows_with_slugs(&graph, &[node]).unwrap();
    Fixture {
        _lock: lock,
        _env: env,
        _dir: dir,
        graph,
    }
}

fn vote(graph: &Path, argv: &[&str], sid: Option<&str>) -> (i32, String, String) {
    let tail: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_with(
        &tail,
        sid.map(str::to_string),
        sid.map(|_| "codex".to_string()),
        graph,
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn encounters(graph: &Path) -> Vec<Value> {
    crate::graph_store::read_rows(graph)
        .unwrap()
        .into_iter()
        .find(|r| r["id"] == "zz-0001")
        .and_then(|r| r.get("encounters").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

#[test]
fn each_refusal_has_its_exit_code_and_marker() {
    let f = fixture(true);
    // A typo is a usage error: 2, distinct from every refusal below.
    assert_eq!(
        vote(&f.graph, &["zz-0001", "--evidenc", "x."], Some(A)).0,
        2
    );
    let (code, _, err) = vote(&f.graph, &["zz-0001", "-e", "   "], Some(A));
    assert_eq!((code, err.contains("evidence")), (1, true), "{err}");
    let (code, _, err) = vote(&f.graph, &["zz-0001", "-e", "hit a wall."], None);
    assert_eq!((code, err.contains("fno whoami")), (5, true), "{err}");
    let (code, _, err) = vote(&f.graph, &["zz-9999", "-e", "hit a wall."], Some(A));
    assert_eq!((code, err.contains("no node resolves")), (1, true), "{err}");
    assert!(encounters(&f.graph).is_empty());
}

#[test]
fn one_session_votes_once_and_a_second_session_votes_freely() {
    let f = fixture(true);
    let (code, out, _) = vote(&f.graph, &["zz-0001", "-e", "cost me a rerun."], Some(A));
    assert_eq!(code, 0);
    assert!(out.contains("session aaaaaaaa, 1 total"), "{out}");
    let (code, _, err) = vote(&f.graph, &["slug-zz-0001", "-e", "again."], Some(A));
    assert_eq!(code, 3);
    assert!(err.contains("fno backlog note"), "{err}");
    assert_eq!(vote(&f.graph, &["zz-0001", "-e", "me too."], Some(B)).0, 0);
    assert_eq!(encounters(&f.graph).len(), 2);
}
