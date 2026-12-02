use super::*;

#[test]
fn run_refuses_unknown_command() {
    assert_eq!(run(&["bogus".to_string()]), 2);
}

// ── handoff ─────────────────────────────────────────────────────────────

/// A uuid whose first-8 handle is unambiguous and not equal to its last-8.
const SID: &str = "c35abbca-bd2d-4407-8365-cf468baa7eea";

/// An isolated cwd/home pair; with no settings in either, the handoffs
/// dir resolves to `<home>/.fno/handoffs/<cwd-basename>` (the resolution
/// itself is pinned by finalize.rs's resolve_handoffs_dir tests).
fn handoff_fixture(tag: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("fno-paths-ho-{tag}-{}", std::process::id()));
    let cwd = dir.join("repo");
    let home = dir.join("home");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    (cwd, home)
}

/// Serializes against the env-pinning fixtures and neutralizes the
/// ambient handoff pins for this test's scope: resolve_handoffs_dir reads
/// FNO_STATE_DIR/FNO_CONFIG/HANDOFFS_DIR, so a concurrent live-fixture
/// test's process env would reroute the resolution into its tree.
fn handoff_env_guards() -> (std::sync::MutexGuard<'static, ()>, [EnvVarGuard; 3]) {
    let lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    (
        lock,
        [
            EnvVarGuard::set("FNO_STATE_DIR", ""),
            EnvVarGuard::set("FNO_CONFIG", ""),
            EnvVarGuard::set("HANDOFFS_DIR", ""),
        ],
    )
}

use crate::claims::EnvVarGuard;

#[test]
fn handoff_key_derivation_first_eight_then_slug() {
    let (_lock, _env) = handoff_env_guards();
    let (cwd, home) = handoff_fixture("first8");
    let out = handoff_out(
        &["--session-id".into(), SID.into(), "--name-only".into()],
        &cwd,
        Some(&home),
    )
    .unwrap();
    // Guards the both-ends truncation hazard: the key must be the head
    // (c35abbca), never the tail (8baa7eea).
    let (date, rest) = out.split_once('-').unwrap();
    assert!(
        date.len() == 8 && date.chars().all(|c| c.is_ascii_digit()),
        "{out}"
    );
    assert_eq!(rest, "c35abbca.md");
    let out = handoff_out(
        &[
            "--session-id".into(),
            SID.into(),
            "--slug".into(),
            "my-feature".into(),
            "--name-only".into(),
        ],
        &cwd,
        Some(&home),
    )
    .unwrap();
    assert!(out.ends_with("-my-feature.md"), "{out}");
    assert!(!out.contains("c35abbca"), "{out}");
    // The attached --flag=value spelling: the retired Click command
    // accepted it, so the port must too, or it refuses callers that
    // never were wrong.
    let out = handoff_out(
        &[
            "--session-id=c35abbca-bd2d-4407-8365-cf468baa7eea".into(),
            "--name-only".into(),
        ],
        &cwd,
        Some(&home),
    )
    .unwrap();
    assert!(out.ends_with("-c35abbca.md"), "{out}");
    let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
}

#[test]
fn handoff_empty_session_refuses_and_blank_slug_falls_back() {
    let (_lock, _env) = handoff_env_guards();
    let (cwd, home) = handoff_fixture("refuse");
    // The hidden --session alias was removed to pay the flag-surface
    // ratchet (operator ruling 2026-09-12); --session-id is the one
    // spelling.
    assert!(handoff_out(
        &["--session".into(), SID.into(), "--name-only".into()],
        &cwd,
        Some(&home)
    )
    .is_err());
    let scope = ["--scope".to_string(), "x-aaaa1111".into()];
    let mut v = scope.to_vec();
    v.extend(["--session-id".into(), SID.into()]);
    assert!(handoff_out(&v, &cwd, Some(&home)).is_err());
    let mut v = scope.to_vec();
    v.extend(["--slug".into(), "s".into()]);
    assert!(handoff_out(&v, &cwd, Some(&home)).is_err());
    assert!(handoff_out(&[], &cwd, Some(&home)).is_err());
    // A shell expanding an unset value hands us Some(""); the shared
    // `<date>-.md` name must never render.
    assert!(handoff_out(
        &["--session-id".into(), "".into(), "--name-only".into()],
        &cwd,
        Some(&home),
    )
    .is_err());
    // A blank --slug falls back to the canonical handle (Python
    // `key = slug or canonical_handle(...)`).
    let out = handoff_out(
        &[
            "--session-id".into(),
            SID.into(),
            "--slug".into(),
            "".into(),
            "--name-only".into(),
        ],
        &cwd,
        Some(&home),
    )
    .unwrap();
    assert!(out.ends_with("-c35abbca.md"), "{out}");
    let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
}

#[test]
fn handoff_scope_with_no_registry_row_refuses() {
    let (_lock, _env) = handoff_env_guards();
    let (cwd, home) = handoff_fixture("scope-refuse");
    let err = handoff_out(&["--scope".into(), "x-00000000".into()], &cwd, Some(&home)).unwrap_err();
    assert!(err.contains("no registry row carries role_scope"), "{err}");
    let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
}

// -- verify: contracts ported from cli/tests/integration/test_paths_sh_gate.py --

#[test]
fn run_verify_contracts() {
    let dir = std::env::temp_dir().join(format!("fno-paths-verify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("paths.sh");
    std::fs::write(&p, FIXTURE).unwrap();
    let arg = p.to_string_lossy().into_owned();

    // matching content passes
    assert_eq!(run(&["verify".to_string(), arg.clone()]), 0);

    // a mtime-only touch still passes: the contract is content hash, not mtime
    let f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    f.set_times(
        std::fs::FileTimes::new()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1)),
    )
    .unwrap();
    assert_eq!(run(&["verify".to_string(), arg.clone()]), 0);

    // one flipped byte fails
    let mut bytes = FIXTURE.to_vec();
    bytes[0] ^= 0x20;
    std::fs::write(&p, &bytes).unwrap();
    assert_eq!(run(&["verify".to_string(), arg.clone()]), 1);

    // a missing file fails
    let missing = dir.join("nope.sh").to_string_lossy().into_owned();
    assert_eq!(run(&["verify".to_string(), missing]), 1);

    // an unknown flag is a usage error
    assert_eq!(run(&["verify".to_string(), "--bogus".to_string()]), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

// -- live emitter (shell-stub): contracts ported from the Python
//    shell-stub tests (Finding C) and the kept live-mode tests in
//    cli/tests/unit/test_emit_shell.py --

use crate::claims::test_env_lock;
use std::fs;

/// One temp config: `FNO_CONFIG` pins it as the sole candidate, the
/// state root pins inside the temp tree, and cwd stays a real dir.
struct LiveFx {
    base: PathBuf,
    config: PathBuf,
    root: PathBuf,
}

impl LiveFx {
    fn new(tag: &str, body: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("fno-paths-live-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("proj");
        fs::create_dir_all(&root).unwrap();
        let config = base.join("config.toml");
        fs::write(&config, body).unwrap();
        LiveFx { base, config, root }
    }

    fn pins(&self) -> Vec<(&'static str, String)> {
        vec![
            ("FNO_CONFIG", self.config.display().to_string()),
            (
                "FNO_STATE_DIR",
                self.base.join("state").display().to_string(),
            ),
        ]
    }
}

impl Drop for LiveFx {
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

fn line_with<'a>(stub: &'a str, needle: &str) -> &'a str {
    stub.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no line containing {needle:?} in:\n{stub}"))
}

#[test]
fn live_stub_rejects_glob_in_state_dir() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = LiveFx::new("glob", "state_dir = '/home/*/fno'\n");
    let _env = EnvGuard::new(&fx.pins());
    let err = emit_paths_sh_live(&fx.root).unwrap_err();
    assert!(err.contains("glob"), "error: {err}");
}

#[test]
fn live_stub_handoffs_project_id_guard() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = LiveFx::new("handpid", "[project]\nid = 'my-pinned-id'\n");
    let _env = EnvGuard::new(&fx.pins());
    let stub = emit_paths_sh_live(&fx.root).unwrap();
    let line = line_with(&stub, "export HANDOFFS_DIR=");
    assert!(line.contains("my-pinned-id"), "HANDOFFS_DIR: {line}");
    assert!(!line.contains("basename"), "HANDOFFS_DIR: {line}");
    let bad = LiveFx::new("badpid", "[project]\nid = '$(touch /tmp/pwned)'\n");
    let _env2 = EnvGuard::new(&bad.pins());
    let err = emit_paths_sh_live(&bad.root).unwrap_err();
    assert!(err.contains("invalid characters"), "error: {err}");
}

// ── class homes ─────────────────────────────────────────────────────────

/// Neutralize every pin a class home reads so the default arm answers:
/// HOME carries a fake home, the three carriers and the XDG vars sit
/// empty, and the config is empty via the LiveFx pins.
fn class_home_fx(tag: &str, home: &Path) -> (LiveFx, EnvGuard) {
    let fx = LiveFx::new(tag, "");
    let mut pins = fx.pins();
    pins.push(("HOME", home.display().to_string()));
    for key in [
        "FNO_CACHE_HOME",
        "FNO_DATA_HOME",
        "FNO_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
    ] {
        pins.push((key, String::new()));
    }
    (fx, EnvGuard::new(&pins))
}

#[test]
fn class_homes_answer_the_platform_default_with_no_pins() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-class-home-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let (fx, _env) = class_home_fx("chdefault", &home);
    if cfg!(windows) {
        return; // the Windows branch ships untested (no CI host)
    }
    let shared = if cfg!(target_os = "macos") {
        home.join("Library").join("Caches").join("fno")
    } else {
        home.join(".cache").join("fno")
    };
    assert_eq!(cache_home(&fx.root), shared);
    assert_eq!(
        data_home(&fx.root),
        home.join(".local").join("share").join("fno")
    );
    assert_eq!(
        state_home(&fx.root),
        home.join(".local").join("state").join("fno")
    );
}

#[test]
fn class_home_env_carriers_win_over_defaults() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-class-env-{}", std::process::id()));
    let (fx, _env) = class_home_fx("chenv", &home);
    let cache = fx.base.join("pin-cache");
    let data = fx.base.join("pin-data");
    let state = fx.base.join("pin-state");
    let pins = vec![
        ("FNO_CACHE_HOME", cache.display().to_string()),
        ("FNO_DATA_HOME", data.display().to_string()),
        ("FNO_STATE_HOME", state.display().to_string()),
    ];
    let _pins = EnvGuard::new(&pins);
    assert_eq!(cache_home(&fx.root), cache);
    assert_eq!(data_home(&fx.root), data);
    assert_eq!(state_home(&fx.root), state);
}

#[test]
fn class_home_config_overrides_win_over_defaults() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let fx = LiveFx::new(
            "chcfg",
            "[paths]\ncache_dir = '/tmp/fno-x-cfg-cache'\ndata_dir = '/tmp/fno-x-cfg-data'\nstate_dir_local = '/tmp/fno-x-cfg-state'\n",
        );
    let _env = EnvGuard::new(&fx.pins());
    assert_eq!(cache_home(&fx.root), PathBuf::from("/tmp/fno-x-cfg-cache"));
    assert_eq!(data_home(&fx.root), PathBuf::from("/tmp/fno-x-cfg-data"));
    assert_eq!(state_home(&fx.root), PathBuf::from("/tmp/fno-x-cfg-state"));
}

/// A `{template}` value is no answer on this side either: the shared
/// resolver falls to the platform default instead of resolving a
/// machine-wide home per project.
#[test]
fn class_home_template_config_answers_the_platform_default() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-class-tmpl-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let (fx, _env) = class_home_fx("chtmpl", &home);
    let tmpl = LiveFx::new("chtmpl-cfg", "[paths]\ncache_dir = '~/{project}/cache'\n");
    let _tmpl_env = EnvGuard::new(&[("FNO_CONFIG", tmpl.config.display().to_string())]);
    let expected = if cfg!(target_os = "macos") {
        home.join("Library").join("Caches").join("fno")
    } else {
        home.join(".cache").join("fno")
    };
    assert_eq!(cache_home(&fx.root), expected);
    // A $VAR no environment answers is no answer either: both binaries
    // fall to the platform default instead of a literal $-named path.
    let unset = LiveFx::new(
        "chtmpl-unset",
        "[paths]\ncache_dir = '$FNO_NO_SUCH_VAR_HOME/cache'\n",
    );
    let _unset_env = EnvGuard::new(&[("FNO_CONFIG", unset.config.display().to_string())]);
    assert_eq!(cache_home(&fx.root), expected);
}

/// A legacy `settings.yaml` pin answers the class-home keys, the gap
/// the front-door copy carried.
#[test]
fn class_home_reads_a_yaml_pin() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-class-yaml-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let (fx, _env) = class_home_fx("chyaml", &home);
    let yaml = fx.base.join("settings.yaml");
    fs::write(&yaml, "paths:\n  cache_dir: /tmp/fno-yaml-cache\n").unwrap();
    let _yaml_env = EnvGuard::new(&[("FNO_CONFIG", yaml.display().to_string())]);
    assert_eq!(cache_home(&fx.root), PathBuf::from("/tmp/fno-yaml-cache"));
}

#[test]
fn observer_reports_dir_resolves_a_bare_vault_name_under_home() {
    // A bare `obsidian.vault` used to stay relative and land under the
    // sweep's cwd. It must anchor at HOME like `vault_root` does.
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-obs-bare-home-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let fx = LiveFx::new("obsbare", "[obsidian]\nenabled = true\nvault = \"c3po\"\n");
    let mut pins = fx.pins();
    pins.push(("HOME", home.display().to_string()));
    let _env = EnvGuard::new(&pins);
    let got = observer_reports_dir(&fx.root, Some("fno"));
    assert_eq!(got, home.join("c3po/internal/fno/observer-reports"));
    assert!(
        got.is_absolute(),
        "a bare vault never resolves against the cwd"
    );
}

#[test]
fn observer_reports_dir_expands_a_home_relative_vault() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("fno-obs-env-home-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let fx = LiveFx::new(
        "obsenv",
        "[obsidian]\nenabled = true\nvault = \"$HOME/c3po\"\n",
    );
    let mut pins = fx.pins();
    pins.push(("HOME", home.display().to_string()));
    let _env = EnvGuard::new(&pins);
    assert_eq!(
        observer_reports_dir(&fx.root, Some("fno")),
        home.join("c3po/internal/fno/observer-reports"),
        "a $HOME vault expands before it anchors"
    );
}
