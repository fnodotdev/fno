//! The auto-compact switch a claude worker launches with, and where it came from.
//!
//! A clean launch passes `--setting-sources project,local`, so claude reads
//! `autoCompactEnabled` from `.claude.json` alone. A stale `false` there
//! (older versions wrote it by default) stops every compaction and the worker
//! dies at "Prompt is too long". fno writes the switch into the settings file
//! every launch already carries. An explicit false in a settings file the user
//! owns, or a `DISABLE_*` env var, is a choice and is carried through.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DISABLE_VARS: [&str; 2] = ["DISABLE_AUTO_COMPACT", "DISABLE_COMPACT"];
const WINDOW_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
const CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";
const PCT_ENV: &str = "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    EnvDisable(&'static str),
    ManagedSettings,
    LocalSettings,
    ProjectSettings,
    UserSettings,
    ClaudeJsonLeftover,
    Default,
}

/// The user's own explicit compaction size, read from their settings.json.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserSize {
    pub window: Option<u64>,
    pub model_windows: BTreeMap<String, u64>,
    pub env_window: Option<String>,
    pub env_pct: Option<String>,
}

impl UserSize {
    fn is_empty(&self) -> bool {
        self.window.is_none()
            && self.model_windows.is_empty()
            && self.env_window.is_none()
            && self.env_pct.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoCompact {
    pub on: bool,
    pub source: Source,
    pub size: Option<UserSize>,
}

#[derive(Deserialize, Default)]
struct ModelSetting {
    #[serde(default, rename = "autoCompactWindow")]
    auto_compact_window: Option<Value>,
}

#[derive(Deserialize, Default)]
struct Settings {
    #[serde(default, rename = "autoCompactEnabled")]
    auto_compact_enabled: Option<bool>,
    #[serde(default, rename = "autoCompactWindow")]
    auto_compact_window: Option<Value>,
    #[serde(default, rename = "modelSettings")]
    model_settings: BTreeMap<String, ModelSetting>,
    #[serde(default)]
    env: BTreeMap<String, Value>,
}

impl Settings {
    fn load(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    fn env_str(&self, name: &str) -> Option<String> {
        match self.env.get(name)? {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    fn disable_var(&self) -> Option<&'static str> {
        DISABLE_VARS.into_iter().find(|name| {
            self.env.get(*name).is_some_and(|v| match v {
                Value::String(s) => truthy(s),
                Value::Bool(b) => *b,
                Value::Number(n) => n.as_i64() != Some(0),
                _ => false,
            })
        })
    }

    fn user_size(&self) -> UserSize {
        UserSize {
            window: self.auto_compact_window.as_ref().and_then(Value::as_u64),
            model_windows: self
                .model_settings
                .iter()
                .filter_map(|(model, s)| {
                    Some((model.clone(), s.auto_compact_window.as_ref()?.as_u64()?))
                })
                .collect(),
            env_window: self.env_str(WINDOW_ENV),
            env_pct: self.env_str(PCT_ENV),
        }
    }
}

fn truthy(value: &str) -> bool {
    let v = value.trim();
    !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
}

fn managed_settings_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json")
    } else {
        PathBuf::from("/etc/claude-code/managed-settings.json")
    }
}

/// Resolve the switch for a claude launch. `config_dir` is the effective
/// `CLAUDE_CONFIG_DIR` (the account's, when it has one); `None` reads the
/// default `~/.claude` and `~/.claude.json`.
pub fn auto_compact_choice(
    config_dir: Option<&Path>,
    cwd: &Path,
    env: &impl Fn(&str) -> Option<String>,
) -> AutoCompact {
    resolve(config_dir, cwd, env, &managed_settings_path())
}

fn resolve(
    config_dir: Option<&Path>,
    cwd: &Path,
    env: &impl Fn(&str) -> Option<String>,
    managed: &Path,
) -> AutoCompact {
    let home = env("HOME").map(PathBuf::from);
    let user_dir = config_dir
        .map(Path::to_path_buf)
        .or_else(|| home.as_ref().map(|h| h.join(".claude")));
    let user = user_dir
        .as_ref()
        .map(|d| Settings::load(&d.join("settings.json")))
        .unwrap_or_default();
    let size = Some(user.user_size()).filter(|s| !s.is_empty());
    let done = |on: bool, source: Source| AutoCompact {
        on,
        source,
        size: size.clone(),
    };

    let managed = Settings::load(managed);
    let local = Settings::load(&cwd.join(".claude").join("settings.local.json"));
    let project = Settings::load(&cwd.join(".claude").join("settings.json"));

    if let Some(name) = DISABLE_VARS
        .into_iter()
        .find(|name| env(name).is_some_and(|v| truthy(&v)))
    {
        return done(false, Source::EnvDisable(name));
    }
    if let Some(on) = managed.auto_compact_enabled {
        return done(on, Source::ManagedSettings);
    }
    for file in [&managed, &local, &project, &user] {
        if let Some(name) = file.disable_var() {
            return done(false, Source::EnvDisable(name));
        }
    }
    for (file, source) in [
        (&local, Source::LocalSettings),
        (&project, Source::ProjectSettings),
        (&user, Source::UserSettings),
    ] {
        if let Some(on) = file.auto_compact_enabled {
            return done(on, source);
        }
    }
    let claude_json = match (config_dir, home.as_ref()) {
        (Some(dir), _) => Some(dir.join(".claude.json")),
        (None, Some(h)) => Some(h.join(".claude.json")),
        (None, None) => None,
    };
    let leftover = claude_json
        .map(|p| Settings::load(&p))
        .is_some_and(|s| s.auto_compact_enabled == Some(false));
    if leftover {
        done(true, Source::ClaudeJsonLeftover)
    } else {
        done(true, Source::Default)
    }
}

impl AutoCompact {
    /// Resolve against the process env. `route_env` is the launch's own env
    /// map: its `CLAUDE_CONFIG_DIR` (an account's) wins over the process's.
    pub fn for_launch(route_env: Option<&Map<String, Value>>) -> AutoCompact {
        let cwd = std::env::current_dir().unwrap_or_default();
        AutoCompact::for_launch_in(route_env, &cwd)
    }

    /// As [`AutoCompact::for_launch`], reading the project and local settings
    /// of `cwd`, the folder the worker starts in.
    pub fn for_launch_in(route_env: Option<&Map<String, Value>>, cwd: &Path) -> AutoCompact {
        let from_route = route_env
            .and_then(|m| m.get(CONFIG_DIR_ENV))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let from_env = std::env::var_os(CONFIG_DIR_ENV)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let dir = from_route.or(from_env);
        auto_compact_choice(dir.as_deref(), cwd, &|k| std::env::var(k).ok())
    }

    /// One line: `on (default)`, `on (over a .claude.json leftover false)`,
    /// `off (DISABLE_AUTO_COMPACT in env)`.
    pub fn describe(&self) -> String {
        let state = if self.on { "on" } else { "off" };
        let why = match &self.source {
            Source::Default => "default".to_string(),
            Source::ClaudeJsonLeftover => "over a .claude.json leftover false".to_string(),
            Source::EnvDisable(name) => format!("{name} in env"),
            Source::ManagedSettings => "managed settings".to_string(),
            Source::LocalSettings => "local settings".to_string(),
            Source::ProjectSettings => "project settings".to_string(),
            Source::UserSettings => "user settings.json".to_string(),
        };
        format!("{state} ({why})")
    }

    /// The printed lines: the value and its source, the size and where it
    /// came from, and a warning when the worker will not compact.
    pub fn report_lines(&self) -> Vec<String> {
        self.report_lines_for(None)
    }

    /// As [`AutoCompact::report_lines`] for a launch whose route env may set
    /// the size: the route's values win over the user's, so the size line
    /// names the route and never the user's percent.
    pub fn report_lines_for(&self, route_env: Option<&Map<String, Value>>) -> Vec<String> {
        let mut lines = vec![format!("auto-compact: {}", self.describe())];
        let route_size: Vec<String> = route_env
            .into_iter()
            .flat_map(|env| [WINDOW_ENV, PCT_ENV].map(|k| (k, env.get(k))))
            .filter_map(|(k, v)| Some(format!("{k} {}", v?.as_str()?)))
            .collect();
        if route_size.is_empty() {
            lines.extend(self.size_line());
        } else {
            lines.push(format!("size: {} (route env)", route_size.join(", ")));
        }
        lines.extend(self.off_warning());
        lines
    }

    /// Resolve for a launch whose env arrives as `(name, value)` pairs, the
    /// worker's own folder, and report it with the route's size.
    pub fn launch_lines(extra_env: &[(&str, &str)], cwd: &Path) -> Vec<String> {
        let env: Map<String, Value> = extra_env
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect();
        AutoCompact::for_launch_in(Some(&env), cwd).report_lines_for(Some(&env))
    }

    /// The warning for an off result: the worker stops at the context limit.
    pub fn off_warning(&self) -> Option<String> {
        (!self.on).then(|| {
            format!(
                "warning: auto-compact is off for this worker ({}); it will stop at the \
                 context limit",
                self.describe()
            )
        })
    }

    /// Insert the switch into a settings file, and carry the user's own size
    /// unless the route env already names one.
    pub fn write_into(&self, env: &mut Map<String, Value>, root: &mut Map<String, Value>) {
        root.insert("autoCompactEnabled".to_string(), Value::Bool(self.on));
        let routed = env.contains_key(WINDOW_ENV) || env.contains_key(PCT_ENV);
        let Some(size) = self.size.as_ref().filter(|_| !routed) else {
            return;
        };
        if let Some(w) = size.window {
            root.insert("autoCompactWindow".to_string(), Value::from(w));
        }
        if !size.model_windows.is_empty() {
            let models: Map<String, Value> = size
                .model_windows
                .iter()
                .map(|(m, w)| (m.clone(), serde_json::json!({ "autoCompactWindow": w })))
                .collect();
            root.insert("modelSettings".to_string(), Value::Object(models));
        }
        for (name, value) in [(WINDOW_ENV, &size.env_window), (PCT_ENV, &size.env_pct)] {
            if let Some(v) = value {
                env.insert(name.to_string(), Value::String(v.clone()));
            }
        }
    }

    /// Where the size came from, for the launch receipt and doctor.
    pub fn size_line(&self) -> Option<String> {
        let s = self.size.as_ref()?;
        let mut parts = Vec::new();
        if let Some(w) = s.window {
            parts.push(format!("autoCompactWindow {w}"));
        }
        for (model, w) in &s.model_windows {
            parts.push(format!("modelSettings.{model} {w}"));
        }
        if let Some(v) = &s.env_window {
            parts.push(format!("{WINDOW_ENV} {v}"));
        }
        if let Some(v) = &s.env_pct {
            parts.push(format!("{PCT_ENV} {v}"));
        }
        Some(format!("size: {} (user settings.json)", parts.join(", ")))
    }
}

#[cfg(test)]
#[path = "auto_compact_tests.rs"]
mod tests;
