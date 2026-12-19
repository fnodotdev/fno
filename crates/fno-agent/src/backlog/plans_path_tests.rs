use super::*;
use crate::claims::test_env_lock;
use std::fs;

struct Fixture {
    base: PathBuf,
}

impl Fixture {
    /// One git repo at `base/proj`, empty config, isolated state roots.
    fn new(tag: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("fno-plans-path-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("proj");
        fs::create_dir_all(proj.join(".claude")).unwrap();
        fs::create_dir_all(proj.join(".fno")).unwrap();
        git_init(&proj);
        Fixture { base }
    }

    fn root(&self) -> PathBuf {
        self.base.join("proj")
    }

    fn config(&self) -> PathBuf {
        self.base.join("config.toml")
    }

    fn pins(&self) -> Vec<(&'static str, String)> {
        vec![
            ("FNO_CONFIG", self.config().display().to_string()),
            (
                "FNO_STATE_DIR",
                self.base.join("state").display().to_string(),
            ),
            (
                "FNO_SPACES_DIR",
                self.base.join("spaces").display().to_string(),
            ),
        ]
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new(pins: &[(&'static str, String)]) -> Self {
        let saved = pins
            .iter()
            .map(|(k, _)| (*k, std::env::var_os(k)))
            .collect();
        for (k, v) in pins {
            std::env::set_var(k, v);
        }
        EnvGuard { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(old) => std::env::set_var(k, old),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn git_init(dir: &Path) {
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(["-C", dir.to_str().unwrap()])
            .args(args)
            .status()
            .unwrap()
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@t"]);
    run(&["config", "user.name", "t"]);
    run(&["commit", "-q", "--allow-empty", "-m", "init"]);
}

/// 2026-09-27 12:00:00 UTC. Every render pins this instant so the date
/// codes in a template are deterministic (a pinned epoch renders in UTC,
/// so `20260927` holds on every machine).
const NOW: i64 = 1790505600;

#[test]
fn plans_filename_node_mismatch_is_an_error() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = Fixture::new("nodemismatch");
    let _env = EnvGuard::new(&fx.pins());
    fs::write(fx.config(), "plans_filename = \"%Y%m%d-{slug}.md\"\n").unwrap();
    let err = plan_doc_filename(
        &fx.root(),
        "feature",
        "zz-11aa",
        PinnedTimestamp::from_epoch(NOW),
    )
    .unwrap_err();
    assert!(err.contains("zz-11aa"), "the refusal names the node: {err}");
}

#[test]
fn plan_doc_path_refuses_a_dir_without_a_plans_leaf() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = Fixture::new("leafrefuse");
    let _env = EnvGuard::new(&fx.pins());
    fs::write(fx.config(), "plans_dir = \"internal/{project}\"\n").unwrap();
    let err = plan_doc_path(
        &fx.root(),
        "feature",
        "zz-11aa",
        PinnedTimestamp::from_epoch(NOW),
    )
    .unwrap_err();
    assert!(err.contains("/plans"), "the refusal names the fix: {err}");
    assert!(
        !fx.root().join("internal").exists(),
        "the refusal fires before any path is created"
    );

    // The mutate doors' write guard holds the same contract one level
    // out: admit inside the configured dir, refuse outside naming the
    // fix, fail open when no dir resolves at all.
    fs::write(fx.config(), "plans_dir = \"plans\"\n").unwrap();
    let inside = fx.root().join("plans").join("doc.md");
    assert_eq!(plan_write_refusal(&fx.root(), &inside), None);
    let outside = fx.root().join("docs").join("doc.md");
    let refused = plan_write_refusal(&fx.root(), &outside).unwrap();
    assert!(
        refused.contains("refusing plan write outside the plans dir"),
        "{refused}"
    );
    assert!(refused.contains("fno do plan path"), "{refused}");
    fs::write(fx.config(), "plans_dir = \"internal/{vault}\"\n").unwrap();
    assert_eq!(plan_write_refusal(&fx.root(), &outside), None);
}
