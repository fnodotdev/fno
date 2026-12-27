//! A declared local inference server's health and queue, read once before a
//! lane walk admits a spawn there. A server that is down or has requests
//! waiting is skipped for this walk. A load read that fails never skips: the
//! walk falls back to the lane cap alone and the notice names why.

use super::provider_route::{is_vendor_preset, provider_record, ProbePaths};
use crate::bounded_cmd::OutputBounded;
use serde_json::{json, Map, Value};
use std::path::Path;

const PROBE_SECS: u64 = 1;

pub(crate) enum Reply {
    Body(u16, String),
    Refused,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServerState {
    Down { start: Option<String> },
    Full { waiting: f64 },
    LoadUnread { reason: String },
}

impl ServerState {
    fn to_json(&self) -> Value {
        match self {
            ServerState::Down { start } => json!({"state": "down", "start": start}),
            ServerState::Full { waiting } => json!({"state": "full", "waiting": waiting}),
            ServerState::LoadUnread { reason } => json!({"state": "load_unread", "reason": reason}),
        }
    }
}

/// What the lane walk does with one server's recorded state.
pub(crate) enum Verdict {
    Skip(String),
    Note(String),
    Clear,
}

#[derive(serde::Deserialize, Default)]
struct StateRow {
    #[serde(default)]
    state: String,
    #[serde(default)]
    start: Option<String>,
    #[serde(default)]
    waiting: f64,
    #[serde(default)]
    reason: String,
}

pub(crate) fn walk_verdict(state: &Value, label: &str, server: &str) -> Verdict {
    let row: StateRow = serde_json::from_value(state.clone()).unwrap_or_default();
    match row.state.as_str() {
        "down" => {
            let start = row
                .start
                .map(|s| format!("; start it: {s}"))
                .unwrap_or_default();
            Verdict::Skip(format!("slot skip {label} server {server} is down{start}"))
        }
        "full" => Verdict::Skip(format!(
            "slot skip {label} server {server} is full ({} requests waiting)",
            row.waiting
        )),
        "load_unread" => Verdict::Note(format!(
            "slot note {label} server {server} load unread ({}); proceeding on the lane cap alone",
            row.reason
        )),
        _ => Verdict::Clear,
    }
}

pub(crate) fn curl_reply(url: &str) -> Reply {
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-s",
        "-m",
        &PROBE_SECS.to_string(),
        "-w",
        "\n%{http_code}",
        url,
    ]);
    let Ok(out) = cmd.output_bounded(PROBE_SECS + 2) else {
        return Reply::TimedOut;
    };
    match out.status.code() {
        Some(0) => {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let (body, code) = text.rsplit_once('\n').unwrap_or(("", "0"));
            Reply::Body(code.trim().parse().unwrap_or(0), body.to_string())
        }
        Some(28) => Reply::TimedOut,
        _ => Reply::Refused,
    }
}

/// `None` reads as up. A server that declares no health path is probed at its
/// origin: any answer reads as up, a refusal or a timeout reads as down.
pub(crate) fn state_of(
    origin: &str,
    paths: &ProbePaths,
    start: Option<&str>,
    get: &dyn Fn(&str) -> Reply,
) -> Option<ServerState> {
    let url = |path: &str| format!("{origin}{path}");
    let down = match (
        paths.health.as_deref(),
        get(&url(paths.health.as_deref().unwrap_or(""))),
    ) {
        (Some(_), Reply::Body(status, _)) => status >= 500,
        (None, Reply::Body(..)) => false,
        (_, Reply::Refused | Reply::TimedOut) => true,
    };
    if down {
        return Some(ServerState::Down {
            start: start.map(str::to_string),
        });
    }
    let path = paths.metrics.as_deref()?;
    match get(&url(path)) {
        Reply::Body(200, body) => {
            let load = fno_proto::server_load::parse_load(&body);
            load.full.then(|| ServerState::Full {
                waiting: load.waiting.unwrap_or_default(),
            })
        }
        Reply::Body(status, _) => Some(ServerState::LoadUnread {
            reason: format!("metrics endpoint answered {status}"),
        }),
        Reply::Refused => Some(ServerState::LoadUnread {
            reason: "metrics endpoint refused the connection".to_string(),
        }),
        Reply::TimedOut => Some(ServerState::LoadUnread {
            reason: format!("metrics endpoint timed out after {PROBE_SECS}s"),
        }),
    }
}

fn origin_of(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    base.strip_suffix("/v1").unwrap_or(base).to_string()
}

/// Why the eval gate must not launch a worker on this route, when the
/// route's declared server is down: the probe refused a connection or ran
/// out its second. The lane walk's skip rule holds: a hosted vendor preset
/// with no declared probe paths is never probed, and a route with no
/// record or no endpoint answers `None`, so the gate proceeds exactly as
/// before.
pub(crate) fn route_block_reason(cwd: &Path, route: &str) -> Option<String> {
    let name = route.split([',', '/']).next()?.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    let record = provider_record(cwd, &name)?;
    let paths = &record.decl.endpoints;
    if paths.health.is_none() && paths.metrics.is_none() && is_vendor_preset(&name) {
        return None;
    }
    let endpoint = record
        .endpoint_for("anthropic")
        .or_else(|| record.endpoint_for("openai"))?;
    let origin = origin_of(&endpoint.base_url);
    match state_of(
        &origin,
        paths,
        record.decl.lifecycle.start.as_deref(),
        &curl_reply,
    ) {
        Some(ServerState::Down { start }) => Some(match start {
            Some(s) => format!("server {origin} is down; start it: {s}"),
            None => format!("server {origin} refused or timed out after {PROBE_SECS}s"),
        }),
        _ => None,
    }
}

/// The `server_states` payload map: one entry per named provider that is a
/// declared server and is not up and clear. A hosted vendor preset with no
/// probe paths is never probed.
pub(crate) fn server_states<'a>(
    cwd: &Path,
    providers: impl Iterator<Item = &'a str>,
    get: &dyn Fn(&str) -> Reply,
) -> Map<String, Value> {
    let mut out = Map::new();
    for name in providers {
        let Some(record) = provider_record(cwd, name) else {
            continue;
        };
        let paths = &record.decl.endpoints;
        if paths.health.is_none() && paths.metrics.is_none() && is_vendor_preset(name) {
            continue;
        }
        let Some(endpoint) = record
            .endpoint_for("anthropic")
            .or_else(|| record.endpoint_for("openai"))
        else {
            continue;
        };
        let state = state_of(
            &origin_of(&endpoint.base_url),
            paths,
            record.decl.lifecycle.start.as_deref(),
            get,
        );
        if let Some(state) = state {
            out.insert(name.to_string(), state.to_json());
        }
    }
    out
}

#[cfg(test)]
#[path = "server_probe_tests.rs"]
mod tests;
