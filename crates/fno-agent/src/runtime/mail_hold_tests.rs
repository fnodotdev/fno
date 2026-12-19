use super::*;

/// Pin FNO_AGENT_HOME (registry + journal), FNO_HOME (hold records)
/// and FNO_STATE_DIR (chats store) to one tempdir for `f`, under the
/// crate-wide env lock (claim_commands idiom). FNO_BIN points at `true` so
/// a parked-payload drain spawn is a no-op the test never waits on.
/// The global config read is pinned away too: FNO_GLOBAL_SETTINGS_PATH
/// names a file that does not exist, so `mail.hold.*` on the developer's
/// machine cannot reach a hold test, and FNO_AGENT_ANSWER_MINUTES is
/// cleared so the override cannot either. FNO_AGENT_TIMER_EXE points at
/// `true` so no release timer escapes the sandbox. Prior values are
/// restored, so an ambient FNO_HOME survives the test.
pub(crate) fn with_hold_env(f: impl FnOnce(&std::path::Path)) {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior: Vec<(String, Option<std::ffi::OsString>)> = [
        "FNO_AGENT_HOME",
        "FNO_HOME",
        "FNO_BIN",
        "FNO_STATE_DIR",
        "FNO_GLOBAL_SETTINGS_PATH",
        "FNO_AGENT_ANSWER_MINUTES",
        "FNO_AGENT_TIMER_EXE",
    ]
    .iter()
    .map(|k| (k.to_string(), std::env::var_os(k)))
    .collect();
    let td = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_AGENT_HOME", td.path());
    std::env::set_var("FNO_HOME", td.path());
    std::env::set_var("FNO_BIN", "true");
    std::env::set_var("FNO_STATE_DIR", td.path());
    std::env::set_var(
        "FNO_GLOBAL_SETTINGS_PATH",
        td.path().join("no-global-settings.toml"),
    );
    std::env::set_var("FNO_AGENT_TIMER_EXE", "true");
    std::env::remove_var("FNO_AGENT_ANSWER_MINUTES");
    f(td.path());
    for (key, value) in prior {
        match value {
            Some(v) => std::env::set_var(&key, v),
            None => std::env::remove_var(&key),
        }
    }
}

/// One stored chats message row under `<dir>/chats/`, so the trust
/// lookup ([`crate::chats::message_sender`]) finds `id` naming `sender`.
/// The index is never built; the scan fallback reads the file.
pub(crate) fn write_chats_message(dir: &std::path::Path, id: &str, sender: &str) {
    let chat = crate::state_layout::place_dir(dir, "chats")
        .unwrap()
        .join(format!("pair-{sender}-worker"));
    std::fs::create_dir_all(&chat).unwrap();
    let line = serde_json::json!({
        "type": "message", "id": id, "from": sender, "body": "note",
    });
    let path = chat.join("messages.jsonl");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push_str(&line.to_string());
    text.push('\n');
    std::fs::write(path, text).unwrap();
}

pub(crate) fn registry_row(name: &str, session: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name, "status": "live", "cwd": "/repo", "harness": "claude",
        "harness_session_id": session,
        "created_at": "2026-09-26T00:00:00Z",
    })
}

pub(crate) fn write_registry(dir: &std::path::Path, rows: serde_json::Value) {
    let doc = serde_json::json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "agents": rows,
    });
    crate::registry_store::seed_raw(&dir.join("registry.json"), doc.to_string());
}

/// Append one `operator_submit` witness row to the temp journal
/// (`$FNO_AGENT_HOME/events.jsonl`, the file `conversation_prompt`
/// reads).
pub(crate) fn witness_row(session: &str, submit_ms: i64) {
    use std::io::Write as _;
    let path = std::env::var_os("FNO_AGENT_HOME")
        .map(std::path::PathBuf::from)
        .unwrap()
        .join("events.jsonl");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    let row = serde_json::json!({
        "ts": "2026-09-27T00:00:00Z",
        "type": "operator_submit",
        "source": "daemon",
        "data": {
            "mux_session": "main",
            "pane": 7,
            "via": "pane",
            "submit_ms": submit_ms,
            "resolution": "ok",
            "harness_session": session,
        }
    });
    writeln!(f, "{row}").unwrap();
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

const SID: &str = "cccccccc-1111-2222-3333-444455556666";
const OTHER: &str = "dddddddd-1111-2222-3333-444455556666";

fn sid(raw: &str) -> SessionId {
    SessionId::parse(raw).unwrap()
}

/// Write a hold that started `ago_s` seconds ago and runs `len_s`.
fn plant(session: &str, ago_s: i64, len_s: i64, set_by: SetBy) {
    let start = chrono::Utc::now() - chrono::Duration::seconds(ago_s);
    let hold = Hold::new(
        sid(session),
        chrono::Duration::seconds(len_s),
        false,
        start,
        chrono::Duration::hours(8),
        set_by,
        "test",
    );
    hold_store().put(&hold).unwrap();
}

fn stored(session: &str) -> Option<Hold> {
    hold_store().get(&sid(session))
}

/// A mail-only row: the register command's lane capability.
fn mail_only_row(name: &str, session: &str) -> serde_json::Value {
    let mut row = registry_row(name, session);
    if let Some(fields) = row.as_object_mut() {
        fields.insert(
            "delivery_policy".into(),
            serde_json::Value::String(MAIL_ONLY.into()),
        );
    }
    if let Some(fields) = row.as_object_mut() {
        fields.insert(
            "origin".into(),
            serde_json::Value::String("operator".into()),
        );
    }
    row
}

#[test]
fn arming_an_unregistered_session_refuses_and_writes_nothing() {
    with_hold_env(|dir| {
        write_registry(dir, serde_json::json!([registry_row("worker", SID)]));
        let (outcome, _) = arm_conversation(OTHER);
        assert!(matches!(outcome, ArmOutcome::NoRow));
        assert!(stored(OTHER).is_none());
    });
}

#[test]
fn conversation_prompt_needs_a_fresh_witness_for_this_session() {
    with_hold_env(|dir| {
        write_registry(dir, serde_json::json!([registry_row("worker", SID)]));
        conversation_prompt(SID, "hello");
        assert!(stored(SID).is_none(), "no witness, no arm");
        witness_row(SID, now_ms() - 31_000);
        conversation_prompt(SID, "hello");
        assert!(
            stored(SID).is_none(),
            "a 31 s old witness is outside the window"
        );
        witness_row(OTHER, now_ms() - 1_000);
        conversation_prompt(SID, "hello");
        assert!(
            stored(SID).is_none(),
            "another session's witness arms nothing"
        );
    });
}

/// A hold the user set is never overwritten by the conversation rules,
/// and a mail-only row gets no hold at all.
#[test]
fn a_user_hold_and_a_mail_only_row_are_never_overwritten() {
    with_hold_env(|dir| {
        write_registry(
            dir,
            serde_json::json!([registry_row("worker", SID), mail_only_row("desk", OTHER)]),
        );
        plant(SID, 0, 3600, SetBy::User);
        let status = self_status(SID).unwrap();
        assert_eq!(status["conversation"], false);
        assert_eq!(
            crate::hold_label::hold_attention(&status).unwrap(),
            "DND on"
        );
        let before = stored(SID).unwrap();
        witness_row(SID, now_ms() - 1_000);
        conversation_prompt(SID, "hello");
        conversation_turn_end(SID);
        assert_eq!(stored(SID).unwrap(), before, "a user hold is unchanged");
        witness_row(OTHER, now_ms() - 1_000);
        conversation_prompt(OTHER, "hello");
        assert!(stored(OTHER).is_none(), "a mail-only row gets no hold");
    });
}

/// Restores snapshotted env vars on drop, so a panicking assert cannot
/// leak a stamp into the next test (the crate env lock serializes them).
struct EnvGuard(Vec<(String, Option<std::ffi::OsString>)>);
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            match value {
                Some(v) => std::env::set_var(&key, v),
                None => std::env::remove_var(&key),
            }
        }
    }
}

fn env_guard(keys: &[&str]) -> EnvGuard {
    EnvGuard(
        keys.iter()
            .map(|k| (k.to_string(), std::env::var_os(k)))
            .collect(),
    )
}

/// A mail-only row holds with no receipt and no end: the turn-boundary
/// surface it promises is real, and it is not a hold.
#[test]
fn gate_holds_a_mail_only_row_with_no_receipt() {
    with_hold_env(|dir| {
        write_registry(dir, serde_json::json!([mail_only_row("desk", SID)]));
        let v = gate(SID, None, chrono::Utc::now());
        assert!(!v.deliver && v.receipt.is_none() && v.until.is_none());
    });
}

#[test]
fn gate_passes_control_mail_and_holds_a_mid_line_mention() {
    with_hold_env(|dir| {
        write_registry(dir, serde_json::json!([registry_row("worker", SID)]));
        let now = chrono::Utc::now();
        plant(SID, 0, 600, SetBy::User);
        let v = gate(SID, Some("<fno_mail from=\"k\">control: stop"), now);
        assert!(v.deliver && v.pass == Some("control"));
        let v = gate(SID, Some("CONTROL: stop the budget clock"), now);
        assert!(v.deliver && v.pass == Some("control"));
        let v = gate(SID, Some("the control: word mid-line"), now);
        assert!(!v.deliver, "a mention is prose, not the directive");
        let v = gate(
            SID,
            Some("<fno_mail from=\"k\">\nstop, control: said late"),
            now,
        );
        assert!(!v.deliver);
        write_chats_message(dir, "msg-7", "k");
        write_chats_message(dir, "msg-8", "k");
        let v = gate(SID, Some("`@k · msg-7 · control note`\ncontrol: stop"), now);
        assert!(v.deliver && v.pass == Some("control"));
        let v = gate(SID, Some("`@k · msg-9 · control note`\ncontrol: stop"), now);
        assert!(!v.deliver, "an unbacked header is not a control pass");
        let v = gate(SID, Some("`@j · msg-7 · control note`\ncontrol: stop"), now);
        assert!(!v.deliver, "a mismatched sender is not a control pass");
        let v = gate(SID, Some("`@Hazel · msg-7 · note`\nhello"), now);
        assert!(
            !v.deliver,
            "a multibyte char at byte 9 is prose, not a panic"
        );
        let v = gate(
            SID,
            Some("`@k · msg-8 · hello`\nbody prose\ncontrol: stop"),
            now,
        );
        assert!(!v.deliver);
    });
}

/// The argv-logging stub: appends its argv to `$PARK_LOG` and exits 1
/// when `$PARK_FAIL` is set, else 0. Backs the parked-payload drain
/// (as the `FNO_BIN` runner) and the release-timer seam (as
/// `FNO_AGENT_TIMER_EXE`).
fn write_stub_py(dir: &std::path::Path) -> std::path::PathBuf {
    crate::write_exec_stub(
            dir,
            "stub-fno.sh",
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$PARK_LOG\"\n[ -n \"$PARK_FAIL\" ] && exit 1\nexit 0\n",
        )
}

fn parked_dir_for(dir: &std::path::Path) -> std::path::PathBuf {
    crate::state_layout::place_in(dir, "mail-hold", &format!("{}.parked", identity_key(SID)))
}

#[test]
fn the_runner_sends_nothing_while_held_then_drains_once_and_deletes() {
    with_hold_env(|dir| {
        let _g = env_guard(&["PARK_LOG"]);
        write_registry(dir, serde_json::json!([registry_row("worker", SID)]));
        plant(SID, 0, 600, SetBy::User);
        let stub = write_stub_py(dir);
        let log = dir.join("drain.log");
        std::env::set_var("FNO_BIN", stub.to_string_lossy().to_string());
        std::env::set_var("PARK_LOG", log.to_string_lossy().to_string());
        let pdir = parked_dir_for(dir);
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(pdir.join("1-test.txt"), "/compact").unwrap();

        assert!(matches!(drain_parked_once(SID), DrainPoll::Waiting));
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged.is_empty(),
            "a held poll sends nothing, logged {logged:?}"
        );

        run_mail_hold(&["--session".into(), SID.into(), "--off".into()]);
        assert!(matches!(drain_parked_once(SID), DrainPoll::Sent));
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged.contains("agents mail send")
                && logged.contains(SID)
                && logged.contains("/compact"),
            "the replay went through the raw door: {logged:?}"
        );
        assert!(!pdir.join("1-test.txt").exists(), "the sent file is gone");
    });
}

// The sideline menu's by-session arm (`mail-hold --session <id> --on`)
// is covered by the integration tests in `tests/hold_arm_door.rs`:
// the mail scope caps new inline tests at zero, so its two door
// contracts live outside the scope's path words.
