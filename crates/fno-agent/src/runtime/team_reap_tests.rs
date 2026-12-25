use super::*;
use crate::claude_roster::{ClaudeAgentRow, ClaudeAgentsSnapshot};
use std::path::PathBuf;

fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "team-reap-{}-{tag}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Pin the window and (optionally) the graph path: the project config
/// beats the machine's global one, so `3 * 4h = 12h` holds whatever
/// `~/.fno/config.toml` says, and the graph read answers from the fixture
/// instead of the operator's live graph.
fn pin_window(dir: &Path, graph: Option<&Path>) {
    let cfg = dir.join(".fno");
    fs::create_dir_all(&cfg).unwrap();
    let mut body = String::from("[lead]\ncheckin_interval = \"4h\"\n");
    if let Some(graph) = graph {
        body.push_str(&format!("[paths]\ngraph_json = \"{}\"\n", graph.display()));
    }
    fs::write(cfg.join("config.toml"), body).unwrap();
}

fn write_team_manifest(
    root: &Path,
    scope: &str,
    session: &str,
    created_at: &str,
    harness: &str,
) -> PathBuf {
    let path = root
        .join("space-a")
        .join("leads")
        .join(format!("{scope}.md"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = format!(
        "---\nfno_id: 20260919T000000Z-kg1-deadbeef\nscope: {scope}\nshape: pass\n\
             harness: {harness}\nharness_session_id: {session}\nowner_pid: 1\n\
             created_at: {created_at}\nrole_scope: {scope}\nrole_level: 2\n\
             role_grantor: operator\n---\n"
    );
    fs::write(&path, body).unwrap();
    path
}

fn reg_row(name: &str, status: &str, scope: Option<&str>, level: Option<u32>) -> serde_json::Value {
    serde_json::json!({
        "name": name, "cwd": "/tmp", "status": status,
        "created_at": "2026-09-01T00:00:00Z",
        "harness": "claude", "harness_session_id": format!("{name}-session"),
        "role_level": level, "role_scope": scope,
        "role_grantor": scope.map(|_| "operator"),
    })
}

fn registry_file(dir: &Path, rows: &[serde_json::Value]) -> PathBuf {
    let path = dir.join("registry.json");
    crate::registry_store::seed_raw(
        &path,
        serde_json::json!({"schema_version": 11, "agents": rows}).to_string(),
    );
    path
}

fn old_created() -> &'static str {
    "2026-08-01T00:00:00Z"
}

/// A clean roster that lists nobody: absence from it plus an old
/// transcript is the transcript death witness.
fn empty_roster() -> ClaudeAgentsSnapshot {
    ClaudeAgentsSnapshot::known(vec![])
}

fn transcript(age_s: Option<i64>) -> impl Fn(&str) -> Option<i64> {
    move |_| age_s
}

fn events_of(dir: &Path) -> crate::events::EventEmitter {
    crate::events::EventEmitter::new(dir.join("events.jsonl"), "daemon")
}

fn read_events(dir: &Path) -> Vec<serde_json::Value> {
    // The store commit is the write boundary: committed rows carry the
    // event, raw journal bytes are only the pre-store fallback.
    let events = dir.join("events.jsonl");
    if let Ok(rows) = crate::event_store::query_events(&events, &Default::default()) {
        return rows
            .iter()
            .filter_map(|row| serde_json::from_str(&row.line).ok())
            .collect();
    }
    let Ok(content) = fs::read_to_string(&events) else {
        return vec![];
    };
    content
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The positive-death shape: old manifest, and the roster lists the
/// holder in a terminal state - the one receipt that still vacates.
fn dead_fixture(tag: &str, session: &str) -> (PathBuf, PathBuf, PathBuf, String) {
    let dir = tmp(tag);
    pin_window(&dir, None);
    let manifest = write_team_manifest(&dir, "zed", session, old_created(), "claude");
    fs::write(manifest.with_extension("cancelled"), "cancel").unwrap();
    let registry = registry_file(
        &dir,
        &[reg_row("stale-row", "exited", Some("zed"), Some(2))],
    );
    (dir, manifest, registry, session.to_string())
}

/// AC1-ERR: a roster row in a terminal state is positive death evidence;
/// the applied sweep vacates once and emits one receipt.
#[test]
fn a_roster_finished_holder_vacates_under_apply() {
    let (dir, manifest, registry, session) =
        dead_fixture("vacates", "aaaa1111-0000-4000-8000-000000000001");
    let short = &session[..8];
    let roster = || ClaudeAgentsSnapshot::known(vec![ClaudeAgentRow::new(short, Some("stopped"))]);
    let emitter = events_of(&dir);
    let out = sweep(
        &dir,
        &registry,
        &dir,
        &emitter,
        true,
        &roster,
        &transcript(Some(30 * 86_400)),
        Utc::now(),
    );
    assert!(out.unread.is_none(), "{:?}", out.unread);
    assert_eq!(out.vacated.len(), 1, "{:?}", out.kept);
    let v = &out.vacated[0];
    assert_eq!(v.scope, "zed");
    assert_eq!(v.holder_session.as_deref(), Some(session.as_str()));
    assert_eq!(v.inheritor, "operator");
    assert!(v.evidence.contains("state stopped"), "{}", v.evidence);
    assert_eq!(v.cleared_rows, vec!["stale-row".to_string()]);
    assert!(!manifest.exists(), "the live manifest must be gone");
    let vacated = manifest.with_file_name(format!(
        "{}.vacated",
        manifest.file_name().unwrap().to_string_lossy()
    ));
    assert!(vacated.exists(), "the manifest is kept aside for a re-seat");
    let kept = fs::read_to_string(&vacated).unwrap();
    assert!(
        kept.contains(&format!("harness_session_id: {session}")),
        "{kept}"
    );
    assert!(
        !manifest.with_extension("cancelled").exists(),
        "sentinel must be gone"
    );
    // A second pass finds no candidate: the set-aside manifest is
    // invisible to the sweep, so no vacate loop and no event spam.
    let again = sweep(
        &dir,
        &registry,
        &dir,
        &emitter,
        true,
        &roster,
        &transcript(Some(30 * 86_400)),
        Utc::now(),
    );
    assert!(
        again.vacated.is_empty() && again.kept.is_empty(),
        "{:?}",
        again
    );
    let events = read_events(&dir);
    let vacated: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "agent_team_vacated")
        .collect();
    assert_eq!(vacated.len(), 1, "{:?}", events);
    assert_eq!(vacated[0]["data"]["cause"], "holder_dead");
    assert_eq!(vacated[0]["data"]["scope"], "zed");
    assert_eq!(vacated[0]["data"]["inheritor"], "operator");
    assert!(vacated[0]["data"]["evidence"].as_str().is_some());
    // AC7: the terminal row's stale team fields cleared in the same write.
    let rows: serde_json::Value = crate::registry_store::read(&registry).unwrap();
    let stale = &rows["agents"][0];
    assert!(stale["role_scope"].is_null(), "{stale}");
    assert!(stale["role_level"].is_null(), "{stale}");
    assert!(stale["role_grantor"].is_null(), "{stale}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unreadable_or_partial_roster_keeps_everything() {
    for (name, roster) in [
        (
            "unknown",
            Box::new(|| ClaudeAgentsSnapshot::unknown("no roster"))
                as Box<dyn Fn() -> ClaudeAgentsSnapshot>,
        ),
        (
            "partial",
            Box::new(|| ClaudeAgentsSnapshot::Unknown {
                rows: vec![],
                warnings: vec!["a live row has no id".to_string()],
            }) as Box<dyn Fn() -> ClaudeAgentsSnapshot>,
        ),
    ] {
        let tag = format!("roster-{name}");
        let (dir, manifest, registry, _session) =
            dead_fixture(&tag, "cccc3333-0000-4000-8000-000000000003");
        let emitter = events_of(&dir);
        let out = sweep(
            &dir,
            &registry,
            &dir,
            &emitter,
            true,
            &*roster,
            &transcript(Some(30 * 86_400)),
            Utc::now(),
        );
        assert!(out.vacated.is_empty(), "{name}: {:?}", out.vacated);
        assert_eq!(out.kept.len(), 1, "{name}");
        assert!(
            out.kept[0].reason.starts_with("roster"),
            "{}",
            out.kept[0].reason
        );
        assert!(manifest.exists());
        fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn a_rewritten_manifest_refuses_the_vacate() {
    let (dir, manifest, registry, _session) =
        dead_fixture("rewritten", "eeee5555-0000-4000-8000-000000000005");
    let emitter = events_of(&dir);
    // A successor armed between classify and apply: the re-read under the
    // manifest lock names a different session, so the manifest stands.
    // The registry leg ran first (the spawn path's own lock order) and
    // cleared the stale terminal team fields, which is correct whatever
    // the manifest now names.
    let err = vacate(
        &manifest,
        "zed",
        Some("successor-session"),
        &registry,
        "evidence",
        "operator",
        &emitter,
    )
    .unwrap_err();
    assert!(err.contains("now names session"), "{err}");
    assert!(
        manifest.exists(),
        "a refused vacate leaves the manifest standing"
    );
    assert!(read_events(&dir).is_empty());
    let rows: serde_json::Value = crate::registry_store::read(&registry).unwrap();
    assert!(rows["agents"][0]["role_scope"].is_null(), "{rows}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unreadable_registry_vacates_nothing() {
    let dir = tmp("unread");
    pin_window(&dir, None);
    write_team_manifest(
        &dir,
        "zed",
        "bbbb2222-0000-4000-8000-000000000002",
        old_created(),
        "claude",
    );
    let registry = dir.join("registry.json");
    crate::registry_store::seed_raw(&registry, "{not json");
    let emitter = events_of(&dir);
    let out = sweep(
        &dir,
        &registry,
        &dir,
        &emitter,
        true,
        &empty_roster,
        &transcript(Some(30 * 86_400)),
        Utc::now(),
    );
    assert!(out.unread.is_some(), "{:?}", out);
    assert!(out.vacated.is_empty() && out.kept.is_empty());
    assert!(read_events(&dir).is_empty());
    fs::remove_dir_all(&dir).ok();
}
