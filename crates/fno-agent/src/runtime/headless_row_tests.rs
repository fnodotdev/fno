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
    stamp_spawn(&home, "t-once", "claude", "/w", 42, true, None);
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

    // A failed turn removes its stamp row and disarms the exit watch, keyed
    // by name AND pid: a same-name row from another session (other pid, own
    // sid) survives untouched. Removal by name alone would delete it. Both
    // rows land as the legacy file BEFORE the first store call: the first
    // store call migrates the file into the graph store and the path
    // becomes a fence folder no plain write reaches.
    let home = tmp_home("settle");
    let mut ours = RegistryEntry::default();
    ours.name = "t-settle".into();
    ours.harness = Some("codex".into());
    ours.substrate = Some("headless".into());
    ours.pid = Some(51);
    ours.status = AgentStatus::Spawning;
    ours.watch = true;
    let mut stranger = RegistryEntry::default();
    stranger.name = "t-settle".into();
    stranger.pid = Some(77);
    stranger.harness_session_id = Some("sess_2c9d44ee-3333-4333-8333-333333333333".into());
    let mut reg = state::Registry::default();
    reg.entries = vec![ours, stranger];
    let json = serde_json::to_string(&reg).unwrap();
    std::fs::write(home.registry_json(), json).unwrap();
    remove_spawn_stamp(&home, "t-settle", 51);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let stranger = reg
        .entries
        .iter()
        .find(|e| e.name == "t-settle")
        .expect("the stranger's row survives the stamp removal");
    assert_eq!(stranger.pid, Some(77));
    let stamp_gone = !reg
        .entries
        .iter()
        .any(|e| e.name == "t-settle" && e.pid == Some(51));
    assert!(stamp_gone, "our own stamp row is removed");
    std::fs::remove_dir_all(home.root()).ok();
}

#[test]
fn an_unwatched_spawn_stamp_keeps_the_row_off_the_sideline() {
    let home = tmp_home("unwatched");
    let me = std::process::id();
    stamp_spawn(&home, "t-quiet", "claude", "/w", me, false, None);
    let watch_of = |home: &AgentsHome| {
        let reg = state::load_registry(&home.registry_json()).unwrap();
        let row = reg.entries.iter().find(|e| e.name == "t-quiet").unwrap();
        (row.is_headless_once(), row.watch, row.pid)
    };
    assert_eq!(watch_of(&home), (true, false, Some(me)));
    // A repeat of the name is a new run: its own opt-in decides the place.
    stamp_spawn(&home, "t-quiet", "claude", "/w", me, true, None);
    assert_eq!(watch_of(&home), (true, true, Some(me)));
    stamp_spawn(&home, "t-quiet", "claude", "/w", me, false, None);
    assert_eq!(watch_of(&home), (true, false, Some(me)));
    std::fs::remove_dir_all(home.root()).ok();
}

#[test]
fn a_spawn_stamp_never_rewrites_a_live_interactive_row_that_shares_the_name() {
    let home = tmp_home("live-name");
    {
        let mut reg = state::Registry::default();
        reg.entries.push(live_claude_row("t-thread"));
        let json = serde_json::to_string(&reg).unwrap();
        std::fs::write(home.registry_json(), json).unwrap();
    }
    stamp_spawn(&home, "t-thread", "claude", "/w", 42, false, None);
    stamp_exit(&home, "t-thread", Some(0));
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().unwrap();
    assert!(!row.is_headless_once());
    assert_eq!(row.status, AgentStatus::Live);
    assert_eq!(row.pid, None);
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

#[test]
fn a_sid_stamped_one_shot_row_holds_its_session_and_a_live_row_sharing_the_name_is_left_alone() {
    // The one-shot arm: the parent stamps the child's pre-minted session id,
    // so the row is born holding the sid. find_row with no FNO_AGENT_SELF
    // match answers Some only through that sid: that is the mint
    // precondition, so prepare_mint returns None and no t- row appears.
    let home = tmp_home("sid-hold");
    stamp_spawn(
        &home,
        "blueprint-judge-x",
        "claude",
        "/w",
        42,
        false,
        Some("11111111-2222-4333-8444-555555555555"),
    );
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().unwrap();
    assert_eq!(row.name, "blueprint-judge-x");
    assert_eq!(row.substrate.as_deref(), Some("headless"));
    assert_eq!(
        row.harness_session_id.as_deref(),
        Some("11111111-2222-4333-8444-555555555555")
    );
    assert!(crate::session_report::find_row(
        &reg.entries,
        "claude",
        "11111111-2222-4333-8444-555555555555",
        None,
    )
    .is_some());
    std::fs::remove_dir_all(home.root()).ok();

    // The guard arm: a live interactive row already holds the name. The
    // stamp refuses, leaves its sid-less identity intact, and adds no row.
    let home = tmp_home("sid-live");
    {
        let mut reg = state::Registry::default();
        reg.entries.push(live_claude_row("blueprint-judge-x"));
        let json = serde_json::to_string(&reg).unwrap();
        std::fs::write(home.registry_json(), json).unwrap();
    }
    stamp_spawn(
        &home,
        "blueprint-judge-x",
        "claude",
        "/w",
        43,
        false,
        Some("99999999-8888-4777-8666-555555555555"),
    );
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().unwrap();
    assert!(!row.is_headless_once());
    assert_eq!(row.harness_session_id, None);
    std::fs::remove_dir_all(home.root()).ok();
}
