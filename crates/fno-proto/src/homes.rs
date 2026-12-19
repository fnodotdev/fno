//! The one class-home resolver for both binaries: where rebuildable caches,
//! installed payloads and logs live outside the state root.
//!
//! The front door (`crates/fno`) and the daemon (`crates/fno-agent`) shell
//! each other at runtime. This crate is the lowest one both link, so the
//! whole answer lives in this module: the precedence (env carrier, config
//! value, platform default), the value treatment, and the platform table. A
//! caller passes the raw config string from whatever config walk it already
//! runs, so the module stays std-only. The class homes themselves are machine-wide
//! (never per-project): a `{template}` value is no answer, the same rule the
//! shell twins and `fno config get` follow.
//!
//! One home per CLASS of file: rebuildable caches go to the OS cache dir,
//! binaries to the OS data dir, logs to the OS state dir; the state root
//! keeps config and irreplaceable data. The defaults follow the `dirs`
//! crate conventions in plain `std::env` code (the crate is not a
//! dependency), with two deliberate divergences: data home is
//! `~/.local/share/fno` on macOS too (the CLI convention, not Application
//! Support), and state home is `~/.local/state/fno` on every platform
//! (macOS `dirs` answers None there, but the logs family needs a real
//! answer). Cache is `~/Library/Caches/fno` on macOS, `$XDG_CACHE_HOME/fno`
//! else `~/.cache/fno`, and `%LOCALAPPDATA%\fno\cache` on Windows (written,
//! untested: no CI host).

use std::path::{Path, PathBuf};

/// The class of file a home holds. The env carrier and config key are the
/// caller's (each crate names its own); the precedence and platform table
/// are ours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClassHome {
    /// Rebuildable caches (`FNO_CACHE_HOME` / `paths.cache_dir`).
    Cache,
    /// Binaries and installed release payloads (`FNO_DATA_HOME` / `paths.data_dir`).
    Data,
    /// Logs and the other state files that belong outside the config home
    /// (`FNO_STATE_HOME` / `paths.state_dir_local`).
    State,
}

/// One class home: the env carrier, then the caller's config value, then
/// the platform default. A config value carrying a glob or an unresolved
/// `{template}` is no answer, so a broken override can never move a class
/// home to a literal `*` directory.
pub fn class_home(
    cwd: &Path,
    env_key: &str,
    config_raw: Option<&str>,
    class: ClassHome,
) -> PathBuf {
    if let Some(carrier) = non_empty_env_os(env_key) {
        let text = expanduser(&carrier.to_string_lossy());
        let anchored = anchor_at(cwd, PathBuf::from(&text));
        return resolve_loose(&anchored);
    }
    if let Some(raw) = config_raw {
        if let Some(path) = resolve_config_value(cwd, raw) {
            return path;
        }
    }
    default_class_home(class)
}

/// [`class_home`] without the config read, for a PreToolUse path: env, then
/// the platform default. The twin of `fno_cache_home_fast` in
/// `scripts/lib/class-home.sh`.
pub fn class_home_fast(cwd: &Path, env_key: &str, class: ClassHome) -> PathBuf {
    class_home(cwd, env_key, None, class)
}

/// The platform default home of one class. The only place in the repo that
/// joins the porcelain name; the seam-crossings ratchet pins it as the one
/// resolver row.
pub fn default_class_home(class: ClassHome) -> PathBuf {
    let base = match class {
        ClassHome::Cache => {
            if cfg!(windows) {
                non_empty_env_os("LOCALAPPDATA").map_or_else(home_dir, PathBuf::from)
            } else if cfg!(target_os = "macos") {
                home_dir().join("Library").join("Caches")
            } else {
                non_empty_env_os("XDG_CACHE_HOME")
                    .map_or_else(|| home_dir().join(".cache"), PathBuf::from)
            }
        }
        ClassHome::Data => {
            if cfg!(windows) {
                non_empty_env_os("LOCALAPPDATA").map_or_else(home_dir, PathBuf::from)
            } else {
                non_empty_env_os("XDG_DATA_HOME")
                    .map_or_else(|| home_dir().join(".local").join("share"), PathBuf::from)
            }
        }
        ClassHome::State => non_empty_env_os("XDG_STATE_HOME")
            .map_or_else(|| home_dir().join(".local").join("state"), PathBuf::from),
    };
    let home = base.join("fno");
    match class {
        ClassHome::Cache if cfg!(windows) => home.join("cache"),
        _ => home,
    }
}

/// One config value as a path: a glob, an unresolved `{template}`, or a
/// `$VAR` that no environment answers is no answer (`None` falls to the
/// platform default); a set `$VAR` expands, a `~` goes `$HOME`-relative,
/// and a relative remainder anchors at `cwd`.
fn resolve_config_value(cwd: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.contains(['*', '?', '[']) {
        return None;
    }
    let expanded = expandvars(&trimmed.trim_end_matches('/').to_string());
    if has_template(&expanded) || expanded.contains('$') {
        return None;
    }
    let text = expanduser(&expanded);
    Some(anchor_at(cwd, PathBuf::from(text)))
}

/// `std::env::var_os` but an empty value reads as unset.
fn non_empty_env_os(key: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `os.path.expandvars`: `$NAME` and `${NAME}` for set variables; anything
/// else stays as written.
fn expandvars(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c != '$' {
            out.push(c);
            i += 1;
            continue;
        }
        let braced = chars.get(i + 1) == Some(&'{');
        let start = if braced { i + 2 } else { i + 1 };
        let mut end = start;
        while chars
            .get(end)
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        {
            end += 1;
        }
        let closed = !braced || chars.get(end) == Some(&'}');
        let name: String = chars.iter().skip(start).take(end - start).collect();
        match (name.is_empty() || !closed, std::env::var(&name)) {
            (false, Ok(value)) => {
                out.push_str(&value);
                i = if braced { end + 1 } else { end };
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

/// `os.path.expanduser` for `~` and `~/...`.
fn expanduser(raw: &str) -> String {
    if raw == "~" {
        return home_dir().to_string_lossy().into_owned();
    }
    match raw.strip_prefix("~/") {
        Some(rest) => format!(
            "{}/{rest}",
            home_dir().to_string_lossy().trim_end_matches('/')
        ),
        None => raw.to_string(),
    }
}

/// A relative path anchors at `base`; an absolute one passes through.
fn anchor_at(base: &Path, p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

/// `Path.resolve()` for a path that may not exist: canonicalize the deepest
/// existing ancestor, re-append the missing tail.
fn resolve_loose(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        match std::fs::canonicalize(&cur) {
            Ok(existing) => {
                let mut out = existing;
                for comp in missing.iter().rev() {
                    out.push(comp);
                }
                return out;
            }
            Err(_) => match (cur.file_name().map(|f| f.to_os_string()), cur.parent()) {
                (Some(name), Some(parent)) => {
                    missing.push(name);
                    cur = parent.to_path_buf();
                }
                _ => return path.to_path_buf(),
            },
        }
    }
}

/// True when the raw value carries a `{template}` variable. A `{{` escape
/// never counts, mirroring the Python regex's lookarounds
/// (`(?<!\{)\{([^{}]+)\}(?!\})`).
fn has_template(raw: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c != '{' || (i > 0 && chars.get(i - 1) == Some(&'{')) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while chars.get(j).is_some_and(|ch| *ch != '{' && *ch != '}') {
            j += 1;
        }
        let closed = j > i + 1 && chars.get(j) == Some(&'}') && chars.get(j + 1) != Some(&'}');
        if closed {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Serializes the env-touching tests. Concurrent set_var and remove_var calls would race otherwise.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Sets or removes the named vars, runs `f`, then restores every prior
    /// value, so the suite stays order-independent.
    fn with_env(vars: &[(&str, Option<&str>)], f: impl FnOnce()) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut saved: Vec<(String, Option<std::ffi::OsString>)> = Vec::new();
        for (key, value) in vars {
            saved.push(((*key).to_string(), std::env::var_os(key)));
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        f();
        for (key, value) in saved {
            match value {
                Some(v) => std::env::set_var(&key, &v),
                None => std::env::remove_var(&key),
            }
        }
    }

    fn cwd() -> PathBuf {
        std::env::current_dir().expect("cwd")
    }

    #[test]
    fn env_carrier_wins_over_config_and_default() {
        with_env(&[("FNO_TEST_HOME", Some("."))], || {
            let got = class_home(
                &cwd(),
                "FNO_TEST_HOME",
                Some("/elsewhere"),
                ClassHome::Cache,
            );
            assert_eq!(got, cwd().canonicalize().expect("canonical cwd"));
        });
    }

    #[test]
    fn empty_env_carrier_reads_as_unset() {
        with_env(&[("FNO_TEST_HOME", Some(""))], || {
            // An empty carrier is no answer: the config value answers next.
            let got = class_home(
                &cwd(),
                "FNO_TEST_HOME",
                Some("~/fno-test-data"),
                ClassHome::Data,
            );
            assert_eq!(got, PathBuf::from(expanduser("~/fno-test-data")));
        });
    }

    #[test]
    fn config_value_beats_platform_default() {
        with_env(
            &[("FNO_TEST_HOME", None), ("HOME", Some("/fno-test-home"))],
            || {
                let got = class_home(
                    Path::new("/proj"),
                    "FNO_TEST_HOME",
                    Some("~/fno-test-data"),
                    ClassHome::Data,
                );
                assert_eq!(got, PathBuf::from("/fno-test-home/fno-test-data"));
            },
        );
    }

    #[test]
    fn no_answer_falls_to_platform_default() {
        with_env(&[("FNO_TEST_HOME", None)], || {
            let got = class_home(Path::new("/proj"), "FNO_TEST_HOME", None, ClassHome::Cache);
            assert_eq!(got, default_class_home(ClassHome::Cache));
        });
    }

    #[test]
    fn a_glob_config_value_is_no_answer() {
        with_env(&[("FNO_TEST_HOME", None)], || {
            let got = class_home(
                Path::new("/proj"),
                "FNO_TEST_HOME",
                Some("~/caches/*"),
                ClassHome::Data,
            );
            assert_eq!(got, default_class_home(ClassHome::Data));
        });
    }

    #[test]
    fn an_unresolved_var_is_no_answer_but_a_set_var_expands() {
        with_env(
            &[
                ("FNO_TEST_HOME", None),
                ("FNO_TEST_SET", Some("/tmp/fno-set")),
            ],
            || {
                let unset = resolve_config_value(Path::new("/proj"), "$FNO_TEST_UNSET/x");
                assert_eq!(unset, None);
                let braced = resolve_config_value(Path::new("/proj"), "${FNO_TEST_SET}/x");
                assert_eq!(braced, Some(PathBuf::from("/tmp/fno-set/x")));
                let plain = resolve_config_value(Path::new("/proj"), "$FNO_TEST_SET/x");
                assert_eq!(plain, Some(PathBuf::from("/tmp/fno-set/x")));
            },
        );
    }

    #[test]
    fn a_template_config_value_is_no_answer() {
        with_env(&[("FNO_TEST_HOME", None)], || {
            let got = class_home(
                Path::new("/proj"),
                "FNO_TEST_HOME",
                Some("configs/{profile}/x"),
                ClassHome::Data,
            );
            assert_eq!(got, default_class_home(ClassHome::Data));
        });
    }

    #[test]
    fn relative_config_values_anchor_at_cwd_and_trailing_slashes_trim() {
        with_env(&[("FNO_TEST_HOME", None)], || {
            let rel = resolve_config_value(Path::new("/proj"), "rel/dir/");
            assert_eq!(rel, Some(PathBuf::from("/proj/rel/dir")));
        });
    }

    #[test]
    fn expandvars_forms() {
        with_env(
            &[("FNO_TEST_A", Some("x")), ("FNO_TEST_B", Some("y"))],
            || {
                assert_eq!(expandvars("$FNO_TEST_A/${FNO_TEST_B}/$"), "x/y/$");
                assert_eq!(expandvars("$FNO_TEST_MISSING"), "$FNO_TEST_MISSING");
                assert_eq!(expandvars("${FNO_TEST_MISSING}z"), "${FNO_TEST_MISSING}z");
            },
        );
    }

    #[test]
    fn expanduser_forms() {
        with_env(&[("HOME", Some("/fno-test-home"))], || {
            assert_eq!(expanduser("~"), "/fno-test-home");
            assert_eq!(expanduser("~/sub"), "/fno-test-home/sub");
            assert_eq!(expanduser("plain"), "plain");
        });
    }

    #[test]
    fn has_template_edges() {
        assert!(has_template("{profile}"));
        assert!(has_template("a{b}c{d}"));
        assert!(has_template("{ }"));
        assert!(!has_template("{{literal}}"));
        assert!(!has_template("{}"));
        assert!(!has_template("no braces"));
    }

    #[test]
    fn default_table_follows_xdg_and_home() {
        if cfg!(windows) {
            return;
        }
        with_env(
            &[
                ("HOME", Some("/fno-test-home")),
                ("XDG_DATA_HOME", Some("/xdg-data")),
                ("XDG_STATE_HOME", Some("/xdg-state")),
                ("XDG_CACHE_HOME", None),
            ],
            || {
                assert_eq!(
                    default_class_home(ClassHome::Data),
                    PathBuf::from("/xdg-data/fno")
                );
                assert_eq!(
                    default_class_home(ClassHome::State),
                    PathBuf::from("/xdg-state/fno")
                );
                let expected_cache = if cfg!(target_os = "macos") {
                    PathBuf::from("/fno-test-home/Library/Caches/fno")
                } else {
                    PathBuf::from("/fno-test-home/.cache/fno")
                };
                assert_eq!(default_class_home(ClassHome::Cache), expected_cache);
            },
        );
        with_env(
            &[
                ("HOME", Some("/fno-test-home")),
                ("XDG_DATA_HOME", None),
                ("XDG_STATE_HOME", None),
                ("XDG_CACHE_HOME", Some("/xdg-cache")),
            ],
            || {
                assert_eq!(
                    default_class_home(ClassHome::Data),
                    PathBuf::from("/fno-test-home/.local/share/fno")
                );
                assert_eq!(
                    default_class_home(ClassHome::State),
                    PathBuf::from("/fno-test-home/.local/state/fno")
                );
                if !cfg!(target_os = "macos") {
                    assert_eq!(
                        default_class_home(ClassHome::Cache),
                        PathBuf::from("/xdg-cache/fno")
                    );
                }
            },
        );
    }

    #[test]
    fn fast_lane_skips_the_config_read() {
        with_env(&[("FNO_TEST_HOME", Some("."))], || {
            let got = class_home_fast(&cwd(), "FNO_TEST_HOME", ClassHome::Cache);
            assert_eq!(got, cwd().canonicalize().expect("canonical cwd"));
        });
        with_env(
            &[
                ("FNO_TEST_HOME", None),
                ("HOME", Some("/fno-test-home")),
                ("XDG_CACHE_HOME", None),
            ],
            || {
                let expected = if cfg!(target_os = "macos") {
                    PathBuf::from("/fno-test-home/Library/Caches/fno")
                } else {
                    PathBuf::from("/fno-test-home/.cache/fno")
                };
                assert_eq!(
                    class_home_fast(Path::new("/proj"), "FNO_TEST_HOME", ClassHome::Cache),
                    expected
                );
            },
        );
    }

    #[test]
    fn resolve_loose_appends_the_missing_tail() {
        // A path whose deepest existing ancestor canonicalizes differently
        // (symlinked temp roots on macOS) still comes back with the tail.
        let tmp = std::env::temp_dir().join("fno-resolve-loose-test");
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let missing = tmp.join("no-such-dir/child");
        let got = resolve_loose(&missing);
        assert!(got.ends_with("no-such-dir/child"));
        std::fs::remove_dir_all(&tmp).ok();
    }
}
