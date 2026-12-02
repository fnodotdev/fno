use super::*;
use crate::paths::AgentsHome;

fn tmp_home(tag: &str) -> AgentsHome {
    let dir = std::env::temp_dir().join(format!(
        "fno-headless-row-{tag}-{}-{}",
        std::process::id(),
        crate::claims::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    AgentsHome::at(dir)
}

fn live_claude_row(name: &str) -> RegistryEntry {
    let mut entry = RegistryEntry::default();
    entry.name = name.to_string();
    entry.harness = Some("claude".to_string());
    entry.status = AgentStatus::Live;
    entry
}

#[test]
fn spawn_stamp_inserts_then_exit_stamp_retires_by_name() {
    let home = tmp_home("roundtrip");
    stamp_spawn(&home, "t-once", "claude", "/w", 42);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let row = reg.entries.iter().find(|e| e.name == "t-once").unwrap();
    assert_eq!(row.substrate.as_deref(), Some("headless"));
    assert!(row.watch, "a row a person asked to watch keeps its place");
    assert_eq!(row.pid, Some(42));
    assert_eq!(row.status, AgentStatus::Spawning);

    stamp_exit(&home, "t-once", Some(2));
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let row = reg.entries.iter().find(|e| e.name == "t-once").unwrap();
    assert_eq!(row.status, AgentStatus::Exited);
    assert_eq!(row.result, Some(HeadlessResult::Failed));
    std::fs::remove_dir_all(home.root()).ok();
}

#[test]
fn exit_stamp_refuses_a_row_without_the_headless_stamp() {
    let home = tmp_home("interactive-guard");
    {
        let mut reg = state::Registry::default();
        reg.entries.push(live_claude_row("t-live"));
        let json = serde_json::to_string(&reg).unwrap();
        std::fs::write(home.registry_json(), json).unwrap();
    }
    stamp_exit(&home, "t-live", Some(0));
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let row = reg.entries.iter().find(|e| e.name == "t-live").unwrap();
    assert_eq!(row.status, AgentStatus::Live);
    assert_eq!(row.result, None);
    // An unknown name writes nothing at all.
    stamp_exit(&home, "t-never-was", Some(0));
    assert!(state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .iter()
        .all(|e| e.name != "t-never-was"));
    std::fs::remove_dir_all(home.root()).ok();
}
