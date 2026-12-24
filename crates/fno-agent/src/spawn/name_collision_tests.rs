use super::*;
use crate::spawn::test_spare::{fake_spare_process as spawn_fake_spare, spare_row};
use std::process::Child;

#[cfg(unix)]
fn spawn_plain_sleeper() -> Child {
    std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap()
}

fn seed(home: &AgentsHome, row: RegistryEntry) {
    state::update_registry(&home.registry_json(), |reg| reg.entries.push(row)).unwrap();
}

fn read_back(home: &AgentsHome, name: &str) -> bool {
    state::load_registry(&home.registry_json())
        .unwrap()
        .find(name)
        .is_some()
}

#[cfg(unix)]
#[test]
fn spawning_over_an_idle_spare_name_reclaims_the_row() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let sock = temp.path().join("pool").join("s.claim.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::write(&sock, b"").unwrap();
    let mut spare = spawn_fake_spare(&sock);
    seed(&home, spare_row("t-idle-lead", spare.id()));
    let registry = state::load_registry(&home.registry_json()).unwrap();
    let resolution = resolve(&home, &registry, "t-idle-lead");
    match resolution {
        Resolution::Reclaimed { pid } => assert_eq!(pid, Some(spare.id())),
        other => panic!("expected a reclaim, got {other:?}"),
    }
    assert!(!read_back(&home, "t-idle-lead"), "the row must be gone");
    // The next spawn over the same name sees no holder at all.
    let registry = state::load_registry(&home.registry_json()).unwrap();
    assert!(matches!(
        resolve(&home, &registry, "t-idle-lead"),
        Resolution::Clear
    ));
    spare.kill().unwrap();
    spare.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn a_live_working_holder_refuses_with_pid_and_the_way_out() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let mut worker = spawn_plain_sleeper();
    seed(&home, spare_row("t-live-lead", worker.id()));
    let registry = state::load_registry(&home.registry_json()).unwrap();
    let resolution = resolve(&home, &registry, "t-live-lead");
    let Resolution::Refuse(line) = resolution else {
        panic!("a non-spare holder must refuse, got {resolution:?}")
    };
    assert!(line.contains("already exists"), "{line}");
    assert!(
        line.contains(&format!("holder pid {}", worker.id())),
        "{line}"
    );
    assert!(line.contains("fno agent session rm t-live-lead"), "{line}");
    assert!(read_back(&home, "t-live-lead"), "the refusal keeps the row");
    worker.kill().unwrap();
    worker.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn a_claimed_spare_still_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let sock = temp.path().join("pool").join("c.claim.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::write(&sock, b"").unwrap();
    let mut spare = spawn_fake_spare(&sock);
    // Claude removes the claim socket when a session takes the spare.
    std::fs::remove_file(&sock).unwrap();
    seed(&home, spare_row("t-claimed", spare.id()));
    let registry = state::load_registry(&home.registry_json()).unwrap();
    let resolution = resolve(&home, &registry, "t-claimed");
    assert!(
        matches!(resolution, Resolution::Refuse(_)),
        "a claimed spare is a working session, got {resolution:?}"
    );
    assert!(read_back(&home, "t-claimed"));
    spare.kill().unwrap();
    spare.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn a_recycled_pid_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let sock = temp.path().join("pool").join("r.claim.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::write(&sock, b"").unwrap();
    let mut spare = spawn_fake_spare(&sock);
    let mut row = spare_row("t-recycled", spare.id());
    // A start-time mismatch means the pid now belongs to a stranger.
    row.pid_start_time = row.pid_start_time.map(|t| t.wrapping_add(1));
    seed(&home, row);
    let registry = state::load_registry(&home.registry_json()).unwrap();
    let resolution = resolve(&home, &registry, "t-recycled");
    assert!(
        matches!(resolution, Resolution::Refuse(_)),
        "a recycled pid is not the recorded holder, got {resolution:?}"
    );
    spare.kill().unwrap();
    spare.wait().unwrap();
}

#[test]
fn a_pidless_row_refuses_with_the_untouched_line() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let mut row = RegistryEntry::default();
    row.name = "t-pidless".into();
    // The store requires a resolvable handle: pidless rows (the claude
    // --cloud shape) carry a session id.
    row.harness = Some("claude".into());
    row.harness_session_id = Some("1e133a42-5b04-4c05-9df1-2c7ae1a4f6d0".into());
    row.cwd = "/tmp".into();
    row.created_at = "2026-11-12T00:00:00Z".into();
    seed(&home, row);
    let registry = state::load_registry(&home.registry_json()).unwrap();
    let Resolution::Refuse(line) = resolve(&home, &registry, "t-pidless") else {
        panic!("a pidless row must refuse")
    };
    assert_eq!(
        line,
        "agent 't-pidless' already exists; use 'fno agent session rm t-pidless' first or pick another name"
    );
}

#[test]
fn a_proved_dead_row_frees_its_name() {
    for (status, name) in [
        (AgentStatus::Exited, "t-exited"),
        (AgentStatus::PermanentDead, "t-permanent"),
        (AgentStatus::Failed, "t-failed"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(temp.path().join("agents"));
        let mut row = RegistryEntry::default();
        row.name = name.into();
        row.harness = Some("claude".into());
        row.harness_session_id = Some("1e133a42-5b04-4c05-9df1-2c7ae1a4f6d0".into());
        row.cwd = "/tmp".into();
        row.created_at = "2026-11-12T00:00:00Z".into();
        row.status = status;
        seed(&home, row);
        let registry = state::load_registry(&home.registry_json()).unwrap();
        let Resolution::Reclaimed { pid } = resolve(&home, &registry, name) else {
            panic!("a {name} corpse must free its name")
        };
        assert_eq!(
            pid, None,
            "a reconciled corpse carries no verified pid for the event"
        );
        assert!(!read_back(&home, name), "the corpse row must be gone");
        let registry = state::load_registry(&home.registry_json()).unwrap();
        assert!(
            matches!(resolve(&home, &registry, name), Resolution::Clear),
            "the next spawn over the freed name sees no holder"
        );
    }
}

#[test]
fn holder_name_free_reads_a_corpse_free_and_a_live_holder_held() {
    for status in [
        AgentStatus::Exited,
        AgentStatus::PermanentDead,
        AgentStatus::Failed,
    ] {
        let mut row = RegistryEntry::default();
        row.name = "t-corpse".into();
        row.harness = Some("claude".into());
        row.harness_session_id = Some("1e133a42-5b04-4c05-9df1-2c7ae1a4f6d0".into());
        row.cwd = "/tmp".into();
        row.created_at = "2026-11-12T00:00:00Z".into();
        row.status = status;
        assert!(
            holder_name_free(&row),
            "{status:?} is a proved-dead corpse: its name is free"
        );
    }
    let mut live = RegistryEntry::default();
    live.name = "t-live".into();
    live.pid = Some(4_000_000_000);
    assert!(
        !holder_name_free(&live),
        "a live pid that answers nothing and wears no spare argv holds its name"
    );
    let mut pidless = RegistryEntry::default();
    pidless.name = "t-pidless-live".into();
    assert!(
        !holder_name_free(&pidless),
        "a live pidless row holds its name byte-kept"
    );
}
