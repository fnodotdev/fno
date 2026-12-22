use super::*;
use serde_json::Map;
use std::cell::RefCell;

/// Inert fakes: the codex probe reads session files, so nothing here reaches
/// the Keychain or the process table. A call into either fake is a bug in the
/// test, not data.
struct NoProbe;
impl crate::accounts::binding::SlotProbe for NoProbe {
    fn keychain(
        &self,
        _service: &str,
    ) -> Result<Option<String>, crate::claude_vault::ExternalFailure> {
        Ok(None)
    }
    fn profile(
        &self,
        _bearer: &str,
    ) -> Result<crate::claude_vault::Principal, crate::claude_vault::ExternalFailure> {
        Err(crate::claude_vault::ExternalFailure::Unavailable)
    }
}

struct FakeHost;
impl Host for FakeHost {
    fn keychain_slot(&self) -> bool {
        false
    }
    fn security(&self, _args: &[String]) -> Result<store::SecurityRun, store::StoreError> {
        Err(store::StoreError::Store("unused".to_string()))
    }
    fn set_keychain_password(
        &self,
        _service: &str,
        _account: &str,
        _password: &[u8],
    ) -> Result<(), store::StoreError> {
        Err(store::StoreError::Store("unused".to_string()))
    }
    fn processes(&self) -> Vec<store::ProcInfo> {
        Vec::new()
    }
    fn env_value(&self, _pid: u32, _key: &str) -> Result<Option<String>, ()> {
        Ok(None)
    }
    fn started_at(&self, _pid: u32) -> Option<f64> {
        None
    }
    fn pid_exists(&self, _pid: u32) -> bool {
        false
    }
    fn self_pid(&self) -> u32 {
        0
    }
    fn codex_login_status(&self, _codex_home: &Path) -> store::CodexRun {
        store::CodexRun::Missing
    }
}

/// A managed codex record with no pinned credential dir: the probe reads the
/// harness's own session tree under `codex_home`.
fn codex_record() -> Record {
    Record {
        id: "codex-main".to_string(),
        name: String::new(),
        harness: "codex".to_string(),
        auth: "managed".to_string(),
        priority: 0,
        route_provider_id: None,
        model_name: None,
        credentials_source: None,
        env: None,
        route: None,
        reset_timezone: None,
        window_minutes: None,
        account_id: String::new(),
        tags: Vec::new(),
        description: None,
        config_dir: None,
        pricing: None,
        cost_cap_usd_per_session: None,
        extra: Map::new(),
    }
}

fn now_f64() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// One fresh session carrying the `rate_limits` event and one newer stub
/// session without one: the scan must continue past the stub to the real
/// reading instead of letting the newest file blank it.
fn write_codex_sessions(home: &Path) {
    let sessions = home.join("sessions/2026/12/16");
    std::fs::create_dir_all(&sessions).unwrap();
    let resets = (now_f64() + 7200.0).floor();
    let real = format!(
        "{}\n",
        serde_json::json!({
            "type": "event_msg",
            "rate_limits": {
                "primary": {
                    "used_percent": 12.5,
                    "resets_at": resets,
                    "window_minutes": 300,
                }
            }
        })
    );
    std::fs::write(sessions.join("real.jsonl"), real).unwrap();
    std::fs::write(
        sessions.join("stub.jsonl"),
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"stub\"}}\n",
    )
    .unwrap();
}

#[test]
fn a_managed_codex_record_probes_its_sessions_without_a_stamp() {
    let dir = tempfile::tempdir().unwrap();
    write_codex_sessions(dir.path());
    let record = codex_record();
    let http = |_: &str| -> Result<(u16, String), ()> { Err(()) };
    let route_env = |_: &str| -> Option<BTreeMap<String, String>> { None };
    let ctx = Ctx {
        cwd: dir.path(),
        repo_root: None,
        store: None,
        records: std::slice::from_ref(&record),
        slot: &NoProbe,
        host: &FakeHost,
        http: &http,
        route_env: &route_env,
        codex_home: dir.path().to_path_buf(),
    };
    let probe_now = now_f64();
    let (snap, reason) = probe_detail(&ctx, &record, probe_now);
    assert!(reason.is_none(), "expected a reading, got {reason:?}");
    let snap = snap.expect("the probe returned a snapshot");
    assert_eq!(snap.source, "session-events");
    assert_eq!(snap.confidence, "exact");
    assert_eq!(snap.windows.len(), 1);
    let window = snap.windows.first().expect("a usage window");
    assert!((window.used_pct - 12.5).abs() < f64::EPSILON);
    assert!(window.resets_at.is_some());
    // The snapshot is dated by the winning session's mtime, the age of the
    // data: an old session must read stale at the walk, never fresh.
    assert!(
        snap.probed_at < probe_now,
        "probed_at is the session's mtime, not the probe time"
    );
    assert!(
        snap.probed_at >= probe_now - DEFAULT_USAGE_TTL_SECONDS,
        "a fresh session is inside the TTL"
    );
}

#[test]
fn a_beyond_ttl_session_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    write_codex_sessions(dir.path());
    let record = codex_record();
    let http = |_: &str| -> Result<(u16, String), ()> { Err(()) };
    let route_env = |_: &str| -> Option<BTreeMap<String, String>> { None };
    let ctx = Ctx {
        cwd: dir.path(),
        repo_root: None,
        store: None,
        records: std::slice::from_ref(&record),
        slot: &NoProbe,
        host: &FakeHost,
        http: &http,
        route_env: &route_env,
        codex_home: dir.path().to_path_buf(),
    };
    // A probe time 1000 s ahead puts the cutoff (now - 300) past every
    // natural mtime: the whole session tree is stale and must not read.
    let probe_now = now_f64() + 1_000.0;
    let got = probe_detail(&ctx, &record, probe_now);
    assert_eq!(got, (None, Some("probe-failed")));
}

struct KeychainWriter {
    writes: RefCell<Vec<(String, String, Vec<u8>)>>,
}

impl Host for KeychainWriter {
    fn keychain_slot(&self) -> bool {
        true
    }
    fn security(&self, _args: &[String]) -> Result<store::SecurityRun, store::StoreError> {
        panic!("a credential must never be passed to the security command")
    }
    fn set_keychain_password(
        &self,
        service: &str,
        account: &str,
        password: &[u8],
    ) -> Result<(), store::StoreError> {
        self.writes.borrow_mut().push((
            service.to_string(),
            account.to_string(),
            password.to_vec(),
        ));
        Ok(())
    }
    fn processes(&self) -> Vec<store::ProcInfo> {
        Vec::new()
    }
    fn env_value(&self, _pid: u32, _key: &str) -> Result<Option<String>, ()> {
        Ok(None)
    }
    fn started_at(&self, _pid: u32) -> Option<f64> {
        None
    }
    fn pid_exists(&self, _pid: u32) -> bool {
        false
    }
    fn self_pid(&self) -> u32 {
        0
    }
    fn codex_login_status(&self, _codex_home: &Path) -> store::CodexRun {
        store::CodexRun::Missing
    }
}

#[test]
fn keychain_slot_write_passes_the_blob_to_the_password_api() {
    let host = KeychainWriter {
        writes: RefCell::new(Vec::new()),
    };
    store::write_slot_blob(
        "claude",
        "opaque-secret",
        Some(Path::new("/tmp/fno-keychain-slot-test")),
        &host,
    )
    .expect("both Keychain items are written");
    let writes = host.writes.borrow();
    assert_eq!(writes.len(), 2);
    let first = writes.first().expect("the first Keychain item is written");
    let account = &first.1;
    assert!(!account.is_empty());
    assert!(writes.iter().all(|(_, account, password)| {
        account == &first.1 && password.as_slice() == b"opaque-secret"
    }));
}
