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
        // harness config read names it, in the same position.
        const UNNAMED: &str = "\"model_basis\": \"lane-default\"";
        if let (Some(model), true) = (&self.model, body.contains(UNNAMED)) {
            let named = format!(
                "\"model\": {}, \"model_basis\": {}",
                crate::claude_ask::json_string_ascii(model),
                crate::claude_ask::json_string_ascii(&self.basis)
            );
            return format!("{}{tail}", body.replacen(UNNAMED, &named, 1));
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
/// the compose stage named for a pinned `--model`.
pub fn resolve(
    harness: &str,
    passthrough: &[String],
    route: Option<&str>,
    cwd: &Path,
    compose_basis: Option<&str>,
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
    match harness_default(harness) {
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
    if harness != "codex" {
        return None;
    }
    let mut it = passthrough.iter();
    let mut found = None;
    while let Some(tok) = it.next() {
        if matches!(tok.as_str(), "-c" | "--config") {
            if let Some(value) = it.next().and_then(|kv| kv.strip_prefix("model=")) {
                found = Some(value.trim_matches(|c| c == '"' || c == '\'').to_string());
            }
        }
    }
    found.filter(|m| !m.is_empty())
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

/// The model the harness picks with no flag, read from its own config.
fn harness_default(harness: &str) -> Option<String> {
    match harness {
        "codex" => {
            let home = env_dir("CODEX_HOME").or_else(|| home_dir().map(|h| h.join(".codex")))?;
            codex_config_model(&std::fs::read_to_string(home.join("config.toml")).ok()?)
        }
        "claude" => {
            if let Some(m) = std::env::var("ANTHROPIC_MODEL")
                .ok()
                .filter(|m| !m.is_empty())
            {
                return Some(m);
            }
            let dir =
                env_dir("CLAUDE_CONFIG_DIR").or_else(|| home_dir().map(|h| h.join(".claude")))?;
            json_model(&std::fs::read_to_string(dir.join("settings.json")).ok()?)
        }
        "opencode" => {
            let dir = env_dir("XDG_CONFIG_HOME")
                .or_else(|| home_dir().map(|h| h.join(".config")))?
                .join("opencode");
            json_model(&std::fs::read_to_string(dir.join("opencode.json")).ok()?)
        }
        _ => None,
    }
}

/// The top-level `model` key of a codex `config.toml`. A profile's own
/// `model` lives in a table and never answers here.
pub(crate) fn codex_config_model(text: &str) -> Option<String> {
    let table: toml::Table = text.parse().ok()?;
    table
        .get("model")
        .and_then(toml::Value::as_str)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

fn json_model(text: &str) -> Option<String> {
    serde_json::from_str::<Value>(text)
        .ok()?
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
#[path = "receipt_model_tests.rs"]
mod tests;
