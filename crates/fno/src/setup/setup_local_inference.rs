//! The `local-inference` setup step: ask a local server what it speaks and
//! write one `model_routing.providers.<name>` record through `fno config
//! set`, the same record the Accounts tab and the by-hand TOML produce.

use crate::config::config_doctor::local_inference::{detect, Detected, Prober};
use crate::provider_picker::LOCAL;

/// The default lane cap: two workers keep a single local box answering.
const DEFAULT_LANES: u64 = 2;

/// The safety line printed whenever the claude profile is written.
pub const BYPASS_NOTE: &str = "claude workers on this server run with bypassPermissions: a local model's tool calls are not asked about, so route only low-risk work to it";

#[derive(Debug, PartialEq)]
pub struct Wanted<'a> {
    pub base_url: Option<&'a str>,
    pub name: Option<&'a str>,
    pub lanes: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub pairs: Vec<(String, String)>,
    pub notes: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Declared(Declaration),
    /// No server answered: nothing is written; the message names the
    /// command that re-enters the step.
    Silent(String),
    /// The request itself is wrong (a name that is not a config key).
    Refused(String),
}

/// `http://host:1234/v1/` -> `http://host:1234`.
fn origin_of(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    base.strip_suffix("/v1").unwrap_or(base).to_string()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The picker key whose default origin is `origin`, else `local`.
fn default_name(origin: &str) -> String {
    LOCAL
        .iter()
        .find(|s| s.origin == origin)
        .map_or("local", |s| s.key)
        .to_string()
}

/// The records `detected` implies, as `fno config set` pairs. A model id
/// holding a dot cannot be a dotted key, so it is named for the operator
/// to write by hand.
fn declaration(name: &str, origin: &str, d: &Detected, lanes: u64) -> Declaration {
    let prefix = format!("model_routing.providers.{name}");
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut notes = Vec::new();
    let anthropic = d.protocols.contains(&"anthropic");
    let responses = d.protocols.contains(&"openai_responses");
    let openai = responses || d.protocols.contains(&"openai_chat") || d.protocols.is_empty();
    if anthropic {
        pairs.push((format!("{prefix}.anthropic.base_url"), origin.to_string()));
    }
    if openai {
        pairs.push((format!("{prefix}.openai.base_url"), format!("{origin}/v1")));
        let wire = if responses { "responses" } else { "chat" };
        pairs.push((format!("{prefix}.openai.wire_api"), wire.to_string()));
    }
    if let Some(first) = d.models.first() {
        match (first.id.contains('.'), first.context) {
            (true, _) => notes.push(format!(
                "model {} holds a dot, which a dotted config key cannot spell: add [model_routing.providers.{name}.models.\"{}\"] to config.toml by hand",
                first.id, first.id
            )),
            (false, Some(context)) => pairs.push((
                format!("{prefix}.models.{}.context", first.id),
                context.to_string(),
            )),
            (false, None) => notes.push(format!(
                "the server did not report {}'s window: `fno config set {prefix}.models.{}.context=<tokens>`",
                first.id, first.id
            )),
        }
    }
    pairs.push((format!("{prefix}.limits.lanes"), lanes.to_string()));
    if anthropic {
        pairs.push((
            format!("{prefix}.harness.claude.permission_mode"),
            "bypassPermissions".to_string(),
        ));
        notes.push(BYPASS_NOTE.to_string());
    }
    Declaration {
        name: name.to_string(),
        pairs,
        notes,
    }
}

#[derive(serde::Deserialize, Default)]
struct Got {
    #[serde(default)]
    value: GotRouting,
}

#[derive(serde::Deserialize, Default)]
struct GotRouting {
    #[serde(default)]
    providers: std::collections::BTreeMap<String, GotProvider>,
}

#[derive(serde::Deserialize, Default)]
struct GotProvider {
    limits: Option<GotLimits>,
}

#[derive(serde::Deserialize, Default)]
struct GotLimits {
    lanes: Option<u64>,
}

/// The lane cap already declared for `name`, read from the
/// `fno config get model_routing -J` output. A rerun keeps it.
pub fn existing_lanes(config_get_json: &str, name: &str) -> Option<u64> {
    let got: Got = serde_json::from_str(config_get_json).ok()?;
    got.value.providers.get(name)?.limits.as_ref()?.lanes
}

/// Probe the named origin, or each picker default in turn, and build the
/// declaration for the first server that lists a model.
pub fn plan(wanted: &Wanted, prober: Prober) -> Outcome {
    if let Some(name) = wanted.name.filter(|n| !valid_name(n)) {
        return Outcome::Refused(format!(
            "--name {name}: use letters, digits, - and _ only (it is a config key)"
        ));
    }
    let lanes = wanted.lanes.unwrap_or(DEFAULT_LANES);
    let origins: Vec<String> = match wanted.base_url {
        Some(url) => vec![origin_of(url)],
        None => LOCAL.iter().map(|s| s.origin.to_string()).collect(),
    };
    for origin in &origins {
        let found = detect(origin, prober);
        if found.models.is_empty() {
            continue;
        }
        let name = wanted
            .name
            .map_or_else(|| default_name(origin), str::to_string);
        return Outcome::Declared(declaration(&name, origin, &found, lanes));
    }
    let tried = origins.join(", ");
    let again = match wanted.base_url {
        Some(url) => format!("fno config setup run --only local-inference --base-url {url}"),
        None => "fno config setup run --only local-inference --base-url <url>".to_string(),
    };
    Outcome::Silent(format!(
        "local-inference: no server answered at {tried}; start it, then run `{again}`"
    ))
}

#[cfg(test)]
#[path = "setup_local_inference_tests.rs"]
mod tests;
