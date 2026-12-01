use super::*;
use serde_json::Value;

struct Fixture {
    _guard: crate::AgentsHomeEnvGuard,
    _dir: tempfile::TempDir,
    home: AgentsHome,
    frame: PathBuf,
    sends: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        home.ensure_root().unwrap();
        let _guard = crate::AgentsHomeEnvGuard::set(home.root());
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let frame = scratch.join("frame.txt");
        std::fs::write(&frame, IDLE_FRAME).unwrap();
        let sends = scratch.join("sends.log");
        Self {
            _guard,
            _dir: dir,
            home,
            frame,
            sends,
        }
    }

    fn seed_row(&self, row: Value) {
        crate::registry_store::seed_raw(
            self.home.registry_json(),
            json!({
                "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
                "agents": [row],
            })
            .to_string(),
        );
    }

    fn footnote_row(&self, session: &str, status: &str) -> Value {
        json!({
            "name": "fn99", "status": status, "cwd": "/repo",
            "harness": "footnote", "harness_session_id": session,
            "created_at": "2026-10-17T00:00:00Z",
            "mux": {"session": "srv", "pane_id": 3},
        })
    }

    /// A fake `fno`: `mux pane read` answers with the frame file, every
    /// other call is a pane send whose bytes land in sends.log. The send
    /// also appends the `user_input` record the footnote confirm greps,
    /// so the confirm lands on its first poll with no sleep race.
    fn install_fake_fno(&self, prompt: &str) -> (tempfile::TempDir, Option<std::ffi::OsString>) {
        let stub_dir = tempfile::tempdir().unwrap();
        // The confirm greps the footnote transcript beside the sessions
        // root, so the record lands there and the confirm reads it on
        // its first poll.
        let dir = crate::footnote_harness::transcript::sessions_root()
            .join("proj")
            .join(SESSION);
        std::fs::create_dir_all(&dir).unwrap();
        let record = crate::footnote_harness::transcript::transcript_file(&dir, SESSION);
        std::fs::write(&record, "{}\n").unwrap();
        let script = [
            "#!/bin/sh".to_string(),
            "if [ \"$3\" = \"read\" ]; then".to_string(),
            format!("cat '{}'", self.frame.display()),
            "exit 0".to_string(),
            "fi".to_string(),
            format!("cat >> '{}'", self.sends.display()),
            format!("printf '\\n' >> '{}'", self.sends.display()),
            format!(
                "echo '{{\"type\":\"user_input\",\"data\":{{\"text\":\"{prompt}\"}}}}' >> '{}'",
                record.display()
            ),
            "exit 0".to_string(),
            "".to_string(),
        ]
        .join("\n");
        let fake = crate::write_exec_stub(stub_dir.path(), "fno", &script);
        let prior = std::env::var_os("FNO_BIN");
        std::env::set_var("FNO_BIN", &fake);
        (stub_dir, prior)
    }

    fn schedule(&self, session: &str, every_s: u64, now: u64) {
        write_schedule(
            &schedule_path(&self.home, session),
            &Schedule {
                session: session.to_string(),
                every_s,
                prompt: CHECK_PROMPT.to_string(),
                armed_at: now - every_s,
                next_at: now - 1,
                expires_at: now + 86_400,
            },
        )
        .unwrap();
    }

    fn stored_next_at(&self, session: &str) -> u64 {
        let body = std::fs::read_to_string(schedule_path(&self.home, session)).unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        value["next_at"].as_u64().unwrap()
    }

    fn last_outcome(&self) -> Option<String> {
        // The journal writes into the event store beside the events
        // path, so the read goes through the same store, not the file.
        let query = crate::event_store::EventQuery {
            types: vec![EVENT.to_string()],
            ..Default::default()
        };
        let rows =
            crate::event_store::query_events(&self.home.events_jsonl(), &query).unwrap_or_default();
        rows.last()
            .and_then(|row| serde_json::from_str::<Value>(&row.line).ok())
            .and_then(|event| event["data"]["outcome"].as_str().map(str::to_string))
    }
}

const IDLE_FRAME: &str = "Churned for 4s · done (0 files changed)";
const ASK_FRAME: &str = "model reply\n allow Bash ls?  [y] yes  [n] no";
const BUSY_FRAME: &str = "Churning… 12s  (esc to interrupt)";
const CHECK_PROMPT: &str = "check CI";
const SESSION: &str = "ses-1";
const NOW: u64 = 1_760_000_000;
const EVERY_S: u64 = 300;

fn footnote_transcript() {
    let dir = crate::footnote_harness::transcript::sessions_root()
        .join("proj")
        .join(SESSION);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        crate::footnote_harness::transcript::transcript_file(&dir, SESSION),
        "{}\n",
    )
    .unwrap();
}

#[test]
fn a_due_tick_types_the_prompt_and_moves_next_at() {
    let fixture = Fixture::new();
    fixture.seed_row(fixture.footnote_row(SESSION, "live"));
    footnote_transcript();
    let (_stub_dir, prior_bin) = fixture.install_fake_fno(CHECK_PROMPT);
    fixture.schedule(SESSION, EVERY_S, NOW);
    let report = run_pass_checked(&fixture.home, NOW, false);
    match prior_bin {
        Some(value) => std::env::set_var("FNO_BIN", value),
        None => std::env::remove_var("FNO_BIN"),
    }
    assert_eq!(report.acted, 1, "{:?}", report.error);
    let sends = std::fs::read_to_string(&fixture.sends).unwrap();
    assert!(sends.contains(CHECK_PROMPT), "{sends}");
    assert!(sends.contains('\r'), "the submit CR is missing: {sends}");
    assert_eq!(fixture.stored_next_at(SESSION), NOW + EVERY_S);
    assert_eq!(fixture.last_outcome(), Some("delivered".to_string()));
}

#[test]
fn a_pass_skips_a_working_or_asking_pane() {
    let fixture = Fixture::new();
    fixture.seed_row(fixture.footnote_row(SESSION, "live"));
    let (_stub_dir, prior_bin) = fixture.install_fake_fno(CHECK_PROMPT);
    for frame in [ASK_FRAME, BUSY_FRAME] {
        std::fs::write(&fixture.frame, frame).unwrap();
        fixture.schedule(SESSION, EVERY_S, NOW);
        let report = run_pass_checked(&fixture.home, NOW, false);
        assert_eq!(report.acted, 1, "{frame:?}");
        assert_eq!(fixture.last_outcome(), Some("busy".to_string()));
        assert_eq!(fixture.stored_next_at(SESSION), NOW - 1, "next_at moved");
        let _ = std::fs::remove_file(schedule_path(&fixture.home, SESSION));
    }
    match prior_bin {
        Some(value) => std::env::set_var("FNO_BIN", value),
        None => std::env::remove_var("FNO_BIN"),
    }
    let sends = std::fs::read_to_string(&fixture.sends).unwrap_or_default();
    assert!(sends.is_empty(), "a busy pane was typed: {sends}");
}

#[test]
fn a_corrupt_schedule_retires_visibly() {
    let fixture = Fixture::new();
    fixture.seed_row(fixture.footnote_row(SESSION, "live"));
    let path = schedule_path(&fixture.home, SESSION);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{\"session\": ").unwrap();
    let report = run_pass_checked(&fixture.home, NOW, false);
    assert_eq!(report.acted, 1);
    assert!(!path.exists(), "kept");
    assert_eq!(fixture.last_outcome(), Some("corrupt".to_string()));
}
