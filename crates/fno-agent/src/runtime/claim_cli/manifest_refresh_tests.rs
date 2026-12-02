use super::*;
use std::fs;
use std::path::PathBuf;

/// Pin the state roots to a temp home for one test. Mirrors the guard in
/// `state_path.rs` tests; the shared env lock keeps parallel tests from
/// flipping the pins under each other.
struct EnvGuard {
    home: PathBuf,
    spaces: Option<std::ffi::OsString>,
    agents_home: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new(home: &Path) -> Self {
        let spaces = std::env::var_os("FNO_SPACES_DIR");
        let agents_home = std::env::var_os("FNO_AGENT_HOME");
        std::env::set_var("FNO_AGENT_HOME", home.join("agents-home"));
        std::env::set_var("FNO_SPACES_DIR", home.join("spaces"));
        Self {
            home: home.to_path_buf(),
            spaces,
            agents_home,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.spaces.take() {
            Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
            None => std::env::remove_var("FNO_SPACES_DIR"),
        }
        match self.agents_home.take() {
            Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
            None => std::env::remove_var("FNO_AGENT_HOME"),
        }
        let _ = &self.home;
    }
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let status = std::process::Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-C", dir.to_str().unwrap(), "init", "-q"])
        .status()
        .unwrap();
    assert!(status.success(), "git init failed for {}", dir.display());
}

const POISONED_MANIFEST: &str = "---\nfno_id: f\nsession_id: s1\nharness_session_id: h1\ncreated_at: '2026-10-25T00:00:00Z'\ninput: x-test1\n---\n# Target Session State\n\ntarget_claim_blocked_reason: claim_held_by_other\ngraph_node_id: x-test1\n";

/// One canonical-repo session: the manifest resolves to
/// `<spaces>/<slug>/target-state.md` and the sentinel beside it is the
/// same file the reader checks at `<repo>/.fno/`.
struct Session {
    repo: PathBuf,
    manifest: PathBuf,
    _guard: EnvGuard,
    base: PathBuf,
}

impl Session {
    fn new(tag: &str, manifest_body: &str) -> Self {
        let base = std::env::temp_dir().join(format!("fno-handover-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        init_repo(&repo);
        let guard = EnvGuard::new(&base);
        let manifest = crate::state_path::resolve("target-state", &repo).unwrap();
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(&manifest, manifest_body).unwrap();
        Self {
            repo,
            manifest,
            _guard: guard,
            base,
        }
    }

    fn sentinel_beside_manifest(&self) -> PathBuf {
        self.manifest.parent().unwrap().join(".target-cancelled")
    }

    fn sentinel_at_repo_fno(&self) -> PathBuf {
        let dir = self.repo.join(".fno");
        fs::create_dir_all(&dir).unwrap();
        dir.join(".target-cancelled")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn write_init_sentinel(path: &Path) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, "author: init\nreason: claim_held_by_other\n").unwrap();
}

#[test]
fn heal_drops_blocked_line_appends_claim_pair_consumes_both_init_sentinels() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let s = Session::new("heal", POISONED_MANIFEST);
    write_init_sentinel(&s.sentinel_beside_manifest());
    write_init_sentinel(&s.sentinel_at_repo_fno());

    refresh_manifest_on_handover_at(&s.repo, "node:x-test1", "target-session:s1", Some("2h"));

    let healed = fs::read_to_string(&s.manifest).unwrap();
    assert!(
        !healed.contains("target_claim_blocked_reason:"),
        "blocked line must be gone: {healed}"
    );
    assert!(
        healed.contains("target_claim_key: \"node:x-test1\""),
        "{healed}"
    );
    assert!(
        healed.contains("target_claim_holder: \"target-session:s1\""),
        "{healed}"
    );
    assert!(healed.contains("target_claim_ttl: \"2h\""), "{healed}");
    assert!(healed.contains("graph_node_id: x-test1"), "{healed}");
    assert!(!s.sentinel_beside_manifest().exists());
    assert!(!s.sentinel_at_repo_fno().exists());
}

#[test]
fn heal_spares_a_user_cancel_sentinel() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let s = Session::new("user", POISONED_MANIFEST);
    let user_sentinel = s.sentinel_beside_manifest();
    fs::write(
        &user_sentinel,
        "author: operator\nvia: user\nreason: done for the night\n",
    )
    .unwrap();
    let fno_sentinel = s.sentinel_at_repo_fno();
    write_init_sentinel(&fno_sentinel);

    refresh_manifest_on_handover_at(&s.repo, "node:x-test1", "target-session:s1", None);

    assert!(
        user_sentinel.exists(),
        "a user cancel is never consumed by a claim refresh"
    );
    assert_eq!(
        fs::read_to_string(&user_sentinel).unwrap(),
        "author: operator\nvia: user\nreason: done for the night\n",
        "the user sentinel round-trips byte-identical"
    );
    assert!(!fno_sentinel.exists());
    let litter: Vec<_> = fs::read_dir(s.manifest.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".consumed-"))
        .collect();
    assert!(
        litter.is_empty(),
        "no consumed-copy litter stays behind: {litter:?}"
    );
}

#[test]
fn heal_skips_a_holder_that_is_not_the_manifests_session() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let s = Session::new("foreign", POISONED_MANIFEST);
    let before = fs::read_to_string(&s.manifest).unwrap();
    write_init_sentinel(&s.sentinel_beside_manifest());

    refresh_manifest_on_handover_at(&s.repo, "node:x-test1", "target-session:someone-else", None);

    let after = fs::read_to_string(&s.manifest).unwrap();
    assert_eq!(
        before, after,
        "a foreign holder never rewrites the manifest"
    );
    assert!(
        s.sentinel_beside_manifest().exists(),
        "a foreign holder never consumes the init sentinel"
    );
}
