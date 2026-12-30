//! The model a spawn receipt names, on every harness.
//!
//! A receipt that omits the model leaves a lead unable to say what a worker
//! runs on. The answer comes from the first tier that has one: the route, a
//! model the argv names (a compose pin carries its tier), then the model the
//! harness itself would pick, read from its own config. A harness whose
//! config names none reports `lane-default` with no model: an absence, never
//! a guess.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::claude_ask::passthrough_value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptModel {
    pub model: Option<String>,
    pub basis: String,
}

impl ReceiptModel {
    /// Fill `model` and `model_basis` on a receipt object, keeping any value
    /// the lane already wrote.
    pub fn stamp(&self, obj: &mut Map<String, Value>) {
        if !obj.contains_key("model") {
            if let Some(model) = &self.model {
                obj.insert("model".into(), Value::String(model.clone()));
            }
        }
        if !obj.contains_key("model_basis") {
            obj.insert("model_basis".into(), Value::String(self.basis.clone()));
        }
    }
}

impl ReceiptModel {
    /// Append `model` and `model_basis` to a one-line JSON receipt a lane
    /// already rendered, leaving its bytes and key order alone. Anything that
    /// is not a bare object, or already names a basis, comes back unchanged.
    pub fn stamp_line(&self, line: &str) -> String {
        let body = line.trim_end();
        let tail = &line[body.len()..];
        // A lane that could not name its default says `lane-default`; the
        // harness config read names it, in the same position. Lanes render
        // spaced JSON while the serve dispatch receipt renders compact, so
        // the needle matches both spacings and the pair re-renders in kind.
        for (needle, kv, pair) in [
            ("\"model_basis\": \"lane-default\"", ": ", ", "),
            ("\"model_basis\":\"lane-default\"", ":", ","),
        ] {
            if let (Some(model), true) = (&self.model, body.contains(needle)) {
                let named = format!(
                    "\"model\"{kv}{}{pair}\"model_basis\"{kv}{}",
                    crate::claude_ask::json_string_ascii(model),
                    crate::claude_ask::json_string_ascii(&self.basis)
                );
                return format!("{}{tail}", body.replacen(needle, &named, 1));
            }
        }
        if !body.starts_with('{') || !body.ends_with('}') || body.contains("\"model_basis\"") {
            return line.to_string();
        }
        let encode = crate::claude_ask::json_string_ascii;
        let mut out = body[..body.len() - 1].to_string();
        if let Some(model) = &self.model {
            out.push_str(&format!(", \"model\": {}", encode(model)));
        }
        out.push_str(&format!(", \"model_basis\": {}}}", encode(&self.basis)));
        out.push_str(tail);
        out
    }
}

/// Resolve the receipt's model for one spawn. `compose_basis` is the tier
/// the compose stage named for a pinned `--model`. `worker_env` is the env
/// the launch injects for the worker (a route's or an account's), the only
/// env the receipt may read: the spawner's own env never reaches a pane.
pub fn resolve(
    harness: &str,
    passthrough: &[String],
    route: Option<&str>,
    cwd: &Path,
    compose_basis: Option<&str>,
    worker_env: &[(&str, &str)],
) -> ReceiptModel {
    if let Some(model) = route
        .filter(|r| !r.is_empty())
        .and_then(|r| crate::pane_spawn::requested_model(r, cwd))
    {
        return ReceiptModel {
            model: Some(model),
            basis: "route".into(),
        };
    }
    if let Some(model) = argv_model(harness, passthrough) {
        return ReceiptModel {
            model: Some(model),
            basis: compose_basis.unwrap_or("requested").to_string(),
        };
    }
    match harness_default(harness, passthrough, cwd, worker_env) {
        Some(model) => ReceiptModel {
            model: Some(model),
            basis: "harness-config".into(),
        },
        None => ReceiptModel {
            model: None,
            basis: "lane-default".into(),
        },
    }
}

/// The model the fenced argv names: `--model`/`-m`, or codex's `-c model=...`.
fn argv_model(harness: &str, passthrough: &[String]) -> Option<String> {
    if let Some(model) = passthrough_value(passthrough, "--model", Some("-m")) {
        return Some(model.to_string());
    }
    (harness == "codex")
        .then(|| codex_override(passthrough, "model"))
        .flatten()
}

/// The last `-c key=value` / `--config key=value` pair a codex argv names.
fn codex_override(passthrough: &[String], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    let mut it = passthrough.iter();
    let mut found = None;
    while let Some(tok) = it.next() {
        if matches!(tok.as_str(), "-c" | "--config") {
            if let Some(value) = it.next().and_then(|kv| kv.strip_prefix(prefix.as_str())) {
                found = Some(value.trim_matches(|c| c == '"' || c == '\'').to_string());
            }
        }
    }
    found.filter(|v| !v.is_empty())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// A directory the launch's own env injects for the worker.
fn worker_dir(worker_env: &[(&str, &str)], key: &str) -> Option<PathBuf> {
    worker_env
        .iter()
        .find(|(k, v)| *k == key && !v.is_empty())
        .map(|(_, v)| PathBuf::from(*v))
}

/// The model the harness picks with no flag, read from its own config. A
/// config layer this read cannot see answers `None`: a confident wrong
/// name is worse than `lane-default`.
fn harness_default(
    harness: &str,
    passthrough: &[String],
    cwd: &Path,
    worker_env: &[(&str, &str)],
) -> Option<String> {
    match harness {
        "codex" => {
            // A project-local config overrides the user's once trusted, and trust is not readable here.
            if cwd.join(".codex").join("config.toml").exists() {
                return None;
            }
            let home = worker_dir(worker_env, "CODEX_HOME")
                .or_else(|| env_dir("CODEX_HOME"))
                .or_else(|| home_dir().map(|h| h.join(".codex")))?;
            let text = std::fs::read_to_string(home.join("config.toml")).ok()?;
            let profile = passthrough_value(passthrough, "--profile", Some("-p"))
                .map(str::to_string)
                .or_else(|| codex_override(passthrough, "profile"));
            codex_config_model(&text, profile.as_deref())
        }
        "claude" => claude_default(passthrough, cwd, worker_env),
        // The model the user's opencode config names, else nothing: opencode
        // resolves its own default when the launch passes no model.
        "opencode" => crate::opencode_config::config_model(cwd),
        _ => None,
    }
}

/// Claude applies local, then project, then user settings, and an
/// `ANTHROPIC_MODEL` the launch injects beats all three. `--settings` names
/// a layer this read does not parse.
fn claude_default(
    passthrough: &[String],
    cwd: &Path,
    worker_env: &[(&str, &str)],
) -> Option<String> {
    if let Some((_, model)) = worker_env
        .iter()
        .find(|(key, value)| *key == "ANTHROPIC_MODEL" && !value.is_empty())
    {
        return Some((*model).to_string());
    }
    if passthrough
        .iter()
        .any(|t| t == "--settings" || t.starts_with("--settings="))
    {
        return None;
    }
    let project = cwd.join(".claude");
    ["settings.local.json", "settings.json"]
        .iter()
        .find_map(|name| json_model(&std::fs::read_to_string(project.join(name)).ok()?))
        .or_else(|| {
            let user = match worker_env
                .iter()
                .find(|(key, _)| *key == "CLAUDE_CONFIG_DIR")
            {
                Some((_, dir)) if !dir.is_empty() => PathBuf::from(*dir),
                Some(_) => home_dir()?.join(".claude"),
                None => crate::claude_config_tmp::claude_config_dirs()
                    .into_iter()
                    .next()?,
            };
            json_model(&std::fs::read_to_string(user.join("settings.json")).ok()?)
        })
}

/// The model a codex `config.toml` resolves to: the active profile's own
/// `model`, else the top-level one. A profile the file does not declare
/// resolves to nothing.
pub(crate) fn codex_config_model(text: &str, profile_arg: Option<&str>) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct ProfileModel {
        model: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct CodexConfig {
        model: Option<String>,
        profile: Option<String>,
        #[serde(default)]
        profiles: std::collections::HashMap<String, ProfileModel>,
    }
    let cfg = toml::from_str::<CodexConfig>(text).ok()?;
    let model = match profile_arg.or(cfg.profile.as_deref()) {
        Some(name) => cfg.profiles.get(name)?.model.clone().or(cfg.model),
        None => cfg.model,
    };
    model.filter(|m| !m.is_empty())
}

fn json_model(text: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct ModelOnly {
        model: Option<String>,
    }
    serde_json::from_str::<ModelOnly>(text)
        .ok()?
        .model
        .filter(|m| !m.is_empty())
}

#[cfg(test)]
#[path = "receipt_model_tests.rs"]
mod tests;
