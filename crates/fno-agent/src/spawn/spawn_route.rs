//! The `--route` and `--role` arms of a Rust-run spawn: build a routed claude
//! spawn's route env and `--settings` file from the one Rust owner of each
//! fact (`provider_route`, `route_gather`, `route_settings`, `spawn_role`).
//! The refusal lines copy `cmd_spawn`'s byte for byte. The pane spine
//! resolves its own route (`pane_spawn::claude`) and reads the declared
//! mode through [`declared_permission_mode`].

use crate::harness::{AsHarness, Harness};
use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::claude_ask::py_repr;
use crate::provider_route::{claude_route, ClaudeRoute, RouteCtx};

/// The env key that binds a route env to the vendor that produced it.
pub const ROUTE_PROVIDER_ENV: &str = crate::codex_route::ROUTE_PROVIDER_ENV;

/// A resolved route, ready to hand to the claude thread lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub env: BTreeMap<String, String>,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub settings: String,
    /// The mode the routed server declares for claude workers. It applies
    /// only when the spawn names none.
    pub permission_mode: Option<String>,
    /// A codex route's `-c` tokens and key env; `env` then holds only the
    /// provider stamp, so no settings file or `--print` line carries the key.
    pub codex: Option<crate::codex_route::CodexRoute>,
}

/// How a spawn's `--route` proceeds on the Rust arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteSeam {
    /// No route on the spawn: the primary model.
    None,
    /// A refusal line; the spawn exits 2 before the gate.
    Refuse(String),
    Routed(Route),
}

/// Port of `model_routing._parse_target`: `provider/model` or legacy
/// `provider,model`. A comma wins as the separator; otherwise the first slash
/// splits, keeping a namespaced model id whole. Provider lowercases.
pub fn parse_target(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    let (provider, model) = if raw.contains(',') {
        let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
        if parts.len() != 2 {
            return None;
        }
        (parts[0], parts[1])
    } else {
        let (p, m) = raw.split_once('/')?;
        (p.trim(), m.trim())
    };
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    if provider.chars().any(char::is_whitespace) || model.chars().any(char::is_whitespace) {
        return None;
    }
    Some((provider.to_lowercase(), model.to_string()))
}

/// The shared reason a target resolves to nothing: the pane arm and the
/// thread seam name the same gap in the same words (cli.py:1702 is the
/// Python door's twin).
pub(crate) const ROUTE_KEYLESS: &str = "provider unknown, non-anthropic, or keyless";

pub(crate) fn refused(route: &str, reason: &str) -> String {
    format!(
        "--route {} refused ({reason}); no worker launched, node stays dispatchable.",
        py_repr(route)
    )
}

/// The verdict for one spawn. `substrate` is the public name (`thread`,
/// `headless`, `cloud`); `env_get` reads the key env the route builder needs.
/// It must run before the account seam scrubs the credential vars, because
/// a vendor's key can live in one of them (`ANTHROPIC_AUTH_TOKEN` as an
/// `api_key_env`).
pub fn route_seam(
    route: Option<&str>,
    harness: &str,
    substrate: &str,
    cwd: &Path,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> RouteSeam {
    // A blank route is no route, so `--route ''` turns a config default off.
    let Some(route) = route.filter(|r| !r.trim().is_empty()) else {
        return RouteSeam::None;
    };
    if harness.as_harness() == Harness::Codex {
        return codex_seam(route, substrate, cwd);
    }
    if harness.as_harness() != Harness::Claude {
        let advice = match harness.as_harness() {
            Harness::Opencode => "pass --route '' to start without a route",
            _ => "pass that harness's own model id via --model instead, or --route '' to start without one",
        };
        return RouteSeam::Refuse(format!(
            "--route {route} requires the claude harness; got harness {} substrate {}. \
             A non-claude harness resolves its provider from its own config: {advice}.",
            py_repr(harness),
            py_repr(substrate)
        ));
    }
    // The cloud lane launches remotely and carries no route env; the Python
    // lane dropped the route there without a word, which mis-bills.
    if substrate == "cloud" {
        return RouteSeam::Refuse(refused(route, "the cloud lane carries no route"));
    }
    match resolve_target(route, cwd, env_get) {
        Err(line) => RouteSeam::Refuse(line),
        Ok(target) => settled(&|reason| refused(route, reason), target, cwd, None),
    }
}

/// The codex `--route` door. Only the headless lane carries it: a codex
/// thread runs on the one shared app-server, which takes no per-thread
/// provider tokens.
fn codex_seam(route: &str, substrate: &str, cwd: &Path) -> RouteSeam {
    if substrate != "headless" {
        let reason = format!(
            "codex carries a route on the headless lane only; got substrate {}. Pass --as headless, or --route '' to start without a route",
            py_repr(substrate)
        );
        return RouteSeam::Refuse(refused(route, &reason));
    }
    let (_, provider, model, effort) = match target_identity(route, cwd) {
        Ok(identity) => identity,
        Err(RefusalLine(line)) => return RouteSeam::Refuse(line),
    };
    match crate::codex_route::resolve_codex_route(cwd, &provider, model.trim()) {
        Err(e) => RouteSeam::Refuse(refused(route, e.message())),
        Ok(codex) => RouteSeam::Routed(Route {
            env: BTreeMap::from([(ROUTE_PROVIDER_ENV.to_string(), provider.clone())]),
            provider,
            model: codex.model.clone(),
            effort,
            settings: String::new(),
            permission_mode: None,
            codex: Some(codex),
        }),
    }
}

/// A route target resolved to its env, stamped with its provider: what the
/// thread seam, the pane arm and the role table all launch on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub env: BTreeMap<String, String>,
}

/// One declared lane row matched by name, the lookup [`resolve_target`] and
/// [`route_vendor`] share; `None` when no row carries the name.
pub(crate) fn lane_row(route: &str, cwd: &Path) -> Option<Value> {
    let row = crate::route_gather::run_mode(
        &json!({"mode": "lane", "match": "name", "name": route}),
        cwd,
    );
    (row.get("found").and_then(Value::as_bool) == Some(true)).then_some(row)
}

/// The vendor a `--route` names, without resolving its env: the pair form's
/// provider, else a declared lane's vendor half. The gate's cheap half of
/// [`resolve_target`] - no credential reads, no refusal lines.
pub fn route_vendor(route: &str, cwd: &Path) -> Option<String> {
    if let Some((provider, _model)) = parse_target(route) {
        return Some(provider);
    }
    let row = lane_row(route, cwd)?;
    let vendor = row
        .get("vendor")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    (!vendor.is_empty()).then_some(vendor)
}

/// A spawn refusal line, in the door's own words.
struct RefusalLine(String);

/// A `--route` value's identity: the pair form, else a declared lane. Answers
/// (provider as written, provider lowercased, model, effort).
fn target_identity(
    route: &str,
    cwd: &Path,
) -> Result<(String, String, String, Option<String>), RefusalLine> {
    let (provider, model, effort) = match parse_target(route) {
        Some((p, m)) => (p, m, None),
        None => {
            let Some(row) = lane_row(route, cwd) else {
                let bare = route.trim().to_ascii_lowercase();
                let hint = if crate::model_env_scrub::TIER_ALIASES.contains(&bare.as_str()) {
                    format!("; a bare model alias needs its provider: --route anthropic,{bare}")
                } else {
                    String::new()
                };
                return Err(RefusalLine(format!(
                    "--route takes 'provider,model' or a declared lane name; got {}{hint}",
                    py_repr(route)
                )));
            };
            let field = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            if field("vendor").is_empty() {
                return Err(RefusalLine(format!(
                    "--route {} names a lane that declares no route; no worker launched, \
                     node stays dispatchable.",
                    py_repr(route)
                )));
            }
            let effort = Some(field("effort")).filter(|e| !e.is_empty());
            (field("vendor"), field("model"), effort)
        }
    };
    // resolve_explicit_route: a blank provider or model resolves nothing.
    let pname = provider.trim().to_lowercase();
    if pname.is_empty() || model.trim().is_empty() {
        return Err(RefusalLine(refused(route, ROUTE_KEYLESS)));
    }
    Ok((provider, pname, model, effort))
}

/// Resolve a `--route` value (`provider,model` or a declared lane name) to
/// its env. `Err` is the refusal line, `cmd_spawn`'s words.
pub fn resolve_target(
    route: &str,
    cwd: &Path,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Target, String> {
    let (provider, pname, model, effort) = target_identity(route, cwd).map_err(|r| r.0)?;
    let ctx = RouteCtx::Peer(pname.clone());
    let mut env = match claude_route(cwd, &pname, model.trim(), &ctx, env_get) {
        ClaudeRoute::Routed { env, .. } => env,
        ClaudeRoute::Skipped { notices } | ClaudeRoute::Refused { notices } => {
            let reason = if notices.is_empty() {
                ROUTE_KEYLESS.to_string()
            } else {
                notices.join("; ")
            };
            return Err(refused(route, &reason));
        }
    };
    // bind_route_provider: the stamp rides the route env.
    env.insert(ROUTE_PROVIDER_ENV.to_string(), provider.clone());
    Ok(Target {
        provider,
        model,
        effort,
        env,
    })
}

/// The mode a routed server declares for claude workers
/// (`harness.claude.permission_mode`), the one read the thread, headless and
/// pane lanes share.
pub(crate) fn declared_permission_mode(cwd: &Path, provider: &str) -> Option<String> {
    crate::provider_route::provider_record(cwd, &provider.to_lowercase())
        .as_ref()
        .and_then(crate::provider_route::claude_permission_mode)
}

/// Write the route's `--settings` file and hand the lane its route. A write
/// failure refuses in the caller's own line, `refuse(reason)`.
fn settled(
    refuse: &dyn Fn(&str) -> String,
    target: Target,
    cwd: &Path,
    role: Option<&str>,
) -> RouteSeam {
    let route_env: Map<String, Value> = target
        .env
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    let settings = match crate::route_settings::write_composed(
        &route_env,
        &Map::new(),
        None,
        None,
        None,
        cwd,
        None,
        role,
    ) {
        Ok(Some(path)) => path,
        Ok(None) => return RouteSeam::Refuse(refuse("the route wrote no settings file")),
        Err(e) => return RouteSeam::Refuse(refuse(&e)),
    };
    let permission_mode = declared_permission_mode(cwd, &target.provider);
    RouteSeam::Routed(Route {
        env: target.env,
        provider: target.provider,
        model: target.model,
        effort: target.effort,
        settings,
        permission_mode,
        codex: None,
    })
}

/// A role's route under the config's routing block, or `None` for the
/// primary model. Its notices print here, the lines the Python lane's
/// notice sink wrote; `Err` is a blocked or incomplete business role.
pub fn role_target(
    role: &str,
    cwd: &Path,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Target>, String> {
    let block = crate::spawn_role::RoutingBlock::read(cwd);
    let mut notices = Vec::new();
    let resolved = crate::spawn_role::resolve(role, &block, cwd, env_get, &mut notices);
    for note in &notices {
        eprintln!("{note}");
    }
    let target = match resolved {
        Ok(Some(target)) => target,
        other => return other,
    };
    let now = crate::spawn::peak::now_epoch();
    let Some(held) = crate::spawn::peak::held(cwd, &target.provider, now) else {
        return Ok(Some(target));
    };
    let ask = serde_json::json!({
        "rung_base": format!("agents.profiles.{role}"),
        "work_command": role,
        "now_epoch": now,
    });
    if crate::spawn_compose::free_lane(cwd, ask).is_some() {
        eprintln!(
            "model-routing: provider {} is at peak hours until {}; role '{role}' runs on the \
             primary model",
            held.vendor, held.off_peak
        );
        return Ok(None);
    }
    eprintln!("model-routing: {}", held.warning());
    Ok(Some(target))
}

/// The `--role` verdict for a spawn with no `--route` (an explicit route wins
/// over a role). Only claude resolves a role route: another harness takes its
/// model from its own config, and its role routes nothing, as before. A role
/// that resolves no route answers `None`, the primary model.
pub fn role_seam(
    role: Option<&str>,
    harness: &str,
    cwd: &Path,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> RouteSeam {
    let Some(role) = role.filter(|_| harness.as_harness() == Harness::Claude) else {
        return RouteSeam::None;
    };
    match role_target(role, cwd, env_get) {
        Err(line) => RouteSeam::Refuse(line),
        Ok(None) => RouteSeam::None,
        Ok(Some(target)) => settled(
            &|reason| {
                format!(
                    "--role {} refused ({reason}); no worker launched, node stays dispatchable.",
                    py_repr(role)
                )
            },
            target,
            cwd,
            Some(role),
        ),
    }
}

#[cfg(test)]
#[path = "spawn_route_tests.rs"]
mod tests;
