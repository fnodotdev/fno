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
/// declared server. `Err`: a provider that is neither, or one only a project
/// file defines.
pub fn resolve(
    cwd: &Path,
    model: &str,
    native: Option<&BTreeSet<String>>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<OpencodeLocal>, UndeclaredProvider> {
    let Some((provider, model_id)) = model.trim().split_once('/') else {
        return Ok(None);
    };
    let ignored = crate::agents_config::ignored_entry(
        cwd,
        crate::trusted_config::TrustedKey::RoutingProviders,
        provider,
    );
    if let Some(note) = ignored {
        return Err(UndeclaredProvider(note));
    }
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
    let (key_env, key) = server_key(&record, &endpoint.base_url, provider, env_get);
    let doc = provider_document(
        provider,
        model_id,
        &endpoint.base_url,
        key_env.as_deref(),
        &wire,
        declared,
    );
    let mut env = vec![("OPENCODE_CONFIG_CONTENT".to_string(), doc.to_string())];
    if let (Some(key_env), Some(key)) = (&key_env, key) {
        env.push((key_env.clone(), key));
    }
    Ok(Some(OpencodeLocal {
        provider: provider.to_string(),
        base_url: endpoint.base_url,
        key_env: key_env.unwrap_or_default(),
        env,
    }))
}

/// The variable a server's document names, and the key under it. A record that
/// names no variable reads the default one for OpenAI's own host only; another
/// server takes a key from its named key file, under a variable of its own.
fn server_key(
    record: &crate::provider_route::ProviderRecord,
    base_url: &str,
    provider: &str,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> (Option<String>, Option<String>) {
    let file = record.api_key_file.as_deref();
    let own = crate::provider_route::is_vendor_host(base_url, "api.openai.com");
    let named = record
        .api_key_env
        .clone()
        .or_else(|| own.then(|| DEFAULT_KEY_ENV.to_string()));
    if let Some(name) = named {
        // A variable with nothing in it is not named in the document: it would
        // give the SDK an empty key, and the SDK then reads its own default.
        return match crate::provider_route::resolve_key_with(env_get, &name, file) {
            Some(key) => (Some(name), Some(key)),
            None => (None, None),
        };
    }
    match crate::provider_route::resolve_key_with(&|_| None, DEFAULT_KEY_ENV, file) {
        Some(key) => {
            let slot: String = provider
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            (Some(format!("FNO_ROUTE_KEY_{slot}")), Some(key))
        }
        None => (None, None),
    }
}

fn provider_document(
    provider: &str,
    model_id: &str,
    base_url: &str,
    key_env: Option<&str>,
    wire: &str,
    declared: Option<&ModelDecl>,
) -> serde_json::Value {
    serde_json::json!({
        "provider": { provider: provider_entry(provider, base_url, key_env, wire, [(model_id, declared)]) }
    })
}

fn provider_entry<'a>(
    provider: &str,
    base_url: &str,
    key_env: Option<&str>,
    wire: &str,
    models: impl IntoIterator<Item = (&'a str, Option<&'a ModelDecl>)>,
) -> serde_json::Value {
    let models: serde_json::Map<String, serde_json::Value> = models
        .into_iter()
        .map(|(model_id, declared)| {
            let name = declared
                .and_then(|d| d.names.openai.as_deref())
                .unwrap_or(model_id);
            let mut entry = serde_json::json!({ "name": name });
            if let (Some(context), Some(object)) =
                (declared.and_then(|d| d.context), entry.as_object_mut())
            {
                object.insert(
                    "limit".to_string(),
                    serde_json::json!({ "context": context, "output": OUTPUT_LIMIT }),
                );
            }
            (model_id.to_string(), entry)
        })
        .collect();
    // `@ai-sdk/openai` speaks the responses API; the compatible package
    // speaks chat completions.
    let npm = if wire == "responses" {
        "@ai-sdk/openai"
    } else {
        "@ai-sdk/openai-compatible"
    };
    serde_json::json!({
        "npm": npm,
        "name": provider,
        "options": {
            "baseURL": base_url,
            // Never empty: an SDK with no key reads its own default variable.
            "apiKey": key_env.map_or_else(|| "no-key".to_string(), |k| format!("{{env:{k}}}")),
        },
        "models": models,
    })
}

/// Every declared server as one provider document, for a shared serve whose
/// config is fixed when it boots. Each server keeps its own `key_env`, and
/// the key values come back beside the document, never inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootProviders {
    pub document: String,
    /// The declared server names the document carries.
    pub providers: Vec<String>,
    /// `(key_env, key)` for every server whose key resolved.
    pub keys: Vec<(String, String)>,
}

/// The merged boot document for every declared server with an `openai`
/// endpoint and at least one declared model. A hosted vendor preset stays
/// opencode's own, as in [`resolve`]. `None` when no server qualifies.
pub fn boot_providers(
    cwd: &Path,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Option<BootProviders> {
    let mut entries = serde_json::Map::new();
    let mut providers = Vec::new();
    let mut keys: Vec<(String, String)> = Vec::new();
    for (name, record) in crate::provider_route::providers(cwd) {
        if crate::provider_route::is_vendor_preset(&name) || record.decl.models.is_empty() {
            continue;
        }
        let Some(endpoint) = record.endpoint_for("openai") else {
            continue;
        };
        let wire = record
            .decl
            .harness
            .opencode
            .wire_api
            .clone()
            .unwrap_or_else(|| "chat".to_string());
        let (key_env, key) = server_key(&record, &endpoint.base_url, &name, env_get);
        if let (Some(key_env), Some(key)) = (&key_env, key) {
            if !keys.iter().any(|(k, _)| k == key_env) {
                keys.push((key_env.clone(), key));
            }
        }
        entries.insert(
            name.clone(),
            provider_entry(
                &name,
                &endpoint.base_url,
                key_env.as_deref(),
                &wire,
                record
                    .decl
                    .models
                    .iter()
                    .map(|(id, decl)| (id.as_str(), Some(decl))),
            ),
        );
        providers.push(name);
    }
    if providers.is_empty() {
        return None;
    }
    let document = serde_json::json!({ "provider": entries }).to_string();
    Some(BootProviders {
        document,
        providers,
        keys,
    })
}

#[cfg(test)]
#[path = "opencode_local_tests.rs"]
mod tests;
