use super::*;
use crate::claims::test_env_lock;
use crate::paths::space_slug;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// Pins config, state roots, and the cache dir for one test. FNO_CONFIG
/// replaces the whole config candidate list, so a planted file is the only
/// config this process (and `workspace_paths`) can read.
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

struct Fixture {
    base: PathBuf,
}

impl Fixture {
    /// Two registered git repos, each with its own canonical root (the
    /// default plans dir is space-keyed), plus the config registering
    /// both.
    fn new(tag: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("fno-plans-dirs-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for name in ["alpha", "beta"] {
            let root = base.join(name);
            fs::create_dir_all(root.join(".fno")).unwrap();
            fs::write(root.join(".fno").join("config.toml"), "").unwrap();
            git_init(&root);
        }
        let config = base.join("work.toml");
        fs::write(
                &config,
                format!(
                    "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"{}\"\n[[work.workspaces.main.projects]]\nname = \"beta\"\npath = \"{}\"\n",
                    base.join("alpha").display_str(),
                    base.join("beta").display_str(),
                ),
            )
            .unwrap();
        fs::create_dir_all(base.join("cache")).unwrap();
        Fixture { base }
    }

    fn config(&self) -> PathBuf {
        self.base.join("work.toml")
    }

    fn cache(&self) -> PathBuf {
        self.base.join("cache")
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
            (
                "FNO_PLANS_DIRS_CACHE_DIR",
                self.cache().display().to_string(),
            ),
        ]
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

trait DisplayStr {
    fn display_str(&self) -> String;
}
impl DisplayStr for PathBuf {
    fn display_str(&self) -> String {
        self.display().to_string()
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

fn guard_for(fx: &Fixture) -> EnvGuard {
    EnvGuard::new(&fx.pins())
}

/// The plans dir the default chain names for one fixture repo: the
/// pinned spaces root, keyed on the repo's canonical slug.
fn expected_space_plans(base: &Path, repo: &str) -> PathBuf {
    let slug = space_slug(&fs::canonicalize(base.join(repo)).unwrap());
    fs::canonicalize(base)
        .unwrap()
        .join("spaces")
        .join(slug)
        .join("plans")
}

fn set_mtime(path: &Path, at: std::time::SystemTime) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(at).unwrap();
}

#[test]
fn plans_dirs_cache_hit_skips_probes_until_stamp_moves() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = Fixture::new("cache");
    let _env = guard_for(&fx);

    let real = plans_dirs(&fx.base);
    assert_eq!(real.len(), 2, "one dir per project");

    // Poison the cached dirs under the live stamp: a cache hit answers
    // with the poison, proving no recompute ran.
    let cache_file = fx.cache().join("plans-dirs-v1.txt");
    let content = fs::read_to_string(&cache_file).unwrap();
    let stamp = content.lines().next().unwrap().to_string();
    fs::write(
        &cache_file,
        format!("{stamp}\n/cache/canary-a\n/cache/canary-b\n"),
    )
    .unwrap();
    let dirs = plans_dirs(&fx.base);
    assert_eq!(
        dirs,
        vec![
            PathBuf::from("/cache/canary-a"),
            PathBuf::from("/cache/canary-b")
        ],
        "cache hit skips the probes"
    );

    // A per-project config touch moves the stamp and forces a re-probe.
    let path = fx.base.join("alpha").join(".fno").join("config.toml");
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(perms.mode() | 0o200);
    fs::set_permissions(&path, perms).unwrap();
    fs::write(&path, "plans_dir = \".fno/plans/\"\n").unwrap();
    let now = std::time::SystemTime::now();
    set_mtime(&path, now + std::time::Duration::from_secs(5));

    let dirs = plans_dirs(&fx.base);
    assert_eq!(
        dirs,
        vec![
            expected_space_plans(&fx.base, "alpha"),
            expected_space_plans(&fx.base, "beta")
        ],
        "stamp miss re-probes"
    );
}
