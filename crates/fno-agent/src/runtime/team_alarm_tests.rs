use super::*;
use serde_json::json;
use std::path::PathBuf;

const NOW: u64 = 1_788_523_200; // 2026-09-04T12:00 to the second

fn stuck(unclaimed: &[&str]) -> Value {
    json!({"unclaimed": unclaimed, "blocked": [], "unproven_claim": [],
               "in_review": [], "blind": [], "threshold_minutes": 60})
}

fn fold(unclaimed: &[&str]) -> Value {
    json!({"status": "ok", "teams": [], "nodes": [], "stuck": stuck(unclaimed)})
}

fn manifest_team(scope: &str, fold: Value) -> Value {
    json!({
        "holder": "sess-uuid-1", "level": 1, "scope": scope,
        "grantor": "human", "status": "manifest-only", "agree": Value::Null,
        "team_source": "manifest", "manifest_path": "/spaces/w/manifest",
        "scope_nodes": fold,
    })
}

fn payload(teams: Value) -> Value {
    json!({
        "roles": teams, "conflicts": [], "registry_readable": true,
        "graph_readable": true,
        "summary": {"sweep_ran": true, "total": 1, "manifest_only": 1},
    })
}

fn temp_store(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("fno-team-alarm-{name}-{}", std::process::id()))
}

fn seed(path: &Path, scope: &str, ts: &str) {
    std::fs::write(
        path,
        format!(r#"{{"team_empty:{scope}": {{"token": "empty", "ts": "{ts}"}}}}"#),
    )
    .unwrap();
}

#[test]
fn an_empty_team_over_ready_work_raises_past_the_grace() {
    let store = temp_store("raise");
    seed(&store, "alpha", "2026-09-04T11:30:00Z");
    let p = payload(json!([manifest_team("alpha", fold(&["x-1"]))]));
    let (findings, note) = evaluate(&p, &store, NOW).unwrap();
    assert_eq!(note, "");
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.kind, "empty_team");
    assert!(f.key.starts_with("team_empty:alpha@"));
    let line = &f.line;
    // The four contract clauses, as a conjunction of open markers: no
    // terminator is pinned, so a correctly added clause cannot fail this.
    assert!(line.contains("no lead on scope alpha"), "{line}");
    assert!(
        line.contains("team on manifest /spaces/w/manifest"),
        "{line}"
    );
    assert!(line.contains("holder sess-uuid-1"), "{line}");
    assert!(line.contains("0 live rows"), "{line}");
    assert!(line.contains("empty 30m against a 30m grace"), "{line}");
    assert!(line.contains("ready over 60m with no worker"), "{line}");
    assert!(line.contains("x-1"), "{line}");
    assert!(
        line.contains("respawn: fno agent spawn --promote alpha --hand-off"),
        "{line}"
    );
    assert!(line.contains("gates no dispatch"), "{line}");
    std::fs::remove_file(&store).ok();
}

#[test]
fn a_sweep_that_did_not_run_reads_unreadable_never_clear() {
    let store = temp_store("nosweep");
    let mut p = payload(json!([]));
    p["summary"]["sweep_ran"] = json!(false);
    let err = evaluate(&p, &store, NOW).unwrap_err();
    assert!(err.contains("sweep"), "{err}");
    std::fs::remove_file(&store).ok();
}

/// The org payload names its per-scope list `roles`; a payload keyed
/// `teams` reads as unreadable, never as an empty org.
#[test]
fn a_payload_keyed_teams_is_unreadable_not_empty() {
    let store = temp_store("teams-key");
    let mut p = payload(json!([]));
    let map = p.as_object_mut().unwrap();
    let roles = map.remove("roles").unwrap();
    map.insert("teams".to_string(), roles);
    let err = evaluate(&p, &store, NOW).unwrap_err();
    assert!(err.contains("no roles list"), "{err}");
    std::fs::remove_file(&store).ok();
}
