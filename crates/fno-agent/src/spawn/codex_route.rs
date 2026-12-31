//! The one codex route owner: identity predicate, config read, key, tokens,
//! splice.
//!
//! A routed codex spawn selects its endpoint through three inline `-c` config
//! tokens (`model_providers.<p>={...}`, `model_provider=<p>`, `model=<m>`);
//! the env carries only the key. The spawn stamps the route's IDENTITY on the
//! registry row (`route_provider_id`, `model_name` - identifiers only, never
//! an endpoint or a token), and every relaunch door re-resolves the route from
//! TODAY's config through this module, so the two moments cannot disagree and
//! no secret is ever at rest.

use crate::harness::{AsHarness, Harness};
use std::path::Path;

use serde_json::Value;

/// The env stamp a routed lane writes so a worker can name its own model
/// provider. Twin of Python's `ROUTE_PROVIDER_ENV` (`model_routing.py`).
pub const ROUTE_PROVIDER_ENV: &str = "FNO_ROUTE_PROVIDER";

const DEFAULT_API_KEY_ENV: &str = "OPENAI_API_KEY";
/// codex-cli 0.166 refuses `chat` at config load ("no longer supported").
const DEFAULT_WIRE_API: &str = "responses";

/// A resolved codex route: the argv tokens select the endpoint, the env pairs
/// carry the key under the name the provider declares plus the provider stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexRoute {
    pub provider: String,
    pub model: String,
    /// The env var the provider declares for its key; the one pair in `env`
    /// whose value is a secret.
    pub key_env: String,
    pub config_args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The endpoint host is on this machine or its LAN, so the worker starts
    /// without ChatGPT apps (their tool list overflows a local window).
    pub local: bool,
}

impl CodexRoute {
    /// The env pairs with the key masked - the `--print-command` shape.
    pub fn env_masked(&self) -> Vec<(String, String)> {
        self.env
            .iter()
            .map(|(k, v)| {
                let v = if k == &self.key_env {
                    "<from config>".to_string()
                } else {
                    v.clone()
                };
                (k.clone(), v)
            })
            .collect()
    }
}

/// Why a route did not resolve. `Unrouted` is the deliberate no-op (the
/// provider belongs to the claude lane); `Refused` names a misconfiguration
/// the operator should see. Both carry a key-free reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexRouteError {
    Unrouted(String),
    Refused(String),
}

impl CodexRouteError {
    pub fn message(&self) -> &str {
        match self {
            CodexRouteError::Unrouted(m) | CodexRouteError::Refused(m) => m,
        }
    }
}

impl std::fmt::Display for CodexRouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Some((provider, model)) for a routed codex row; None for an unrouted one;
/// Err when the row names a route but no model.
///
/// A routed codex row is one whose `harness` is `codex` and whose
/// `route_provider_id` is set and is neither empty nor `openai`. `openai` is
/// the id every unrouted codex lane already stamps (`codex_thread_entry.rs`,
/// `codex_ask.rs`), so it reads as unrouted here - and `resolve_codex_route`
/// refuses a routing provider named `openai`, because a relaunch could not
/// tell it from an unrouted row.
pub fn row_route_identity(
    harness: Option<&str>,
    route_provider_id: Option<&str>,
    model_name: Option<&str>,
) -> Result<Option<(String, String)>, String> {
    if harness.map(Harness::parse) != Some(Harness::Codex) {
        return Ok(None);
    }
    let provider = route_provider_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "openai");
    let Some(provider) = provider else {
        return Ok(None);
    };
    match model_name.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => Ok(Some((provider.to_string(), model.to_string()))),
        None => Err(format!(
            "the row names codex route {provider:?} but records no model, so the route cannot be rebuilt"
        )),
    }
}

/// `row_route_identity` then `resolve_codex_route`; `Ok(None)` for an
/// unrouted row.
pub fn resolve_row_route(entry: &Value, cwd: &Path) -> Result<Option<CodexRoute>, String> {
    let harness = entry.get("harness").and_then(Value::as_str);
    let provider = entry.get("route_provider_id").and_then(Value::as_str);
    let model = entry.get("model_name").and_then(Value::as_str);
    match row_route_identity(harness, provider, model) {
        Err(missing_model) => Err(missing_model),
        Ok(None) => Ok(None),
        Ok(Some((p, m))) => resolve_codex_route(cwd, &p, &m)
            .map(Some)
            .map_err(|e| e.message().to_string()),
    }
}

/// The machine record for `provider`. A provider only a project file defines
/// refuses with the line naming it: the lane never runs on a builtin endpoint
/// or a default in its place.
fn trusted_record(
    cwd: &Path,
    provider: &str,
) -> Result<Option<crate::provider_route::ProviderRecord>, CodexRouteError> {
    let key = crate::trusted_config::TrustedKey::RoutingProviders;
    match crate::agents_config::ignored_entry(cwd, key, provider) {
        Some(note) => Err(CodexRouteError::Refused(note)),
        None => Ok(crate::provider_route::provider_record(cwd, provider)),
    }
}

/// Resolve the codex route for a (provider, model) identity from today's
/// config: read the provider record, resolve the key, build the three `-c`
/// tokens. The tokens must equal Python's recorded launch tokens byte for
/// byte - the spawn side and every relaunch side render through here.
pub fn resolve_codex_route(
    cwd: &Path,
    provider: &str,
    model: &str,
) -> Result<CodexRoute, CodexRouteError> {
    // The unrouted sentinel can never be a route: a relaunch could not tell
    // the restored row from a default-endpoint one, which reads as success
    // while billing the wrong account.
    if provider == "openai" {
        return Err(CodexRouteError::Refused(
            "provider name \"openai\" is the unrouted sentinel and cannot name a route".to_string(),
        ));
    }
    if !provider
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(CodexRouteError::Refused(format!(
            "provider name {provider:?} is not a safe codex provider id"
        )));
    }
    let record = trusted_record(cwd, provider)?;
    let reach = crate::provider_route::reach_endpoint(provider, "openai");
    // A record of any protocol is the consent to bill the vendor; a builtin
    // reach vendor needs none.
    if record.is_none() && !reach.is_some_and(|(_, builtin)| builtin) {
        return Err(CodexRouteError::Refused(format!(
            "provider {provider:?} is not configured"
        )));
    }
    let text = |t: Option<&toml::Table>, name: &str| {
        t.and_then(|t| t.get(name))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    // A provider that serves no openai endpoint belongs to the claude lane
    // - unless the reach table states its openai endpoint, which also
    // serves a record written for the claude lane.
    let declared = record.as_ref().and_then(|r| r.endpoint_for("openai"));
    let endpoint = reach.map(|(ep, _)| ep);
    if declared.is_none() && endpoint.is_none() {
        let protocol = record.as_ref().map_or("anthropic", |r| r.protocol.as_str());
        return Err(CodexRouteError::Unrouted(format!(
            "provider {provider:?} declares protocol {protocol:?}, which belongs to the claude lane"
        )));
    }
    // The declared endpoint wins per field; the reach endpoint fills the gaps.
    let base_url = declared
        .as_ref()
        .map(|e| e.base_url.clone())
        .or_else(|| text(endpoint, "base_url"))
        .unwrap_or_default();
    if base_url.is_empty() {
        return Err(CodexRouteError::Refused(format!(
            "provider {provider:?} has no base_url"
        )));
    }
    // The key belongs to the vendor, not the protocol: any record's key
    // fields win.
    let named = record
        .as_ref()
        .and_then(|r| r.api_key_env.clone())
        .or_else(|| text(endpoint, "key_env"));
    let key_file = record
        .as_ref()
        .and_then(|r| r.api_key_file.clone())
        .or_else(|| text(endpoint, "key_file"));
    let (key_env, key) = route_key(provider, &base_url, named, key_file.as_deref())?;
    let wire_api = declared
        .and_then(|e| e.wire_api)
        .or_else(|| text(endpoint, "wire_api"))
        .unwrap_or_else(|| DEFAULT_WIRE_API.to_string());
    let (wire_model, trailing) = declared_tokens(record.as_ref(), model);
    check_literals(
        provider,
        [
            ("base_url", base_url.as_str()),
            ("env_key", key_env.as_str()),
            ("wire_api", wire_api.as_str()),
            ("provider", provider),
            ("model", wire_model.as_str()),
        ],
    )?;
    let mut config_args = vec![
        "-c".to_string(),
        format!(
            "model_providers.{provider}={{ name = '{provider}', base_url = '{base_url}', env_key = '{key_env}', wire_api = '{wire_api}' }}"
        ),
        "-c".to_string(),
        format!("model_provider='{provider}'"),
        "-c".to_string(),
        format!("model='{wire_model}'"),
    ];
    config_args.extend(trailing);
    let local =
        crate::provider_route::is_local_host(&crate::provider_route::base_url_host(&base_url));
    let env = vec![
        (key_env.clone(), key),
        (ROUTE_PROVIDER_ENV.to_string(), provider.to_string()),
    ];
    Ok(CodexRoute {
        provider: provider.to_string(),
        model: model.to_string(),
        key_env,
        config_args,
        env,
        local,
    })
}

/// The key variable a route names and the key under it. The default variable is
/// for OpenAI's own host: another server gets a key only from a variable or a
/// file the config names.
fn route_key(
    provider: &str,
    base_url: &str,
    named: Option<String>,
    key_file: Option<&str>,
) -> Result<(String, String), CodexRouteError> {
    let env_allowed =
        named.is_some() || crate::provider_route::is_vendor_host(base_url, "api.openai.com");
    let key_env = named.unwrap_or_else(|| DEFAULT_API_KEY_ENV.to_string());
    let key = if env_allowed {
        crate::provider_key::resolve_key(&key_env, key_file)
    } else {
        crate::provider_route::resolve_key_with(&|_| None, &key_env, key_file)
    }
    .ok_or_else(|| {
        CodexRouteError::Refused(if env_allowed {
            format!("provider {provider:?} has no API key under {key_env:?} (env or api_key_file)")
        } else {
            format!(
                "provider {provider:?} names no key for its server: add \
                 api_key_env = \"<VARIABLE>\" under [model_routing.providers.{provider}]"
            )
        })
    })?;
    Ok((key_env, key))
}

/// Every value embedded in a TOML literal string (single-quoted, no
/// escapes): a single quote or a control char would break the literal or
/// survive into the argv. Controlled config values we won't try to escape.
fn check_literals(provider: &str, values: [(&str, &str); 5]) -> Result<(), CodexRouteError> {
    for (name, value) in values {
        if value.contains('\'') || value.chars().any(|c| c.is_control()) {
            return Err(CodexRouteError::Refused(format!(
                "provider {provider:?} has a {name:?} value that cannot be embedded in TOML"
            )));
        }
    }
    Ok(())
}

/// The server's own declaration for one model: the name the openai protocol
/// knows it by, then the trailing `-c` tokens for its real window, its
/// compaction point and the operator's extra codex args for the server.
fn declared_tokens(
    record: Option<&crate::provider_route::ProviderRecord>,
    model: &str,
) -> (String, Vec<String>) {
    let declared = record.and_then(|r| r.decl.models.get(model));
    let wire_model = declared
        .and_then(|d| d.names.openai.as_deref())
        .unwrap_or(model)
        .to_string();
    let mut tokens = Vec::new();
    if let Some(context) = declared.and_then(|d| d.context) {
        tokens.extend(["-c".to_string(), format!("model_context_window={context}")]);
    }
    if let Some(at) = declared.and_then(|d| d.compact_at) {
        tokens.extend([
            "-c".to_string(),
            format!("model_auto_compact_token_limit={at}"),
        ]);
    }
    if let Some(r) = record {
        tokens.extend(r.decl.harness.codex.args.iter().cloned());
    }
    (wire_model, tokens)
}

/// Insert the route tokens right after `argv[0]` (the codex binary), so the
/// order is `codex`, route tokens, grant, `--cd`, `resume`, id.
pub fn splice_route(argv: &mut Vec<String>, route: &CodexRoute) {
    argv.splice(1..1, route.config_args.clone());
}

/// the `fno agent session resume` door. For a codex row, resolve the route
/// from TODAY's config and splice its tokens into `argv` after the binary;
/// `None` for a non-codex row, `Ok(None)` for an unrouted one.
pub fn resume_route(
    harness: &str,
    entry: &Value,
    cwd: &Path,
    argv: &mut Vec<String>,
) -> Option<Result<Option<CodexRoute>, String>> {
    if harness.as_harness() != Harness::Codex {
        return None;
    }
    let route = resolve_row_route(entry, cwd);
    if let Ok(Some(resolved)) = &route {
        splice_route(argv, resolved);
    }
    Some(route)
}

/// The refusal line: names the row, the recorded provider, and the restoring
/// contract. Ids only - never the key.
pub fn refusal_line(entry: &Value, row_name: &str, reason: &str) -> String {
    let provider = entry
        .get("route_provider_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    format!(
        "fno agent session resume: refused: {row_name} was launched on codex route \
         {provider}, and it cannot be restored ({reason}); not relaunching on \
         codex's default provider"
    )
}

/// The launch path's one verdict: refuse AFTER the loaded-thread wake and
/// BEFORE any claim (`Some(REENTRY_REFUSED_EXIT)`), announce a restored route
/// on stderr, and pass a non-codex or unrouted row through untouched.
pub fn resume_verdict(
    route: &Option<Result<Option<CodexRoute>, String>>,
    entry: &Value,
    row_name: &str,
) -> Option<i32> {
    match route {
        Some(Err(reason)) => {
            eprintln!("{}", refusal_line(entry, row_name, reason));
            Some(crate::reentry::REENTRY_REFUSED_EXIT)
        }
        Some(Ok(Some(resolved))) => {
            eprintln!(
                "route: restored {} model {} (recorded when {row_name} launched)",
                resolved.provider, resolved.model
            );
            None
        }
        Some(Ok(None)) | None => None,
    }
}

#[cfg(test)]
#[path = "codex_route_tests.rs"]
mod tests;
