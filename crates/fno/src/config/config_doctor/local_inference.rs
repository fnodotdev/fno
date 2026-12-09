//! `fno config doctor --local`: one row per declared local inference server.
//!
//! Reads the `model_routing.providers` records that name a LAN or loopback
//! host (or declare `endpoints`) and probes each over HTTP with a 3 s curl:
//! reachable, which protocols answer, auth, the declared model names, window
//! against first-prompt size, lane cap against server slots, queue load. A
//! down server is a row with `reachable: false` and the declared start
//! command, never an error exit, and nothing here runs that command.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write as _;

/// claude's measured first prompt on a blank-slate worker, background lane.
const CLAUDE_FIRST_PROMPT: u64 = 49_100;
const PROBE_SECS: u64 = 3;

/// One HTTP probe. `status` 0 means no connection.
pub struct Request {
    pub post_body: Option<String>,
    pub url: String,
    pub key: Option<String>,
}

pub struct Response {
    pub status: u16,
    pub body: String,
}

pub(crate) type Prober<'a> = &'a dyn Fn(&Request) -> Response;

/// A declared server as the probes read it.
#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub name: String,
    anthropic: Option<String>,
    openai: Option<String>,
    key_env: Option<String>,
    key_file: Option<String>,
    health: Option<String>,
    metrics: Option<String>,
    declares_paths: bool,
    start: Option<String>,
    host: Option<String>,
    lanes: Option<u64>,
    max_concurrent: Option<u64>,
    models: Vec<(String, Option<u64>, Option<u64>, Vec<String>)>,
}

#[derive(serde::Deserialize, Default)]
struct Endpoint {
    base_url: Option<String>,
}

#[derive(serde::Deserialize, Default, Clone)]
struct Probes {
    health: Option<String>,
    metrics: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct Limits {
    lanes: Option<u64>,
    max_concurrent: Option<u64>,
}

#[derive(serde::Deserialize, Default)]
struct Lifecycle {
    start: Option<String>,
    #[serde(rename = "where")]
    host: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct Model {
    context: Option<u64>,
    compact_at: Option<u64>,
    names: Option<BTreeMap<String, String>>,
}

#[derive(serde::Deserialize, Default)]
struct Record {
    protocol: Option<String>,
    base_url: Option<String>,
    anthropic: Option<Endpoint>,
    openai: Option<Endpoint>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    endpoints: Option<Probes>,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    lifecycle: Lifecycle,
    #[serde(default)]
    models: BTreeMap<String, Model>,
}

/// A lane cap is a bare integer or a table with `lanes`.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Cap {
    Lanes(u64),
    Table { lanes: Option<u64> },
}

#[derive(serde::Deserialize, Default)]
struct Agents {
    #[serde(default)]
    provider_limits: BTreeMap<String, Cap>,
}

#[derive(serde::Deserialize, Default)]
struct Routing {
    #[serde(default)]
    providers: BTreeMap<String, Value>,
}

#[derive(serde::Deserialize, Default)]
struct Config {
    #[serde(default)]
    agents: Agents,
    #[serde(default)]
    model_routing: Routing,
}

#[derive(serde::Deserialize)]
struct Listing {
    data: Vec<ListedModel>,
}

#[derive(serde::Deserialize)]
struct ListedModel {
    id: String,
    loaded_context_length: Option<u64>,
    max_model_len: Option<u64>,
    context_length: Option<u64>,
    max_context_length: Option<u64>,
}

impl ListedModel {
    /// The window the server reports: the loaded one first, then the cap.
    fn window(&self) -> Option<u64> {
        self.loaded_context_length
            .or(self.max_model_len)
            .or(self.context_length)
            .or(self.max_context_length)
    }
}

fn clean(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or_default();
    authority
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_lan(host: &str) -> bool {
    let octets: Option<Vec<u8>> = host.split('.').map(|o| o.parse().ok()).collect();
    matches!(
        octets.as_deref(),
        Some([10 | 127, _, _, _] | [192, 168, _, _] | [172, 16..=31, _, _])
    ) || host == "localhost"
        || host.ends_with(".local")
}

/// The declared local servers in a merged config. A record that does not
/// parse is skipped, never an error.
pub fn servers_from_config(config: &Value) -> Vec<Server> {
    let config: Config = serde_json::from_value(config.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for (name, raw) in config.model_routing.providers {
        let Ok(rec) = serde_json::from_value::<Record>(raw) else {
            continue;
        };
        let flat = clean(rec.base_url.clone());
        let flat_protocol = clean(rec.protocol.clone()).unwrap_or_else(|| "anthropic".into());
        let endpoint = |table: &Option<Endpoint>, proto: &str| {
            clean(table.as_ref().and_then(|t| t.base_url.clone()))
                .or_else(|| (flat_protocol == proto).then(|| flat.clone()).flatten())
        };
        let (anthropic, openai) = (
            endpoint(&rec.anthropic, "anthropic"),
            endpoint(&rec.openai, "openai"),
        );
        let declares_paths = rec.endpoints.is_some();
        let probes = rec.endpoints.clone().unwrap_or_default();
        let lan = [&anthropic, &openai]
            .iter()
            .filter_map(|u| u.as_deref())
            .any(|u| is_lan(&host_of(u)));
        if !(lan || (declares_paths && (anthropic.is_some() || openai.is_some()))) {
            continue;
        }
        let explicit = config
            .agents
            .provider_limits
            .get(&name)
            .and_then(|c| match c {
                Cap::Lanes(n) => Some(*n),
                Cap::Table { lanes } => *lanes,
            });
        let models = rec
            .models
            .iter()
            .map(|(id, m)| {
                let names = m
                    .names
                    .as_ref()
                    .map(|n| n.values().cloned().collect())
                    .unwrap_or_else(|| vec![id.clone()]);
                (id.clone(), m.context, m.compact_at, names)
            })
            .collect();
        out.push(Server {
            name,
            anthropic,
            openai,
            key_env: clean(rec.api_key_env),
            key_file: clean(rec.api_key_file),
            health: clean(probes.health),
            metrics: clean(probes.metrics),
            declares_paths,
            start: clean(rec.lifecycle.start),
            host: clean(rec.lifecycle.host),
            lanes: explicit.or(rec.limits.lanes),
            max_concurrent: rec.limits.max_concurrent,
            models,
        });
    }
    out
}

impl Server {
    fn origin(&self) -> Option<String> {
        let base = self.anthropic.as_deref().or(self.openai.as_deref())?;
        let base = base.trim_end_matches('/');
        Some(base.strip_suffix("/v1").unwrap_or(base).to_string())
    }

    fn url(&self, path: &str) -> Option<String> {
        Some(format!("{}{path}", self.origin()?))
    }
}

fn get(prober: Prober, url: String, key: Option<&str>) -> Response {
    prober(&Request {
        post_body: None,
        url,
        key: key.map(str::to_string),
    })
}

/// One server's row, as `--json` emits it.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub reachable: bool,
    pub protocols: Vec<&'static str>,
    pub auth: String,
    pub models: ModelsRow,
    pub window: Vec<WindowRow>,
    pub concurrency: Concurrency,
    pub load: Option<Load>,
    pub local_network: LocalNetwork,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleRow>,
}

#[derive(serde::Serialize, Debug, Clone, PartialEq, Default)]
pub struct ModelsRow {
    pub declared: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct WindowRow {
    pub model: String,
    pub context: Option<u64>,
    pub compact_at: Option<u64>,
    pub ok: bool,
    pub problems: Vec<String>,
}

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Concurrency {
    pub lanes: Option<u64>,
    pub max_concurrent: Option<u64>,
    pub verdict: &'static str,
}

pub use fno_proto::server_load::Load;

/// The macOS Local Network read needs the launching process, which doctor
/// cannot ask yet, so the verdict stays `unprobed`.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct LocalNetwork {
    pub verdict: &'static str,
}

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct LifecycleRow {
    pub start: Option<String>,
    #[serde(rename = "where")]
    pub host: Option<String>,
}

/// One server's row.
pub fn check(server: &Server, prober: Prober) -> Row {
    let key = server
        .key_env
        .as_deref()
        .and_then(|env| crate::provider_key::resolve_key(env, server.key_file.as_deref()));
    let health = server.health.as_deref().unwrap_or("/");
    let up = server
        .url(health)
        .map(|u| get(prober, u, None).status)
        .unwrap_or(0);
    let mut row = Row {
        name: server.name.clone(),
        reachable: up != 0,
        protocols: Vec::new(),
        auth: "unprobed".to_string(),
        models: ModelsRow::default(),
        window: Vec::new(),
        concurrency: concurrency(server),
        load: None,
        local_network: LocalNetwork {
            verdict: "unprobed",
        },
        lifecycle: None,
    };
    if !row.reachable {
        row.lifecycle = Some(LifecycleRow {
            start: server.start.clone(),
            host: server.host.clone(),
        });
        return row;
    }
    row.protocols = spoken_protocols(server, prober, key.as_deref());
    let listing = server
        .url("/v1/models")
        .map(|u| get(prober, u, key.as_deref()))
        .unwrap_or(Response {
            status: 0,
            body: String::new(),
        });
    row.auth = match listing.status {
        200 => "ok".to_string(),
        401 | 403 => format!(
            "rejected: check api_key_env {} and api_key_file {}",
            server.key_env.as_deref().unwrap_or("(unset)"),
            server.key_file.as_deref().unwrap_or("(unset)")
        ),
        0 => "unprobed".to_string(),
        other => format!("status {other}"),
    };
    let served: Vec<String> = serde_json::from_str::<Listing>(&listing.body)
        .map(|l| l.data.into_iter().map(|m| m.id).collect())
        .unwrap_or_default();
    if listing.status == 200 {
        let declared: Vec<String> = server.models.iter().flat_map(|m| m.3.clone()).collect();
        let missing = declared
            .iter()
            .filter(|n| !served.contains(n))
            .cloned()
            .collect();
        row.models = ModelsRow { declared, missing };
    }
    row.window = window_rows(server);
    if let Some(url) = server.metrics.as_deref().and_then(|p| server.url(p)) {
        let metrics = get(prober, url, None);
        if metrics.status == 200 {
            row.load = Some(fno_proto::server_load::parse_load(&metrics.body));
        }
    }
    row
}

/// A protocol is spoken when its path answers with anything but 404/405.
fn spoken_protocols(server: &Server, prober: Prober, key: Option<&str>) -> Vec<&'static str> {
    let model = server
        .models
        .first()
        .and_then(|m| m.3.first().cloned())
        .unwrap_or_else(|| "probe".to_string());
    match server.origin() {
        Some(origin) => spoken_at(&origin, &model, prober, key),
        None => Vec::new(),
    }
}

fn spoken_at(origin: &str, model: &str, prober: Prober, key: Option<&str>) -> Vec<&'static str> {
    let chat = format!(
        r#"{{"model":"{model}","max_tokens":1,"messages":[{{"role":"user","content":"hi"}}]}}"#
    );
    let responses = format!(r#"{{"model":"{model}","max_output_tokens":1,"input":"hi"}}"#);
    let mut spoken = Vec::new();
    for (name, path, body) in [
        ("anthropic", "/v1/messages", &chat),
        ("openai_chat", "/v1/chat/completions", &chat),
        ("openai_responses", "/v1/responses", &responses),
    ] {
        let status = prober(&Request {
            post_body: Some(body.clone()),
            url: format!("{origin}{path}"),
            key: key.map(str::to_string),
        })
        .status;
        if !matches!(status, 0 | 404 | 405) {
            spoken.push(name);
        }
    }
    spoken
}

/// One model a server lists, with the window it reports when it does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DetectedModel {
    pub id: String,
    pub context: Option<u64>,
}

/// What an undeclared server answers: setup reads it before any record
/// exists. `models` is empty when the listing did not answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Detected {
    pub models: Vec<DetectedModel>,
    pub protocols: Vec<&'static str>,
}

/// Probe `origin` (scheme and authority, no `/v1`): the model list, LM
/// Studio's richer `/api/v0/models` for windows, then the three protocols.
pub(crate) fn detect(origin: &str, prober: Prober) -> Detected {
    let origin = origin.trim_end_matches('/');
    let listed = |path: &str| -> Vec<ListedModel> {
        let resp = get(prober, format!("{origin}{path}"), None);
        if resp.status != 200 {
            return Vec::new();
        }
        serde_json::from_str::<Listing>(&resp.body)
            .map(|l| l.data)
            .unwrap_or_default()
    };
    let mut models: Vec<DetectedModel> = listed("/v1/models")
        .into_iter()
        .map(|m| DetectedModel {
            context: m.window(),
            id: m.id,
        })
        .collect();
    if models.is_empty() {
        return Detected::default();
    }
    if models.iter().any(|m| m.context.is_none()) {
        let rich = listed("/api/v0/models");
        for m in models.iter_mut().filter(|m| m.context.is_none()) {
            m.context = rich
                .iter()
                .find(|r| r.id == m.id)
                .and_then(ListedModel::window);
        }
    }
    let first = models.first().map(|m| m.id.clone()).unwrap_or_default();
    let protocols = spoken_at(origin, &first, prober, None);
    Detected { models, protocols }
}

/// Each declared model's window against claude's first prompt.
fn window_rows(server: &Server) -> Vec<WindowRow> {
    server
        .models
        .iter()
        .map(|(id, context, compact_at, _)| {
            let mut problems = Vec::new();
            if let Some(c) = context {
                if CLAUDE_FIRST_PROMPT >= *c {
                    problems.push(format!(
                        "claude's first prompt ({CLAUDE_FIRST_PROMPT}) does not fit context {c}"
                    ));
                }
                if compact_at.is_some_and(|a| a >= *c) {
                    problems.push(format!("compact_at must be under context {c}"));
                }
            }
            WindowRow {
                model: id.clone(),
                context: *context,
                compact_at: *compact_at,
                ok: problems.is_empty(),
                problems,
            }
        })
        .collect()
}

fn concurrency(server: &Server) -> Concurrency {
    let verdict = match (server.lanes, server.max_concurrent) {
        (Some(l), Some(m)) if l > m => "over: lanes exceed server slots",
        (Some(l), Some(m)) if l == m => "warn: lanes equal server slots",
        (Some(_), Some(_)) => "ok",
        _ => "unset",
    };
    Concurrency {
        lanes: server.lanes,
        max_concurrent: server.max_concurrent,
        verdict,
    }
}

/// Two flat records on one LAN host that speak different protocols: the
/// twin-record workaround for a record that held one protocol. Folding the
/// openai twin into the anthropic record gives one server with two endpoint
/// tables.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Fold {
    pub keep: String,
    pub twin: String,
    pub folded_toml: String,
    pub set: Vec<String>,
    pub unset: String,
}

/// Legacy twins in a merged config, in provider-name order. A record with
/// per-protocol tables is already folded and never a twin.
pub fn legacy_twins(config: &Value) -> Vec<Fold> {
    let config: Config = serde_json::from_value(config.clone()).unwrap_or_default();
    let flats: Vec<(String, String, String, Record)> = config
        .model_routing
        .providers
        .into_iter()
        .filter_map(|(name, raw)| {
            let rec: Record = serde_json::from_value(raw).ok()?;
            if rec.anthropic.is_some() || rec.openai.is_some() {
                return None;
            }
            let base = clean(rec.base_url.clone())?;
            let host = host_of(&base);
            if !is_lan(&host) {
                return None;
            }
            let protocol = clean(rec.protocol.clone()).unwrap_or_else(|| "anthropic".into());
            Some((name, host, protocol, rec))
        })
        .collect();
    let mut out = Vec::new();
    for (twin, host, _, twin_rec) in flats.iter().filter(|f| f.2 == "openai") {
        let mut keeps = flats.iter().filter(|f| f.1 == *host && f.2 == "anthropic");
        let keep = keeps
            .clone()
            .find(|f| twin.starts_with(&format!("{}-", f.0)))
            .or_else(|| keeps.next());
        let Some((keep, _, _, keep_rec)) = keep else {
            continue;
        };
        let base = clean(twin_rec.base_url.clone()).unwrap_or_default();
        let prefix = format!("model_routing.providers.{keep}");
        let mut set = vec![format!("fno config set {prefix}.openai.base_url={base}")];
        let mut toml = format!("[model_routing.providers.{keep}.openai]\nbase_url = \"{base}\"\n");
        if clean(keep_rec.api_key_env.clone()).is_none() {
            if let Some(env) = clean(twin_rec.api_key_env.clone()) {
                set.push(format!("fno config set {prefix}.api_key_env={env}"));
                toml.push_str(&format!(
                    "\n[model_routing.providers.{keep}]\napi_key_env = \"{env}\"\n"
                ));
            }
        }
        out.push(Fold {
            keep: keep.clone(),
            twin: twin.clone(),
            folded_toml: toml,
            set,
            unset: format!("fno config unset model_routing.providers.{twin}"),
        });
    }
    out
}

/// The `--local` door: print the report, exit 0.
pub fn run(config: &Value, json_out: bool, out: &mut String) -> i32 {
    report(config, json_out, &curl_probe, out)
}

fn report(config: &Value, json_out: bool, prober: Prober, out: &mut String) -> i32 {
    let rows: Vec<Row> = servers_from_config(config)
        .iter()
        .map(|s| check(s, prober))
        .collect();
    let twins = legacy_twins(config);
    if json_out {
        out.push_str(&json!({ "servers": rows, "legacy_twins": twins }).to_string());
        out.push('\n');
        return 0;
    }
    if rows.is_empty() && twins.is_empty() {
        out.push_str("no local inference server declared under model_routing.providers\n");
    }
    for row in &rows {
        let name = &row.name;
        if row.reachable {
            out.push_str(&format!(
                "{name}: reachable; protocols {:?}; auth {}; concurrency {}\n",
                row.protocols, row.auth, row.concurrency.verdict
            ));
            if row.load.as_ref().is_some_and(|l| l.full) {
                out.push_str(&format!("{name}: full (requests waiting)\n"));
            }
            for p in row.window.iter().flat_map(|w| &w.problems) {
                out.push_str(&format!("{name}: window: {p}\n"));
            }
        } else {
            out.push_str(&format!("{name}: reachable: false\n"));
            if let Some(life) = &row.lifecycle {
                if let Some(start) = &life.start {
                    out.push_str(&format!(
                        "{name}: declared lifecycle.start (run it on {}): {start}\n",
                        life.host.as_deref().unwrap_or("the server host")
                    ));
                }
            }
        }
    }
    for f in &twins {
        out.push_str(&format!(
            "{}: legacy twin of {}: same host, other protocol. Fold it:\n{}",
            f.twin, f.keep, f.folded_toml
        ));
        for line in f.set.iter().chain([&f.unset]) {
            out.push_str(&format!("  {line}\n"));
        }
    }
    0
}

/// The real prober: a 3 s curl. The key rides a 0600 curl config file, never
/// argv, and the file is removed before this returns.
pub(crate) fn curl_probe(req: &Request) -> Response {
    let mut cmd = std::process::Command::new("curl");
    cmd.args(["-s", "-m", &PROBE_SECS.to_string(), "-w", "\n%{http_code}"]);
    let key_file = req.key.as_deref().and_then(write_key_config);
    if let Some(path) = &key_file {
        cmd.arg("-K").arg(path);
    }
    if let Some(body) = &req.post_body {
        cmd.args([
            "-X",
            "POST",
            "-H",
            "content-type: application/json",
            "-d",
            body,
        ]);
    }
    cmd.arg(&req.url);
    let out = crate::process_admission::output_bounded(&mut cmd, PROBE_SECS + 2);
    if let Some(path) = key_file {
        drop(std::fs::remove_file(path));
    }
    let Ok(out) = out else {
        return Response {
            status: 0,
            body: String::new(),
        };
    };
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", "0"));
    Response {
        status: code.trim().parse().unwrap_or(0),
        body: body.to_string(),
    }
}

fn write_key_config(key: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    if key.contains(['"', '\n', '\\']) {
        return None;
    }
    let path = std::env::temp_dir().join(format!(
        "fno-doctor-local-{}-{}.curl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    writeln!(file, "header = \"Authorization: Bearer {key}\"").ok()?;
    writeln!(file, "header = \"x-api-key: {key}\"").ok()?;
    writeln!(file, "header = \"anthropic-version: 2023-06-01\"").ok()?;
    Some(path)
}

#[cfg(test)]
#[path = "local_inference_tests.rs"]
mod tests;
