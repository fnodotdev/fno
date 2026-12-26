//! One effective-readiness snapshot for target and team admission.
//!
//! The four legs are deliberately separate. A healthy machine does not prove
//! that the lifecycle invokes the loop, and a lifecycle hook does not prove
//! that the provider can carry the native goal. Callers take one snapshot and
//! refuse on an unreadable leg instead of re-reading each concern independently.

use crate::harness::{AsHarness, Harness};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegState {
    Ready,
    Blocked,
    Unreadable,
}

impl LegState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessLeg {
    pub state: LegState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ReadinessLeg {
    pub fn ready() -> Self {
        Self {
            state: LegState::Ready,
            reason: None,
        }
    }

    pub fn blocked(reason: impl Into<String>) -> Self {
        Self {
            state: LegState::Blocked,
            reason: Some(reason.into()),
        }
    }

    pub fn unreadable(reason: impl Into<String>) -> Self {
        Self {
            state: LegState::Unreadable,
            reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveLoopReadiness {
    pub machine: ReadinessLeg,
    pub lifecycle: ReadinessLeg,
    pub stop: ReadinessLeg,
    pub provider_goal: ReadinessLeg,
    pub continuation_owner: String,
}

impl EffectiveLoopReadiness {
    pub fn ready(&self) -> bool {
        !self.continuation_owner.trim().is_empty()
            && self.machine.state.is_ready()
            && self.lifecycle.state.is_ready()
            && self.stop.state.is_ready()
            && self.provider_goal.state.is_ready()
    }

    pub fn first_refusal(&self) -> Option<String> {
        if self.continuation_owner.trim().is_empty() {
            return Some("continuation owner is unreadable".to_string());
        }
        [
            ("machine", &self.machine),
            ("lifecycle", &self.lifecycle),
            ("Stop", &self.stop),
            ("provider-goal", &self.provider_goal),
        ]
        .into_iter()
        .find(|(_, leg)| !leg.state.is_ready())
        .map(|(name, leg)| {
            format!(
                "{name} readiness is {:?}: {}",
                leg.state,
                leg.reason.as_deref().unwrap_or("no reason was readable")
            )
        })
    }

    /// JSON consumed by the Python admission seam. The four legs remain
    /// objects so an unreadable reason cannot be confused with a negative
    /// boolean.
    pub fn to_json(&self) -> Value {
        json!({
            "ready": self.ready(),
            "legs": {
                "machine": leg_json(&self.machine),
                "lifecycle": leg_json(&self.lifecycle),
                "stop": leg_json(&self.stop),
                "provider_goal": leg_json(&self.provider_goal),
            },
            "continuation_owner": self.continuation_owner,
            "refusal": self.first_refusal(),
        })
    }
}

pub fn measure(
    machine: ReadinessLeg,
    lifecycle: ReadinessLeg,
    stop: ReadinessLeg,
    provider_goal: ReadinessLeg,
    continuation_owner: impl Into<String>,
) -> EffectiveLoopReadiness {
    EffectiveLoopReadiness {
        machine,
        lifecycle,
        stop,
        provider_goal,
        continuation_owner: continuation_owner.into(),
    }
}

pub fn admit(readiness: EffectiveLoopReadiness) -> Result<EffectiveLoopReadiness, String> {
    match readiness.first_refusal() {
        Some(reason) => Err(reason),
        None => Ok(readiness),
    }
}

/// The pre-launch snapshot: the spawn door runs before the worker's session
/// exists, so the stop leg reads ready with a reason naming the worker's own
/// Stop hook. Shared by `loop readiness --pre-launch` and the target-family
/// gate's native arm, which must refuse a looping dispatch on exactly the
/// legs the readiness command refuses on.
fn pre_launch_snapshot(harness: &str, command: &str, owner: String) -> EffectiveLoopReadiness {
    let stop = ReadinessLeg {
        state: LegState::Ready,
        reason: Some("pre-launch: the worker's Stop hook checks this leg".to_string()),
    };
    measure(
        machine_leg(harness),
        lifecycle_leg(harness, command),
        stop,
        provider_goal_leg(harness),
        owner,
    )
}

/// The pre-launch verdict for a native loop: `Some(refusal)` refuses the
/// dispatch, `None` admits it.
pub fn pre_launch_refusal(harness: &str, command: &str) -> Option<String> {
    pre_launch_snapshot(harness, command, continuation_owner("", "pre-launch")).first_refusal()
}

fn leg_json(leg: &ReadinessLeg) -> Value {
    json!({
        "state": leg.state,
        "reason": leg.reason,
    })
}

const READINESS_EVENT_TYPES: &[&str] = &["context_snapshot", "stop_decision"];
const CODEX_PLUGIN_ID: &str = "fno@fno";
// An install made before the marketplace rename still loads fno.
const CODEX_LEGACY_PLUGIN_ID: &str = "fno@footnote";
const CODEX_PLUGIN_REPAIR: &str = "fno config plugin install codex";
const CODEX_PLUGIN_LIST_TIMEOUT: Duration = Duration::from_secs(10);

fn codex_machine_leg_from_plugin_list(raw: &str) -> ReadinessLeg {
    let value: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(error) => return ReadinessLeg::unreadable(format!("codex plugin list JSON: {error}")),
    };
    let Some(installed) = value.get("installed").and_then(Value::as_array) else {
        return ReadinessLeg::unreadable("codex plugin list has no installed array");
    };
    let plugin = [CODEX_PLUGIN_ID, CODEX_LEGACY_PLUGIN_ID]
        .iter()
        .find_map(|id| {
            installed
                .iter()
                .find(|row| row.get("pluginId").and_then(Value::as_str) == Some(*id))
        });
    let Some(plugin) = plugin else {
        return ReadinessLeg::blocked(format!(
            "plugin-missing: {CODEX_PLUGIN_ID} is not enabled; run `{CODEX_PLUGIN_REPAIR}`"
        ));
    };
    let (Some(is_installed), Some(enabled)) = (
        plugin.get("installed").and_then(Value::as_bool),
        plugin.get("enabled").and_then(Value::as_bool),
    ) else {
        return ReadinessLeg::unreadable(format!(
            "codex plugin list has unreadable installed/enabled state for {CODEX_PLUGIN_ID}"
        ));
    };
    if is_installed && enabled {
        ReadinessLeg::ready()
    } else {
        ReadinessLeg::blocked(format!(
            "plugin-missing: {CODEX_PLUGIN_ID} is not enabled; run `{CODEX_PLUGIN_REPAIR}`"
        ))
    }
}

fn codex_machine_leg() -> ReadinessLeg {
    let Some(binary) = crate::codex_daemon_readiness::codex_cli_path() else {
        return ReadinessLeg::unreadable("codex CLI is not available for plugin readiness");
    };
    let primary = codex_marketplace_leg(&binary, "fno");
    if primary.state.is_ready() {
        return primary;
    }
    let legacy = codex_marketplace_leg(&binary, "footnote");
    if legacy.state.is_ready() {
        legacy
    } else if primary.state == LegState::Unreadable {
        primary
    } else {
        legacy
    }
}

fn codex_marketplace_leg(binary: &Path, marketplace: &str) -> ReadinessLeg {
    let mut child = match Command::new(binary)
        .args(["plugin", "list", "--json", "-m", marketplace])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return ReadinessLeg::unreadable(format!("codex plugin list failed: {error}"))
        }
    };
    let deadline = Instant::now() + CODEX_PLUGIN_LIST_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return ReadinessLeg::unreadable(format!(
                    "codex plugin list timed out after {}s",
                    CODEX_PLUGIN_LIST_TIMEOUT.as_secs()
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return ReadinessLeg::unreadable(format!("codex plugin list wait failed: {error}"));
            }
        }
    }
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => {
            return ReadinessLeg::unreadable(format!(
                "codex plugin list output unreadable: {error}"
            ))
        }
    };
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return ReadinessLeg::unreadable(format!(
            "codex plugin list exited {}: {}",
            output.status,
            detail.trim()
        ));
    }
    codex_machine_leg_from_plugin_list(&String::from_utf8_lossy(&output.stdout))
}

fn machine_leg(harness: &str) -> ReadinessLeg {
    if harness.as_harness() == Harness::Codex {
        codex_machine_leg()
    } else {
        ReadinessLeg::ready()
    }
}

/// `lineage` holds the ids the registry row holding `session` records as its
/// predecessors. A restart mints a new id with no snapshot of its own, so the
/// row's recorded prior id stands for it. A manifest or cwd match is no
/// lineage: only the row's own `predecessor_session_ids` count.
fn stop_leg_from_events(
    events: &str,
    harness: &str,
    session: &str,
    lineage: &[String],
) -> ReadinessLeg {
    if session.trim().is_empty() {
        return ReadinessLeg::unreadable("exact harness session id is unavailable");
    }
    let mut latest_snapshot: Option<(usize, Value)> = None;
    let mut rows = Vec::new();
    for line in events.lines().filter(|line| !line.trim().is_empty()) {
        let event: Value = match serde_json::from_str(line) {
            Ok(event) => event,
            Err(error) => {
                return ReadinessLeg::unreadable(format!("readiness event JSON: {error}"))
            }
        };
        if !event.is_object() {
            return ReadinessLeg::unreadable("readiness event row is not an object");
        }
        let index = rows.len();
        if event.get("type").and_then(Value::as_str) == Some("context_snapshot")
            && event.pointer("/data/harness").and_then(Value::as_str) == Some(harness)
            && event
                .pointer("/data/session_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == session || lineage.iter().any(|p| p == id))
        {
            latest_snapshot = Some((index, event.clone()));
        }
        rows.push(event);
    }
    let Some((snapshot_index, snapshot)) = latest_snapshot else {
        return ReadinessLeg::blocked(format!(
            "session-hook-unobserved: no context snapshot for exact session {session}"
        ));
    };
    let data = snapshot.get("data").unwrap_or(&Value::Null);
    // The stop that proves the refresh carries the id the snapshot named.
    let proof_session = data
        .pointer("/session_id")
        .and_then(Value::as_str)
        .unwrap_or(session)
        .to_string();
    let entry_state = data
        .get("entry_state")
        .and_then(Value::as_str)
        .unwrap_or("");
    let complete = data.get("measurement_complete").and_then(Value::as_bool) == Some(true);
    // A slow startup producer times out and lands in measurement_errors: the
    // snapshot is then a MEASURED partial, not an unobserved hook. Blocking
    // team admission on it starved a fresh successor for its whole session life.
    let errors: Vec<&str> = data
        .get("measurement_errors")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // A slow startup producer times out and lands in measurement_errors: the
    // snapshot is then a MEASURED partial, not an unobserved hook. Blocking
    // team admission on it starved a fresh successor for its whole session life.
    // The producer's structured `measurement_timeouts` count is the contract;
    // the substring fallback reads journals written before the field existed.
    let all_timeouts = !errors.is_empty()
        && match data.get("measurement_timeouts").and_then(Value::as_u64) {
            Some(timeouts) => timeouts as usize == errors.len(),
            None => errors.iter().all(|e| e.contains("timed out after")),
        };
    let measured_partial = !complete && all_timeouts;
    if (!complete && !measured_partial)
        || !matches!(entry_state, "startup" | "resume" | "clear" | "post_compact")
    {
        return ReadinessLeg::blocked(format!(
            "session-hook-unobserved: newest context snapshot for {session} is incomplete or has no lifecycle marker"
        ));
    }
    let correlated_stop = rows.iter().skip(snapshot_index + 1).any(|event| {
        event.get("type").and_then(Value::as_str) == Some("stop_decision")
            && event.pointer("/data/session_id").and_then(Value::as_str)
                == Some(proof_session.as_str())
            && event
                .pointer("/data/correlation_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with(&format!("stop:{proof_session}:")))
    });
    if correlated_stop {
        ReadinessLeg::ready()
    } else {
        ReadinessLeg::blocked(format!(
            "session-refresh-unverified: End this turn, then run `fno agent hq init` again. No correlated Stop fire after the newest context snapshot for {session}"
        ))
    }
}

/// The ambient session marker for `harness`. A caller passing `--session`
/// explicitly never reaches this; it is the bare-env-var fallback an
/// unwrapped Stop hook or a direct `loop readiness` call relies on. The
/// claude arm previously read only `CLAUDE_SESSION_ID`, the legacy name,
/// and never the canonical `CLAUDE_CODE_SESSION_ID` a live Claude Code
/// session actually exports: a background job with no `--session` resolved
/// to an empty session and failed the stop leg under its own id. Literal
/// per-harness `env::var` calls, not a table walk, so
/// `scripts/ci/check_env_registry.py` keeps seeing each name's read site
/// (it does not follow a name through a loop-bound variable).
fn ambient_session_marker(harness: &str) -> Option<String> {
    match harness {
        "codex" => std::env::var("CODEX_THREAD_ID").ok(),
        "claude" => std::env::var("CLAUDE_CODE_SESSION_ID")
            .ok()
            .or_else(|| std::env::var("CLAUDE_SESSION_ID").ok()),
        "gemini" => std::env::var("GEMINI_SESSION_ID").ok(),
        _ => None,
    }
    .filter(|v| !v.trim().is_empty())
}

/// The project directory the session's own registry row names, read by
/// `(harness, harness_session_id)`. `None` when no row holds this exact
/// session or the registry is unreadable.
fn registry_cwd(harness: &str, session: &str) -> Option<PathBuf> {
    let home = crate::paths::AgentsHome::from_env_opt()?;
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    registry
        .entries
        .iter()
        .find(|e| {
            e.harness.as_deref() == Some(harness)
                && e.harness_session_id.as_deref() == Some(session)
        })
        .map(|e| PathBuf::from(e.cwd.as_str()))
}

fn stop_leg(harness: &str, session: &str, cwd: &Path) -> ReadinessLeg {
    if session.trim().is_empty() {
        return ReadinessLeg::unreadable("exact harness session id is unavailable");
    }
    let primary = stop_leg_at(harness, session, cwd);
    if primary.state == LegState::Ready {
        return primary;
    }
    // A cross-project role (an L0 lead scope spans projects) can run `fno
    // agent hq init` from any directory, so the invocation cwd is not
    // necessarily where the SessionStart hook wrote this exact session's
    // context_snapshot. The invocation cwd is tried first - and returned
    // as-is on success - so an ordinary same-project call never pays for,
    // or is steered by, a registry row whose `cwd` field was never meant to
    // answer this question. Only a failed primary read falls back to the
    // project the session's own registry row names.
    let registry_cwd = match registry_cwd(harness, session) {
        Some(found) if found.as_path() != cwd => found,
        _ => return primary,
    };
    let secondary = stop_leg_at(harness, session, &registry_cwd);
    if secondary.state == LegState::Ready {
        return secondary;
    }
    // Both reads failed: name both folders so a human sees where it
    // looked, not only the directory the command happened to run from.
    let reason = primary.reason.unwrap_or_default();
    ReadinessLeg::blocked(format!(
        "{reason} (also checked {})",
        registry_cwd.display()
    ))
}

fn stop_leg_at(harness: &str, session: &str, cwd: &Path) -> ReadinessLeg {
    let path = crate::paths::events_path(cwd);
    let query = crate::event_store::EventQuery::of_types(READINESS_EVENT_TYPES);
    let events = match crate::event_store::journal_text_checked(&path, &query) {
        Ok(events) => events,
        Err(error) => {
            return ReadinessLeg::unreadable(format!("session hook journal unreadable: {error}"))
        }
    };
    let lineage = predecessor_ids(harness, session);
    stop_leg_from_events(&events, harness, session, &lineage)
}

/// The predecessor ids the registry row holding this session records. Empty
/// when no row holds it or the registry is unreadable: no lineage, no leniency.
fn predecessor_ids(harness: &str, session: &str) -> Vec<String> {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return Vec::new();
    };
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return Vec::new();
    };
    registry
        .entries
        .iter()
        .filter(|e| {
            e.harness.as_deref() == Some(harness)
                && e.harness_session_id.as_deref() == Some(session)
        })
        .flat_map(|e| e.predecessor_session_ids.iter().cloned())
        .collect()
}

/// Direct client command used by the Python admission seams. All four legs are
/// assembled before the result is rendered, so a caller pays one native read
/// and gets one refusal that names the failed leg.
pub fn run(args: &[String]) -> i32 {
    let harness = flag(args, "--harness")
        .or_else(|| std::env::var("FNO_HARNESS").ok())
        .unwrap_or_else(|| "claude".to_string());
    let scope = flag(args, "--scope").unwrap_or_default();
    let command = flag(args, "--command").unwrap_or_else(|| {
        if scope.trim().is_empty() {
            String::new()
        } else {
            format!("/fno:lead {}", scope.trim())
        }
    });
    // The spawn door runs before the worker's session exists, and the
    // caller's env names the spawner, never the worker. So it skips the
    // session-bound legs; the worker's own Stop hook checks them after launch.
    let pre_launch = args.iter().any(|arg| arg == "--pre-launch");
    let session = if pre_launch {
        String::new()
    } else {
        flag(args, "--session")
            .filter(|session| !session.trim().is_empty())
            .or_else(|| std::env::var("FNO_HARNESS_SESSION_ID").ok())
            .or_else(|| ambient_session_marker(&harness))
            .unwrap_or_default()
    };
    let owner = flag(args, "--continuation-owner")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            continuation_owner(&scope, if pre_launch { "pre-launch" } else { &session })
        });

    let ensure_goal = args.iter().any(|arg| arg == "--ensure-goal");
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut snapshot = if pre_launch {
        pre_launch_snapshot(&harness, &command, owner)
    } else {
        measure(
            machine_leg(&harness),
            lifecycle_leg(&harness, &command),
            stop_leg(&harness, &session, &cwd),
            provider_goal_leg(&harness),
            owner,
        )
    };
    let mut goal_receipt = None;
    if ensure_goal && harness.as_harness() == Harness::Codex && snapshot.ready() {
        if scope.trim().is_empty() || session.trim().is_empty() {
            snapshot.provider_goal =
                ReadinessLeg::unreadable("Codex lead goal ensure requires exact session and scope");
        } else {
            match crate::lead_goal::ensure(&session, &scope, &cwd) {
                Ok(receipt) => goal_receipt = Some(receipt),
                Err(error) => snapshot.provider_goal = ReadinessLeg::unreadable(error),
            }
        }
    }
    if let Some(refusal) = snapshot.first_refusal() {
        eprintln!("{refusal}");
    }
    let mut output = snapshot.to_json();
    if let (Some(object), Some(receipt)) = (output.as_object_mut(), goal_receipt) {
        object.insert("goal_receipt".to_string(), receipt);
    }
    println!("{output}");
    i32::from(!snapshot.ready())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn continuation_owner(scope: &str, session: &str) -> String {
    if !scope.trim().is_empty() {
        format!("lead:{}", scope.trim())
    } else if !session.trim().is_empty() {
        format!("target:{}", session.trim())
    } else {
        String::new()
    }
}

fn lifecycle_leg(harness: &str, command: &str) -> ReadinessLeg {
    if command.trim().is_empty() {
        return ReadinessLeg::ready();
    }
    let contract = match crate::harness_capabilities::HarnessContract::packaged() {
        Ok(contract) => contract,
        Err(error) => return ReadinessLeg::unreadable(error.to_string()),
    };
    let caps = match contract.capabilities(harness) {
        Ok(caps) => caps,
        Err(error) => return ReadinessLeg::unreadable(error.to_string()),
    };
    match caps.loop_participation.as_str() {
        "native" => ReadinessLeg::ready(),
        "extension" if !caps.loop_extension.is_empty() => {
            let path = std::env::current_dir()
                .ok()
                .map(|root| root.join(&caps.loop_extension));
            if path.as_ref().is_some_and(|path| path.is_file()) {
                ReadinessLeg::ready()
            } else {
                ReadinessLeg::unreadable(format!(
                    "loop extension is absent or stale: {}",
                    caps.loop_extension
                ))
            }
        }
        participation => ReadinessLeg::blocked(format!(
            "harness {harness:?} declares loop_participation={participation:?}"
        )),
    }
}

fn provider_goal_leg(harness: &str) -> ReadinessLeg {
    if harness.as_harness() != Harness::Codex {
        return ReadinessLeg::ready();
    }
    let contract = match crate::harness_capabilities::HarnessContract::packaged() {
        Ok(contract) => contract,
        Err(error) => return ReadinessLeg::unreadable(error.to_string()),
    };
    let Ok(caps) = contract.capabilities(harness) else {
        return ReadinessLeg::unreadable(format!("unknown provider {harness:?}"));
    };
    if caps.provider_action("goal_get").is_some() && caps.provider_action("goal_set").is_some() {
        ReadinessLeg::ready()
    } else {
        ReadinessLeg::unreadable(
            "Codex native goal_get and goal_set actions are not both declared".to_string(),
        )
    }
}

#[cfg(test)]
#[path = "loop_readiness_tests.rs"]
mod tests;
