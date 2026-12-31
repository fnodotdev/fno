//! The one owner of the provider record and the claude-lane route env.
//!
//! Ports the route half of `cli/src/fno/agents/model_routing.py` (the
//! `_DEFAULT_PROVIDERS` preset, `_resolve_provider`'s merge, `_route_for_target`'s
//! env build and notices, `key_source`): the built-in vendor preset lives in
//! `src/model_reach.toml` (`[vendor.*]` with `builtin = true`), a config
//! `model_routing.providers.<name>` record overlays it per field, and
//! `claude_route` answers the `ANTHROPIC_*` env a routed claude spawn gets.
//! The role-to-target lookup and the business-role errors stay in Python;
//! Python reaches this owner through the spawn-overlay `claude-route` and
//! `providers` kinds. Characterized by the goldens under
//! `tests/golden/claude_route/` plus `tests/claude_route_parity.rs`.
//!
//! One merge rule across both readers: a config field set to the empty
//! string counts as unset, so the built-in preset fills it (the rule
//! `footnote_harness/endpoint.rs` already applied). The parity goldens pin
//! every decision the old Python leg made on non-pathological input.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use crate::agents_config::{authority_table, trusted_routing};
use crate::model_env_scrub::MODEL_ENV_KEYS;
use crate::spawn::peak::PeakWindow;
use crate::trusted_config::TrustedKey;

/// How a provider speaks. A record without `protocol` reads `Anthropic`,
/// the same default Python applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protocol {
    Anthropic,
    OpenAi,
    /// A lowered protocol string that is neither builtin name.
    Other(String),
}

impl Protocol {
    /// The lowered protocol text, as the notices spell it.
    pub fn as_str(&self) -> &str {
        match self {
            Protocol::Anthropic => "anthropic",
            Protocol::OpenAi => "openai",
            Protocol::Other(s) => s,
        }
    }

    fn parse(raw: Option<&str>) -> Protocol {
        match raw.map(str::trim).filter(|v| !v.is_empty()) {
            None => Protocol::Anthropic,
            Some(v) => match v.to_ascii_lowercase().as_str() {
                "anthropic" => Protocol::Anthropic,
                "openai" => Protocol::OpenAi,
                lowered => Protocol::Other(lowered.to_string()),
            },
        }
    }
}

/// A Claude tier Claude Code resolves through `ANTHROPIC_DEFAULT_<TIER>_MODEL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TierAlias {
    Fable,
    Haiku,
    Opus,
    Sonnet,
}

impl TierAlias {
    /// The alias text, as config and notices spell it.
    pub fn as_str(&self) -> &'static str {
        match self {
            TierAlias::Fable => "fable",
            TierAlias::Haiku => "haiku",
            TierAlias::Opus => "opus",
            TierAlias::Sonnet => "sonnet",
        }
    }

    fn parse(raw: &str) -> Option<TierAlias> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fable" => Some(TierAlias::Fable),
            "haiku" => Some(TierAlias::Haiku),
            "opus" => Some(TierAlias::Opus),
            "sonnet" => Some(TierAlias::Sonnet),
            _ => None,
        }
    }

    fn env_key(&self) -> String {
        format!(
            "ANTHROPIC_DEFAULT_{}_MODEL",
            self.as_str().to_ascii_uppercase()
        )
    }
}

/// WHERE a provider's key resolved, never the key value itself: the
/// `fno config accounts route ls` key column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySource {
    /// The env-var name or file path that yielded a key, `None` when missing.
    pub satisfying: Option<String>,
    /// Every source consulted, in precedence order.
    pub checked: Vec<String>,
}

/// The caller's context for the fail-safe notices: a routed role falls back
/// to the primary model, a peer is skipped entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteCtx {
    Role(String),
    Peer(String),
}

impl RouteCtx {
    /// The notice fragment Python spelled `ctx`: `role 'tidy'` /
    /// `peer 'zai'`.
    pub fn label(&self) -> String {
        match self {
            RouteCtx::Role(name) => format!("role '{name}'"),
            RouteCtx::Peer(name) => format!("peer '{name}'"),
        }
    }

    fn is_peer(&self) -> bool {
        matches!(self, RouteCtx::Peer(_))
    }
}

/// The answer `claude_route` gives: a routed env, a skip with the
/// fail-safe notices, or a refusal. One enum, so "a route plus a refusal"
/// cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeRoute {
    Routed {
        env: BTreeMap<String, String>,
        provider: String,
        notices: Vec<String>,
    },
    Skipped {
        notices: Vec<String>,
    },
    /// The named provider exists only in a project file the route ignored.
    /// No lane falls back to another model: the spawn stops.
    Refused {
        notices: Vec<String>,
    },
}

/// The merged provider record: the built-in vendor preset under a config
/// `model_routing.providers.<name>` overlay, config winning per field. The
/// record never carries a key value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRecord {
    pub protocol: Protocol,
    pub base_url: Option<String>,
    pub wire_api: Option<String>,
    /// The `anthropic` and `openai` endpoint tables: one server speaking
    /// both protocols declares both on one record.
    pub anthropic: Option<Endpoint>,
    pub openai: Option<Endpoint>,
    pub api_key_env: Option<String>,
    pub api_key_file: Option<String>,
    pub tier_models: BTreeMap<TierAlias, String>,
    pub extra_env: BTreeMap<String, String>,
    /// The server declaration beyond the endpoints: models, harness
    /// profiles, limits, probe paths, lifecycle hints.
    pub decl: ServerDecl,
    /// The hours a new start on this provider is held, when another lane can
    /// take the work.
    pub peak: Vec<PeakWindow>,
    /// Harness tags that bill this provider's quota (a `zcode` row).
    pub billed_by: Vec<String>,
}

/// What a local inference server declares beside its endpoints. Every field
/// is optional: a hosted vendor record carries none of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerDecl {
    pub engine: Option<String>,
    pub models: BTreeMap<String, ModelDecl>,
    pub harness: HarnessProfiles,
    pub limits: ServerLimits,
    /// The `health`, `ready`, `status` and `metrics` paths.
    pub endpoints: ProbePaths,
    pub lifecycle: Lifecycle,
}

/// One model a server serves: the real window, the compaction point, and the
/// name each protocol knows it by.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ModelDecl {
    #[serde(default)]
    pub context: Option<u64>,
    #[serde(default)]
    pub compact_at: Option<u64>,
    #[serde(default)]
    pub thinking: Option<bool>,
    #[serde(default)]
    pub names: ModelNames,
}

/// The model name each protocol uses for one declared model.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ModelNames {
    #[serde(default)]
    pub anthropic: Option<String>,
    #[serde(default)]
    pub openai: Option<String>,
}

impl ModelDecl {
    /// The claude auto-compact env this model's window implies: the window
    /// itself, and the percent trigger that lands on `compact_at`.
    pub fn compact_env(&self) -> Vec<(String, String)> {
        let Some(context) = self.context.filter(|c| *c > 0) else {
            return Vec::new();
        };
        let mut env = vec![(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            context.to_string(),
        )];
        if let Some(at) = self.compact_at {
            let pct = ((at * 100 + context / 2) / context).clamp(1, 100);
            env.push((
                "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".to_string(),
                pct.to_string(),
            ));
        }
        env
    }
}

/// The per-harness profiles on a server.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct HarnessProfiles {
    #[serde(default)]
    pub claude: HarnessProfile,
    #[serde(default)]
    pub codex: HarnessProfile,
    #[serde(default)]
    pub opencode: HarnessProfile,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct HarnessProfile {
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub wire_api: Option<String>,
}

/// What the server can hold against what fno will send it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ServerLimits {
    #[serde(default)]
    pub max_concurrent: Option<u64>,
    #[serde(default)]
    pub lanes: Option<u64>,
}

/// The probe paths a server answers.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ProbePaths {
    #[serde(default)]
    pub health: Option<String>,
    #[serde(default)]
    pub ready: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub metrics: Option<String>,
}

/// How the operator starts the server; fno prints it and never runs it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Lifecycle {
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default, rename = "where")]
    pub host: Option<String>,
}

/// One declaration block read on its own: a block with a wrong-typed field
/// reads as absent without taking the other blocks down with it.
fn block<T: serde::de::DeserializeOwned + Default>(table: &toml::Table, name: &str) -> T {
    table
        .get(name)
        .cloned()
        .and_then(|v| v.try_into().ok())
        .unwrap_or_default()
}

impl ServerDecl {
    fn from_table(table: &toml::Table) -> ServerDecl {
        ServerDecl {
            engine: field(table, "engine"),
            models: block(table, "models"),
            harness: block(table, "harness"),
            limits: block(table, "limits"),
            endpoints: block(table, "endpoints"),
            lifecycle: block(table, "lifecycle"),
        }
    }
}

/// One protocol's endpoint on a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub base_url: String,
    pub wire_api: Option<String>,
}

impl ProviderRecord {
    /// The endpoint this record serves for `protocol` (`anthropic` or
    /// `openai`): the per-protocol table first, then the legacy flat
    /// `protocol` + `base_url` pair, which reads as a one-protocol server.
    pub fn endpoint_for(&self, protocol: &str) -> Option<Endpoint> {
        let table = match protocol {
            "anthropic" => self.anthropic.as_ref(),
            "openai" => self.openai.as_ref(),
            _ => None,
        };
        if let Some(endpoint) = table {
            return Some(endpoint.clone());
        }
        if self.protocol.as_str() != protocol {
            return None;
        }
        self.base_url.clone().map(|base_url| Endpoint {
            base_url,
            wire_api: self.wire_api.clone(),
        })
    }
}

fn endpoint_table(table: &toml::Table, name: &str) -> Option<Endpoint> {
    let table = table.get(name)?.as_table()?;
    Some(Endpoint {
        base_url: field(table, "base_url")?,
        wire_api: field(table, "wire_api"),
    })
}

/// The string fields a record carries before the tier fold.
#[derive(Clone, Default)]
struct RawRecord {
    protocol: Option<String>,
    base_url: Option<String>,
    wire_api: Option<String>,
    anthropic: Option<Endpoint>,
    openai: Option<Endpoint>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    haiku_model: Option<String>,
    tier_models: Option<toml::Table>,
    extra_env: BTreeMap<String, String>,
    decl: ServerDecl,
    /// `None` inherits the preset; `Some([])` removes the windows.
    peak: Option<Vec<PeakWindow>>,
    billed_by: Option<Vec<String>>,
}

/// A config or preset record's `peak` and `billed_by`, named for the one
/// warning a malformed `peak` prints.
fn peak_fields(
    name: &str,
    peak: Option<&toml::Value>,
    billed_by: Option<&toml::Value>,
) -> (Option<Vec<PeakWindow>>, Option<Vec<String>>) {
    let billed_by: Option<Vec<String>> = billed_by.and_then(toml::Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(toml::Value::as_str)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    });
    (
        peak.and_then(|v| crate::spawn::peak::parse_windows(name, v)),
        billed_by,
    )
}

/// A config record under `model_routing.providers.<name>`.
fn config_record(name: &str, table: &toml::Table) -> RawRecord {
    #[derive(serde::Deserialize, Default)]
    struct PeakKeys {
        peak: Option<toml::Value>,
        billed_by: Option<toml::Value>,
    }
    let mut raw = RawRecord::from(table);
    let keys: PeakKeys = toml::Value::Table(table.clone())
        .try_into()
        .unwrap_or_default();
    (raw.peak, raw.billed_by) = peak_fields(name, keys.peak.as_ref(), keys.billed_by.as_ref());
    raw
}

/// A present, non-empty string field: the merge treats anything else as
/// unset, so the built-in preset fills it.
fn field(table: &toml::Table, name: &str) -> Option<String> {
    table
        .get(name)
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

impl From<&toml::Table> for RawRecord {
    fn from(table: &toml::Table) -> RawRecord {
        RawRecord {
            protocol: field(table, "protocol"),
            base_url: field(table, "base_url"),
            wire_api: field(table, "wire_api"),
            anthropic: endpoint_table(table, "anthropic"),
            openai: endpoint_table(table, "openai"),
            api_key_env: field(table, "api_key_env"),
            api_key_file: field(table, "api_key_file"),
            haiku_model: field(table, "haiku_model"),
            tier_models: table
                .get("tier_models")
                .and_then(toml::Value::as_table)
                .cloned(),
            extra_env: block::<BTreeMap<String, toml::Value>>(table, "extra_env")
                .into_iter()
                .filter_map(|(key, value)| scalar_string(&value).map(|value| (key, value)))
                .collect(),
            decl: ServerDecl::from_table(table),
            peak: None,
            billed_by: None,
        }
    }
}

impl RawRecord {
    /// Per-field overlay, config winning: a present, non-empty config field
    /// replaces the preset value, every other field keeps the preset.
    fn overlay(self, config: RawRecord) -> RawRecord {
        RawRecord {
            protocol: config.protocol.or(self.protocol),
            base_url: config.base_url.or(self.base_url),
            wire_api: config.wire_api.or(self.wire_api),
            anthropic: config.anthropic.or(self.anthropic),
            openai: config.openai.or(self.openai),
            api_key_env: config.api_key_env.or(self.api_key_env),
            api_key_file: config.api_key_file.or(self.api_key_file),
            haiku_model: config.haiku_model.or(self.haiku_model),
            tier_models: config.tier_models.or(self.tier_models),
            extra_env: self.extra_env.into_iter().chain(config.extra_env).collect(),
            peak: config.peak.or(self.peak),
            billed_by: config.billed_by.or(self.billed_by),
            decl: if config.decl == ServerDecl::default() {
                self.decl
            } else {
                config.decl
            },
        }
    }

    /// `haiku_model` folds in as the haiku tier and an explicit
    /// `tier_models` entry wins over it, so the two set together resolve
    /// deterministically, not by map order.
    fn fold_tiers(self) -> ProviderRecord {
        let mut tiers = BTreeMap::new();
        if let Some(haiku) = self.haiku_model {
            tiers.insert(TierAlias::Haiku, haiku);
        }
        if let Some(declared) = self.tier_models {
            for (alias, tier_model) in &declared {
                let Some(alias) = TierAlias::parse(alias) else {
                    continue;
                };
                let Some(value) = tier_model.as_str().map(str::trim).filter(|v| !v.is_empty())
                else {
                    continue;
                };
                tiers.insert(alias, value.to_string());
            }
        }
        ProviderRecord {
            protocol: Protocol::parse(self.protocol.as_deref()),
            base_url: self.base_url,
            wire_api: self.wire_api,
            anthropic: self.anthropic,
            openai: self.openai,
            api_key_env: self.api_key_env,
            api_key_file: self.api_key_file,
            tier_models: tiers,
            extra_env: self.extra_env,
            decl: self.decl,
            peak: self.peak.unwrap_or_default(),
            billed_by: self.billed_by.unwrap_or_default(),
        }
    }
}

/// The canonical reach TOML's vendor rows, parsed once.
#[derive(serde::Deserialize)]
struct ReachFile {
    #[serde(default)]
    vendor: BTreeMap<String, ReachVendor>,
}

#[derive(serde::Deserialize)]
struct ReachVendor {
    #[serde(default)]
    builtin: bool,
    anthropic: Option<toml::Table>,
    openai: Option<toml::Table>,
    haiku_model: Option<String>,
    #[serde(default)]
    peak: Option<toml::Value>,
    #[serde(default)]
    billed_by: Option<toml::Value>,
}

fn reach_file() -> &'static ReachFile {
    static REACH: OnceLock<ReachFile> = OnceLock::new();
    REACH.get_or_init(|| {
        toml::from_str(include_str!("../model_reach.toml")).expect("model_reach.toml parses")
    })
}

/// One vendor's `protocol` endpoint table in the canonical reach TOML
/// (`base_url`, `key_env`, `key_file`), and whether the vendor is builtin.
pub(crate) fn reach_endpoint(vendor: &str, protocol: &str) -> Option<(&'static toml::Table, bool)> {
    let row = reach_file().vendor.get(vendor)?;
    let endpoint = match protocol {
        "anthropic" => row.anthropic.as_ref(),
        "openai" => row.openai.as_ref(),
        _ => None,
    }?;
    Some((endpoint, row.builtin))
}

/// The built-in vendor presets: every reach preset with `builtin = true`.
/// They route with no config record.
fn builtin_providers() -> &'static BTreeMap<String, RawRecord> {
    static BUILTIN: OnceLock<BTreeMap<String, RawRecord>> = OnceLock::new();
    BUILTIN.get_or_init(|| {
        reach_presets()
            .iter()
            .filter(|(_, (_, builtin))| *builtin)
            .map(|(name, (raw, _))| (name.clone(), raw.clone()))
            .collect()
    })
}

/// The preset a config record of the same name overlays. A non-builtin
/// vendor's preset fills only the fields its record leaves unset; the
/// record itself stays the consent to bill it.
fn record_base(name: &str) -> Option<RawRecord> {
    reach_presets().get(name).map(|(raw, _)| raw.clone())
}

/// Every `[vendor.*]` in the canonical reach TOML with an `anthropic`
/// table, read as `base_url` / `api_key_env` / `api_key_file`, and its
/// builtin bit.
fn reach_presets() -> &'static BTreeMap<String, (RawRecord, bool)> {
    static PRESETS: OnceLock<BTreeMap<String, (RawRecord, bool)>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        let mut out = BTreeMap::new();
        for (name, row) in &reach_file().vendor {
            let Some(endpoint) = row.anthropic.as_ref() else {
                continue;
            };
            let mut raw = RawRecord::from(endpoint);
            // model_reach.toml spells the key fields key_env/key_file; the
            // record reads them under their api_key_* names, so an unset
            // api_key_* field falls back to the reach spelling.
            if raw.api_key_env.is_none() {
                raw.api_key_env = endpoint
                    .get("key_env")
                    .and_then(toml::Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string);
            }
            if raw.api_key_file.is_none() {
                raw.api_key_file = endpoint
                    .get("key_file")
                    .and_then(toml::Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string);
            }
            (raw.peak, raw.billed_by) =
                peak_fields(name, row.peak.as_ref(), row.billed_by.as_ref());
            raw.protocol = Some("anthropic".to_string());
            raw.haiku_model = row.haiku_model.clone().filter(|v| !v.is_empty());
            out.insert(name.clone(), (raw, row.builtin));
        }
        out
    })
}

/// The merged provider records: the built-in preset under every config
/// `model_routing.providers` record, config winning per field.
pub fn providers(cwd: &Path) -> BTreeMap<String, ProviderRecord> {
    let mut out: BTreeMap<String, RawRecord> = BTreeMap::new();
    for (name, raw) in builtin_providers() {
        out.insert(name.clone(), raw.clone());
    }
    let config_table = authority_table(cwd, TrustedKey::RoutingProviders);
    if let Some(table) = config_table {
        for (name, value) in &table {
            let Some(record) = value.as_table() else {
                continue;
            };
            let base = out
                .remove(name)
                .or_else(|| record_base(name))
                .unwrap_or_default();
            out.insert(name.clone(), base.overlay(config_record(name, record)));
        }
    }
    out.into_iter()
        .map(|(name, raw)| (name, raw.fold_tiers()))
        .collect()
}

/// A hosted vendor the reach table names, as opposed to a server the operator
/// declares.
pub(crate) fn is_vendor_preset(name: &str) -> bool {
    reach_presets().contains_key(name)
}

/// The one named record, merged the same way [`providers`] merges.
pub fn provider_record(cwd: &Path, name: &str) -> Option<ProviderRecord> {
    providers(cwd).remove(name)
}

/// The permission mode a server declares for claude workers on it
/// (`harness.claude.permission_mode`); a blank value counts as undeclared.
pub fn claude_permission_mode(record: &ProviderRecord) -> Option<String> {
    let profile = &record.decl.harness.claude;
    profile
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

/// The one named record under a routing block: the built-in preset under
/// the block's `providers.<name>` overlay, the same merge [`providers`]
/// runs. Production builds the block from the machine config alone
/// ([`trusted_routing`]).
fn record_from_block(block: &toml::Table, name: &str) -> Option<ProviderRecord> {
    let overlay = block
        .get("providers")
        .and_then(toml::Value::as_table)
        .and_then(|records| records.get(name))
        .and_then(toml::Value::as_table)
        .map(|record| config_record(name, record));
    let raw = match (builtin_providers().get(name).cloned(), overlay) {
        (None, None) => return None,
        (Some(preset), None) => preset,
        (preset, Some(overlay)) => preset
            .or_else(|| record_base(name))
            .unwrap_or_default()
            .overlay(overlay),
    };
    Some(raw.fold_tiers())
}

/// The record as the `toml::Table` the footnote-harness endpoint readers
/// consume: `protocol`, `base_url`, `api_key_env`, `api_key_file`, plus the
/// tier map when the record declares one. The built-in preset fills the
/// fields the config leaves absent.
pub fn record_table(cwd: &Path, name: &str) -> Option<toml::Table> {
    let record = provider_record(cwd, name)?;
    // A server declaring endpoint tables has no flat pair, and the footnote
    // harness reads the flat shape: the anthropic table (its default wire)
    // fills it, then the openai table.
    let (protocol, base_url) = match record.base_url.clone() {
        Some(url) => (record.protocol.as_str().to_string(), Some(url)),
        None => match (
            record.endpoint_for("anthropic"),
            record.endpoint_for("openai"),
        ) {
            (Some(ep), _) => ("anthropic".to_string(), Some(ep.base_url)),
            (None, Some(ep)) => ("openai".to_string(), Some(ep.base_url)),
            (None, None) => (record.protocol.as_str().to_string(), None),
        },
    };
    let mut table = toml::Table::new();
    table.insert("protocol".into(), toml::Value::String(protocol));
    if let Some(v) = base_url {
        table.insert("base_url".into(), toml::Value::String(v));
    }
    if let Some(v) = record.api_key_env {
        table.insert("api_key_env".into(), toml::Value::String(v));
    }
    if let Some(v) = record.api_key_file {
        table.insert("api_key_file".into(), toml::Value::String(v));
    }
    if !record.tier_models.is_empty() {
        let mut tiers = toml::Table::new();
        for (alias, tier_model) in &record.tier_models {
            tiers.insert(
                alias.as_str().into(),
                toml::Value::String(tier_model.clone()),
            );
        }
        table.insert("tier_models".into(), toml::Value::Table(tiers));
    }
    if !record.extra_env.is_empty() {
        table.insert(
            "extra_env".into(),
            toml::Value::Table(
                record
                    .extra_env
                    .into_iter()
                    .map(|(key, value)| (key, toml::Value::String(value)))
                    .collect(),
            ),
        );
    }
    Some(table)
}

/// The key precedence rule against the CALLER's env: the env var named by
/// `api_key_env` wins over the same name read from the `api_key_file`
/// dotenv file. The accessor twin of `provider_key::resolve_key`, which
/// reads the process env; `resolve_key` stays the owner for those callers.
pub fn resolve_key_with(
    env_get: &dyn Fn(&str) -> Option<String>,
    key_env: &str,
    api_key_file: Option<&str>,
) -> Option<String> {
    if key_env.is_empty() {
        return None;
    }
    if let Some(from_env) = env_get(key_env).filter(|v| !v.is_empty()) {
        return Some(from_env);
    }
    api_key_file.and_then(|file| crate::provider_key::read_var_from_env_file(file, key_env))
}

/// Whether `base_url` is the vendor's own host, compared exactly. A default
/// key variable is read for no other host. A URL with a query, a fragment or
/// a backslash can hide its real host, so it matches none.
pub(crate) fn is_vendor_host(base_url: &str, vendor_host: &str) -> bool {
    !base_url.contains(['?', '#', '\\']) && base_url_host(base_url) == vendor_host
}

/// The lowercased host of `base_url` with scheme, userinfo, port and path
/// stripped; empty when there is none. A bare authority like
/// `api.anthropic.com/v1` carries no scheme, and urlsplit reads the whole
/// thing as a path, so give it one first (the Python twin's move).
pub(crate) fn base_url_host(base_url: &str) -> String {
    let base = base_url.trim();
    if base.is_empty() {
        return String::new();
    }
    let with_scheme = if base.contains("//") {
        base.to_string()
    } else {
        format!("//{base}")
    };
    let after_scheme = with_scheme
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&with_scheme);
    let authority = after_scheme.trim_start_matches('/').split('/').next();
    let authority = authority
        .and_then(|a| a.rsplit_once('@').map(|(_, host_port)| host_port))
        .or(authority);
    authority
        .unwrap_or_default()
        .to_ascii_lowercase()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A TOML scalar as the config string Python's `str(v)` made. Strings carry
/// verbatim; other scalars render through their Display.
fn scalar_string(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

impl ClaudeRoute {
    /// The spawn-overlay answer shape: `{"route": {...} | null, "notices":
    /// [...]}`.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            ClaudeRoute::Routed {
                env,
                provider: _,
                notices,
            } => {
                let mut map = serde_json::Map::new();
                for (k, v) in env {
                    map.insert(k.clone(), serde_json::Value::String(v.clone()));
                }
                serde_json::json!({ "route": map, "notices": notices })
            }
            ClaudeRoute::Skipped { notices } => {
                serde_json::json!({ "route": serde_json::Value::Null, "notices": notices })
            }
            ClaudeRoute::Refused { notices } => serde_json::json!({
                "route": serde_json::Value::Null,
                "notices": notices,
                "refused": true,
            }),
        }
    }
}

/// Build the routed `ANTHROPIC_*` env for an explicit `(provider, model)`,
/// port of `_route_for_target`. Every misconfiguration answers `Skipped`
/// with the Python leg's notice text, except a provider only a project file
/// defines: that answers `Refused`, so no caller runs the spawn on the
/// primary model instead.
pub fn claude_route(
    cwd: &Path,
    provider: &str,
    model: &str,
    ctx: &RouteCtx,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> ClaudeRoute {
    let ignored = crate::agents_config::ignored_entry(cwd, TrustedKey::RoutingProviders, provider);
    if let Some(note) = ignored {
        return ClaudeRoute::Refused {
            notices: vec![note],
        };
    }
    claude_route_with(&trusted_routing(cwd), provider, model, ctx, env_get)
}

/// The model pin every claude route carries: each model key names the
/// model, and a `[1m]` model widens the auto-compact window to match. A
/// bare tier alias answers an empty pin: the settings env reaches the API
/// verbatim and "opus" is not a model id there, while the argv pin is what
/// the CLI resolves natively - on the native lane and behind a record whose
/// endpoint is Anthropic's own alike.
fn model_pin_env(model: &str) -> BTreeMap<String, String> {
    if crate::model_env_scrub::TIER_ALIASES.contains(&model.to_ascii_lowercase().as_str()) {
        return BTreeMap::new();
    }
    let mut env: BTreeMap<String, String> = MODEL_ENV_KEYS
        .iter()
        .map(|k| (k.to_string(), model.to_string()))
        .collect();
    if model.ends_with("[1m]") {
        env.insert(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            "800000".to_string(),
        );
    }
    env
}

/// A model the native lane can resolve: a tier alias or a `claude-` id, with
/// or without the `[1m]` window suffix.
fn is_native_anthropic_model(model: &str) -> bool {
    let bare = model.strip_suffix("[1m]").unwrap_or(model);
    crate::model_env_scrub::is_anthropic_model(bare)
}

/// The refusal for an `anthropic,<token>` route whose token is no alias and no
/// id: the claude CLI would launch, then die on its first turn. The notice
/// names the token and one corrected route that works.
fn unknown_anthropic_model_notice(model: &str, fallback: &str) -> String {
    let lower = model.to_ascii_lowercase();
    let alias = crate::model_env_scrub::TIER_ALIASES
        .iter()
        .find(|a| lower.contains(**a))
        .copied()
        .unwrap_or("opus");
    format!(
        "model-routing: model '{model}' is not a model the anthropic lane knows; use a tier alias ({}) or a claude-* id, for example --route anthropic,{alias}; {fallback}",
        crate::model_env_scrub::TIER_ALIASES.join(", ")
    )
}

/// The zai lane bills every call by the tokens it re-reads, so a worker
/// compacts at 150K: a 200K window times a 75 percent trigger. A worker
/// starts near 106K tokens, so a lower trigger would compact every turn. The
/// 800000 backstop `model_pin_env` gives a `[1m]` model is far past 150K.
/// This pair replaces it, and `model_routing.extra_env` still overrides both.
fn zai_compact_env() -> [(String, String); 2] {
    [
        (
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            "200000".to_string(),
        ),
        (
            "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".to_string(),
            "75".to_string(),
        ),
    ]
}

/// A local endpoint (loopback, RFC 1918 or `.local`) serves a model with a
/// smaller effective window and slower prefill than a hosted lane, so its
/// worker compacts at 130K: a 200K window times a 65 percent trigger, under
/// the zai lane's 150K. `model_routing.extra_env` still overrides both.
fn local_compact_env() -> [(String, String); 2] {
    [
        (
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            "200000".to_string(),
        ),
        (
            "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".to_string(),
            "65".to_string(),
        ),
    ]
}

pub(crate) fn is_local_host(host: &str) -> bool {
    let octets: Option<Vec<u8>> = host.split('.').map(|o| o.parse().ok()).collect();
    let private_v4 = matches!(
        octets.as_deref(),
        Some([10 | 127, _, _, _] | [192, 168, _, _] | [172, 16..=31, _, _])
    );
    private_v4 || host == "localhost" || host.ends_with(".local")
}

/// [`claude_route`] over one routing block: `providers` and `extra_env`.
fn claude_route_with(
    block: &toml::Table,
    provider: &str,
    model: &str,
    ctx: &RouteCtx,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> ClaudeRoute {
    let fallback = if ctx.is_peer() {
        "skipping the peer"
    } else {
        "using the primary model"
    };
    let fallback_key = if ctx.is_peer() {
        "skipping the peer"
    } else {
        "falling back to the primary Anthropic model"
    };
    let model = model.trim();
    let record = match record_from_block(block, provider) {
        Some(record) => record,
        // Anthropic is a claude worker's own lane: no record, no endpoint and
        // no key override, only the model pin `-H claude --model` sets. A
        // bare tier alias rides nothing here (model_pin_env answers empty for
        // one); the argv pin carries it.
        None if provider.eq_ignore_ascii_case("anthropic") && !model.is_empty() => {
            if !is_native_anthropic_model(model) {
                return ClaudeRoute::Skipped {
                    notices: vec![unknown_anthropic_model_notice(model, fallback)],
                };
            }
            return ClaudeRoute::Routed {
                env: model_pin_env(model),
                provider: provider.to_string(),
                notices: Vec::new(),
            };
        }
        None => {
            return ClaudeRoute::Skipped {
                notices: vec![format!(
                    "model-routing: provider '{provider}' for {} is not configured; {fallback}",
                    ctx.label()
                )],
            }
        }
    };
    let Some(endpoint) = record.endpoint_for("anthropic") else {
        let spoken = if record.openai.is_some() {
            "openai"
        } else {
            record.protocol.as_str()
        };
        if spoken != "anthropic" {
            return ClaudeRoute::Skipped {
                notices: vec![format!(
                    "model-routing: provider '{provider}' uses the '{spoken}' protocol, which a claude worker cannot use; {fallback}"
                )],
            };
        }
        return ClaudeRoute::Skipped {
            notices: vec![format!(
                "model-routing: provider '{provider}' has no base_url; {fallback}"
            )],
        };
    };
    let base_url = endpoint.base_url;
    let key = resolve_key_with(
        env_get,
        record.api_key_env.as_deref().unwrap_or_default(),
        record.api_key_file.as_deref(),
    );
    let Some(key) = key else {
        return ClaudeRoute::Skipped {
            notices: vec![format!(
                "model-routing: no API key for provider '{provider}' ({}); {fallback_key}",
                ctx.label()
            )],
        };
    };
    // A bare tier alias is resolved by Claude Code against the endpoint it is
    // pointed at, and a third-party endpoint has no "sonnet": the spawn would
    // print a live receipt and die on its first turn. Refuse, never coerce.
    if crate::model_env_scrub::is_anthropic_model(model)
        && !matches!(base_url_host(&base_url).as_str(), "" | "api.anthropic.com")
    {
        return ClaudeRoute::Skipped {
            notices: vec![format!(
                "model-routing: refusing model '{model}' for provider '{provider}': a bare tier alias resolves against the endpoint the worker is pointed at, and {base_url} is not Anthropic's; name a model id this provider serves"
            )],
        };
    }
    routed(block, record, provider, model, &base_url, key)
}

/// The env a route that passed every check carries: the model pins, the
/// compact window, the endpoint and key, the tier map and `extra_env`.
fn routed(
    block: &toml::Table,
    record: ProviderRecord,
    provider: &str,
    model: &str,
    base_url: &str,
    key: String,
) -> ClaudeRoute {
    let declared = record.decl.models.get(model);
    let pinned = declared
        .and_then(|d| d.names.anthropic.as_deref())
        .unwrap_or(model);
    let mut env = model_pin_env(pinned);
    let declared_window = declared.map(ModelDecl::compact_env).unwrap_or_default();
    if provider.eq_ignore_ascii_case("zai") {
        env.extend(zai_compact_env());
    } else if !declared_window.is_empty() {
        env.extend(declared_window);
    } else if is_local_host(&base_url_host(base_url)) {
        env.extend(local_compact_env());
    }
    if declared.is_some_and(|d| d.thinking == Some(false)) {
        env.insert("MAX_THINKING_TOKENS".to_string(), "0".to_string());
    }
    env.insert("ANTHROPIC_BASE_URL".to_string(), base_url.to_string());
    env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), key);
    for (alias, tier_model) in &record.tier_models {
        env.insert(alias.env_key(), tier_model.clone());
    }
    if let Some(extra) = block.get("extra_env").and_then(toml::Value::as_table) {
        for (k, v) in extra {
            if let Some(text) = scalar_string(v) {
                env.insert(k.clone(), text);
            }
        }
    }
    env.extend(record.extra_env);
    // Checked after extra_env so a hand pin that already differentiates the
    // tiers silences it. Four identical /model rows read as "the config did
    // not take"; this names the one lever that fixes it.
    let tier_values: BTreeSet<&String> =
        MODEL_ENV_KEYS.iter().filter_map(|k| env.get(*k)).collect();
    let mut notices = Vec::new();
    if tier_values.len() == 1 {
        notices.push(format!(
            "model-routing: every tier resolves to {}; /model will offer no alternative; declare model_routing.providers.{provider}.tier_models to differentiate",
            tier_values
                .into_iter()
                .next()
                .map(|value| value.as_str())
                .unwrap_or_default()
        ));
    }
    ClaudeRoute::Routed {
        env,
        provider: provider.to_string(),
        notices,
    }
}

/// `key_source` port: WHERE the provider's key resolved, never the value.
pub fn key_source(record: &ProviderRecord, env_get: &dyn Fn(&str) -> Option<String>) -> KeySource {
    let mut checked: Vec<String> = Vec::new();
    let key_name = record.api_key_env.clone().unwrap_or_default();
    if !key_name.is_empty() {
        checked.push(key_name.clone());
        if env_get(&key_name).filter(|v| !v.is_empty()).is_some() {
            return KeySource {
                satisfying: Some(key_name),
                checked,
            };
        }
    }
    let Some(file) = record.api_key_file.as_deref() else {
        return KeySource {
            satisfying: None,
            checked,
        };
    };
    if !key_name.is_empty() {
        checked.push(file.to_string());
        if crate::provider_key::read_var_from_env_file(file, &key_name).is_some() {
            return KeySource {
                satisfying: Some(file.to_string()),
                checked,
            };
        }
    }
    KeySource {
        satisfying: None,
        checked,
    }
}

#[cfg(test)]
#[path = "provider_route_tests.rs"]
mod tests;

/// The merged registry as the spawn-overlay `providers` answer: one record
/// object per name, the key column naming its source and never the value.
pub fn providers_json(cwd: &Path, env_get: &dyn Fn(&str) -> Option<String>) -> serde_json::Value {
    let mut registry = serde_json::Map::new();
    for (name, record) in providers(cwd) {
        registry.insert(name, record_json(&record, env_get));
    }
    serde_json::json!({ "providers": registry })
}

fn record_json(
    record: &ProviderRecord,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> serde_json::Value {
    let key = key_source(record, env_get);
    let opt = |v: &Option<String>| match v {
        Some(s) => serde_json::json!(s),
        None => serde_json::Value::Null,
    };
    let mut tier_models = serde_json::Map::new();
    for (alias, tier_model) in &record.tier_models {
        tier_models.insert(alias.as_str().to_string(), serde_json::json!(tier_model));
    }
    serde_json::json!({
        "protocol": record.protocol.as_str(),
        "base_url": opt(&record.base_url),
        "api_key_env": opt(&record.api_key_env),
        "api_key_file": opt(&record.api_key_file),
        "tier_models": tier_models,
        "key": {
            "satisfying": match key.satisfying {
                Some(ref s) => serde_json::json!(s),
                None => serde_json::Value::Null,
            },
            "checked": key.checked,
        },
    })
}
