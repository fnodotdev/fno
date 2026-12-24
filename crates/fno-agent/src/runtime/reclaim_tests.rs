use super::*;

/// Serializes the tests that repoint the process-global env: a concurrent
/// reader can catch the root mid-flip and sweep the REAL temp dir (the
/// same ENV_LOCK shape org_board's HOME_LOCK uses). Shared with
/// cargo_build_dirs' tests, which mutate the same vars.
pub(crate) static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

/// An expired budget stubs every lane: the tail constructors never run,
/// so nothing sizes or removes past the deadline, and each lane prints
/// exactly once.
#[test]
fn an_expired_budget_stubs_every_tail_lane() {
    let dead = crate::disk_report::WalkBudget::start(std::time::Duration::ZERO);
    let home = crate::paths::AgentsHome::from_env();
    let mut printed: Vec<String> = Vec::new();
    let lanes = build_lanes(
        &home,
        false,
        false,
        Vec::new(),
        String::new(),
        &dead,
        &mut |lane| printed.push(lane.name.to_string()),
    );
    assert!(lanes.len() >= 15, "lane set shrank: {}", lanes.len());
    for lane in &lanes {
        assert!(
            lane.paths.is_empty(),
            "{} kept paths past the deadline",
            lane.name
        );
        assert!(
            lane.note.contains("skipped"),
            "{} note: {}",
            lane.name,
            lane.note
        );
    }
    assert_eq!(printed.len(), lanes.len());
    // The slow build-base walk runs last: ahead of the tail it spent the
    // whole budget and starved stale_spaces (measured 55s of 60s).
    assert_eq!(lanes.last().map(|l| l.name), Some("cargo_build_dirs"));
}

fn temp_lane_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-reclaim-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn install_fake_uv(root: &Path) {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::write_exec_stub(
            &bin,
            "uv",
            "#!/bin/sh\nif [ \"$1\" = cache ] && [ \"$2\" = dir ]; then printf '/dev/null\\n'; fi\nexit 0\n",
        );
    let old = std::env::var_os("PATH");
    let paths = std::iter::once(bin)
        .chain(std::env::split_paths(old.as_deref().unwrap_or_default()))
        .collect::<Vec<_>>();
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
}

pub(crate) struct ReclaimTestEnv {
    cwd: PathBuf,
    vars: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ReclaimTestEnv {
    pub(crate) fn new() -> Self {
        const VARS: &[&str] = &[
            "PATH",
            "HOME",
            "CODEX_HOME",
            "FNO_RECLAIM_TEMP_ROOT",
            "FNO_RECLAIM_STATE_ROOT",
            "FNO_RECLAIM_BACKUPS_DAYS",
            "FNO_RECLAIM_BACKUPS_AUDIT",
            "CARGO",
            "CBD_FNO",
            "CBD_FB",
            "FNO_CARGO_TARGETS_BASE",
        ];
        ReclaimTestEnv {
            cwd: std::env::current_dir().unwrap(),
            vars: VARS
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect(),
        }
    }
}

impl Drop for ReclaimTestEnv {
    fn drop(&mut self) {
        for (name, value) in self.vars.drain(..) {
            if let Some(value) = value {
                std::env::set_var(name, value);
            } else {
                std::env::remove_var(name);
            }
        }
        let _ = std::env::set_current_dir(&self.cwd);
    }
}

fn age(path: &Path, minutes: u64) {
    let old = SystemTime::now() - Duration::from_secs(minutes * 60);
    // A dir cannot be opened for writing; futimens through a read handle
    // is allowed for the file's owner.
    let file = std::fs::File::options().read(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();
}

#[test]
fn apply_removes_the_old_and_spares_the_fresh() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = temp_lane_root("apply");
    let old = root.join(".tmpOLD");
    std::fs::create_dir_all(old.join(".cache/uv")).unwrap();
    std::fs::write(old.join(".cache/uv/payload"), vec![0u8; 4096]).unwrap();
    age(&old, 180);
    let fresh = root.join(".tmpNEW");
    std::fs::create_dir_all(fresh.join(".cache/fno-bootstrap")).unwrap();
    std::fs::write(fresh.join(".cache/fno-bootstrap/x"), b"x").unwrap();
    age(&fresh, 1);

    let state = temp_lane_root("state");
    let codex = state.join("codex");
    let fake_home = state.join("home");
    let process_env = ReclaimTestEnv::new();
    install_fake_uv(&root);
    std::env::set_current_dir(&root).unwrap();
    std::env::set_var("HOME", &fake_home);
    std::env::set_var("FNO_RECLAIM_TEMP_ROOT", &root);
    std::env::set_var("FNO_RECLAIM_STATE_ROOT", &state);
    std::env::set_var("CODEX_HOME", &codex);
    let home = AgentsHome::at(state.join("agents"));
    let rc = run_reclaim(&["--apply".to_string()], &home);
    drop(process_env);
    assert_eq!(rc, 0);
    assert!(!old.exists(), "the aged fake HOME is removed");
    assert!(fresh.exists(), "the fresh fake HOME survives");
    let receipt = std::fs::read_to_string(state.join("state/reclaim/last-run.json")).unwrap();
    assert!(receipt.contains("leaked_test_homes"));
    assert!(receipt.contains("codex_cache_quarantines"));
    assert!(receipt.contains("total_bytes"));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&state);
}

fn codex_home_fixture(tag: &str) -> PathBuf {
    let home = temp_lane_root(tag);
    std::fs::create_dir_all(home.join("footnote")).unwrap();
    std::fs::File::create(home.join("footnote/plugin-channel.lock")).unwrap();
    home
}

fn write_codex_marker_for_channel(home: &Path, channel: &str, marketplace: &str, source: &str) {
    std::fs::write(
        home.join("footnote/plugin-channel.json"),
        serde_json::to_vec(&json!({
            "channel": channel,
            "marketplace": marketplace,
            "source": source,
        }))
        .unwrap(),
    )
    .unwrap();
}

fn write_codex_marker(home: &Path, marketplace: &str, source: &str) {
    write_codex_marker_for_channel(home, "dev", marketplace, source);
}

fn codex_live_cache(home: &Path, marketplace: &str) -> PathBuf {
    let live = home
        .join("plugins/cache")
        .join(marketplace)
        .join("fno/0.3.2");
    std::fs::create_dir_all(&live).unwrap();
    live
}

fn codex_backup(home: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let backup = home.join("footnote").join(format!("{prefix}{suffix}"));
    std::fs::create_dir_all(backup.join("fno")).unwrap();
    std::fs::write(backup.join("fno/payload"), b"stale").unwrap();
    backup
}

fn run_codex_reclaim(codex: &Path, state: &Path, temp: &Path) -> String {
    let process_env = ReclaimTestEnv::new();
    install_fake_uv(temp);
    std::env::set_current_dir(temp).unwrap();
    std::env::set_var("HOME", temp);
    std::env::set_var("CODEX_HOME", codex);
    assert_eq!(
        PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()),
        codex
    );
    std::env::set_var("FNO_RECLAIM_STATE_ROOT", state);
    std::env::set_var("FNO_RECLAIM_TEMP_ROOT", temp);
    let home = AgentsHome::at(state.join("agents"));
    let rc = run_reclaim(&["--apply".to_string()], &home);
    let receipt = std::fs::read_to_string(state.join("state/reclaim/last-run.json"));
    drop(process_env);
    assert_eq!(rc, 0);
    let receipt = receipt.unwrap();
    receipt
}

#[test]
fn codex_quarantine_keeps_backups_while_converge_holds_lock() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let temp = temp_lane_root("codex-lock-temp");
    let state = temp_lane_root("codex-lock-state");
    let codex = codex_home_fixture("codex-lock-home");
    codex_live_cache(&codex, "footnote");
    write_codex_marker(&codex, "footnote", "https://example.invalid/fno.git");
    let backup = codex_backup(&codex, ".footnote.", "0123456789abcdef0123456789abcdef");
    let lock_path = codex.join("footnote/plugin-channel.lock");
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(lock_path)
        .unwrap();
    lock_file.try_lock().unwrap();

    let receipt = run_codex_reclaim(&codex, &state, &temp);

    assert!(backup.exists());
    assert!(receipt.contains("kept: codex plugin converge in flight"));
    let _ = std::fs::remove_dir_all(temp);
    let _ = std::fs::remove_dir_all(state);
    let _ = std::fs::remove_dir_all(codex);
}

#[test]
fn codex_quarantine_spares_live_symlink_and_source_dir() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let temp = temp_lane_root("codex-safety-temp");
    let state = temp_lane_root("codex-safety-state");
    let codex = codex_home_fixture("codex-safety-home");
    let live = codex_live_cache(&codex, "fno");
    let source = codex_backup(&codex, ".footnote.", "abcdefabcdefabcdefabcdefabcdefab");
    write_codex_marker(&codex, "fno", &source.display().to_string());
    let link = codex
        .join("footnote")
        .join(".footnote.0123456789abcdef0123456789abcdef");
    std::os::unix::fs::symlink(&live, &link).unwrap();
    let stale = codex_backup(&codex, ".fno.", "fedcbafedcbafedcbafedcbafedcbafe");
    let legacy = codex_backup(&codex, ".footnote.", "11111111111111111111111111111111");

    let _ = run_codex_reclaim(&codex, &state, &temp);

    assert!(live.exists());
    assert!(source.exists());
    assert!(link.exists());
    assert!(!stale.exists());
    assert!(!legacy.exists());
    let _ = std::fs::remove_dir_all(temp);
    let _ = std::fs::remove_dir_all(state);
    let _ = std::fs::remove_dir_all(codex);
}

/// Every no-deletion gate in one walk: unset retention, a zero-day
/// retention, and a positive retention with no zero-missing audit
/// verdict all leave the pile untouched, because the inventory doc
/// holds these stamps to the operator's yes plus a recovery receipt.
#[test]
fn backups_retention_without_yes_and_audit_is_report_only() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = temp_lane_root("backups-report");
    let migration = state.join("backups/state-root-migration");
    std::fs::create_dir_all(migration.join("20260101T000000Z")).unwrap();
    std::fs::write(migration.join("20260101T000000Z/payload"), vec![0u8; 512]).unwrap();
    age(&migration.join("20260101T000000Z"), 40 * 24 * 60);
    let stamp = migration.join("20260101T000000Z");
    let home = AgentsHome::at(state.join("agents"));

    for (label, days) in [("unset", None), ("zero", Some("0"))] {
        std::env::set_var("FNO_RECLAIM_STATE_ROOT", &state);
        match days {
            Some(v) => std::env::set_var("FNO_RECLAIM_BACKUPS_DAYS", v),
            None => std::env::remove_var("FNO_RECLAIM_BACKUPS_DAYS"),
        }
        std::env::remove_var("FNO_RECLAIM_BACKUPS_AUDIT");
        let lane = backups_retention_lane(&home, true);
        std::env::remove_var("FNO_RECLAIM_STATE_ROOT");
        std::env::remove_var("FNO_RECLAIM_BACKUPS_DAYS");

        assert!(lane.paths.is_empty(), "{label}: nothing is reaped");
        assert_eq!(lane.bytes, 0, "{label}");
        assert!(lane.note.contains("report only"), "{label}: {}", lane.note);
        assert!(stamp.exists(), "{label}: the aged stamp survives");
    }

    // A positive retention without the audit verdict is still held.
    std::env::set_var("FNO_RECLAIM_STATE_ROOT", &state);
    std::env::set_var("FNO_RECLAIM_BACKUPS_DAYS", "7");
    std::env::remove_var("FNO_RECLAIM_BACKUPS_AUDIT");
    let lane = backups_retention_lane(&home, true);
    std::env::remove_var("FNO_RECLAIM_STATE_ROOT");
    std::env::remove_var("FNO_RECLAIM_BACKUPS_DAYS");

    assert!(lane.paths.is_empty(), "no audit, no deletion");
    assert!(
        lane.note.contains("zero-missing audit"),
        "the note names the missing gate: {}",
        lane.note
    );
    assert!(stamp.exists());
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn graph_vacuum_gives_free_pages_back_and_skips_a_held_lock() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let db = crate::backlog::database_path(&graph);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; CREATE TABLE keep (v TEXT); INSERT INTO keep VALUES ('x');
             CREATE TABLE churn (v BLOB);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO churn SELECT randomblob(4000) FROM n;
             DROP TABLE churn;",
    )
    .unwrap();
    let (pages, free, _, _) = page_reading(&conn).unwrap();
    assert!(free * 10 > pages * 9, "{free} of {pages}");
    // Another writer holds the graph lock: the pass skips, nothing moves.
    let held = crate::graph_store::BoundedLock::acquire(&graph, Duration::from_secs(1)).unwrap();
    let err = std::thread::scope(|s| {
        s.spawn(|| vacuum_graph(&graph, true, Duration::from_millis(200)))
            .join()
            .unwrap()
    });
    assert!(matches!(err, Err(VacuumError::LockBusy(_))), "{err:?}");
    drop(held);
    let (bytes, note) = vacuum_graph(&graph, true, Duration::from_secs(5)).unwrap();
    let (pages, free, _, auto) = page_reading(&conn).unwrap();
    assert!(free * 10 <= pages, "{note}");
    assert!(bytes > 0 && note.contains("after"), "{note}");
    assert_eq!(auto, 2, "incremental auto-vacuum is on");
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM keep", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
}
