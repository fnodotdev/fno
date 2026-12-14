//! A declared local server as an opencode provider.
//!
//! `opencode run --model <server>/<model>` needs a provider entry for
//! `<server>`. fno hands it one through `OPENCODE_CONFIG_CONTENT`, so the
//! user's own opencode.json is never edited. The entry names the server's
//! OpenAI endpoint and takes the key as `{env:<api_key_env>}`; the key value
//! rides the child env only, never the config text.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::provider_route::{provider_record, ModelDecl};

/// opencode requires an output limit beside the context one; a local server
/// declares only its window, so this is the conservative reply budget.
const OUTPUT_LIMIT: u64 = 32768;
const DEFAULT_KEY_ENV: &str = "OPENAI_API_KEY";

/// A `provider/model` whose provider is neither a declared server nor one
/// opencode knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndeclaredProvider(pub String);

impl std::fmt::Display for UndeclaredProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The provider entry and the env that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpencodeLocal {
    pub provider: String,
    pub base_url: String,
    pub key_env: String,
    /// `OPENCODE_CONFIG_CONTENT` plus the key under `key_env` when one
    /// resolved.
    pub env: Vec<(String, String)>,
}

impl OpencodeLocal {
    /// The env pairs with the key masked: the `--print-command` shape.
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

/// The provider ids opencode ships, from its cached models catalog. `None`
/// when the cache is absent or unreadable: an unknown catalog never refuses.
pub fn native_provider_ids() -> Option<BTreeSet<String>> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))?;
    let text = std::fs::read_to_string(base.join("opencode/models.json")).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(doc.as_object()?.keys().cloned().collect())
}

/// Whether the user's own opencode config (global or project) names the
/// provider: a provider defined there is opencode's, never fno's to refuse.
fn user_configured(cwd: &Path, provider: &str) -> bool {
    let needle = format!("\"{provider}\"");
    let mut files = vec![cwd.join("opencode.json"), cwd.join("opencode.jsonc")];
    let dir = std::env::var_os("OPENCODE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/opencode")));
    if let Some(dir) = dir {
        files.extend([dir.join("opencode.json"), dir.join("opencode.jsonc")]);
    }
    files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .any(|text| text.contains(&needle))
}

/// Resolve an opencode `provider/model` against the declared servers.
/// `Ok(None)`: opencode's own provider, nothing to add. `Ok(Some)`: a
/// declared server. `Err`: a provider that is neither.
pub fn resolve(
    cwd: &Path,
    model: &str,
    native: Option<&BTreeSet<String>>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<OpencodeLocal>, UndeclaredProvider> {
    let Some((provider, model_id)) = model.trim().split_once('/') else {
        return Ok(None);
    };
    let record = provider_record(cwd, provider);
    let Some(endpoint) = record.as_ref().and_then(|r| r.endpoint_for("openai")) else {
        let known = native.is_none_or(|ids| ids.contains(provider))
            || crate::provider_route::reach_endpoint(provider, "anthropic")
                .is_some_and(|(_, builtin)| builtin)
            || user_configured(cwd, provider);
        return if known {
            Ok(None)
        } else {
            Err(UndeclaredProvider(format!(
                "opencode model provider {provider:?} is not one opencode ships and \
                 has no model_routing.providers.{provider} record with an openai endpoint; \
                 declare the server or name a native provider/model"
            )))
        };
    };
    let record = record.expect("an endpoint came from the record");
    let declared = record.decl.models.get(model_id);
    let wire = record
        .decl
        .harness
        .opencode
        .wire_api
        .clone()
        .unwrap_or_else(|| "chat".to_string());
    let key_env = record
        .api_key_env
        .clone()
        .unwrap_or_else(|| DEFAULT_KEY_ENV.to_string());
    let key =
        crate::provider_route::resolve_key_with(env_get, &key_env, record.api_key_file.as_deref());
    let doc = provider_document(
        provider,
        model_id,
        &endpoint.base_url,
        &key_env,
        &wire,
        declared,
    );
    let mut env = vec![("OPENCODE_CONFIG_CONTENT".to_string(), doc.to_string())];
    if let Some(key) = key {
        env.push((key_env.clone(), key));
    }
    Ok(Some(OpencodeLocal {
        provider: provider.to_string(),
        base_url: endpoint.base_url,
        key_env,
        env,
    }))
}

fn provider_document(
    provider: &str,
    model_id: &str,
    base_url: &str,
    key_env: &str,
    wire: &str,
    declared: Option<&ModelDecl>,
) -> serde_json::Value {
    let name = declared
        .and_then(|d| d.names.openai.as_deref())
        .unwrap_or(model_id);
    let mut entry = serde_json::json!({ "name": name });
    if let (Some(context), Some(object)) = (declared.and_then(|d| d.context), entry.as_object_mut())
    {
        object.insert(
            "limit".to_string(),
            serde_json::json!({ "context": context, "output": OUTPUT_LIMIT }),
        );
    }
    // `@ai-sdk/openai` speaks the responses API; the compatible package
    // speaks chat completions.
    let npm = if wire == "responses" {
        "@ai-sdk/openai"
    } else {
        "@ai-sdk/openai-compatible"
    };
    serde_json::json!({
        "provider": {
            provider: {
                "npm": npm,
                "name": provider,
                "options": {
                    "baseURL": base_url,
                    "apiKey": format!("{{env:{key_env}}}"),
                },
                "models": { model_id: entry },
            }
        }
    })
}

#[cfg(test)]
#[path = "opencode_local_tests.rs"]
mod tests;
