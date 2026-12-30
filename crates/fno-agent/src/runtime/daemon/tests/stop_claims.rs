//! Stop/rm claim release (x-9c91 change 5): the response-keyed release gate.

use super::*;
use crate::daemon::stop::{attach_stopped_claims_release, handle_stop};

/// The pid no OS reports as alive (rm_refusal.rs uses the same token).
const GONE_PID: i64 = i32::MAX as i64;

/// The directory state a zero-scan verdict must carry: for every dir the
/// receipt named, whether it exists and what it holds at assert time. A zero
/// scan is only honest when the message shows what the scan would have seen.
fn dir_listing(claims: &Value) -> String {
    let mut out = String::new();
    for field in ["dirs", "read_dirs"] {
        let Some(dirs) = claims.get(field).and_then(Value::as_array) else {
            continue;
        };
        for dir in dirs {
            let Some(dir) = dir.as_str() else { continue };
            let path = std::path::Path::new(dir);
            let entries = std::fs::read_dir(path)
                .map(|rd| {
                    let names: Vec<String> = rd
                        .filter_map(Result::ok)
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    format!("{} entries [{}]", names.len(), names.join(", "))
                })
                .unwrap_or_else(|e| format!("unreadable: {e}"));
            out.push_str(&format!(
                " {field}={} exists={} {entries};",
                path.display(),
                path.exists()
            ));
        }
    }
    out
}

fn write_stop_claim(
    dir: &std::path::Path,
    key: &str,
    holder: &str,
    pid: i64,
    session: Option<&str>,
) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let body = json!({
        "schema_version": 1,
        "key": key,
        "holder": holder,
        "acquired_at": 1,
        "pid": pid,
        "host": "",
        "machine_id": crate::claims::machine_id(),
        "expires_at": Value::Null,
        "pid_provenance": "session-prover",
        "session_id": session,
    });
    let path = dir.join(format!("{}.lock", crate::claims::encode_key(key)));
    crate::claim_store::seed_yaml_at_path(&path, &body.to_string());
    path
}

/// AC5-EDGE: a `stopped: false` response (a codex interrupt that did not
/// settle) releases nothing: no claim file changes and the response carries
/// no `claims` key.
#[tokio::test]
async fn a_stopped_false_response_releases_nothing() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = short_home("stopclaimsfalse");
    let mut row = claude_rm_row("w1", "aaabbb21", "aaabbb21-1111-2222-3333-444444444444");
    row.status = AgentStatus::Live;
    state::update_registry(&home.registry_json(), |registry| registry.entries.push(row)).unwrap();
    let claims_root = home.root().join("claims-root");
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    std::env::set_var("FNO_SPACES_DIR", home.root().join("spaces"));
    let claim_path = write_stop_claim(
        &claims_root.join(".fno/claims"),
        "node:x-edge",
        "spawn-handover:w1",
        GONE_PID,
        None,
    );
    let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
    let request = Request::new(1, "agent.stop", json!({"name": "w1"}));
    let mut response = Response::ok(1, json!({"stopped": false, "backend": "codex-thread"}));
    attach_stopped_claims_release(&ctx, &request, "stop", &mut response, None).await;

    let result = response.result().unwrap();
    assert!(
        result.get("claims").is_none(),
        "a refused stop carries no claims receipt"
    );
    assert!(
        crate::claim_store::read_at_path(&claim_path)
            .unwrap()
            .is_some(),
        "the claim must stay held"
    );
    std::env::remove_var("FNO_CLAIMS_ROOT");
    std::env::remove_var("FNO_SPACES_DIR");
    std::fs::remove_dir_all(home.root()).ok();
}

/// The positive twin: a confirmed stop releases the stopped holder's
/// provably-dead claim and rides the receipt on the response under `claims`.
#[tokio::test]
async fn a_confirmed_stop_releases_the_stopped_holders_dead_claims() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = short_home("stopclaimsyes");
    let mut row = claude_rm_row("w1", "aaabbb22", "aaabbb22-1111-2222-3333-444444444444");
    row.status = AgentStatus::Live;
    state::update_registry(&home.registry_json(), |registry| registry.entries.push(row)).unwrap();
    let claims_root = home.root().join("claims-root");
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    std::env::set_var("FNO_SPACES_DIR", home.root().join("spaces"));
    let claim_path = write_stop_claim(
        &claims_root.join(".fno/claims"),
        "node:x-stop",
        "spawn-handover:w1",
        GONE_PID,
        None,
    );
    let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
    let request = Request::new(1, "agent.stop", json!({"name": "w1"}));
    let mut response = Response::ok(1, json!({"stopped": true, "short_id": "aaabbb22"}));
    attach_stopped_claims_release(&ctx, &request, "stop", &mut response, None).await;

    let claims = response
        .result()
        .unwrap()
        .get("claims")
        .cloned()
        .expect("a confirmed stop rides the claims receipt");
    let released = claims.get("released").and_then(Value::as_array).unwrap();
    assert_eq!(
        released.len(),
        1,
        "{claims}; at assert time: {}",
        dir_listing(&claims)
    );
    assert_eq!(released[0]["key"], "node:x-stop");
    assert!(
        crate::claim_store::read_at_path(&claim_path)
            .unwrap()
            .is_none(),
        "the dead claim is gone"
    );
    std::env::remove_var("FNO_CLAIMS_ROOT");
    std::env::remove_var("FNO_SPACES_DIR");
    std::fs::remove_dir_all(home.root()).ok();
}

/// A `sleep` this test started, ended on every exit path through Drop: the
/// pid leg proves liveness against a process the test started, never one it
/// found, and nothing outlives the assertion that killed it.
struct OwnedSleep(std::process::Child);

impl OwnedSleep {
    fn spawn() -> OwnedSleep {
        OwnedSleep(
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep"),
        )
    }
}

impl Drop for OwnedSleep {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The gone-or-recycled composite the daemon's own proofs use: a recycled
/// pid reads gone for the original incarnation, so the assertion never
/// races an OS pid reuse.
fn pid_gone(pid: u32, start: Option<u64>) -> bool {
    crate::runtime::daemon::pid_confirmed_dead(pid)
        || crate::runtime::daemon::pid_recycled(pid, start)
}

/// AC1 + AC2 + AC4 + AC5: a stored-Exited row is a claim to check, not an
/// answer. Arm 1 replays the 0.0.24 incident (two stops, one live process):
/// the stop ends the pid on the normal claude path, releases the stopped
/// holder's claims, and journals a real stop. Arm 2 answers an unreadable
/// roster with an error naming what could not be read, never `stopped`.
/// Arm 3 keeps a non-claude row with a live pid out of the no-op arm, which
/// reports `stopped: true` while stopping nothing. Arm 4 refuses a claude
/// row whose live pid carries no recorded start time: the pid can belong to
/// another program, and fno did not signal it.
#[tokio::test]
async fn a_stored_exited_row_is_proved_before_any_answer_or_kill() {
    // Arm 1: a claude row stored Exited whose pid still runs.
    {
        let _env = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let roster_home = short_home("stopclaimsdemo");
        let roster_dir = roster_home.root().join("roster-dir");
        std::fs::create_dir_all(&roster_dir).unwrap();
        std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &roster_dir);
        let home = short_home("stopclaimsprove");
        let sleep = OwnedSleep::spawn();
        let pid = sleep.0.id();
        let start = crate::runtime::process_probe::process_start_time(pid);
        let mut row = claude_rm_row("w1", "", "aaabbb21-1111-2222-3333-444444444444");
        row.pid = Some(pid);
        row.pid_start_time = start;
        state::update_registry(&home.registry_json(), |registry| registry.entries.push(row))
            .unwrap();
        let claims_root = home.root().join("claims-root");
        std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
        std::env::set_var("FNO_SPACES_DIR", home.root().join("spaces"));
        let claim_path = write_stop_claim(
            &claims_root.join(".fno/claims"),
            "node:x-prove",
            "spawn-handover:w1",
            GONE_PID,
            None,
        );
        let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
        let request = Request::new(1, "agent.stop", json!({"name": "w1"}));
        let response = handle_stop(&ctx, &request).await;
        let result = response.result().cloned().unwrap();
        assert_eq!(result.get("stopped"), Some(&json!(true)), "{result}");
        assert_eq!(result.get("backend"), Some(&json!("claude")), "{result}");
        assert!(
            result.get("already_exited").is_none(),
            "a live pid is stopped, not waved through: {result}"
        );
        assert!(
            pid_gone(pid, start),
            "the owned sleep must be gone under a stopped:true"
        );
        let claims = result
            .get("claims")
            .cloned()
            .unwrap_or_else(|| panic!("claims receipt missing: {result}"));
        let released = claims
            .get("released")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("claims receipt lists releases: {claims}"));
        assert_eq!(released.len(), 1, "{claims}");
        assert!(
            crate::claim_store::read_at_path(&claim_path)
                .unwrap()
                .is_none(),
            "the dead claim is released by the proved stop"
        );
        let events = read_events(&home);
        let stopped = events
            .iter()
            .find(|event| event.pointer("/type") == Some(&json!("agent_stopped")))
            .unwrap_or_else(|| panic!("the proved stop journals agent_stopped: {events:?}"));
        assert_eq!(
            stopped.pointer("/data/backend"),
            Some(&json!("claude")),
            "the journal names the backend it stopped: {stopped}"
        );
        assert_ne!(
            stopped.pointer("/data/reason"),
            Some(&json!("already_exited")),
            "the journal carries a real stop, not the wave-through: {stopped}"
        );
        let registry = state::load_registry(&home.registry_json()).unwrap();
        let stamped = &registry
            .entries
            .iter()
            .find(|e| e.name == "w1")
            .unwrap()
            .stop;
        let stamped = stamped.as_ref().expect("the stop is recorded");
        assert_eq!(stamped.by, "stop-command");
        std::env::remove_var("FNO_CLAIMS_ROOT");
        std::env::remove_var("FNO_SPACES_DIR");
        std::env::remove_var("FNO_CLAUDE_DAEMON_DIR");
        std::fs::remove_dir_all(home.root()).ok();
        std::fs::remove_dir_all(roster_home.root()).ok();
        drop(sleep);
    }
    // Arm 2: a claude row with a session id, no pid and no transport, under a
    // garbage roster: the proof cannot read, so the stop answers an error and
    // stamps nothing.
    {
        let _env = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let roster_home = short_home("stopclaimsgone");
        let roster_dir = roster_home.root().join("roster-dir");
        std::fs::create_dir_all(&roster_dir).unwrap();
        std::fs::write(roster_dir.join("roster.json"), "not a roster at all").unwrap();
        std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &roster_dir);
        let home = short_home("stopclaimsunreadable");
        let row = claude_rm_row("w2", "", "aaabbb23-1111-2222-3333-444444444444");
        state::update_registry(&home.registry_json(), |registry| registry.entries.push(row))
            .unwrap();
        let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
        let request = Request::new(1, "agent.stop", json!({"name": "w2"}));
        let response = handle_stop(&ctx, &request).await;
        match &response.payload {
            crate::protocol::ResponsePayload::Err(e) => {
                assert_eq!(e.code, ErrorCode::InvalidStatus);
                assert!(
                    e.message.contains("could not read"),
                    "the refusal names the unreadable proof: {}",
                    e.message
                );
            }
            other => panic!("an unreadable proof must not answer stopped: {other:?}"),
        }
        let registry = state::load_registry(&home.registry_json()).unwrap();
        let entry = registry.entries.iter().find(|e| e.name == "w2").unwrap();
        assert!(
            entry.stop.is_none(),
            "no stop is recorded over a proof that could not read"
        );
        std::env::remove_var("FNO_CLAUDE_DAEMON_DIR");
        std::fs::remove_dir_all(home.root()).ok();
        std::fs::remove_dir_all(roster_home.root()).ok();
    }
    // Arm 3: the no-op guard.
    {
        let _env = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let roster_home = short_home("stopclaimsnoopd");
        let roster_dir = roster_home.root().join("roster-dir");
        std::fs::create_dir_all(&roster_dir).unwrap();
        std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &roster_dir);
        let home = short_home("stopclaimsnoop");
        let sleep = OwnedSleep::spawn();
        let pid = sleep.0.id();
        let start = crate::runtime::process_probe::process_start_time(pid);
        let mut row = claude_rm_row("w3", "", "");
        row.harness = Some("gemini".into());
        row.harness_session_id = None;
        row.pid = Some(pid);
        row.pid_start_time = start;
        state::update_registry(&home.registry_json(), |registry| registry.entries.push(row))
            .unwrap();
        let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
        let request = Request::new(1, "agent.stop", json!({"name": "w3"}));
        let response = handle_stop(&ctx, &request).await;
        match &response.payload {
            crate::protocol::ResponsePayload::Err(e) => {
                assert_eq!(e.code, ErrorCode::InvalidStatus);
                assert!(
                    e.message.contains(&pid.to_string()),
                    "the refusal names the live pid: {}",
                    e.message
                );
            }
            other => panic!("a live pid is never a no-op stop: {other:?}"),
        }
        std::env::remove_var("FNO_CLAUDE_DAEMON_DIR");
        std::fs::remove_dir_all(home.root()).ok();
        std::fs::remove_dir_all(roster_home.root()).ok();
        drop(sleep);
    }
    // Arm 4: the token refusal.
    {
        let _env = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let roster_home = short_home("stopclaimstokd");
        let roster_dir = roster_home.root().join("roster-dir");
        std::fs::create_dir_all(&roster_dir).unwrap();
        std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &roster_dir);
        let home = short_home("stopclaimstok");
        let sleep = OwnedSleep::spawn();
        let pid = sleep.0.id();
        let mut row = claude_rm_row("w4", "", "");
        row.pid = Some(pid);
        // No pid_start_time: the ownership proof cannot run. A pre-existing
        // row of this shape is legal (AC3-FR: the door refuses new rows
        // only), so the seed writes it raw, the way an older binary left it.
        let mut reg = state::Registry::default();
        reg.entries = vec![row];
        std::fs::write(home.registry_json(), serde_json::to_string(&reg).unwrap()).unwrap();
        let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
        let request = Request::new(1, "agent.stop", json!({"name": "w4"}));
        let response = handle_stop(&ctx, &request).await;
        match &response.payload {
            crate::protocol::ResponsePayload::Err(e) => {
                assert_eq!(e.code, ErrorCode::InvalidStatus);
                assert!(
                    e.message.contains("start time") && e.message.contains("did not signal"),
                    "the refusal says the pid can belong to another program: {}",
                    e.message
                );
            }
            other => panic!("an unproved pid is never signalled: {other:?}"),
        }
        assert!(
            !crate::runtime::daemon::pid_confirmed_dead(pid),
            "the owned sleep must still run: fno signalled nothing"
        );
        std::env::remove_var("FNO_CLAUDE_DAEMON_DIR");
        std::fs::remove_dir_all(home.root()).ok();
        std::fs::remove_dir_all(roster_home.root()).ok();
        drop(sleep);
    }
}

/// A stored-Exited pane row: a listed pane is not life, its child is. A
/// running child refuses in the pane row's own words, also when the mux
/// server is gone and only the keeper holds it. An unreadable pane refuses.
/// Neither releases the claim. An ended child, or a pane that no server and
/// no keeper holds, answers already exited.
#[tokio::test]
async fn a_stored_exited_pane_row_is_proved_by_its_pane_child() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let sleep = OwnedSleep::spawn();
    let pid = i64::from(sleep.0.id());
    let pane = |pid: i64| Some(vec![crate::fake_pane(7, pid, Some("w-own"))]);
    let keeper = |pid: i64| {
        format!("printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"child_pid\":{pid}}}]'")
    };
    // Pane 7 now hosts another worker.
    let other = Some(vec![crate::fake_pane(7, pid, Some("o"))]);
    let none = "printf '%s' '[]'".to_string();
    let empty = Some(Vec::new());
    let broken = "echo boom >&2; exit 1";
    let (up, gone, down) = (Mux::Up, Mux::Gone, Mux::Down);
    let words = crate::daemon::stop_refusal_detail::pane_row_refusal(
        "w",
        "main",
        7,
        PaneProbe::Present,
        None,
    );
    let unread = Some("no claim was released");
    let held = format!(
        "keeper child pid {pid} still runs. Check with `ps -p {pid}` that it is this worker, end it with `kill {pid}`"
    );
    // A socket file made before this boot: a reboot left it.
    let rebooted = short_home("oldboot");
    let oldsock = old_socket(&rebooted);
    let stale_old = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"stale\":\"no listener\",\"socket\":\"{}\"}}]'",
        oldsock.display()
    );
    // (tag, the server, `pane ls` (`None` errors), `keeper list`, refusal)
    let cases = [
        ("running", up, pane(pid), none.clone(), Some(words.as_str())),
        ("noprobe", Mux::Broken, pane(pid), none.clone(), unread),
        ("nolist", up, None, none.clone(), unread),
        (
            "downrun",
            down,
            empty.clone(),
            keeper(pid),
            Some(held.as_str()),
        ),
        // A live row, its server gone: `pane kill` cannot work.
        (
            "livedown",
            down,
            empty.clone(),
            keeper(pid),
            Some(held.as_str()),
        ),
        // No pid was read, so no `kill` is named.
        (
            "livesilent",
            down,
            empty.clone(),
            r#"echo '[{"session":"main","pane_key":"7","stale":"no listener: refused"}]'"#
                .to_string(),
            Some("its keeper does not answer. Try again. If it stays, look for the worker with `ps`, check with `ps -p <pid>` that it is this worker"),
        ),
        (
            "liveblind",
            down,
            empty.clone(),
            broken.to_string(),
            Some("boom. Try again. If it stays, look for the worker with `ps`, check with `ps -p <pid>` that it is this worker"),
        ),
        (
            "stalesock",
            down,
            empty.clone(),
            r#"echo '[{"session":"main","pane_key":"7","stale":"no listener: refused"}]'"#
                .to_string(),
            Some("its keeper reads: no listener: refused"),
        ),
        ("downblind", down, empty.clone(), broken.to_string(), unread),
        ("ended", up, pane(GONE_PID), none.clone(), None),
        ("taken", up, other, keeper(pid), None),
        ("absent", gone, empty.clone(), none.clone(), None),
        ("rebooted", down, empty.clone(), stale_old, None),
    ];
    for (tag, read, list, keepers, refusal) in cases {
        let home = short_home(tag);
        let stub = crate::write_exec_stub(
            home.root(),
            "fno",
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n'mux pane keeper list --json') {keepers} ;;\n*) echo \"unexpected: $*\" >&2; exit 2 ;;\nesac\n"
            ),
        );
        read.serve(home.root(), list);
        let claims_root = home.root().join("claims-root");
        let spaces = home.root().join("spaces");
        let _fno = crate::claims::EnvVarGuard::set("FNO_BIN", stub.to_str().unwrap());
        let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", home.root().to_str().unwrap());
        let _claims =
            crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims_root.to_str().unwrap());
        let _spaces = crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", spaces.to_str().unwrap());
        // The swept shape: exited, no recorded pid, only the pane ref.
        let mut row = ask_row("w", Some("2020-01-01T00:00:00Z"));
        row.status = if tag.starts_with("live") {
            AgentStatus::Live
        } else {
            AgentStatus::Exited
        };
        row.harness = Some("codex".into());
        row.fno_id = Some("w-own".into());
        row.mux = Some(state::MuxRef {
            session: "main".into(),
            pane_id: 7,
        });
        state::update_registry(&home.registry_json(), |registry| registry.entries.push(row))
            .unwrap();
        let claim_path = write_stop_claim(
            &claims_root.join(".fno/claims"),
            "node:x-pane",
            "spawn-handover:w",
            GONE_PID,
            None,
        );
        let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
        let response =
            handle_stop(&ctx, &Request::new(1, "agent.stop", json!({"name": "w"}))).await;
        let held = crate::claim_store::read_at_path(&claim_path)
            .unwrap()
            .is_some();
        match refusal {
            Some(words) => {
                let message = &response.error().expect(tag).message;
                assert!(message.contains(words), "{tag}: {message}");
                assert!(held, "{tag}: a refused stop releases no claim");
            }
            None => {
                let result = response.result().expect(tag);
                assert_eq!(
                    result.get("already_exited"),
                    Some(&json!(true)),
                    "{tag}: {result}"
                );
                assert!(!held, "{tag}: the dead claim is released");
            }
        }
        std::fs::remove_dir_all(home.root()).ok();
    }
    assert_the_shared_probe_reads_the_keeper();
}

/// What the mux server for a case does.
#[derive(Clone, Copy)]
enum Mux {
    Up,
    /// Answers the pane read with an error that names no absence.
    Broken,
    Gone,
    /// No server listens.
    Down,
}

impl Mux {
    fn serve(self, dir: &std::path::Path, list: Option<Vec<fno_proto::PaneInfo>>) {
        use fno_proto::{err_code, ControlCommand, ServerMsg};
        let refuse = |code, msg: &str| ServerMsg::Err {
            code,
            msg: msg.to_string(),
        };
        if matches!(self, Mux::Down) {
            return;
        }
        crate::fake_mux(dir, move |command| match command {
            ControlCommand::PaneRead { pane, .. } => Some(match self {
                Mux::Gone => refuse(err_code::DEAD_PANE, "no such pane: 7"),
                Mux::Broken => refuse(err_code::VERSION_SKEW, "boom"),
                _ => ServerMsg::PaneText {
                    pane_id: pane,
                    text: String::new(),
                    block: None,
                    pane_name: None,
                    registry_fno_id: None,
                },
            }),
            ControlCommand::PaneLs => Some(match list.clone() {
                Some(panes) => ServerMsg::PaneList { panes },
                None => refuse(err_code::VERSION_SKEW, "boom"),
            }),
            _ => None,
        });
    }
}

/// A file standing in for a keeper socket made before this boot.
fn old_socket(home: &AgentsHome) -> std::path::PathBuf {
    let path = home.root().join("main-7.sock");
    let made = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
    std::fs::File::create(&path)
        .and_then(|file| file.set_modified(made))
        .unwrap();
    path
}

/// The probe the other pane readers share: a server that says nothing, or
/// that lost the pane, is not proof while a keeper holds a child. The caller
/// holds the env lock.
fn assert_the_shared_probe_reads_the_keeper() {
    let sleep = OwnedSleep::spawn();
    let held = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"child_pid\":{}}}]'",
        sleep.0.id()
    );
    let ended = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"child_pid\":{GONE_PID}}}]'"
    );
    let rebooted = short_home("probeboot");
    let left = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"stale\":\"no listener\",\"socket\":\"{}\"}}]'",
        old_socket(&rebooted).display()
    );
    // A socket made this boot says nothing about its child.
    let new_socket = rebooted.root().join("main-8.sock");
    std::fs::File::create(&new_socket).unwrap();
    let fresh = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"stale\":\"no listener\",\"socket\":\"{}\"}}]'",
        new_socket.display()
    );
    let none = "printf '%s' '[]'";
    let (gone, down) = (Mux::Gone, Mux::Down);
    let cases = [
        ("down-held", down, held.as_str(), PaneProbe::Unknown),
        ("lost-held", gone, held.as_str(), PaneProbe::Unknown),
        ("down-blind", down, "exit 1", PaneProbe::Unknown),
        ("down-stale", down, fresh.as_str(), PaneProbe::Unknown),
        ("down-ended", down, ended.as_str(), PaneProbe::Absent),
        // After a reboot: no server, no keeper, at most a socket file.
        ("reboot-bare", down, none, PaneProbe::Absent),
        ("reboot-file", down, left.as_str(), PaneProbe::Absent),
    ];
    for (tag, read, keepers, want) in cases {
        let home = short_home(tag);
        let stub = crate::write_exec_stub(
            home.root(),
            "fno",
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n'mux pane keeper list --json') {keepers} ;;\n*) echo \"unexpected: $*\" >&2; exit 2 ;;\nesac\n"
            ),
        );
        let _fno = crate::claims::EnvVarGuard::set("FNO_BIN", stub.to_str().unwrap());
        let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", home.root().to_str().unwrap());
        read.serve(home.root(), None);
        assert_eq!(crate::daemon::run_mux_pane_probe("main", 7), want, "{tag}");
        std::fs::remove_dir_all(home.root()).ok();
    }
}

/// A keeper that died got no Kill, so its refused socket says nothing about
/// a child that ignored the hangup.
#[tokio::test(flavor = "current_thread")]
async fn a_keeper_child_that_outlives_its_keeper_keeps_the_row_and_its_claims() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let sleep = OwnedSleep::spawn();
    let home = short_home("orphanchild");
    let claims_root = home.root().join("claims-root");
    let spaces = home.root().join("spaces");
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims_root.to_str().unwrap());
    let _spaces = crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", spaces.to_str().unwrap());
    let sock = home.root().join("mux").join("threads").join("w.sock");
    let mut row = ask_row("w", Some("2020-01-01T00:00:00Z"));
    row.status = AgentStatus::Exited;
    row.harness = Some("pi".into());
    row.keeper_child_pid = Some(sleep.0.id());
    row.messaging_socket_path = Some(sock.to_string_lossy().into_owned());
    state::update_registry(&home.registry_json(), |registry| registry.entries.push(row)).unwrap();
    let claim_path = write_stop_claim(
        &claims_root.join(".fno/claims"),
        "node:x-keeper",
        "spawn-handover:w",
        GONE_PID,
        None,
    );
    let ctx = test_ctx(home.clone(), PathBuf::from("fno"));
    let stop = Request::new(1, "agent.stop", json!({"name": "w"}));
    let refused = |response: &Response| response.error().expect("refused").message.clone();

    let message = refused(&handle_stop(&ctx, &stop).await);
    assert!(message.contains("no claim was released"), "{message}");
    assert!(message.contains("--force"), "{message}");

    state::update_registry(&home.registry_json(), |registry| {
        if let Some(entry) = registry.find_mut("w") {
            entry.status = AgentStatus::Live;
        }
    })
    .unwrap();
    let message = refused(&handle_stop(&ctx, &stop).await);
    assert!(message.contains("did not confirm"), "{message}");
    assert!(message.contains("--force"), "{message}");
    assert!(crate::claim_store::read_at_path(&claim_path)
        .unwrap()
        .is_some());

    // A keeper that still answers: `--force` would not clear this row.
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let keeper = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let message = refused(&handle_stop(&ctx, &stop).await);
    assert!(message.contains("its keeper still answers"), "{message}");
    assert!(!message.contains("--force"), "{message}");
    drop(keeper);
    std::fs::remove_file(&sock).unwrap();

    state::update_registry(&home.registry_json(), |registry| {
        if let Some(entry) = registry.find_mut("w") {
            entry.status = AgentStatus::Exited;
        }
    })
    .unwrap();
    let rm = |force: bool| Request::new(2, "agent.rm", json!({"name": "w", "force": force}));
    let message = refused(&crate::daemon::rm::handle_rm(&ctx, &rm(false)).await);
    assert!(message.contains("--force"), "{message}");
    // A live row whose keeper is gone: only `--force` passes over the child.
    state::update_registry(&home.registry_json(), |registry| {
        if let Some(entry) = registry.find_mut("w") {
            entry.status = AgentStatus::Live;
        }
    })
    .unwrap();
    let message = refused(&crate::daemon::rm::handle_rm(&ctx, &rm(false)).await);
    assert!(message.contains("or pass --force"), "{message}");
    let forced = crate::daemon::rm::handle_rm(&ctx, &rm(true)).await;
    assert!(forced.result().is_some(), "{:?}", forced.error());

    // A pane row with no pid, its server gone: rm cannot end the child a
    // keeper holds, so it never drops the row alone.
    let held = format!(
        "printf '%s' '[{{\"session\":\"main\",\"pane_key\":\"7\",\"child_pid\":{}}}]'",
        sleep.0.id()
    );
    let stub = crate::write_exec_stub(
        home.root(),
        "fno",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n'mux pane keeper list --json') {held} ;;\n*) echo \"unexpected: $*\" >&2; exit 2 ;;\nesac\n"
        ),
    );
    let _fno = crate::claims::EnvVarGuard::set("FNO_BIN", stub.to_str().unwrap());
    // No server listens here.
    let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", home.root().to_str().unwrap());
    let mut pane = ask_row("p", Some("2020-01-01T00:00:00Z"));
    pane.status = AgentStatus::Exited;
    pane.harness = Some("codex".into());
    pane.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(pane)
    })
    .unwrap();
    let rm_pane = Request::new(3, "agent.rm", json!({"name": "p"}));
    let message = refused(&crate::daemon::rm::handle_rm(&ctx, &rm_pane).await);
    assert!(message.contains("still runs"), "{message}");
    let registry = state::load_registry(&home.registry_json()).unwrap();
    assert!(registry.entries.iter().any(|e| e.name == "p"));
    std::fs::remove_dir_all(home.root()).ok();
}
