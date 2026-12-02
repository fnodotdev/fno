use super::*;
use serde_json::json;

fn params(path: &Path, flags: Value) -> Params {
    Params {
        flags: flags.as_object().cloned().unwrap_or_default(),
        path_override: Some(path.to_path_buf()),
    }
}

fn temp_path(tag: &str) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("fno-fs-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    (dir.join("state.json"), dir.display().to_string())
}

fn cleanup(dir: &str) {
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_heartbeat_preserves_the_chain_memory() {
    let (path, dir) = temp_path("t1");
    op_record(&params(
        &path,
        json!({"node": "n-1", "link": "codex", "now": 100.0}),
    ))
    .unwrap();
    let out = op_heartbeat(&params(
        &path,
        json!({"candidates": 3, "refused": 1, "silent": 2, "now": 200.0}),
    ))
    .unwrap();
    assert_eq!(out["ts"], json!(200.0));
    let payload = read_fleet_state(&path);
    assert_eq!(payload["candidates"], json!(3));
    assert_eq!(payload["chains"]["n-1"]["links"], json!(["codex"]));
    cleanup(&dir);
}

#[test]
fn links_accumulate_and_do_not_duplicate() {
    let (path, dir) = temp_path("t3");
    op_record(&params(
        &path,
        json!({"node": "n", "link": "codex", "now": 1.0}),
    ))
    .unwrap();
    op_record(&params(
        &path,
        json!({"node": "n", "link": "claude", "now": 2.0}),
    ))
    .unwrap();
    let links = op_record(&params(
        &path,
        json!({"node": "n", "link": "codex", "now": 3.0}),
    ))
    .unwrap();
    assert_eq!(links, json!(["codex", "claude"]));
    cleanup(&dir);
}

#[test]
fn a_walk_older_than_the_ttl_is_forgotten() {
    let (path, dir) = temp_path("t6");
    op_record(&params(
        &path,
        json!({"node": "n", "link": "codex", "now": 0.0}),
    ))
    .unwrap();
    let fresh = op_links(&params(&path, json!({"node": "n", "now": 3600.0}))).unwrap();
    assert_eq!(fresh, json!(["codex"]));
    let aged = op_links(&params(&path, json!({"node": "n", "now": 25.0 * 3600.0}))).unwrap();
    assert_eq!(aged, json!([]));
    cleanup(&dir);
}

#[test]
fn an_unknown_flag_refuses_instead_of_becoming_a_node_id() {
    let err = parse_args(&["links".to_string(), "--json".to_string()])
        .err()
        .expect("unknown flag refuses");
    assert!(err.contains("--json"), "{err}");
    // A known flag still parses.
    let (op, params) = parse_args(&[
        "links".to_string(),
        "n-1".to_string(),
        "--now".to_string(),
        "5".to_string(),
    ])
    .unwrap();
    assert_eq!(op, "links");
    assert_eq!(params.get("node").and_then(Value::as_str), Some("n-1"));
    assert_eq!(params.get("now").and_then(Value::as_f64), Some(5.0));
}
