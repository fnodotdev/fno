//! The record door's operator proof, proven against real processes.
//!
//! `fno inbox decisions set` used to pipe the record request to the worker, so the
//! worker's fd 0 was never a tty and a user at a real terminal was refused
//! with "no session identity and no terminal". A terminal `set` now rides the
//! request on argv with stdin inherited, the same shape the retract door
//! uses, and the worker reads the inherited tty as the operator proof.
//! These tests spawn the worker through both transports and assert the two
//! outcomes: a real tty records under operator authority, a piped stdin
//! refuses and records nothing.

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tempfile::TempDir;

mod common;

/// The lane bodies this file spawns now ride a re-exec of the test binary
/// itself (the bins are gone); the dispatch gate keeps it a no-op in a
/// normal run. See tests/common/mod.rs.
#[test]
fn lane_child_entry() {
    let Some((which, argv)) = common::lane_child_entry_dispatch() else {
        return;
    };
    match which.as_str() {
        "daemon" => fno_agent::entry::daemon_main(argv),
        "worker" => fno_agent::entry::worker_main(argv),
        other => panic!("unknown lane child role: {other}"),
    }
}

struct Fixture(TempDir);

impl Fixture {
    /// A scratch root whose work map names the cwd, so a project-scope law
    /// records: the scope stamp refuses a cwd no settings file names, and a
    /// fresh temp dir is named by nothing.
    fn new() -> Fixture {
        let dir = TempDir::new().expect("scratch dir");
        let config = dir.path().join(".fno").join("config.toml");
        std::fs::create_dir_all(config.parent().expect("config parent")).expect("mkdir");
        std::fs::write(
            &config,
            format!(
                "[work.projects.lawtty]\npath = \"{}\"\n",
                dir.path().display()
            ),
        )
        .expect("write work map");
        std::fs::create_dir_all(dir.path().join("agents-home")).expect("mkdir");
        Fixture(dir)
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn home(&self) -> PathBuf {
        self.0.path().join("agents-home")
    }
}

fn record_request(subject: &str, decision: &str) -> String {
    // The statement validator runs in the record door's preflight, before
    // the identity gate, so every request carries a rationale to get past
    // it: these tests prove the transport, not the wording.
    json!({
        "mode": "record",
        "argv": [subject, decision, "--rationale", "Prove the transport, not the wording.", "--audience", "internal", "--why", "Prove the transport, not the wording."],
        "stdin": "",
    })
    .to_string()
}

fn history_request(subject: &str) -> String {
    json!({"mode": "history", "argv": [subject]}).to_string()
}

/// A live same-subject seed: the record door is conflict-only, so each
/// attended record lands as an auto-supersession of this row. The seed's
/// reach names the fixture's project scope, which is what the door's
/// scope-equal filter compares, and its old ts keeps it off the first row
/// of a newest-first listing.
fn seed_live_law(fixture: &Fixture, subject: &str, id: &str) {
    let store = fixture.root().join(".fno").join("decisions.jsonl");
    let row = json!({
        "ts": "2026-08-29T19:00:00Z",
        "type": "operator_decision",
        "source": "test",
        "data": {
            "decision_id": id,
            "subject": subject,
            "decision": "The law this record supersedes.",
            "authority_source": "chat_attested",
            "reach": "project:lawtty",
        },
    })
    .to_string();
    std::fs::write(&store, format!("{row}\n")).expect("writes");
}

/// The decisions listing: its rows carry the authority columns the history
/// chain omits, so the operator proof reads back through this door.
fn decisions_request(subject: &str) -> String {
    json!({"mode": "decisions", "argv": [subject, "--json"]}).to_string()
}

/// The transport the fixed front door uses at a terminal: the request rides
/// argv and the worker's fd 0 is a real tty.
fn spawn_attended(fixture: &Fixture, request: &str) -> (i32, String) {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("openpty");
    let mut reader = pair.master.try_clone_reader().expect("pty reader");
    let mut command = CommandBuilder::new(common::write_lane_shim(&fixture.home(), "worker"));
    command.arg("--law-exec-arg");
    command.arg(request);
    command.env_clear();
    for (key, value) in fno_agent::test_run::self_owner_env() {
        command.env(key, value);
    }
    command.env("HOME", fixture.root());
    command.env("FNO_AGENT_HOME", fixture.home());
    command.cwd(fixture.root());
    let mut child = pair.slave.spawn_command(command).expect("spawn worker");
    drop(pair.slave);
    let mut output = String::new();
    reader
        .read_to_string(&mut output)
        .expect("pty output reads");
    let status = child.wait().expect("worker exits");
    (status.exit_code() as i32, output)
}

/// The piped transport: what a daemon or an agent lane sends, and what the
/// front door used to send for every `set`.
fn spawn_piped(fixture: &Fixture, request: &str) -> (i32, String, String) {
    let mut cmd = common::lane_child_command("worker", &["--law-exec"]);
    cmd.env_clear();
    for (key, value) in fno_agent::test_run::self_owner_env() {
        cmd.env(key, value);
    }
    cmd.env("HOME", fixture.root());
    cmd.env("FNO_AGENT_HOME", fixture.home());
    for (key, value) in common::lane_child_envs("worker", &["--law-exec"]) {
        cmd.env(key, &value);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.current_dir(fixture.root());
    let mut child = cmd.spawn().expect("spawn worker");
    child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(request.as_bytes())
        .expect("request writes");
    let out = child.wait_with_output().expect("worker exits");
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&common::lane_child_stdout(&out.stdout)).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A row field under either shape: the envelope nests the columns under
/// `data`, readers flatten. Both name the same fact.
fn field<'a>(row: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    if let Some(v) = row.get(key) {
        return v;
    }
    row.get("data").and_then(|d| d.get(key)).unwrap_or(&NULL)
}

#[test]
fn a_terminal_set_records_under_operator_authority() {
    let fixture = Fixture::new();
    seed_live_law(&fixture, "tty-door", "d-bedded01");
    let (code, output) = spawn_attended(
        &fixture,
        &record_request("tty-door", "A real terminal is the operator proof."),
    );
    assert_eq!(code, 0, "attended record refused: {output}");
    // The door answers with the display form: the D number the record
    // minted, or the hash while no store holds a number for it. The listing
    // row carries the durable id either way.
    let shown = output
        .split_whitespace()
        .find(|t| {
            t.starts_with("d-")
                || (t.starts_with('D')
                    && t.get(1..).is_some_and(|tail| {
                        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())
                    }))
        })
        .expect("stdout carries the decision id or its number")
        .to_owned();
    let lowered = shown.to_lowercase();
    let (code, stdout, stderr) = spawn_piped(&fixture, &decisions_request("tty-door"));
    assert_eq!(code, 0, "decisions reads: {stderr}");
    let answer: Value = serde_json::from_str(stdout.trim()).expect("decisions json");
    let rows = answer
        .get("decisions")
        .and_then(Value::as_array)
        .expect("decisions rows");
    assert!(!rows.is_empty(), "the recorded law lists: {answer}");
    let live = rows
        .iter()
        .find(|r| {
            field(r, "decision_id") == &json!(lowered)
                || field(r, "decision_id") == &json!(shown)
                || field(r, "_number") == &json!(shown)
                || field(r, "number") == &json!(shown)
        })
        .expect("the non-empty listing holds the live row");
    assert_eq!(
        field(live, "authority_source"),
        &json!("operator"),
        "{live}"
    );
}

#[test]
fn a_payload_read_from_the_terminal_rides_argv_attended() {
    let fixture = Fixture::new();
    seed_live_law(&fixture, "payload-door", "d-feedface");
    let (code, output) = spawn_attended(
        &fixture,
        &json!({
            "mode": "record",
            "argv": [
                "payload-door",
                "--decision-file",
                "-",
                "--rationale",
                "Prove the payload rides argv attended.",
                "--audience",
                "internal",
                "--why",
                "Prove the payload rides argv attended.",
            ],
            "stdin": "The terminal fed the decision text.",
        })
        .to_string(),
    );
    assert_eq!(code, 0, "attended payload record refused: {output}");
    let (code, stdout, stderr) = spawn_piped(&fixture, &decisions_request("payload-door"));
    assert_eq!(code, 0, "decisions reads: {stderr}");
    let answer: Value = serde_json::from_str(stdout.trim()).expect("decisions json");
    let rows = answer
        .get("decisions")
        .and_then(Value::as_array)
        .expect("decisions rows");
    assert!(!rows.is_empty(), "the recorded law lists: {answer}");
    let live = rows
        .first()
        .expect("the non-empty listing holds the live row");
    assert_eq!(
        field(live, "decision"),
        &json!("The terminal fed the decision text."),
        "{live}"
    );
    assert_eq!(
        field(live, "authority_source"),
        &json!("operator"),
        "{live}"
    );
}

#[test]
fn a_piped_set_refuses_and_records_nothing() {
    let fixture = Fixture::new();
    let (code, stdout, stderr) = spawn_piped(
        &fixture,
        &record_request("piped-door", "A pipe proves no operator."),
    );
    assert_eq!(code, 3, "piped record must refuse: {stdout} {stderr}");
    assert!(
        stderr.contains("no session identity and no terminal"),
        "the refusal names what is missing: {stderr}"
    );
    // Nothing was recorded, so not even the decision store exists: the
    // history read reports the missing store (exit 1) rather than an empty
    // chain. Exit 3 ("no decision under") is reachable only once some
    // record has created the store.
    let (code, _stdout, stderr) = spawn_piped(&fixture, &history_request("piped-door"));
    assert_eq!(
        code, 1,
        "nothing recorded under the refused subject: {stderr}"
    );
    assert!(
        stderr.contains("no decision store"),
        "history names the missing store: {stderr}"
    );
}
