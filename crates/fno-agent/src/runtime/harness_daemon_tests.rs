use super::{ensure_harness_daemon, lock_refusal_message, DaemonState, HarnessDaemonAdapter};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

struct FakeAdapter {
    state_path: PathBuf,
    lock_path: PathBuf,
    boots: Arc<AtomicUsize>,
}

impl HarnessDaemonAdapter for FakeAdapter {
    fn harness(&self) -> &str {
        "fake"
    }
    fn state_path(&self) -> &Path {
        &self.state_path
    }
    fn lock_path(&self) -> &Path {
        &self.lock_path
    }
    fn parse_state(&self, raw: &str) -> Result<DaemonState, String> {
        let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        DaemonState::new(value, 42, 9001, "sock://fake", "42:9001")
    }
    fn is_healthy(&self, _state: &DaemonState) -> bool {
        true
    }
    fn boot(&self) -> Result<DaemonState, String> {
        self.boots.fetch_add(1, Ordering::SeqCst);
        DaemonState::new(
            serde_json::json!({"healthy": true}),
            42,
            9001,
            "sock://fake",
            "42:9001",
        )
    }
}

#[test]
fn ac1_err_unreadable_state_refuses_without_boot() {
    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("state.json");
    let lock_path = dir.path().join("state.lock");
    std::fs::write(&state_path, b"not-json").unwrap();
    let boots = Arc::new(AtomicUsize::new(0));
    let adapter = FakeAdapter {
        state_path,
        lock_path,
        boots: boots.clone(),
    };

    let error = ensure_harness_daemon(&adapter).unwrap_err().to_string();

    assert!(error.contains("observed=unreadable"), "{error}");
    assert_eq!(boots.load(Ordering::SeqCst), 0);
}

#[test]
fn the_lock_refusal_names_the_holder_not_the_removal_remedy() {
    let path = Path::new("/x/fno-harness-daemon.lock");
    let held = crate::chokepoint::Refused {
        row: "harness-daemon",
        path: PathBuf::from(path),
        waited: std::time::Duration::from_secs(10),
        holder_pid: Some(59801),
        holder_alive: true,
        hold_age_secs: Some(372),
        holder_op: Some("harness-daemon".to_string()),
        waiter_pid: 42,
        io_error: None,
    };
    let message = lock_refusal_message("codex", path, &held);
    assert!(message.contains("holder pid 59801"), "{message}");
    assert!(message.contains("held 372s"), "{message}");
    assert!(
        !message.contains("repair permissions"),
        "a held lock is not a permissions problem: {message}"
    );
    let unopenable = crate::chokepoint::Refused {
        io_error: Some("permission denied".to_string()),
        holder_pid: None,
        holder_alive: false,
        hold_age_secs: None,
        holder_op: None,
        ..held
    };
    let message = lock_refusal_message("codex", path, &unopenable);
    assert!(
        message.contains("repair permissions"),
        "only an unopenable file is a permissions problem: {message}"
    );
}
