use super::*;
use serde_json::json;

const OLD: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const NEW: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const SCOPE: &str = "fnh,fno";

/// Pins FNO_AGENT_HOME on a tempdir and removes FNO_SPACES_DIR, the
/// claims.rs EnvGuard pattern. Holds the shared env lock: the guard sets
/// process-global variables, so the module's tests must not run in
/// parallel with each other or any other env-pinned test.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
    prev_spaces: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new(root: &Path) -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("FNO_AGENT_HOME");
        let prev_spaces = std::env::var_os("FNO_SPACES_DIR");
        unsafe {
            std::env::set_var("FNO_AGENT_HOME", root.join("home"));
            std::env::remove_var("FNO_SPACES_DIR");
        }
        Self {
            _lock: lock,
            prev_home,
            prev_spaces,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match self.prev_home.take() {
                Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
                None => std::env::remove_var("FNO_AGENT_HOME"),
            }
            match self.prev_spaces.take() {
                Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
                None => std::env::remove_var("FNO_SPACES_DIR"),
            }
        }
    }
}

/// A manifest + a roled row on OLD, optionally a stray un-roled row on
/// NEW: the shape the backgrounding bug leaves behind. Returns the repo
/// cwd to pass rebind.
fn seed(root: &Path, stray: bool) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let leads = crate::paths::space_dir(&repo).join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    let manifest = format!(
        "---\nfno_id: lead-x\ncreated_at: 2026-10-24T08:55:00Z\nscope: {SCOPE}\nshape: team\n\
             harness: claude\nharness_session_id: {OLD}\nmodel: \nowner_cwd: /tmp\n\
             budget_max_iterations: 40\nrespawn_count: 2\nrespawn_ceiling: 4\nwake_times: \n\
             role_level: 2\nrole_scope: {SCOPE}\nrole_grantor: human\n---\n"
    );
    std::fs::write(leads.join(format!("{SCOPE}.md")), manifest).unwrap();
    let mut agents = vec![json!({
        "name": "jasper", "cwd": "/tmp", "created_at": "2026-10-01T00:00:00Z",
        "status": "exited", "harness": "claude", "harness_session_id": OLD,
        "role_level": 2, "role_scope": SCOPE, "role_grantor": "human",
    })];
    if stray {
        agents.push(json!({
            "name": "bbbbbbbb", "cwd": "/tmp", "created_at": "2026-10-01T00:00:00Z",
            "status": "live", "harness": "claude", "harness_session_id": NEW,
        }));
    }
    crate::registry_store::seed_raw(
        &home.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": agents})
            .to_string(),
    );
    repo
}

fn rebind_moves_the_row_and_manifest_and_folds_the_stray() {
    let td = tempfile::tempdir().unwrap();
    let _guard = EnvGuard::new(td.path());
    let repo = seed(td.path(), true);
    let before = std::fs::read_to_string(
        crate::paths::space_dir(&repo)
            .join("leads")
            .join(format!("{SCOPE}.md")),
    )
    .unwrap();
    let lines = rebind(&repo, SCOPE, NEW, None).unwrap();
    assert!(lines.iter().any(|l| l.contains("rebound")), "{lines:?}");
    let home = AgentsHome::from_env();
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1, "stray folded");
    let row = &reg.entries[0];
    assert_eq!(row.name, "jasper");
    assert_eq!(row.harness_session_id.as_deref(), Some(NEW));
    assert!(row.predecessor_session_ids.iter().any(|p| p == OLD));
    assert_eq!(row.role_scope.as_deref(), Some(SCOPE));
    assert_eq!(row.short_id, "bbbbbbbb");
    assert!(
        row.aliases.iter().any(|a| a == "bbbbbbbb"),
        "stray name kept as alias"
    );
    let after = std::fs::read_to_string(
        crate::paths::space_dir(&repo)
            .join("leads")
            .join(format!("{SCOPE}.md")),
    )
    .unwrap();
    let (b, a): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    assert_eq!(b.len(), a.len());
    let mut changed = 0;
    for (x, y) in b.iter().zip(a.iter()) {
        if x != y {
            assert!(x.starts_with("harness_session_id: "), "{x}");
            changed += 1;
        }
    }
    assert_eq!(changed, 1, "exactly the session line moved");
}

#[test]
fn rebind_refuses_before_any_write() {
    // A short new id refuses before any IO.
    let err = rebind(Path::new("/nonexistent"), SCOPE, "abc", None).unwrap_err();
    assert!(err.contains("uuid"), "{err}");
    let td = tempfile::tempdir().unwrap();
    let _guard = EnvGuard::new(td.path());
    let repo = seed(td.path(), true);
    // A --rebind-from that does not match the manifest refuses.
    let err = rebind(
        &repo,
        SCOPE,
        NEW,
        Some("cccccccc-cccc-cccc-cccc-cccccccccccc"),
    )
    .unwrap_err();
    assert!(err.contains("moved under you"), "{err}");
    // A scope with no manifest refuses.
    let err = rebind(&repo, "nope", NEW, None).unwrap_err();
    assert!(
        err.contains("no manifest") || err.contains("cannot read"),
        "{err}"
    );
    // The state is untouched: the stray still sits on NEW.
    let home = AgentsHome::from_env();
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 2);
    let after = std::fs::read_to_string(
        crate::paths::space_dir(&repo)
            .join("leads")
            .join(format!("{SCOPE}.md")),
    )
    .unwrap();
    assert!(after.contains(&format!("harness_session_id: {OLD}")));
}

#[test]
fn rebind_keeps_the_listed_job_id() {
    rebind_repairs_the_manifest_after_the_registry_already_moved();
    rebind_moves_the_row_and_manifest_and_folds_the_stray();
    let td = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(td.path());
    seed(td.path(), true);
    let home = AgentsHome::at(td.path().join("home"));
    crate::state::update_registry(&home.registry_json(), |reg| {
        reg.entries
            .iter_mut()
            .find(|e| e.harness_session_id.as_deref() == Some(NEW))
            .unwrap()
            .transcript_path = Some(format!("/repo/{NEW}.jsonl"));
    })
    .unwrap();
    move_registry_row(
        &home,
        "claude",
        OLD,
        NEW,
        &["bbbbbbbb".into()],
        Some("436aaa74"),
    )
    .unwrap();
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    assert_eq!(reg.entries.first().unwrap().short_id, "436aaa74");
    assert_eq!(
        reg.entries.first().unwrap().transcript_path.as_deref(),
        Some(format!("/repo/{NEW}.jsonl").as_str())
    );
}

fn rebind_repairs_the_manifest_after_the_registry_already_moved() {
    let td = tempfile::tempdir().unwrap();
    let _guard = EnvGuard::new(td.path());
    let repo = seed(td.path(), false);
    let home = AgentsHome::from_env();
    move_registry_row(&home, "claude", OLD, NEW, &[], None).unwrap();
    let manifest = crate::paths::space_dir(&repo)
        .join("leads")
        .join(format!("{SCOPE}.md"));
    let before = std::fs::read_to_string(&manifest).unwrap();
    let receipt = rebind(&repo, SCOPE, NEW, Some(OLD)).unwrap();
    assert!(receipt
        .first()
        .expect("rebind receipt")
        .contains("manifest only"));
    assert_eq!(
        std::fs::read_to_string(&manifest).unwrap(),
        before.replace(
            &format!("harness_session_id: {OLD}"),
            &format!("harness_session_id: {NEW}")
        )
    );
    let registry = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(registry.entries.len(), 1);
    let holder = registry.entries.first().expect("fixture registry row");
    assert_eq!(holder.harness_session_id.as_deref(), Some(NEW));
    assert!(holder.predecessor_session_ids.iter().any(|id| id == OLD));
}
