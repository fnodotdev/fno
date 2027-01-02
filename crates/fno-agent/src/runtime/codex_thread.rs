//! Shared-daemon app-server driver for persistent Codex threads.
//!
//! This module is a WebSocket CLIENT of the one `codex app-server daemon`
//! running on the machine. It owns no process: the daemon owns the thread, so
//! a thread outlives this driver's connection, the mux, and the daemon lane
//! itself, and stays visible to `codex agents`, `codex resume`, `codex fork`
//! and Remote Control, all of which are scoped to that shared daemon.
//!
//! It used to fork a PRIVATE `codex app-server` per worker and speak
//! newline-delimited JSON to its stdin/stdout. That made fno the owner of the
//! process and forfeited every vendor command above at once, with no symptom
//! beyond a thing the operator expected to work not working.
//!
//! The transport is the ONLY thing that changed. The single-owner actor below
//! stays: its whole-turn-exclusion reasoning is about handle types, not pipes.
//!
//! # The rule this module must keep
//!
//! fno never renders a harness interface. Viewing a thread is codex's own
//! declared attach form (`codex resume <id> --remote unix://`)
//! EXEC'd in a pane; the frames read here drive
//! turns and never paint a screen. A future change that reads frames to draw
//! something has rebuilt the layer this lane deleted, and the process tree is
//! how you tell: no `codex app-server` may have a daemon-lane process as its
//! parent, and no `fno` process may sit between a viewer terminal and `codex`.

use crate::codex_approval::{
    self, AnswerReceipt, Approval, ApprovalError, ApprovalLane, Choice, Desk, PersonAnswer,
};
use crate::codex_inject::{
    connect_app_server, is_response_to, is_server_message, loaded_list_request_json,
    parse_loaded_list_response, parse_review_start_response, review_start_request_json,
    AppServerSink, AppServerStream, ReviewDelivery, ReviewTarget, MAX_LOADED_PAGES,
};
use crate::codex_posture::CodexSandbox;
use crate::thread_permission::Answer;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// Total budget for one id-matched request/response exchange (handshake,
/// turn/start, steer, interrupt, review). Frames unrelated to the id arrive
/// interleaved and are parked, so the budget bounds the whole exchange, not
/// any single frame.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Total budget for one whole turn. Codex streams a turn as an unbounded
/// burst of notification frames with quiet gaps while the model thinks, so
/// this deadline is the ONLY bound on the wait for `turn/completed`.
const TURN_TIMEOUT: Duration = Duration::from_secs(600);
/// How long the actor waits for the server to settle one approval exchange.
/// The measured answer takes milliseconds, and the actor serves nothing else
/// while it waits.
const APPROVAL_ACK: Duration = Duration::from_secs(5);
/// Manual compaction runs a provider turn. Share that whole-turn bound and
/// require the same-thread completion receipt before reporting success.
const COMPACTION_TIMEOUT: Duration = TURN_TIMEOUT;
/// How long the daemon's `ask` waits on a submitter's reply before answering
/// `in_flight`. Comfortably under the client's 120s `RESPONSE_DEADLINE`
/// (crates/fno-agent/src/bin/client.rs) so a bounded receipt, not a silent
/// transport failure, is what the caller sees. Env-overridable so tests can
/// exercise the expiry path without sleeping 90s.
pub fn ask_wait() -> Duration {
    std::env::var("FNO_CODEX_ASK_WAIT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map_or(Duration::from_secs(90), Duration::from_millis)
}
/// Bound on waiting for a turn's `turn/completed` AFTER an interrupt ack (or a
/// steer-precondition failure): the same outer-deadline shape as the daemon's
/// switchboard drive (request budget + grace) backstopping a wedged turn.
const TURN_SETTLE_TIMEOUT: Duration = Duration::from_secs(65);
/// Outer bound around the daemon's WHOLE stop exchange (interrupt RPC + turn
/// settle), kept just under the client's 120s `RESPONSE_DEADLINE` so a wedged
/// turn yields a bounded receipt, not a dead socket.
pub fn stop_settle_bound() -> Duration {
    Duration::from_secs(115)
}
/// Shared bound on the ACTOR side of one interrupt: the RPC ack wait and the
/// settle wait split one deadline instead of stacking (`REQUEST_TIMEOUT` +
/// `TURN_SETTLE_TIMEOUT` once totaled 125s, past the daemon's 115s outer
/// bound, whose expiry left `shutdown()` blocked on the interrupt tail until
/// after the client's 120s deadline). Under `stop_settle_bound()` so the
/// actor always answers `Interrupt` before that outer bound can fire, which
/// is what keeps the shutdown ack fast. Env-overridable for the same reason
/// as `ask_wait`.
pub fn interrupt_total_bound() -> Duration {
    std::env::var("FNO_CODEX_INTERRUPT_BOUND_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map_or(Duration::from_secs(110), Duration::from_millis)
}
/// Parked-but-unclaimed turn receipts are telemetry only (the rollout on disk
/// is the durable record), so the map is capped and overflow drops entries.
const COMPLETED_PARK_CAP: usize = 8;
const THREAD_CHANNEL_CAP: usize = 32;

/// What the driver's own turn state says, fired at the transitions the actor
/// already observes. The daemon maps these onto inside-leg reports:
/// the ack and every refresh write `working`, the completion writes `done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadTurnPhase {
    /// A turn was accepted (or is still driving at a keepalive tick).
    Working,
    /// The turn routed `turn/completed`; the thread is at its prompt.
    Done,
    /// The turn waits on a person's answer to an approval.
    Blocked,
}

/// Keepalive cadence for the `working` report: half the reader TTL, the same
/// convention the claude inside-leg hook uses (`hooks/inside-leg-report.sh`).
/// Env-overridable so tests can exercise the refresh without sleeping 45s.
pub fn thread_turn_refresh() -> Duration {
    std::env::var("FNO_THREAD_TURN_REFRESH_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(
            Duration::from_millis(crate::state::THREAD_TURN_TTL_MS / 2),
            Duration::from_millis,
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadStartError {
    InvalidResponse,
    NotConfirmed,
    Server(String),
}

impl std::fmt::Display for ThreadStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidResponse => f.write_str("invalid thread response"),
            Self::NotConfirmed => f.write_str("thread identity was not confirmed"),
            Self::Server(message) => write!(f, "server-error: {message}"),
        }
    }
}

impl std::error::Error for ThreadStartError {}

/// Driver failures. There is deliberately no spawn variant: this driver forks
/// nothing, so "the child would not start" is not a state it can reach. A
/// daemon that will not boot surfaces as [`ThreadDriverError::Protocol`] with
/// the boot error, which is a different remedy (repair the shared daemon)
/// than a failed fork ever was.
#[derive(Debug, thiserror::Error)]
pub enum ThreadDriverError {
    #[error("codex app-server I/O failed: {0}")]
    Io(#[source] io::Error),
    #[error("codex app-server response timed out")]
    Timeout,
    #[error("codex app-server protocol: {0}")]
    Protocol(String),
    #[error("{token}: {0}", token = crate::codex_inject::NO_PROFILE)]
    NoProfile(String),
    #[error("no turn started: neither the codex server nor the thread's grants name its sandbox")]
    NoSandbox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnResult {
    pub turn_id: String,
    pub status: String,
    pub text: String,
    pub error: Option<Value>,
    pub raw: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    #[serde(rename = "complete")]
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeGoal {
    pub thread_id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub usage: GoalUsage,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalUsage {
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    pub time_used_seconds: i64,
}

impl GoalUsage {
    pub fn preserves(&self, previous: &Self) -> bool {
        self.token_budget == previous.token_budget
            && self.tokens_used >= previous.tokens_used
            && self.time_used_seconds >= previous.time_used_seconds
    }

    pub fn receipt_value(&self) -> Value {
        json!({
            "token_budget": self.token_budget,
            "tokens_used": self.tokens_used,
            "time_used_seconds": self.time_used_seconds,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewResult {
    pub turn_id: String,
    pub review_thread_id: String,
}

/// Build the `thread/archive` request (task 3): the history-preserving
/// active-surface removal. The stored conversation survives; `thread/resume`
/// searches the archived store, and `thread/unarchive` (the matching builder
/// below) puts the same id back before a resume that needs it live.
pub fn thread_archive_request_json(id: u64) -> String {
    json!({
        "id": id,
        "method": "thread/archive",
        "params": {}
    })
    .to_string()
}

/// Build the `thread/unarchive` request for a named thread id.
pub fn thread_unarchive_request_json(id: u64, thread_id: &str) -> String {
    json!({
        "id": id,
        "method": "thread/unarchive",
        "params": {
            "threadId": thread_id,
        }
    })
    .to_string()
}

/// Resume one exact thread for provider control without changing its model,
/// sandbox, approval policy, or thread config. The hook-trust bypass still
/// rides along: a resumed control thread must not lose the posture that lets
/// its hooks run.
pub(crate) fn thread_resume_control_request_json(
    id: u64,
    thread_id: &str,
    cwd: &Path,
    saved: Option<&serde_json::Map<String, Value>>,
) -> String {
    thread_resume_control_request_json_with(id, thread_id, cwd, saved, thread_hook_trust_bypass())
}

/// The explicit form: tests pass the posture directly, since the version
/// probe answers empty under test cfg by design.
fn thread_resume_control_request_json_with(
    id: u64,
    thread_id: &str,
    cwd: &Path,
    saved: Option<&serde_json::Map<String, Value>>,
    bypass: bool,
) -> String {
    let mut params = json!({
        "threadId": thread_id,
        "excludeTurns": true,
        "cwd": cwd,
    });
    if let Some(config) = config_with_hook_trust_bypass(saved, bypass) {
        params["config"] = Value::Object(config);
    }
    json!({
        "id": id,
        "method": "thread/resume",
        "params": params,
    })
    .to_string()
}

/// Build the typed native compaction action. The caller must prove completion
/// from the same thread's `contextCompaction` lifecycle item; this frame is
/// only the submit half of that transaction.
pub fn thread_compact_start_request_json(id: u64, thread_id: &str) -> String {
    json!({
        "id": id,
        "method": "thread/compact/start",
        "params": { "threadId": thread_id }
    })
    .to_string()
}

enum CompactionLifecycle {
    Started(String, String),
    Completed(String, String, Value),
    ContextCompacted(Value),
}

fn parse_compaction_lifecycle(value: &Value, thread_id: &str) -> Option<CompactionLifecycle> {
    let method = value.get("method").and_then(Value::as_str)?;
    if method == "thread/compacted" {
        let params = value.get("params")?;
        if params.get("threadId").and_then(Value::as_str) != Some(thread_id) {
            return None;
        }
        let turn_id = params
            .get("turnId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())?;
        return Some(CompactionLifecycle::ContextCompacted(json!({
            "threadId": thread_id,
            "turnId": turn_id,
            "type": "contextCompaction",
            "status": "completed",
        })));
    }
    if !matches!(method, "item/started" | "item/completed") {
        return None;
    }
    let params = value.get("params").unwrap_or(value);
    if params
        .get("threadId")
        .or_else(|| value.get("threadId"))
        .and_then(Value::as_str)
        != Some(thread_id)
    {
        return None;
    }
    let turn_id = params
        .get("turnId")
        .or_else(|| value.get("turnId"))
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?
        .to_string();
    let item = params.get("item").or_else(|| value.get("item"))?;
    if item.get("type").and_then(Value::as_str) != Some("contextCompaction") {
        return None;
    }
    let item_id = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?
        .to_string();
    let completed_at_ms = if method == "item/completed" {
        Some(params.get("completedAtMs").and_then(Value::as_u64)?)
    } else {
        None
    };
    match method {
        "item/started" => Some(CompactionLifecycle::Started(turn_id, item_id)),
        "item/completed" => Some(CompactionLifecycle::Completed(
            turn_id,
            item_id.clone(),
            json!({
                "threadId": thread_id,
                "turnId": params.get("turnId").or_else(|| value.get("turnId")),
                "itemId": item_id,
                "type": "contextCompaction",
                "status": "completed",
                "completedAtMs": completed_at_ms,
            }),
        )),
        _ => None,
    }
}

/// Read the native goal for one exact full thread id.
pub fn thread_goal_get_request_json(id: u64, thread_id: &str) -> String {
    json!({
        "id": id,
        "method": "thread/goal/get",
        "params": { "threadId": thread_id }
    })
    .to_string()
}

/// Set or pause a native goal without exposing a clear operation. The
/// controller preserves the objective and usage across a pause.
pub fn thread_goal_set_request_json(
    id: u64,
    thread_id: &str,
    objective: &str,
    status: &str,
) -> String {
    json!({
        "id": id,
        "method": "thread/goal/set",
        "params": {
            "threadId": thread_id,
            "objective": objective,
            "status": status,
        },
    })
    .to_string()
}

pub fn lead_objective(scope: &str) -> String {
    format!("$fno:lead {}", scope.trim())
}

/// Whether `objective` is the lead objective for `scope` in the current
/// or the pre-rename spelling: a live codex goal keeps the objective
/// string it was created with, and the reader cannot rewrite it.
pub fn is_lead_objective(objective: &str, scope: &str) -> bool {
    objective == lead_objective(scope) || objective == format!("$fno:lead {}", scope.trim())
}

pub fn parse_goal_value(value: &Value) -> Result<Option<NativeGoal>, ThreadDriverError> {
    if let Some(error) = value.get("error") {
        return Err(ThreadDriverError::Protocol(server_error(error)));
    }
    let goal = value.pointer("/result/goal").or_else(|| value.get("goal"));
    let Some(goal) = goal else {
        return Ok(None);
    };
    if goal.is_null() {
        return Ok(None);
    }
    let object = goal.as_object().ok_or_else(|| {
        ThreadDriverError::Protocol("thread/goal response carried a non-object goal".into())
    })?;
    let thread_id = object
        .get("threadId")
        .or_else(|| object.get("thread_id"))
        .and_then(Value::as_str)
        .filter(|thread_id| !thread_id.trim().is_empty())
        .ok_or_else(|| ThreadDriverError::Protocol("thread/goal response has no thread id".into()))?
        .to_string();
    let objective = object
        .get("objective")
        .or_else(|| object.get("goal"))
        .and_then(Value::as_str)
        .filter(|objective| !objective.trim().is_empty())
        .ok_or_else(|| ThreadDriverError::Protocol("thread/goal response has no objective".into()))?
        .to_string();
    let status = match object
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| ThreadDriverError::Protocol("thread/goal response has no status".into()))?
    {
        "active" => GoalStatus::Active,
        "paused" => GoalStatus::Paused,
        "blocked" => GoalStatus::Blocked,
        "usageLimited" | "usage_limited" => GoalStatus::UsageLimited,
        "budgetLimited" | "budget_limited" => GoalStatus::BudgetLimited,
        "complete" | "completed" | "done" => GoalStatus::Completed,
        other => {
            return Err(ThreadDriverError::Protocol(format!(
                "thread/goal response has unknown status {other:?}"
            )))
        }
    };
    let token_budget_value = object
        .get("tokenBudget")
        .or_else(|| object.get("token_budget"))
        .ok_or_else(|| {
            ThreadDriverError::Protocol("thread/goal response has no token budget".into())
        })?;
    let token_budget = if token_budget_value.is_null() {
        None
    } else {
        Some(
            token_budget_value
                .as_i64()
                .filter(|value| *value >= 0)
                .ok_or_else(|| {
                    ThreadDriverError::Protocol("thread/goal token budget is invalid".into())
                })?,
        )
    };
    let tokens_used = object
        .get("tokensUsed")
        .or_else(|| object.get("tokens_used"))
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)
        .ok_or_else(|| {
            ThreadDriverError::Protocol("thread/goal response has no valid tokens used".into())
        })?;
    let time_used_seconds = object
        .get("timeUsedSeconds")
        .or_else(|| object.get("time_used_seconds"))
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)
        .ok_or_else(|| {
            ThreadDriverError::Protocol("thread/goal response has no valid time used".into())
        })?;
    Ok(Some(NativeGoal {
        thread_id,
        objective,
        status,
        usage: GoalUsage {
            token_budget,
            tokens_used,
            time_used_seconds,
        },
    }))
}

pub fn ensure_lead_goal(
    current: Option<&NativeGoal>,
    scope: &str,
    continuation_owner: &str,
) -> Result<GoalStatus, ThreadDriverError> {
    let expected = lead_objective(scope);
    if let Some(goal) = current {
        if !is_lead_objective(&goal.objective, scope) {
            return Err(ThreadDriverError::Protocol(format!(
                "refusing native goal {:?}; expected {:?}; continuation owner {}",
                goal.objective, expected, continuation_owner
            )));
        }
        if !matches!(goal.status, GoalStatus::Active | GoalStatus::Paused) {
            return Err(ThreadDriverError::Protocol(format!(
                "refusing to reactivate native goal with status {:?}",
                goal.status
            )));
        }
    }
    Ok(GoalStatus::Active)
}

pub fn turn_start_request_json_with_effort(
    id: u64,
    thread_id: &str,
    text: &str,
    effort: Option<&str>,
) -> String {
    // No resolved posture and the bounded default request: the minimal frame.
    turn_start_request_json_full(
        id,
        thread_id,
        text,
        effort,
        &[],
        None,
        &CodexPosture::bounded(),
        &[],
    )
}

/// `turn/start` with the optional state-root grant.
///
/// `turn/start` is the carrier, and that is a MEASUREMENT rather than a
/// reading of the protocol docs. Against the live app-server on 2026-08-28,
/// `thread/start` accepted a `sandboxPolicy` object without complaint and
/// IGNORED it, falling back to the machine's configured default; only the
/// scalar `sandbox` enum reaches it. `turn/start` honors
/// `sandboxPolicy.writableRoots`: with the state root named, a shell command
/// in that turn created a file under it, and with the root withheld the same
/// command was denied while still writing inside cwd.
///
/// The grant rides EVERY turn, not just the first. A turn-level override
/// becomes the thread's default for later turns, so once would be enough on a
/// thread that is never resumed - and a resumed thread re-resolves its
/// posture, which would silently drop the grant with a slower fuse. Sending it
/// per turn makes resume carry it for free.
///
/// The turn's policy echoes the resolved posture with `writableRoots` widened
/// and `networkAccess` forced on. The keeper socket and `gh` egress share one
/// seatbelt switch, so a thread worker without network cannot claim a node
/// even with every directory granted (measured 2026-09-14, live app-server).
/// The roots are ADDITIVE to the workspace - a bounded thread reports
/// `writableRoots: []` and can still write its own cwd - so naming the state
/// root does not take the worktree away.
///
/// Widen a RESOLVED workspaceWrite posture with `state_dirs` and network
/// access. Additive and order-stable: the posture's own roots come first and
/// a root it already names is not repeated, so the turn widens the policy and
/// narrows nothing. Every other resolved posture is echoed unchanged by
/// [`turn_policy`]; this builder only ever sees the workspaceWrite echo,
/// because roots mean nothing under a wider posture and naming them on a
/// narrower one would be a widening of its own.
pub(crate) fn sandbox_policy_with_roots(resolved: &Value, state_dirs: &[String]) -> Value {
    let mut policy = resolved.clone();
    let mut roots: Vec<String> = posture_roots(&policy);
    for dir in state_dirs {
        if !roots.iter().any(|root| root == dir) {
            roots.push(dir.clone());
        }
    }
    let roots = crate::spawn_seam::narrow_state_roots(roots);
    policy["writableRoots"] = json!(roots);
    policy["networkAccess"] = json!(true);
    policy
}

/// Join the typed `--add-dir` ahead of the seam-published state-root grant on
/// a daemon-bound codex thread spawn. The operator's own grant leads, the same
/// precedence the argv lanes give it. Kept here with the thread's other
/// state-root joins so the ordering contract stays unit-testable.
pub fn attach_codex_thread_state_dirs(params: &mut Value) {
    let mut roots = crate::claude_ask::state_dirs_from_env();
    if let Some(add_dir) = params
        .get("add_dir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        roots.insert(0, crate::claude_ask::resolve_grant_root(add_dir));
    }
    if !roots.is_empty() {
        params["state_dirs"] = Value::from(roots);
    }
}

/// The `writableRoots` a policy object already carries, as owned strings.
fn posture_roots(policy: &Value) -> Vec<String> {
    policy
        .get("writableRoots")
        .and_then(Value::as_array)
        .map(|existing| {
            existing
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the server's answer allows more than `requested`. An answer can take
/// away from a request, never add to it.
fn is_wider(resolved: &Value, requested: CodexSandbox) -> bool {
    let within: &[&str] = match requested {
        CodexSandbox::DangerFullAccess => return false,
        CodexSandbox::WorkspaceWrite => &["workspaceWrite", "readOnly"],
        CodexSandbox::ReadOnly => &["readOnly"],
    };
    let name = resolved.pointer("/type").and_then(Value::as_str);
    !name.is_some_and(|name| within.contains(&name))
}

/// A bounded request as a turn carries it. `now`, what the thread has, gives the
/// details of the same sandbox, and no root.
pub(crate) fn requested_policy(
    requested: CodexSandbox,
    now: Option<&Value>,
    roots: &[String],
) -> Value {
    let name = requested.as_policy_type();
    let same = now.filter(|now| now.pointer("/type").and_then(Value::as_str) == Some(name));
    let mut policy = same
        .cloned()
        .unwrap_or_else(|| json!({"type": name, "networkAccess": false}));
    if requested != CodexSandbox::WorkspaceWrite {
        return policy;
    }
    if let Some(fields) = policy.as_object_mut() {
        fields.remove("writableRoots");
    }
    sandbox_policy_with_roots(&policy, roots)
}

/// The `turn/start` sandboxPolicy: the thread's RESOLVED posture echoed with
/// its roots widened, or - when the server named no sandbox at all - the
/// recorded REQUEST built into a policy, marked `requested` so no reader can
/// mistake a replayed request for a server answer. The return pairs the
/// policy with its source (`resolved` / `requested`). `None` is a bounded
/// request with no roots that no server answered: a thread with the profile
/// sends no policy key then, and any other thread takes no turn.
///
/// This is where the old frame narrowed a full-access thread: the resolved
/// posture was filtered to `workspaceWrite` and a missing one was fabricated
/// as `workspaceWrite` from nothing whenever any root existed, so a
/// `dangerFullAccess` thread received a `workspaceWrite` policy on every
/// single turn. The echo is now unfiltered, and the from-request build never
/// invents a posture name - it builds the posture the request named.
pub(crate) fn turn_policy(
    resolved: Option<&Value>,
    requested: &CodexPosture,
    state_dirs: &[String],
) -> Option<(Value, &'static str)> {
    if resolved.is_some_and(|resolved| is_wider(resolved, requested.sandbox)) {
        let policy = requested_policy(requested.sandbox, None, state_dirs);
        return Some((policy, "requested"));
    }
    if let Some(resolved) = resolved {
        return Some(match resolved.get("type").and_then(Value::as_str) {
            Some("workspaceWrite") => (sandbox_policy_with_roots(resolved, state_dirs), "resolved"),
            // Full access and read-only echo unchanged: roots mean nothing
            // under full access, and adding roots (or network) to read-only
            // would be a widening of its own.
            _ => (resolved.clone(), "resolved"),
            // The server's own value, whatever it names: never a hand-built
            // substitute for an unknown posture.
        });
    }
    if requested.is_full_access() {
        return Some((
            json!({"type": requested.sandbox.as_policy_type()}),
            "requested",
        ));
    }
    if state_dirs.is_empty() {
        return None;
    }
    let policy = json!({
        "type": requested.sandbox.as_policy_type(),
        "writableRoots": crate::spawn_seam::narrow_state_roots(state_dirs.to_vec()),
        "networkAccess": true,
    });
    Some((policy, "requested"))
}

/// The roots the thread lane carries onto every `turn/start`: the caller's
/// state dirs, the repo's git common dir, and the uv cache, resolved by the
/// same resolvers the exec lane grants with. Both postures carry them. A
/// `yolo` thread asks for `danger-full-access` on `thread/start`, but the
/// server keeps its workspaceWrite default, and withholding the policy does
/// not lift a sandbox - it keeps whatever the server already had, `.git`
/// read-only included.
///
/// Fail-open like the exec lane's grant: an unresolvable root is skipped, so
/// resolution can never break the spawn.
fn granted_roots(cwd: &Path, state_dirs: &[String]) -> Vec<String> {
    let mut roots = state_dirs.to_vec();
    if !state_dirs.is_empty() {
        roots.extend(crate::spawn_seam::worker_writable_files(cwd));
    }
    for git_dir in crate::provider::git_write_roots(cwd) {
        if !roots.iter().any(|root| root == &git_dir) {
            roots.push(git_dir);
        }
    }
    for root in crate::provider::codex_cache_roots() {
        if !roots.iter().any(|existing| existing == &root) {
            roots.push(root);
        }
    }
    roots
}

/// `turn/start` takes a whole `sandboxPolicy` object, never a `writableRoots`
/// delta, so the policy is built FROM the thread's own resolved posture
/// (`resolved`), or from the recorded REQUEST when the server named no
/// sandbox ([`turn_policy`]). The source is carried BESIDE the policy on the
/// row (`turn_policy_source`), not inside the frame: the app-server owns the
/// params' shape, and a non-protocol key would be a second vocabulary for one
/// fact.
pub fn turn_start_request_json_full(
    id: u64,
    thread_id: &str,
    text: &str,
    effort: Option<&str>,
    state_dirs: &[String],
    resolved: Option<&Value>,
    requested: &CodexPosture,
    images: &[String],
) -> String {
    let mut input = vec![json!({"type": "text", "text": text})];
    input.extend(
        images
            .iter()
            .map(|path| json!({"type": "localImage", "path": path})),
    );
    let mut params = json!({
        "threadId": thread_id,
        "input": input,
    });
    if let Some(effort) = effort.filter(|effort| !effort.is_empty()) {
        params["effort"] = json!(effort);
    }
    if let Some((policy, _source)) = turn_policy(resolved, requested, state_dirs) {
        params["sandboxPolicy"] = policy;
    }
    json!({
        "id": id,
        "method": "turn/start",
        "params": params,
    })
    .to_string()
}

/// Build a `turn/steer` request with the server-enforced expected-turn
/// precondition. Keystrokes cannot provide this identity check.
pub fn turn_steer_request_json(
    id: u64,
    thread_id: &str,
    expected_turn_id: &str,
    text: &str,
) -> String {
    json!({
        "id": id,
        "method": "turn/steer",
        "params": {
            "threadId": thread_id,
            "expectedTurnId": expected_turn_id,
            "input": [{"type": "text", "text": text}],
        }
    })
    .to_string()
}

/// Build a `turn/interrupt` request against a full turn id.
pub fn turn_interrupt_request_json(id: u64, thread_id: &str, turn_id: &str) -> String {
    json!({
        "id": id,
        "method": "turn/interrupt",
        "params": {"threadId": thread_id, "turnId": turn_id},
    })
    .to_string()
}

/// The sandbox posture the server RESOLVED for this thread, as it reports it.
///
/// Read so a per-turn override can be built FROM it. `turn/start` takes a whole
/// `sandboxPolicy` object rather than a `writableRoots` delta, so a
/// hand-built object silently replaces every sibling field - `networkAccess`,
/// the tmp exclusions, any roots the posture already carried - with whatever
/// default the server applies. Echoing the resolved posture back with only
/// `writableRoots` widened keeps the turn's policy equal to the thread's in
/// every other respect.
pub fn parse_resolved_sandbox(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()?
        .pointer("/result/sandbox")
        .cloned()
}

use crate::codex_profile::Profile;
use crate::codex_sockets::Kept;

pub use crate::codex_posture::{resolve_thread_posture, CodexPosture};

/// The posture name the server reported, read WITHOUT the workspaceWrite
/// filter [`parse_resolved_sandbox`] applies.
///
/// That filter answers `None` for two different worlds - a full-access thread
/// and a response that carried no `sandbox` at all - which is fine where it is
/// used (there is nothing to echo either way) and wrong for a RECORD. A row
/// that omits the posture leaves the reader inferring which world it was, and
/// this lane already cost one investigation a day on exactly that ambiguity.
/// So the record gets the name the server used, or [`SANDBOX_POSTURE_UNKNOWN`].
pub fn parse_resolved_sandbox_type(raw: &str) -> Option<String> {
    serde_json::from_str::<Value>(raw)
        .ok()?
        .pointer("/result/sandbox/type")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Recorded when `thread/start` reported no sandbox at all. An explicit value,
/// never an absent key: absence is not evidence.
pub const SANDBOX_POSTURE_UNKNOWN: &str = "unknown";

pub fn parse_thread_start_response(raw: &str) -> Result<(String, String), ThreadStartError> {
    let value: Value = serde_json::from_str(raw).map_err(|_| ThreadStartError::InvalidResponse)?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .unwrap_or("unknown app-server error");
        return Err(ThreadStartError::Server(message.to_string()));
    }
    let thread = value
        .pointer("/result/thread")
        .and_then(Value::as_object)
        .ok_or(ThreadStartError::NotConfirmed)?;
    let id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(ThreadStartError::NotConfirmed)?;
    let path = thread
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or(ThreadStartError::NotConfirmed)?;
    Ok((id.to_string(), path.to_string()))
}

pub fn parse_turn_start_response(raw: &str) -> Result<String, ThreadDriverError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|_| ThreadDriverError::Protocol("invalid turn/start response".into()))?;
    parse_turn_start_response_value(&value)
}

/// Value-based twin of [`parse_turn_start_response`] so the actor parses each
/// inbound frame exactly once instead of re-serializing it to parse again.
pub fn parse_turn_start_response_value(value: &Value) -> Result<String, ThreadDriverError> {
    if let Some(error) = value.get("error") {
        return Err(ThreadDriverError::Protocol(server_error(error)));
    }
    value
        .pointer("/result/turn/id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ThreadDriverError::Protocol("turn id was not confirmed".into()))
}

/// Parse a `turn/completed` notification. The app-server has emitted both a
/// nested `params.turn` shape and a flattened params shape across versions;
/// accept either while requiring the positive notification marker.
pub fn parse_turn_completed_notification(raw: &str) -> Option<TurnResult> {
    let value: Value = serde_json::from_str(raw).ok()?;
    parse_turn_completed_value(&value)
}

/// Value-based twin of [`parse_turn_completed_notification`]; see
/// [`parse_turn_start_response_value`] for why it exists.
pub fn parse_turn_completed_value(value: &Value) -> Option<TurnResult> {
    if value.get("method").and_then(Value::as_str) != Some("turn/completed") {
        return None;
    }
    let params = value.get("params")?;
    let turn = params.get("turn").unwrap_or(params);
    let turn_id = turn
        .get("id")
        .or_else(|| params.get("turnId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?
        .to_string();
    let error = turn
        .get("error")
        .filter(|error| !error.is_null())
        .or_else(|| params.get("error").filter(|error| !error.is_null()))
        .cloned();
    let status = turn
        .get("status")
        .or_else(|| params.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("completed")
        .to_string();
    let items = turn
        .get("items")
        .or_else(|| params.get("items"))
        .and_then(Value::as_array);
    let text = items
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    Some(TurnResult {
        turn_id,
        status: if error.is_some() {
            "failed".into()
        } else {
            status
        },
        text,
        error,
        raw: value.clone(),
    })
}

pub struct CodexThread {
    /// The write half of this driver's connection to the SHARED daemon. There
    /// is no child handle beside it, and that absence is the point: dropping
    /// this struct closes a socket, it does not end a thread.
    sink: AppServerSink,
    /// `None` once [`CodexThread::into_actor`] moved the read half into the
    /// actor's read pump; the legacy read paths below then refuse rather than
    /// spin.
    stream: Option<AppServerStream>,
    /// The shared app-server daemon's pid, recorded at connect. This is NOT
    /// the registry row's `pid`: the row carries `pid: None` for a codex
    /// thread worker (codex_thread_entry.rs - one always-alive shared pid on
    /// every thread row broke `derive_liveness` and gc). The daemon pid travels
    /// into [`CodexThreadActor`]; ownership is provable from the control
    /// socket and `thread/loaded/list`, not from a row pid.
    daemon_pid: Option<u32>,
    pending: VecDeque<Value>,
    /// `turn/completed` notifications parsed once at push, keyed by turn id
    /// (Change 10: `take_completed` used to re-serialize every parked entry on
    /// each check). Capped? No: the legacy path claims its entry on match and
    /// `drive_turn` is one turn at a time, so the map holds only the
    /// completions that arrived while a DIFFERENT frame class was awaited.
    completed_turns: HashMap<String, TurnResult>,
    next_id: u64,
    thread_id: String,
    rollout_path: PathBuf,
    cwd: PathBuf,
    effort: Option<String>,
    /// The fno state roots this thread is granted, spent on every `turn/start`
    ///. Per THREAD, never per daemon: the daemon is shared and owns
    /// every thread on the machine, so a grant applied at daemon scope would widen
    /// every other worker's sandbox at once. Empty for a yolo thread, which is
    /// already `danger-full-access` and would be NARROWED by a workspaceWrite
    /// policy, and empty when the seam published nothing.
    state_dirs: Vec<String>,
    /// The bounded profile is active, so turns carry no policy of their own.
    fenced: bool,
    /// The thread's own temp folder, which each turn needs to be there.
    temp: Option<PathBuf>,
    /// The thread had the bounded profile and has it no longer, so it takes no
    /// turn from fno.
    lost_profile: bool,
    /// Why, where the machine is the reason and not another client.
    why_lost: Option<String>,
    /// The sandbox posture the server resolved for this thread, echoed back on
    /// every per-turn override so the grant widens the roots and changes
    /// nothing else. `None` when the thread is not `workspaceWrite`.
    resolved_sandbox: Option<Value>,
    /// The posture the spawn (or resume) REQUESTED, spelled onto the per-turn
    /// policy when the server resolved nothing. Per THREAD, set once at
    /// `thread/start` or `thread/resume`.
    requested: CodexPosture,
    /// The posture name the server reported, unfiltered, for the registry row.
    /// `None` only until `thread/start` answers; recorded as
    /// [`SANDBOX_POSTURE_UNKNOWN`] when the response named no sandbox.
    resolved_sandbox_type: Option<String>,
    current_turn_id: Option<String>,
    /// Local images the next `turn/start` carries as `localImage` input
    /// items, then forgets: the spawn's `--image` rides the seed turn only.
    seed_images: Vec<String>,
}

/// Park one inbound frame: id-matched responses stay `Value`s in the deque,
/// `turn/completed` notifications are parsed ONCE here and keyed by turn id.
/// Pure so the parse-once contract is unit-testable without a child process.
fn park_frame(
    pending: &mut VecDeque<Value>,
    completed: &mut HashMap<String, TurnResult>,
    frame: Value,
) {
    match parse_turn_completed_value(&frame) {
        Some(turn) => {
            completed.insert(turn.turn_id.clone(), turn);
        }
        None => pending.push_back(frame),
    }
}

impl CodexThread {
    pub async fn start(
        cwd: impl Into<PathBuf>,
        model: Option<&str>,
        posture: &CodexPosture,
        effort: Option<&str>,
    ) -> Result<Self, ThreadDriverError> {
        Self::start_with_state_dirs(cwd, model, posture, effort, &[], None).await
    }

    /// [`CodexThread::start`] plus the roots this thread carries on every turn
    /// ([`granted_roots`]). Both postures carry them; only the `thread/start`
    /// scalar differs.
    pub async fn start_with_state_dirs(
        cwd: impl Into<PathBuf>,
        model: Option<&str>,
        posture: &CodexPosture,
        effort: Option<&str>,
        state_dirs: &[String],
        config: Option<&serde_json::Map<String, Value>>,
    ) -> Result<Self, ThreadDriverError> {
        let cwd = cwd.into();
        // `launch` completes the app-server handshake as part of connecting,
        // so the driver is protocol-ready the moment it exists.
        let mut driver = Self::launch(cwd.clone()).await?;
        // Project assignment: the thread rolls up under its repo's
        // ChatGPT Project instead of a cwd-keyed bucket. Resolution is
        // fail-open and bounded; a None below drops the key and the request
        // stays byte-identical to the unassigned form.
        let project_id = crate::codex_inject::ensure_project_for_cwd(&cwd).await;
        let granted = granted_roots(&cwd, state_dirs);
        let roots = granted.clone();
        let profile = bounded_profile(&cwd, posture, config, move |_| roots).await?;
        let request = thread_start_request_with_options(
            1,
            &cwd,
            model,
            posture,
            project_id.as_deref(),
            config,
            profile.as_ref(),
        );
        let response = driver.request(1, request).await?;
        let (thread_id, rollout_path) = parse_thread_start_response(&response)
            .map_err(|error| ThreadDriverError::Protocol(error.to_string()))?;
        driver.thread_id = thread_id;
        driver.rollout_path = PathBuf::from(rollout_path);
        driver.effort = effort
            .filter(|effort| !effort.is_empty())
            .map(str::to_string);
        driver.state_dirs = granted;
        driver.fenced = confirm_profile(profile.is_some(), &response)?;
        driver.temp = crate::codex_profile::temp_of_reply(&response);
        driver.requested = posture.clone();
        driver.resolved_sandbox = parse_resolved_sandbox(&response);
        driver.resolved_sandbox_type = parse_resolved_sandbox_type(&response);
        Ok(driver)
    }

    /// Resume an existing thread by its app-server id.
    ///
    /// The state-root grant cannot be reconstructed on this path, and
    /// the loss is announced rather than taken quietly. The roots resolve in
    /// Rust now (`spawn_seam::granted_dirs`: the named state-root folders,
    /// the plans dir) and the registry row carries the spawn-time
    /// grant as `granted_writable_roots`, which this lane re-applies. Reading
    /// the daemon's own env instead would grant whatever shell started it,
    /// which is wrong in a more dangerous direction.
    ///
    /// In practice the grant usually survives the daemon restart; it is lost
    /// only when the app-server itself restarted and reloaded the thread from
    /// its rollout. Note a turn-level `sandboxPolicy` is per-turn on the
    /// deployed app-server: a policy-less turn inherits the thread-START
    /// posture, which is why `codex_inject::inject` echoes the rollout's last
    /// `turn_context` on the mail and resume lanes. That worker is then mute
    /// again, so the caller gets an event instead of silence.
    ///
    /// Emitted only for a thread that COULD have lost something. A yolo thread
    /// is `danger-full-access` and needs no grant, and a resume that succeeds
    /// says nothing on its own, so the event fires after the resume and only
    /// for a bounded thread. An unconditional emit on every cache miss reports
    /// a loss that never happened, which is the kind of telemetry an operator
    /// learns to ignore.
    pub async fn resume(
        cwd: impl Into<PathBuf>,
        thread_id: &str,
        model: Option<&str>,
        posture: &CodexPosture,
        effort: Option<&str>,
        config: Option<&serde_json::Map<String, Value>>,
    ) -> Result<Self, ThreadDriverError> {
        Self::resume_with_state_dirs(cwd, thread_id, model, posture, effort, &[], &[], config).await
    }

    /// Resume one exact thread for provider actions without overriding its
    /// existing permission or model settings.
    pub(crate) async fn resume_for_control(
        cwd: impl Into<PathBuf>,
        thread_id: &str,
    ) -> Result<Self, ThreadDriverError> {
        if thread_id.trim().is_empty() {
            return Err(ThreadDriverError::Protocol(
                "harness_session_id is required for codex resume".into(),
            ));
        }
        let cwd = crate::codex_inject::settled_cwd(thread_id, cwd.into())
            .await
            .map_err(|reason| ThreadDriverError::Protocol(reason.into()))?;
        let mut driver = Self::launch(cwd.clone()).await?;
        let definition = crate::codex_inject::saved_thread_config(thread_id, &cwd)
            .await
            .map_err(|reason| ThreadDriverError::Protocol(reason.into()))?;
        let request = thread_resume_control_request_json(1, thread_id, &cwd, definition.as_ref());
        let response = driver.request(1, request).await?;
        let (confirmed_id, rollout_path) = parse_thread_start_response(&response)
            .map_err(|error| ThreadDriverError::Protocol(error.to_string()))?;
        if confirmed_id != thread_id {
            return Err(ThreadDriverError::Protocol(format!(
                "thread/resume returned {confirmed_id}, expected {thread_id}"
            )));
        }
        driver.thread_id = confirmed_id;
        driver.rollout_path = PathBuf::from(rollout_path);
        driver.fenced = crate::codex_profile::reply_is_fenced(&response);
        driver.temp = crate::codex_profile::temp_of_reply(&response);
        driver.resolved_sandbox = parse_resolved_sandbox(&response);
        driver.resolved_sandbox_type = parse_resolved_sandbox_type(&response);
        Ok(driver)
    }

    /// [`CodexThread::resume`] plus the state-root grant. A resumed thread
    /// re-resolves its posture server-side, so a resume that forgot the roots
    /// would be the same silent defect with a slower fuse. `typed_dirs` are the
    /// folders a person added to the spawn, which the profile keeps.
    #[allow(clippy::too_many_arguments)]
    pub async fn resume_with_state_dirs(
        cwd: impl Into<PathBuf>,
        thread_id: &str,
        model: Option<&str>,
        posture: &CodexPosture,
        effort: Option<&str>,
        state_dirs: &[String],
        typed_dirs: &[String],
        config: Option<&serde_json::Map<String, Value>>,
    ) -> Result<Self, ThreadDriverError> {
        if thread_id.trim().is_empty() {
            return Err(ThreadDriverError::Protocol(
                "harness_session_id is required for codex resume".into(),
            ));
        }
        let cwd = cwd.into();
        // `launch` completes the app-server handshake as part of connecting,
        // so the driver is protocol-ready the moment it exists.
        let mut driver = Self::launch(cwd.clone()).await?;
        let granted = granted_roots(&cwd, state_dirs);
        let (recorded, typed) = (state_dirs.to_vec(), typed_dirs.to_vec());
        let saved = move |at: &Path| crate::codex_profile::saved_roots(at, &recorded, &typed);
        let profile = bounded_profile(&cwd, posture, config, saved).await?;
        let request = thread_resume_request_with_options(
            1,
            thread_id,
            &cwd,
            model,
            posture,
            config,
            profile.as_ref(),
        );
        let response = driver.request(1, request).await?;
        let (confirmed_id, rollout_path) = parse_thread_start_response(&response)
            .map_err(|error| ThreadDriverError::Protocol(error.to_string()))?;
        if confirmed_id != thread_id {
            return Err(ThreadDriverError::Protocol(format!(
                "thread/resume returned {confirmed_id}, expected {thread_id}"
            )));
        }
        driver.thread_id = confirmed_id;
        driver.rollout_path = PathBuf::from(rollout_path);
        driver.effort = effort
            .filter(|effort| !effort.is_empty())
            .map(str::to_string);
        driver.state_dirs = granted;
        // A thread the server still holds keeps the setting it started with, and
        // its turns then carry the older policy.
        driver.fenced = crate::codex_profile::reply_is_fenced(&response);
        driver.temp = crate::codex_profile::temp_of_reply(&response);
        driver.requested = posture.clone();
        driver.resolved_sandbox = resumed_sandbox(profile.is_some(), &response);
        driver.resolved_sandbox_type = parse_resolved_sandbox_type(&response);
        Ok(driver)
    }

    /// Connect this driver to the shared app-server daemon.
    ///
    /// The daemon is ensured FIRST, every time. Spawn-time health does not
    /// survive to the next connect: a shared daemon measured up at 00:46 was
    /// gone by 15:48 on the same machine, and the socket file outlives the
    /// process that served it, so its presence proves nothing.
    ///
    /// `cwd` stops being a process attribute here and travels as a
    /// `thread/start` parameter, where the protocol already carried it.
    async fn launch(cwd: PathBuf) -> Result<Self, ThreadDriverError> {
        // `ensure_codex_daemon` is synchronous and can block for up to 15s
        // booting the daemon, and its health probe joins a helper thread.
        // Running it inline would stall the calling runtime for that whole
        // window, which on a single-threaded executor also stalls whatever it
        // is waiting for.
        let ensured = tokio::task::spawn_blocking(crate::codex_inject::ensure_codex_daemon)
            .await
            .map_err(|error| {
                ThreadDriverError::Protocol(format!("daemon-ensure task failed: {error}"))
            })?
            .map_err(|error| {
                ThreadDriverError::Protocol(format!("codex app-server daemon unavailable: {error}"))
            })?;
        let socket = crate::codex_inject::codex_app_server_socket_path();
        let (sink, stream) = connect_app_server(&socket).await.map_err(|error| {
            ThreadDriverError::Protocol(format!(
                "codex app-server daemon at {} refused the connection: {error}",
                socket.display()
            ))
        })?;
        Ok(Self {
            sink,
            stream: Some(stream),
            daemon_pid: ensured.state.pid,
            pending: VecDeque::new(),
            completed_turns: HashMap::new(),
            next_id: 2,
            thread_id: String::new(),
            rollout_path: PathBuf::new(),
            cwd,
            effort: None,
            state_dirs: Vec::new(),
            fenced: false,
            temp: None,
            lost_profile: false,
            why_lost: None,
            requested: CodexPosture::bounded(),
            resolved_sandbox: None,
            resolved_sandbox_type: None,
            current_turn_id: None,
            seed_images: Vec::new(),
        })
    }

    async fn request(&mut self, id: u64, request: String) -> Result<String, ThreadDriverError> {
        self.request_value(id, request)
            .await
            .map(|value| value.to_string())
    }

    async fn request_value(
        &mut self,
        id: impl Into<Value>,
        request: String,
    ) -> Result<Value, ThreadDriverError> {
        self.write_frame(&request).await?;
        let id = id.into();
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let value = self.read_value(remaining).await?;
            if is_response_to(&value, &id) {
                return Ok(value);
            }
            park_frame(&mut self.pending, &mut self.completed_turns, value);
        }
    }

    /// Read one JSON frame, bounded by `read_timeout`. Callers that wait on a
    /// turn pass their remaining whole-turn budget: a fixed per-frame timeout
    /// would fire during the app-server's quiet gaps and abort a turn that was
    /// still running.
    async fn read_value(&mut self, read_timeout: Duration) -> Result<Value, ThreadDriverError> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(ThreadDriverError::Protocol(
                "actor owns the read pump; legacy reads are unavailable".into(),
            ));
        };
        let deadline = Instant::now() + read_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let frame = tokio::time::timeout(remaining, stream.next())
                .await
                .map_err(|_| ThreadDriverError::Timeout)?;
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let frame: Value = serde_json::from_str(text.trim()).map_err(|_| {
                        ThreadDriverError::Protocol("app-server emitted a non-JSON frame".into())
                    })?;
                    self.note_limits(&frame);
                    return Ok(frame);
                }
                // Ping/pong/binary carry no protocol payload; keep reading
                // inside the SAME budget rather than charging the caller a
                // fresh one per control frame.
                Some(Ok(_)) => continue,
                // A closed socket means the SHARED DAEMON went away, not that
                // a child of ours exited. There is no exit status to report
                // and the remedy is different: the thread is still on disk
                // and a re-ensured daemon can resume it.
                Some(Err(error)) => {
                    return Err(ThreadDriverError::Protocol(format!(
                        "codex app-server daemon closed the connection: {error}"
                    )))
                }
                None => {
                    return Err(ThreadDriverError::Protocol(
                        "codex app-server daemon closed the connection".into(),
                    ))
                }
            }
        }
    }

    async fn take_completed(&mut self, turn_id: &str) -> Result<TurnResult, ThreadDriverError> {
        // Parse-once (Change 10): completions were parked as raw Values and
        // re-serialized per check; they are parsed once at push and claimed
        // from the map here. No entry is ever re-serialized.
        if let Some(turn) = self.completed_turns.remove(turn_id) {
            return Ok(turn);
        }
        // The turn budget is the only ceiling. A frame-count bound aborts
        // turns larger than the constant after the app-server already ran
        // them, and a per-frame timeout aborts turns with quiet gaps.
        let deadline = Instant::now() + TURN_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let value = self.read_value(remaining).await?;
            park_frame(&mut self.pending, &mut self.completed_turns, value);
            if let Some(turn) = self.completed_turns.remove(turn_id) {
                return Ok(turn);
            }
        }
    }

    /// The seed as the worker gets it: one under the profile is told where its
    /// temp files go.
    pub(crate) fn first_message(&self, seed: String) -> String {
        if self.fenced {
            crate::codex_profile::add_start_line(&seed)
        } else {
            seed
        }
    }

    /// Images the next `turn/start` attaches beside its text.
    pub fn attach_seed_images(&mut self, images: Vec<String>) {
        self.seed_images = images;
    }

    /// Another client can give the thread another setting, or the server can
    /// drop it. No turn starts here after that.
    fn note_limits(&mut self, frame: &Value) {
        if self.fenced && crate::codex_profile::profile_ended(frame, &self.thread_id) {
            self.fenced = false;
            self.lost_profile = true;
        }
    }

    /// The thread's row says that it ran under the profile. When the server
    /// holds it without the profile now, it takes no turn.
    pub(crate) async fn had_profile(&mut self) {
        self.lost_profile = !self.fenced;
        if self.lost_profile {
            self.why_lost = why_no_profile(&self.cwd).await;
        }
    }

    fn no_profile(&self) -> ThreadDriverError {
        ThreadDriverError::NoProfile(match &self.why_lost {
            Some(why) => {
                format!("{why}. This thread keeps its recorded limits, so no turn started")
            }
            None => {
                "its sandbox setting was changed, so no turn started. `fno mail ask` opens the \
                     thread again with its recorded limits"
                    .to_string()
            }
        })
    }

    /// What a turn's policy is built from. A fenced thread names nothing, so
    /// its turns carry no policy: one would replace the profile. Its temp folder
    /// is renewed for the turn.
    fn turn_grant(&self) -> Result<(&[String], Option<&Value>), ThreadDriverError> {
        if self.lost_profile {
            return Err(self.no_profile());
        }
        Ok(if self.fenced {
            if let Some(dir) = &self.temp {
                crate::codex_profile::renew(dir).ok();
            }
            (&[], None)
        } else {
            let grant = (self.state_dirs.as_slice(), self.resolved_sandbox.as_ref());
            if turn_policy(grant.1, &self.requested, grant.0).is_none() {
                return Err(ThreadDriverError::NoSandbox);
            }
            grant
        })
    }

    pub async fn drive_turn(&mut self, text: &str) -> Result<TurnResult, ThreadDriverError> {
        let request_id = self.next_id;
        self.next_id += 1;
        let images = std::mem::take(&mut self.seed_images);
        let (turn_roots, resolved) = self.turn_grant()?;
        let request = turn_start_request_json_full(
            request_id,
            &self.thread_id,
            text,
            self.effort.as_deref(),
            turn_roots,
            resolved,
            &self.requested,
            &images,
        );
        let response = self.request(request_id, request).await?;
        let turn_id = parse_turn_start_response(&response)?;
        self.current_turn_id = Some(turn_id.clone());
        let result = self.take_completed(&turn_id).await?;
        // INVARIANT (pinned, do not "fix"): `current_turn_id` is cleared ONLY
        // on this success path. After a client-side timeout the id is the only
        // interrupt handle left, and the actor's Interrupt command depends on
        // it surviving. The actor keeps the same rule: its driving turn id
        // survives a timed-out wait and dies only when the completion actually
        // routes or the child is dropped.
        self.current_turn_id = None;
        Ok(result)
    }

    /// Write-only `turn/start`: returns the request id so the actor can await
    /// the response on its own read pump. Does not touch `current_turn_id`;
    /// the caller pairs this with [`CodexThread::note_turn_started`] once the
    /// response confirms the turn id.
    pub async fn send_turn_start(&mut self, text: &str) -> Result<u64, ThreadDriverError> {
        let request_id = self.next_id;
        self.next_id += 1;
        let images = std::mem::take(&mut self.seed_images);
        let (turn_roots, resolved) = self.turn_grant()?;
        let request = turn_start_request_json_full(
            request_id,
            &self.thread_id,
            text,
            self.effort.as_deref(),
            turn_roots,
            resolved,
            &self.requested,
            &images,
        );
        self.write_frame(&request).await?;
        Ok(request_id)
    }

    /// Write-only `turn/steer` with the server-enforced precondition.
    pub async fn send_steer(
        &mut self,
        expected_turn_id: &str,
        text: &str,
    ) -> Result<u64, ThreadDriverError> {
        self.turn_grant()?;
        let id = self.next_id;
        self.next_id += 1;
        self.write_frame(&turn_steer_request_json(
            id,
            &self.thread_id,
            expected_turn_id,
            text,
        ))
        .await?;
        Ok(id)
    }

    /// Write-only `turn/interrupt` against a full turn id.
    pub async fn send_interrupt(&mut self, turn_id: &str) -> Result<u64, ThreadDriverError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_frame(&turn_interrupt_request_json(id, &self.thread_id, turn_id))
            .await?;
        Ok(id)
    }

    /// Write-only `review/start`.
    pub async fn send_review(
        &mut self,
        target: &ReviewTarget,
        delivery: ReviewDelivery,
    ) -> Result<u64, ThreadDriverError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_frame(&crate::codex_inject::review_start_request_json_with_id(
            id,
            &self.thread_id,
            target,
            delivery,
        ))
        .await?;
        Ok(id)
    }

    /// Write one JSON-RPC frame to the shared daemon. One WebSocket text
    /// frame per request; the newline the stdio transport needed is not part
    /// of this protocol.
    async fn write_frame(&mut self, request: &str) -> Result<(), ThreadDriverError> {
        self.sink
            .send(Message::Text(request.to_string().into()))
            .await
            .map_err(|error| {
                ThreadDriverError::Protocol(format!(
                    "codex app-server daemon closed the connection while writing: {error}"
                ))
            })
    }

    /// Record the turn the driver is currently driving (actor path; the
    /// legacy path sets this inside `drive_turn`).
    pub fn note_turn_started(&mut self, turn_id: &str) {
        self.current_turn_id = Some(turn_id.to_string());
    }

    /// Clear `current_turn_id` ONLY when the named turn actually completed,
    /// preserving the drive_turn survivor invariant for the actor path too.
    pub fn note_turn_completed(&mut self, turn_id: &str) {
        if self.current_turn_id.as_deref() == Some(turn_id) {
            self.current_turn_id = None;
        }
    }

    /// Archive this thread history-preservingly (task 3): the codex
    /// app-server's `thread/archive` removes the thread from the ACTIVE
    /// surface while the stored conversation survives and `thread/resume`
    /// (which searches active and archived stores) still opens it. An error
    /// is returned, never swallowed: the caller records a partial outcome
    /// and retries rather than claiming retirement.
    pub async fn archive(&mut self) -> Result<(), ThreadDriverError> {
        let request = thread_archive_request_json(1);
        let answer = self.request_value(1, request).await?;
        // An id-matching reply can still be a refusal: an error frame here
        // means the app-server never took the archive, and reading it as an
        // ack would report a retirement that never happened. The reply is
        // still only a submit receipt; the caller's loaded-list check proves
        // the effect.
        if answer.pointer("/error").is_some() {
            let message = answer
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("no error message");
            return Err(ThreadDriverError::Protocol(format!(
                "thread/archive refused: {message}"
            )));
        }
        Ok(())
    }

    /// The ids on the shared daemon's active surface, read over this
    /// driver's own connection. The proof archive's contract names: an ack
    /// is a submit receipt, so the caller checks this list, not the ack.
    pub async fn loaded_thread_ids(&mut self) -> Result<Vec<String>, ThreadDriverError> {
        let mut ids = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LOADED_PAGES {
            let id = self.next_id;
            self.next_id += 1;
            let value = self
                .request_value(id, loaded_list_request_json(id, cursor.as_deref()))
                .await?;
            let (page, next) = parse_loaded_list_response(&value.to_string())
                .map_err(|why| ThreadDriverError::Protocol(why.to_string()))?;
            ids.extend(page);
            match next {
                None => return Ok(ids),
                Some(next) => cursor = Some(next),
            }
        }
        Ok(ids)
    }

    pub async fn compact(&mut self) -> Result<Value, ThreadDriverError> {
        let id = self.next_id;
        self.next_id += 1;
        let id_value = Value::from(id);
        self.write_frame(&thread_compact_start_request_json(id, &self.thread_id))
            .await?;
        let deadline = Instant::now() + COMPACTION_TIMEOUT;
        let mut acknowledged = false;
        let mut started_items = Vec::new();
        let mut completed_items = HashMap::new();
        loop {
            if acknowledged {
                if let Some(receipt) = started_items
                    .iter()
                    .find_map(|item_id| completed_items.remove(item_id))
                {
                    return crate::context_window::verify_compaction_receipt(
                        &receipt,
                        &self.thread_id,
                    )
                    .map_err(|error| {
                        ThreadDriverError::Protocol(format!(
                            "unverified compaction receipt: {error:?}"
                        ))
                    });
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let value = self.read_value(remaining).await?;
            if is_response_to(&value, &id_value) {
                provider_response(value)?;
                acknowledged = true;
                continue;
            }
            match parse_compaction_lifecycle(&value, &self.thread_id) {
                Some(CompactionLifecycle::Started(turn_id, item_id)) => {
                    started_items.push((turn_id, item_id));
                }
                Some(CompactionLifecycle::Completed(turn_id, item_id, receipt)) => {
                    completed_items.insert((turn_id, item_id), receipt);
                }
                Some(CompactionLifecycle::ContextCompacted(receipt)) => {
                    return crate::context_window::verify_compaction_receipt(
                        &receipt,
                        &self.thread_id,
                    )
                    .map_err(|error| {
                        ThreadDriverError::Protocol(format!(
                            "unverified compaction receipt: {error:?}"
                        ))
                    });
                }
                None => park_frame(&mut self.pending, &mut self.completed_turns, value),
            }
        }
    }

    pub async fn goal_get(&mut self) -> Result<Value, ThreadDriverError> {
        let id = self.next_id;
        self.next_id += 1;
        self.request_value(id, thread_goal_get_request_json(id, &self.thread_id))
            .await
            .and_then(provider_response)
    }

    pub async fn goal_set(
        &mut self,
        objective: &str,
        status: &str,
    ) -> Result<Value, ThreadDriverError> {
        if objective.trim().is_empty() || !matches!(status, "active" | "paused") {
            return Err(ThreadDriverError::Protocol(
                "goal set needs a non-empty objective and active|paused status".into(),
            ));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.request_value(
            id,
            thread_goal_set_request_json(id, &self.thread_id, objective, status),
        )
        .await
        .and_then(provider_response)
    }

    pub async fn goal_get_typed(&mut self) -> Result<Option<NativeGoal>, ThreadDriverError> {
        let value = self.goal_get().await?;
        let goal = parse_goal_value(&value)?;
        if goal
            .as_ref()
            .is_some_and(|goal| goal.thread_id != self.thread_id)
        {
            return Err(ThreadDriverError::Protocol(
                "thread/goal/get returned a different thread id".into(),
            ));
        }
        Ok(goal)
    }

    /// Read one live provider goal without resuming or changing the thread.
    /// Stop hooks use this short direct query to distinguish an active native
    /// continuation from a missing or unreadable goal.
    pub(crate) async fn read_goal_for_stop(
        thread_id: &str,
        timeout: Duration,
    ) -> Result<Option<NativeGoal>, ThreadDriverError> {
        if thread_id.trim().is_empty() || timeout.is_zero() {
            return Err(ThreadDriverError::Protocol(
                "Stop goal read needs an exact thread id and positive timeout".into(),
            ));
        }
        let deadline = Instant::now() + timeout;
        let socket = crate::codex_inject::codex_app_server_socket_path();
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (mut sink, mut stream) =
            tokio::time::timeout(remaining, crate::codex_inject::connect_app_server(&socket))
                .await
                .map_err(|_| ThreadDriverError::Timeout)?
                .map_err(|error| {
                    ThreadDriverError::Protocol(format!(
                        "Codex goal connection unavailable: {error}"
                    ))
                })?;
        let id = Value::from(1);
        let request = thread_goal_get_request_json(1, thread_id);
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::timeout(remaining, sink.send(Message::Text(request.into())))
            .await
            .map_err(|_| ThreadDriverError::Timeout)?
            .map_err(|error| {
                ThreadDriverError::Protocol(format!("Codex goal request write failed: {error}"))
            })?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let frame = tokio::time::timeout(remaining, stream.next())
                .await
                .map_err(|_| ThreadDriverError::Timeout)?;
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(text.trim()).map_err(|_| {
                        ThreadDriverError::Protocol("Codex goal response is not JSON".into())
                    })?;
                    if !is_response_to(&value, &id) {
                        continue;
                    }
                    let value = provider_response(value)?;
                    if let Some(goal) = value
                        .pointer("/result/goal")
                        .or_else(|| value.get("goal"))
                        .filter(|goal| !goal.is_null())
                    {
                        let returned_thread = goal
                            .get("threadId")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                ThreadDriverError::Protocol(
                                    "Codex goal response has no thread id".into(),
                                )
                            })?;
                        if returned_thread != thread_id {
                            return Err(ThreadDriverError::Protocol(format!(
                                "Codex goal response returned {returned_thread}, expected {thread_id}"
                            )));
                        }
                    }
                    return parse_goal_value(&value);
                }
                Some(Ok(_)) => continue,
                Some(Err(error)) => {
                    return Err(ThreadDriverError::Protocol(format!(
                        "Codex goal response read failed: {error}"
                    )))
                }
                None => {
                    return Err(ThreadDriverError::Protocol(
                        "Codex app-server closed before the goal response".into(),
                    ))
                }
            }
        }
    }

    pub async fn goal_set_typed(
        &mut self,
        objective: &str,
        status: GoalStatus,
    ) -> Result<NativeGoal, ThreadDriverError> {
        let status_wire = match status {
            GoalStatus::Active => "active",
            GoalStatus::Paused => "paused",
            GoalStatus::Blocked => "blocked",
            GoalStatus::UsageLimited => "usageLimited",
            GoalStatus::BudgetLimited => "budgetLimited",
            GoalStatus::Completed => "complete",
        };
        if objective.trim().is_empty() || !matches!(status, GoalStatus::Active | GoalStatus::Paused)
        {
            return Err(ThreadDriverError::Protocol(
                "typed goal set needs a non-empty active or paused objective".into(),
            ));
        }
        let id = self.next_id;
        self.next_id += 1;
        let value = self
            .request_value(
                id,
                thread_goal_set_request_json(id, &self.thread_id, objective, status_wire),
            )
            .await
            .and_then(provider_response)?;
        let goal = parse_goal_value(&value)?.ok_or_else(|| {
            ThreadDriverError::Protocol("thread/goal/set returned no typed goal".into())
        })?;
        if goal.thread_id != self.thread_id {
            return Err(ThreadDriverError::Protocol(
                "thread/goal/set returned a different thread id".into(),
            ));
        }
        Ok(goal)
    }

    pub async fn ensure_lead_goal_typed(
        &mut self,
        scope: &str,
        continuation_owner: &str,
    ) -> Result<NativeGoal, ThreadDriverError> {
        let current = self.goal_get_typed().await?;
        ensure_lead_goal(current.as_ref(), scope, continuation_owner)?;
        let objective = lead_objective(scope);
        match current {
            // An Active goal already carrying the lead spelling is done. One
            // still carrying the pre-rename spelling migrates in place, so
            // every goal this ensure returns reads the new words.
            Some(goal) if goal.status == GoalStatus::Active && goal.objective == objective => {
                Ok(goal)
            }
            Some(goal) if goal.status == GoalStatus::Active => {
                let migrated = self.goal_set_typed(&objective, GoalStatus::Active).await?;
                if !migrated.usage.preserves(&goal.usage) {
                    return Err(ThreadDriverError::Protocol(
                        "thread/goal/set did not preserve goal usage".into(),
                    ));
                }
                Ok(migrated)
            }
            Some(goal) if goal.status == GoalStatus::Paused => {
                let resumed = self.goal_set_typed(&objective, GoalStatus::Active).await?;
                if !resumed.usage.preserves(&goal.usage) {
                    return Err(ThreadDriverError::Protocol(
                        "thread/goal/set did not preserve goal usage".into(),
                    ));
                }
                Ok(resumed)
            }
            Some(goal) => Err(ThreadDriverError::Protocol(format!(
                "refusing to reactivate native goal with status {:?}",
                goal.status
            ))),
            None => self.goal_set_typed(&objective, GoalStatus::Active).await,
        }
    }

    /// Unarchive this thread id so `thread/resume` finds it in the same
    /// live store it left. History-preserving in both directions.
    pub async fn unarchive(&mut self, thread_id: &str) -> Result<(), ThreadDriverError> {
        let request = thread_unarchive_request_json(1, thread_id);
        let _answer = self.request(1, request).await?;
        Ok(())
    }

    pub async fn steer(
        &mut self,
        expected_turn_id: &str,
        text: &str,
    ) -> Result<String, ThreadDriverError> {
        let id = self.send_steer(expected_turn_id, text).await?;
        let response = self.wait_for_response(id).await?;
        parse_turn_start_response_value(&response)
    }

    pub async fn interrupt(&mut self, turn_id: &str) -> Result<(), ThreadDriverError> {
        let id = self.send_interrupt(turn_id).await?;
        let response = self.wait_for_response(id).await?;
        if let Some(error) = response.get("error") {
            return Err(ThreadDriverError::Protocol(server_error(error)));
        }
        Ok(())
    }

    /// Await an id-matched response on the LEGACY in-struct read path (the
    /// write already happened in the `send_*` call).
    async fn wait_for_response(&mut self, id: u64) -> Result<Value, ThreadDriverError> {
        let id = Value::from(id);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ThreadDriverError::Timeout);
            }
            let value = self.read_value(remaining).await?;
            if is_response_to(&value, &id) {
                return Ok(value);
            }
            park_frame(&mut self.pending, &mut self.completed_turns, value);
        }
    }

    pub async fn review(
        &mut self,
        target: &ReviewTarget,
        delivery: ReviewDelivery,
    ) -> Result<ReviewResult, ThreadDriverError> {
        let response = self
            .request_value(
                1,
                review_start_request_json(&self.thread_id, target, delivery),
            )
            .await?;
        let (turn_id, review_thread_id) = parse_review_start_response(&response.to_string())
            .map_err(|error| ThreadDriverError::Protocol(error.to_string()))?;
        Ok(ReviewResult {
            turn_id,
            review_thread_id,
        })
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn rollout_path(&self) -> &Path {
        &self.rollout_path
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The posture the server RESOLVED for this thread, for the registry row.
    /// Distinct from the posture the spawn REQUESTED: a `yolo` thread asks for
    /// `danger-full-access` and the app-server can still keep its
    /// workspaceWrite default, so the two disagree and the row must not report
    /// the request as if it were the outcome.
    pub fn resolved_sandbox_posture(&self) -> &str {
        self.resolved_sandbox_type
            .as_deref()
            .unwrap_or(SANDBOX_POSTURE_UNKNOWN)
    }

    /// The writable roots this thread carries onto every `turn/start`.
    pub fn granted_writable_roots(&self) -> &[String] {
        &self.state_dirs
    }

    /// The posture this thread's start or resume REQUESTED. One source for the
    /// registry row and the per-turn policy replay: the entry builder reads it
    /// instead of taking a parallel copy of the same answer.
    pub fn requested_posture(&self) -> &CodexPosture {
        &self.requested
    }

    /// Where the CURRENT turn's sandboxPolicy comes from: `resolved` when the
    /// server reported a posture the turn echoes, `requested` when the server
    /// named no sandbox and the row's own request is replayed instead, and
    /// `profile` when the bounded profile rules and the turn sends none. It
    /// stays `profile` for a thread that lost it, which takes no turn. Named so
    /// a record can tell them apart.
    pub fn turn_policy_source(&self) -> &'static str {
        if self.fenced || self.lost_profile {
            crate::codex_profile::IN_ROW
        } else if self.resolved_sandbox.is_some() {
            "resolved"
        } else {
            "requested"
        }
    }

    /// The pid of the app-server SERVING this thread, which is the shared
    /// daemon. The registry row does NOT record it (thread rows carry
    /// `pid: None`; codex_thread_entry.rs), so the ownership claim ("a codex
    /// thread worker's app-server is the shared daemon's") is provable from
    /// the control socket and `thread/loaded/list`, with no inference from a
    /// process count.
    pub fn pid(&self) -> Option<u32> {
        self.daemon_pid
    }

    pub fn current_turn_id(&self) -> Option<&str> {
        self.current_turn_id.as_deref()
    }

    /// Convert this driver into a single-owner actor and hand back the cheap
    /// command handle. This replaces the old `Arc<Mutex<CodexThread>>` shape,
    /// where `drive_turn` held the guard across a whole (up to `TURN_TIMEOUT`)
    /// turn and every follow-up command queued behind it. One task now owns the
    /// driver exclusively; the connection's read half moves into a dedicated
    /// read pump (a `select!` arm on a frame read is not cancel-safe:
    /// cancellation mid-frame drops buffered bytes and corrupts the stream).
    /// While a turn is
    /// driving, follow-ups STEER rather than block; only the wait for
    /// `turn/completed` is long, and that wait is the actor's idle loop, not a
    /// lock.
    ///
    /// `on_turn_done` fires once per completed turn, from the actor task, for
    /// every submitter class (ask, seed, mail steer) - the daemon uses it for
    /// the `agent_ask_done` event and the `last_message_at` bump.
    ///
    /// `on_turn_phase` fires at the driver's own turn transitions:
    /// [`ThreadTurnPhase::Working`] at the ack and on every keepalive tick
    /// that lands while a turn drives, [`ThreadTurnPhase::Done`] at the
    /// completion. The daemon maps these onto the row's inside-leg report, so
    /// a thread row's status comes from its driver with no pane attached.
    ///
    /// No lane decides this actor's approvals: a pending one waits for
    /// [`CodexThreadActor::answer`] or another client.
    pub fn into_actor(
        self,
        on_turn_done: Arc<dyn Fn(TurnReceipt) + Send + Sync>,
        on_turn_phase: Arc<dyn Fn(ThreadTurnPhase) + Send + Sync>,
    ) -> CodexThreadActor {
        self.into_actor_with(on_turn_done, on_turn_phase, None)
    }

    /// The lane that decides this thread's approvals for `worker`. A posture
    /// whose approval half asks is the user's own rule to be asked.
    pub(crate) fn approval_lane(
        &self,
        home: &crate::paths::AgentsHome,
        worker: &str,
    ) -> ApprovalLane {
        ApprovalLane {
            worker: worker.to_string(),
            cwd: self.cwd.clone(),
            user_rule: self.requested.approval != crate::codex_posture::CodexApproval::Never,
            home: home.clone(),
            hold: crate::opencode_turn::hold_window(&self.cwd),
            decide: Arc::new(crate::thread_permission::decide),
        }
    }

    /// [`CodexThread::into_actor`] with the lane that decides its approvals.
    pub(crate) fn into_actor_with(
        mut self,
        on_turn_done: Arc<dyn Fn(TurnReceipt) + Send + Sync>,
        on_turn_phase: Arc<dyn Fn(ThreadTurnPhase) + Send + Sync>,
        approvals: Option<ApprovalLane>,
    ) -> CodexThreadActor {
        let pid = self.pid();
        let fenced = self.fenced;
        let (cmd_tx, cmd_rx) = mpsc::channel(THREAD_CHANNEL_CAP);
        let (frame_tx, frame_rx) = mpsc::channel(THREAD_CHANNEL_CAP);
        let shared = Arc::new(ActorShared {
            turn_id: std::sync::Mutex::new(self.current_turn_id.clone()),
        });
        let stream = self
            .stream
            .take()
            .expect("the read half is only taken here, once, at actor birth");
        tokio::spawn(read_pump(stream, frame_tx));
        tokio::spawn(actor_task(
            self,
            frame_rx,
            cmd_rx,
            Arc::clone(&shared),
            on_turn_done,
            on_turn_phase,
            approvals,
        ));
        CodexThreadActor {
            tx: cmd_tx,
            pid,
            fenced,
            shared,
        }
    }
}

/// The actor's outbound command surface. Cloning is cheap; the daemon holds
/// one per registry name in `ctx.codex_threads`.
#[derive(Clone)]
pub struct CodexThreadActor {
    tx: mpsc::Sender<ThreadCommand>,
    pid: Option<u32>,
    fenced: bool,
    shared: Arc<ActorShared>,
}

/// Turn-id cell shared between the actor task (writer) and handle holders
/// (readers): the in_flight ask receipt needs the turn id even after the
/// submitter's 90s wait expired. A std Mutex is fine - no await inside.
struct ActorShared {
    turn_id: std::sync::Mutex<Option<String>>,
}

impl ActorShared {
    fn set_turn_id(&self, turn_id: Option<String>) {
        *self.turn_id.lock().expect("turn-id cell poisoned") = turn_id;
    }

    fn current_turn_id(&self) -> Option<String> {
        self.turn_id.lock().expect("turn-id cell poisoned").clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReceipt {
    pub turn_id: String,
    pub status: String,
    pub text: String,
    pub error: Option<Value>,
}

impl From<TurnResult> for TurnReceipt {
    fn from(result: TurnResult) -> Self {
        Self {
            turn_id: result.turn_id,
            status: result.status,
            text: result.text,
            error: result.error,
        }
    }
}

pub enum ThreadCommand {
    /// Drive (or steer into) a turn; `reply` resolves at completion.
    Submit {
        body: String,
        reply: oneshot::Sender<Result<TurnReceipt, String>>,
    },
    /// Interrupt the in-flight turn and report its terminal state.
    Interrupt {
        ack: oneshot::Sender<InterruptOutcome>,
    },
    /// Take over a turn that the server runs and this actor did not start, so
    /// an interrupt can name it.
    Adopt {
        turn_id: String,
        ack: oneshot::Sender<()>,
    },
    /// Start a review turn; the reply is the review receipt.
    Review {
        target: ReviewTarget,
        delivery: ReviewDelivery,
        reply: oneshot::Sender<Result<ReviewResult, String>>,
    },
    /// A person's answer to one approval this thread waits on.
    Answer {
        answer: PersonAnswer,
        reply: oneshot::Sender<Result<AnswerReceipt, ApprovalError>>,
    },
    /// End the actor task and close this driver's connection to the shared
    /// daemon. The ack fires only AFTER the driver is dropped, so a caller
    /// that waits for it never reads a still-connected driver as stopped.
    /// Closing the connection does NOT end the thread: the daemon owns it and
    /// it stays resumable, which is the durability this lane promises.
    Shutdown { ack: oneshot::Sender<()> },
}

type SubmitReplyTx = oneshot::Sender<Result<TurnReceipt, String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterruptOutcome {
    /// No turn was in flight; nothing to interrupt, safe to drop the child.
    NoTurnInFlight,
    /// The interrupted turn reached a terminal status (normally `interrupted`).
    Interrupted(TurnReceipt),
    /// The bounded settle wait expired with the turn still driving. The
    /// caller must not report a clean stop over a live turn. Dropping the
    /// actor closes this driver's connection but does NOT end the turn: the
    /// shared daemon owns the thread and keeps running it, so the honest
    /// report is that the turn was left running, never that a child was
    /// killed.
    Timeout,
}

impl CodexThreadActor {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The turn currently driving, if any - the interrupt handle that
    /// survives a caller-side timeout (the pinned drive_turn invariant).
    pub fn current_turn_id(&self) -> Option<String> {
        self.shared.current_turn_id()
    }

    /// Queue a submit; the returned receiver resolves with the turn receipt at
    /// completion. The CALLER bounds the wait (the daemon's ask uses
    /// [`ask_wait`] and answers `in_flight` on expiry).
    pub async fn submit(
        &self,
        body: String,
    ) -> Result<oneshot::Receiver<Result<TurnReceipt, String>>, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ThreadCommand::Submit {
                body,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "codex thread actor is gone".to_string())?;
        Ok(reply_rx)
    }

    pub async fn interrupt(&self) -> Result<InterruptOutcome, String> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.tx
            .send(ThreadCommand::Interrupt { ack: ack_tx })
            .await
            .map_err(|_| "codex thread actor is gone".to_string())?;
        ack_rx
            .await
            .map_err(|_| "codex thread actor is gone".to_string())
    }

    /// See [`ThreadCommand::Adopt`]. A turn this actor already drives stays.
    /// A gone actor takes nothing, and the interrupt that follows says so.
    pub async fn adopt_turn(&self, turn_id: String) {
        let (ack_tx, ack_rx) = oneshot::channel();
        let adopt = ThreadCommand::Adopt {
            turn_id,
            ack: ack_tx,
        };
        if self.tx.send(adopt).await.is_ok() {
            ack_rx.await.ok();
        }
    }

    pub async fn review(
        &self,
        target: ReviewTarget,
        delivery: ReviewDelivery,
    ) -> Result<ReviewResult, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ThreadCommand::Review {
                target,
                delivery,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "codex thread actor is gone".to_string())?;
        reply_rx
            .await
            .map_err(|_| "codex thread actor is gone".to_string())
            .and_then(|inner| inner)
    }

    /// The server loaded the thread under the bounded profile for this actor.
    pub(crate) fn had_profile_at_load(&self) -> bool {
        self.fenced
    }

    /// The actor ended, so its connection is closed and no command reaches it.
    pub(crate) fn is_gone(&self) -> bool {
        self.tx.is_closed()
    }

    /// Answer the approval `answer` names.
    pub async fn answer(&self, answer: PersonAnswer) -> Result<AnswerReceipt, ApprovalError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ThreadCommand::Answer {
                answer,
                reply: reply_tx,
            })
            .await
            .map_err(|_| ApprovalError::ActorGone)?;
        reply_rx.await.map_err(|_| ApprovalError::ActorGone)?
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.tx
            .send(ThreadCommand::Shutdown { ack: ack_tx })
            .await
            .map_err(|_| "codex thread actor is gone".to_string())?;
        ack_rx
            .await
            .map_err(|_| "codex thread actor is gone".to_string())
    }

    /// A handle whose actor task is already dead: the shape a daemon
    /// restart leaves behind in `ctx.codex_threads`. Test-only.
    #[cfg(test)]
    pub(crate) fn with_dead_actor() -> Self {
        let (tx, rx) = mpsc::channel(THREAD_CHANNEL_CAP);
        drop(rx);
        Self {
            tx,
            pid: None,
            fenced: false,
            shared: Arc::new(ActorShared {
                turn_id: std::sync::Mutex::new(None),
            }),
        }
    }
}

/// Sequential frame pump from the daemon connection's read half into the
/// actor. Owns the reader so the actor's `select!` never holds a cancellable
/// frame read. Channel close (actor gone) or a closed socket ends the task; a
/// closed socket means the SHARED DAEMON went away, and the thread it owns
/// survives that on disk.
async fn read_pump(mut stream: AppServerStream, tx: mpsc::Sender<Value>) {
    loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => {
                let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
                    continue;
                };
                if tx.send(value).await.is_err() {
                    break;
                }
            }
            // Ping/pong/binary carry no protocol payload.
            Some(Ok(_)) => continue,
            Some(Err(_)) | None => break,
        }
    }
}

struct Driving {
    turn_id: String,
    waiters: Vec<oneshot::Sender<Result<TurnReceipt, String>>>,
}

struct ActorCtx {
    driver: CodexThread,
    /// Inbound frames routed while awaiting a response for another id.
    pending: HashMap<u64, Value>,
    /// Completed turns keyed by id: claimed by waiters on match, parked
    /// (capped) when their waiter is gone, claimable by `await_turn_end`.
    completed: HashMap<String, TurnReceipt>,
    driving: Option<Driving>,
    retry: Option<(tokio::time::Instant, Driving)>,
    failures: u32,
    shared: Arc<ActorShared>,
    on_turn_done: Arc<dyn Fn(TurnReceipt) + Send + Sync>,
    on_turn_phase: Arc<dyn Fn(ThreadTurnPhase) + Send + Sync>,
    desk: Desk,
}

async fn actor_task(
    mut driver: CodexThread,
    mut frames: mpsc::Receiver<Value>,
    mut cmds: mpsc::Receiver<ThreadCommand>,
    shared: Arc<ActorShared>,
    on_turn_done: Arc<dyn Fn(TurnReceipt) + Send + Sync>,
    on_turn_phase: Arc<dyn Fn(ThreadTurnPhase) + Send + Sync>,
    approvals: Option<ApprovalLane>,
) {
    // A resumed thread replays its pending approvals, and one can land while
    // the driver still reads its own resume answer.
    let parked = std::mem::take(&mut driver.pending);
    let mut ctx = ActorCtx {
        desk: Desk::new(approvals, &driver.thread_id),
        driver,
        pending: HashMap::new(),
        completed: HashMap::new(),
        driving: None,
        retry: None,
        failures: 0,
        shared,
        on_turn_done,
        on_turn_phase,
    };
    for frame in parked.into_iter().filter(is_server_message) {
        ctx.route_frame(frame);
    }
    // The driver-status keepalive lives as a select arm, NOT a
    // separate task: a separate task would hold a `cmd_tx` clone forever, and
    // `cmds.recv()` would then never answer None - the "every handle dropped"
    // exit the arm below promises would be unreachable. A turn drives while
    // the actor sits at this loop (the completion routes through the frame
    // arm), so the tick is observable exactly while it matters; only the
    // bounded interrupt-settle wait pauses it.
    let mut next_keepalive = tokio::time::Instant::now() + thread_turn_refresh();
    let mut waiting = false;
    loop {
        let retry_at = ctx.retry.as_ref().map(|(at, _)| *at);
        let lapse_at = ctx.desk.next_deadline();
        tokio::select! {
            _ = sleep_until_some(retry_at) => ctx.retry_turn(&mut frames).await,
            _ = sleep_until_some(lapse_at) => ctx.deny_lapsed(&mut frames).await,
            Some((id, answer)) = ctx.desk.verdicts.recv() => {
                ctx.apply_verdict(&id, answer, &mut frames).await;
            }
            _ = tokio::time::sleep_until(next_keepalive) => {
                next_keepalive = tokio::time::Instant::now() + thread_turn_refresh();
                let waits = ctx.desk.user_waits();
                if waits || ctx.driving.is_some() || ctx.retry.is_some() {
                    // Rewrite `working` while a turn drives so a turn longer
                    // than the report's ttl never ages to Unmeasured. The
                    // check runs in the actor loop, so a tick landing after
                    // the completion fires nothing.
                    (ctx.on_turn_phase)(if waits {
                        ThreadTurnPhase::Blocked
                    } else {
                        ThreadTurnPhase::Working
                    });
                }
            }
            cmd = cmds.recv() => {
                match cmd {
                    None => {
                        // Every handle dropped; end the actor and close the
                        // connection. The daemon-owned thread outlives this.
                        ctx.fail_waiters("codex thread actor handles all dropped");
                        // The approval record stays: the server replays what
                        // is pending to the next actor of this thread.
                        return;
                    }
                    Some(ThreadCommand::Shutdown { ack }) => {
                        ctx.fail_waiters("codex thread actor shut down");
                        ctx.desk.close();
                        // Closes this driver's connection to the shared
                        // daemon, before the ack, so a caller that waits for
                        // the ack never reads a still-connected driver as
                        // stopped. The THREAD survives: the daemon owns it.
                        drop(ctx.driver);
                        let _ = ack.send(());
                        return;
                    }
                    Some(cmd) => ctx.handle_command(cmd, &mut frames).await,
                }
                // The next command resumes the thread and asks the server
                // again whether it has the profile.
                if ctx.driver.lost_profile && ctx.driving.is_none() {
                    ctx.fail_waiters("codex thread has no current profile");
                    return;
                }
            }
            frame = frames.recv() => {
                match frame {
                    None => {
                        // The connection closed: the SHARED daemon is gone.
                        // The thread itself is still on disk and resumable.
                        ctx.fail_waiters("codex app-server daemon closed the connection");
                        // The approval record stays, as above: the server may
                        // still hold the request for whoever reattaches.
                        return;
                    }
                    Some(frame) => ctx.route_frame(frame),
                }
            }
        }
        // Every way a wait starts or ends passes here, so the mark follows at
        // once and does not wait for the next keepalive.
        let waits = ctx.desk.user_waits();
        if waits != waiting {
            waiting = waits;
            if waits {
                (ctx.on_turn_phase)(ThreadTurnPhase::Blocked);
            } else if ctx.driving.is_some() {
                (ctx.on_turn_phase)(ThreadTurnPhase::Working);
            }
        }
    }
}

async fn sleep_until_some(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

enum TurnEnd {
    /// The turn reached a terminal state; waiters were resolved by routing.
    Ended,
    /// The bound expired with the turn still driving.
    TimedOut,
}

impl ActorCtx {
    /// File one inbound frame without parsing anything twice: id-matched
    /// responses park by id; `turn/completed` notifications settle the driving
    /// turn (or park, capped, when nobody waits on it). A server REQUEST goes
    /// to the approval desk: its id is the server's own and can equal one fno
    /// is waiting on.
    fn route_frame(&mut self, frame: Value) {
        self.driver.note_limits(&frame);
        if let Some(id) = frame.pointer("/id") {
            if is_server_message(&frame) {
                self.desk.receive(frame);
            } else if let Some(id) = id.as_u64() {
                self.pending.insert(id, frame);
            }
            return;
        }
        if let Some(id) = codex_approval::resolved_request_id(&frame) {
            self.desk.resolved(&id);
            return;
        }
        self.desk.note_started(&frame);
        if let Some(result) = parse_turn_completed_value(&frame) {
            self.complete_turn(result);
        }
        // Every other notification (turn/event noise) is dropped: the rollout
        // on disk is the durable record.
    }

    fn complete_turn(&mut self, result: TurnResult) {
        let turn_id = result.turn_id.clone();
        self.desk.turn_ended(&turn_id);
        let receipt: TurnReceipt = result.into();
        self.park_completed(turn_id.clone(), receipt.clone());
        // take(), not take()-then-filter: a completion for a turn nobody
        // drives (the review lane's own turn id, or a stale completion racing
        // the steer-precondition retry) must stay parked telemetry above -
        // stripping the driving value here dropped its waiters unresolved
        // and left the shared turn id stale.
        let Some(driving) = self.driving.take_if(|driving| driving.turn_id == turn_id) else {
            return;
        };
        self.driver.note_turn_completed(&turn_id);
        self.shared.set_turn_id(None);
        if receipt.status == "failed" || receipt.error.is_some() {
            (self.on_turn_done)(receipt);
            (self.on_turn_phase)(ThreadTurnPhase::Working);
            self.schedule_retry(driving);
            return;
        }
        self.failures = 0;
        for waiter in driving.waiters {
            let _ = waiter.send(Ok(receipt.clone()));
        }
        (self.on_turn_phase)(ThreadTurnPhase::Done);
        (self.on_turn_done)(receipt);
    }

    fn park_completed(&mut self, turn_id: String, receipt: TurnReceipt) {
        if self.completed.len() >= COMPLETED_PARK_CAP {
            // Drop an arbitrary parked entry: an unclaimed completion is
            // telemetry (the rollout holds the real record), and an unbounded
            // map would grow on every waiter-gone completion.
            if let Some(oldest) = self.completed.keys().next().cloned() {
                self.completed.remove(&oldest);
            }
        }
        self.completed.insert(turn_id, receipt);
    }

    fn fail_waiters(&mut self, message: &str) {
        let retry = self.retry.take().map(|(_, driving)| driving);
        if let Some(driving) = self.driving.take().or(retry) {
            self.shared.set_turn_id(None);
            for waiter in driving.waiters {
                // The error names the turn and reads as a RESTART of the
                // daemon-owned thread, never as a failed turn: the thread
                // and its transcript survive, and a sender that believed
                // the turn itself failed would report a lie upstream.
                let _ = waiter.send(Err(format!(
                    "{message} (turn {turn}; the daemon-owned thread and its transcript survive)",
                    turn = driving.turn_id,
                )));
            }
        }
    }

    fn schedule_retry(&mut self, driving: Driving) {
        self.failures = self.failures.saturating_add(1);
        let delay = Duration::from_secs((5u64 << self.failures.min(7).saturating_sub(1)).min(300));
        self.retry = Some((tokio::time::Instant::now() + delay, driving));
    }

    async fn retry_turn(&mut self, frames: &mut mpsc::Receiver<Value>) {
        let Some((_, previous)) = self.retry.take() else {
            return;
        };
        let (reply, _discard) = oneshot::channel();
        self.start_turn(
            "The previous turn ended on a backend error. Continue the assigned work from the last completed step; preserve existing changes.".into(),
            reply, frames,
        ).await;
        if let Some(driving) = self.driving.as_mut() {
            driving.waiters = previous.waiters;
        } else {
            for waiter in previous.waiters {
                let _ = waiter.send(Err("codex recovery was not confirmed; the unfinished thread remains available to the watchdog".into()));
            }
        }
    }

    fn turn_ended(&self, turn_id: &str) -> bool {
        match &self.driving {
            Some(driving) => driving.turn_id != turn_id,
            None => true,
        }
    }

    /// Await one id-matched response, routing every frame that arrives first
    /// (a completion for the driving turn still resolves its waiters).
    async fn await_response(
        &mut self,
        id: u64,
        frames: &mut mpsc::Receiver<Value>,
    ) -> Result<Value, String> {
        self.await_response_bounded(id, frames, REQUEST_TIMEOUT)
            .await
    }

    /// [`Self::await_response`] under a caller-supplied bound, so one shared
    /// deadline can span a response wait and the turn settle that follows it.
    async fn await_response_bounded(
        &mut self,
        id: u64,
        frames: &mut mpsc::Receiver<Value>,
        bound: Duration,
    ) -> Result<Value, String> {
        if let Some(value) = self.pending.remove(&id) {
            return Ok(value);
        }
        let deadline = Instant::now() + bound;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("codex app-server response timed out".into());
            }
            let frame = match tokio::time::timeout(remaining, frames.recv()).await {
                Ok(Some(frame)) => frame,
                Ok(None) => return Err("codex app-server closed stdout".into()),
                Err(_) => return Err("codex app-server response timed out".into()),
            };
            self.route_frame(frame);
            if let Some(value) = self.pending.remove(&id) {
                return Ok(value);
            }
        }
    }

    /// Await a turn's terminal state. `Ended` means routing already resolved
    /// the waiters; the receipt itself stays claimable from the completed map.
    async fn await_turn_end(
        &mut self,
        turn_id: &str,
        bound: Duration,
        frames: &mut mpsc::Receiver<Value>,
    ) -> TurnEnd {
        if self.turn_ended(turn_id) {
            return TurnEnd::Ended;
        }
        let deadline = Instant::now() + bound;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return TurnEnd::TimedOut;
            }
            match tokio::time::timeout(remaining, frames.recv()).await {
                Ok(Some(frame)) => {
                    self.route_frame(frame);
                    if self.turn_ended(turn_id) {
                        return TurnEnd::Ended;
                    }
                }
                // Channel closed: no further frame can end the turn.
                Ok(None) => {
                    return if self.turn_ended(turn_id) {
                        TurnEnd::Ended
                    } else {
                        TurnEnd::TimedOut
                    }
                }
                // Elapsed slice with no frame; loop re-checks the deadline.
                Err(_) => continue,
            }
        }
    }

    async fn handle_command(&mut self, cmd: ThreadCommand, frames: &mut mpsc::Receiver<Value>) {
        match cmd {
            ThreadCommand::Submit { body, reply } => self.handle_submit(body, reply, frames).await,
            ThreadCommand::Interrupt { ack } => {
                let outcome = self.handle_interrupt(frames).await;
                let _ = ack.send(outcome);
            }
            ThreadCommand::Adopt { turn_id, ack } => {
                if self.driving.is_none() {
                    // A pending retry is over: another turn runs now.
                    self.fail_waiters("codex turn retry interrupted");
                    self.driver.note_turn_started(&turn_id);
                    self.shared.set_turn_id(Some(turn_id.clone()));
                    self.driving = Some(Driving {
                        turn_id,
                        waiters: Vec::new(),
                    });
                }
                let _ = ack.send(());
            }
            ThreadCommand::Review {
                target,
                delivery,
                reply,
            } => {
                let result = match self.driver.send_review(&target, delivery).await {
                    Ok(id) => self.await_response(id, frames).await.and_then(|response| {
                        parse_review_start_response(&response.to_string())
                            .map(|(turn_id, review_thread_id)| ReviewResult {
                                turn_id,
                                review_thread_id,
                            })
                            .map_err(|error| error.to_string())
                    }),
                    Err(error) => Err(error.to_string()),
                };
                let _ = reply.send(result);
            }
            ThreadCommand::Answer { answer, reply } => {
                let outcome = self.answer_for_user(answer, frames).await;
                // The caller hung up; the answer already landed or was refused.
                drop(reply.send(outcome));
            }
            ThreadCommand::Shutdown { .. } => unreachable!("handled in the select arm"),
        }
    }

    async fn answer_for_user(
        &mut self,
        answer: PersonAnswer,
        frames: &mut mpsc::Receiver<Value>,
    ) -> Result<AnswerReceipt, ApprovalError> {
        let approval = self.desk.pick(&answer)?.clone();
        let note = (answer.choice == Choice::Deny)
            .then(|| codex_approval::denied_note(&approval, &answer.caller));
        self.reply_approval(&approval, answer.choice, note, frames)
            .await
    }

    async fn apply_verdict(
        &mut self,
        id: &Value,
        answer: Answer,
        frames: &mut mpsc::Receiver<Value>,
    ) {
        let (choice, note) = match answer {
            Answer::HoldForUser { question_id } => return self.desk.hold(id, question_id),
            Answer::Allow => (Choice::AllowOnce, None),
            Answer::ModelNote(note) => (Choice::Deny, Some(note)),
        };
        // Absent: a person or a viewer answered while the ladder decided.
        if let Some(approval) = self.desk.find(id).cloned() {
            self.reply_or_journal(&approval, choice, note, frames).await;
        }
    }

    /// Deny every approval whose hold window is over.
    async fn deny_lapsed(&mut self, frames: &mut mpsc::Receiver<Value>) {
        while let Some(approval) = self.desk.take_expired() {
            let note = codex_approval::lapsed_note(&approval);
            self.reply_or_journal(&approval, Choice::Deny, Some(note), frames)
                .await;
        }
    }

    async fn reply_or_journal(
        &mut self,
        approval: &Approval,
        choice: Choice,
        note: Option<String>,
        frames: &mut mpsc::Receiver<Value>,
    ) {
        match self.reply_approval(approval, choice, note, frames).await {
            Ok(_) | Err(ApprovalError::AnsweredElsewhere) => {}
            Err(error) => self
                .desk
                .journal_failure(&approval.request_id, &error.to_string()),
        }
    }

    /// Send one response under the server's own request id, then wait for the
    /// server to say it resolved. A note goes first: the server takes a steer
    /// while the approval is pending, and the model then reads the reason
    /// together with the denial.
    async fn reply_approval(
        &mut self,
        approval: &Approval,
        choice: Choice,
        note: Option<String>,
        frames: &mut mpsc::Receiver<Value>,
    ) -> Result<AnswerReceipt, ApprovalError> {
        let id = &approval.request_id;
        let response = self.desk.response(id, choice)?;
        if let Some(note) = note.filter(|_| approval.thread_id == self.driver.thread_id) {
            if let Ok(steer) = self.driver.send_steer(&approval.turn_id, &note).await {
                // The denial stands with or without its reason, so a refused
                // or unanswered steer changes nothing here.
                self.await_response_bounded(steer, frames, APPROVAL_ACK)
                    .await
                    .ok();
            }
        }
        // A viewer's answer may already wait unread behind this command.
        while let Ok(frame) = frames.try_recv() {
            self.route_frame(frame);
        }
        if self.desk.find(id).is_none() {
            return Err(ApprovalError::AnsweredElsewhere);
        }
        self.driver
            .write_frame(&response)
            .await
            .map_err(|error| ApprovalError::Write(error.to_string()))?;
        self.desk.answered(id, choice);
        let deadline = tokio::time::Instant::now() + APPROVAL_ACK;
        while self.desk.awaiting.is_some() {
            match tokio::time::timeout_at(deadline, frames.recv()).await {
                Ok(Some(frame)) => self.route_frame(frame),
                Ok(None) | Err(_) => break,
            }
        }
        Ok(AnswerReceipt {
            request_id: id.clone(),
            turn_id: approval.turn_id.clone(),
            item_id: approval.item_id.clone(),
            approval: approval.token.clone(),
            scope: approval.scope.clone().unwrap_or_default(),
            answer: choice.as_str(),
            resolved: self.desk.awaiting.take().is_none(),
        })
    }

    async fn handle_submit(
        &mut self,
        body: String,
        reply: SubmitReplyTx,
        frames: &mut mpsc::Receiver<Value>,
    ) {
        let driving_turn = self.driving.as_ref().map(|driving| driving.turn_id.clone());
        match driving_turn {
            // Idle: drive a fresh turn. The reply resolves when the completion
            // routes in the main loop.
            None => self.start_turn(body, reply, frames).await,
            Some(expected) => {
                // Driving: steer into the in-flight turn instead of queueing
                // behind it. The steer ack returns in milliseconds; the
                // submitter rides the shared completion.
                let sent = self.driver.send_steer(&expected, &body).await;
                let ack = match sent {
                    Ok(id) => self.await_response(id, frames).await,
                    Err(error) => Err(error.to_string()),
                };
                // An error PAYLOAD is an Err here: a failed expectedTurnId
                // precondition arrives as a well-formed response with an
                // `error` body, not as a transport failure.
                let ack = ack.and_then(|response| {
                    if response.get("error").is_some() {
                        Err("turn/steer was refused".to_string())
                    } else {
                        Ok(response)
                    }
                });
                match ack {
                    Ok(_) => {
                        // The turn may have COMPLETED while the steer exchange
                        // ran (routing resolved the waiters and cleared
                        // `driving`); only attach the waiter to a live turn.
                        let still_driving = self
                            .driving
                            .as_mut()
                            .filter(|driving| driving.turn_id == expected);
                        match still_driving {
                            Some(driving) => {
                                driving.waiters.push(reply);
                            }
                            None => self.start_turn(body, reply, frames).await,
                        }
                    }
                    Err(_) => {
                        // Steer failed its expectedTurnId precondition: the
                        // turn completed in the race window. Drain the old
                        // completion (bounded) so its waiters resolve, then
                        // retry ONCE as a fresh turn/start - the submitter
                        // still gets a reply either way.
                        match self
                            .await_turn_end(&expected, TURN_SETTLE_TIMEOUT, frames)
                            .await
                        {
                            TurnEnd::Ended => {}
                            TurnEnd::TimedOut => {
                                let message = format!(
                                    "turn {expected} completed without a receipt and the \
                                     completion never arrived"
                                );
                                if let Some(driving) = self.driving.take() {
                                    self.shared.set_turn_id(None);
                                    for waiter in driving.waiters {
                                        let _ = waiter.send(Err(message.clone()));
                                    }
                                }
                            }
                        }
                        self.start_turn(body, reply, frames).await;
                    }
                }
            }
        }
    }

    async fn start_turn(
        &mut self,
        body: String,
        reply: SubmitReplyTx,
        frames: &mut mpsc::Receiver<Value>,
    ) {
        // A notice that is here already counts for this turn.
        while let Ok(frame) = frames.try_recv() {
            self.route_frame(frame);
        }
        let retry = self.retry.take();
        let sent = self.driver.send_turn_start(&body).await;
        let response = match sent {
            Ok(id) => self.await_response(id, frames).await,
            Err(error) => Err(error.to_string()),
        };
        match response
            .and_then(|value| parse_turn_start_response_value(&value).map_err(|e| e.to_string()))
        {
            Ok(turn_id) => {
                self.driver.note_turn_started(&turn_id);
                self.shared.set_turn_id(Some(turn_id.clone()));
                self.driving = Some(Driving {
                    turn_id,
                    waiters: vec![reply],
                });
                if let Some((_, previous)) = retry {
                    self.driving
                        .as_mut()
                        .expect("accepted turn")
                        .waiters
                        .extend(previous.waiters);
                }
                (self.on_turn_phase)(ThreadTurnPhase::Working);
            }
            Err(error) => {
                if let Some((_, previous)) = retry {
                    for waiter in previous.waiters {
                        let _ = waiter.send(Err(error.clone()));
                    }
                }
                let _ = reply.send(Err(error));
            }
        }
    }

    async fn handle_interrupt(&mut self, frames: &mut mpsc::Receiver<Value>) -> InterruptOutcome {
        if self.retry.is_some() {
            self.fail_waiters("codex turn retry interrupted");
            return InterruptOutcome::NoTurnInFlight;
        }
        let driving = self.driving.as_ref().map(|driving| driving.turn_id.clone());
        let Some(turn_id) = driving.or_else(|| self.desk.waiting_turn()) else {
            return InterruptOutcome::NoTurnInFlight;
        };
        // See the pinned drive_turn invariant: `turn_id` here IS the surviving
        // interrupt handle, also after any caller-side timeout.
        // The RPC ack wait and the settle wait share one deadline: stacked
        // full bounds once let the actor outlive the daemon's outer stop
        // bound, which stalled the shutdown ack past the client's deadline.
        let deadline = Instant::now() + interrupt_total_bound();
        let sent = self.driver.send_interrupt(&turn_id).await;
        let ack = match sent {
            Ok(id) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                self.await_response_bounded(id, frames, remaining).await
            }
            Err(error) => Err(error.to_string()),
        };
        match ack {
            Ok(response) if response.get("error").is_none() => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match self.await_turn_end(&turn_id, remaining, frames).await {
                    TurnEnd::Ended => {
                        let receipt = self.completed.remove(&turn_id).unwrap_or(TurnReceipt {
                            turn_id: turn_id.clone(),
                            status: "interrupted".into(),
                            text: String::new(),
                            error: None,
                        });
                        InterruptOutcome::Interrupted(receipt)
                    }
                    TurnEnd::TimedOut => InterruptOutcome::Timeout,
                }
            }
            _ => {
                // The interrupt RPC failed - commonly because the turn
                // completed and routing already ended it mid-exchange.
                if self.turn_ended(&turn_id) {
                    let receipt = self.completed.remove(&turn_id).unwrap_or(TurnReceipt {
                        turn_id: turn_id.clone(),
                        status: "completed".into(),
                        text: String::new(),
                        error: None,
                    });
                    InterruptOutcome::Interrupted(receipt)
                } else {
                    InterruptOutcome::Timeout
                }
            }
        }
    }
}

/// What a fenced-token list carries onto the codex thread lane.
pub struct HarnessCarry {
    /// `-c`/`--config key=value` pairs. Keys stay dotted strings (the
    /// app-server owns their meaning); values parse as TOML like the codex
    /// CLI, and a non-TOML value stays a string.
    pub config: serde_json::Map<String, Value>,
    /// `--add-dir` roots, appended to the state-root grant.
    pub add_dirs: Vec<String>,
    /// `--model`/`-m`: the thread's model, the last one winning.
    pub model: Option<String>,
    /// `--effort`: the reasoning level, read as the typed effort axis.
    pub effort: Option<String>,
    /// `--permission-mode`: codex's `sandbox:approval` pair or a shortcut,
    /// read as the typed permission axis.
    pub permission_mode: Option<String>,
    /// `--image`/`-i`: local images the seed turn attaches.
    pub images: Vec<String>,
    /// The row's own `-c bypass_hook_trust=...` value, split out so a load
    /// can honor the operator's choice without carrying every config key.
    pub bypass_hook_trust: Option<Value>,
}

/// Parse the fenced `--` tokens a spawn routed to this lane. Only the
/// spellings the codex CLI itself takes are accepted: `-c`/`--config
/// key=value`, `--add-dir <dir>`, `--model`/`-m <model>`, `--effort <level>`
/// and `--permission-mode <mode>` (the last two are the typed axes), two-token or
/// `=`-joined on the long
/// forms. Anything else is a front-door contract break - the spawn front
/// door demotes a flag this lane cannot carry to the pane, so a stray token
/// here is a router bug - and is refused by name rather than dropped
/// silently.
pub fn parse_harness_args(tokens: &[String]) -> Result<HarnessCarry, String> {
    fn toml_value(raw: &str) -> Value {
        // `toml::from_str` reads a DOCUMENT, so a bare value like `true`
        // needs a key to hang off; the wrap is local to this parse.
        toml::from_str::<toml::Table>(&format!("v = {raw}"))
            .ok()
            .and_then(|table| table.get("v").cloned())
            .and_then(|parsed| serde_json::to_value(parsed).ok())
            .unwrap_or_else(|| json!(raw))
    }
    let mut carry = HarnessCarry {
        config: serde_json::Map::new(),
        add_dirs: Vec::new(),
        model: None,
        effort: None,
        permission_mode: None,
        images: Vec::new(),
        bypass_hook_trust: None,
    };
    fn carry_config_value(carry: &mut HarnessCarry, key: &str, value: Value) {
        // The bypass value rides alone on ThreadRecord, so a load can honor
        // the operator's own choice without carrying every `-c` key.
        if key == "bypass_hook_trust" {
            carry.bypass_hook_trust = Some(value.clone());
        }
        carry.config.insert(key.to_string(), value);
    }
    let mut values = tokens.iter();
    while let Some(token) = values.next() {
        let (flag, inline): (&str, Option<&str>) = match token.split_once('=') {
            Some((flag, rest))
                if matches!(
                    flag,
                    "--config"
                        | "--add-dir"
                        | "--model"
                        | "--effort"
                        | "--permission-mode"
                        | "--image"
                ) =>
            {
                (flag, Some(rest))
            }
            _ => (token.as_str(), None),
        };
        match (flag, inline) {
            ("--add-dir", Some(dir)) => carry.add_dirs.push(dir.to_string()),
            ("--image", Some(path)) => carry.images.push(path.to_string()),
            ("--image" | "-i", None) => match values.next() {
                Some(path) => carry.images.push(path.clone()),
                None => return Err(format!("{flag} arrives with no image path")),
            },
            ("--model", Some(model)) => carry.model = Some(model.to_string()),
            ("--effort" | "--permission-mode", inline) => {
                let value = match inline {
                    Some(v) => v.to_string(),
                    None => values
                        .next()
                        .cloned()
                        .ok_or_else(|| format!("{flag} arrives with no value"))?,
                };
                if flag == "--effort" {
                    carry.effort = Some(value);
                } else {
                    carry.permission_mode = Some(value);
                }
            }
            ("--model", None) | ("-m", None) => match values.next() {
                Some(model) => carry.model = Some(model.clone()),
                None => return Err(format!("{flag} arrives with no model")),
            },
            ("--add-dir", None) => match values.next() {
                Some(dir) => carry.add_dirs.push(dir.clone()),
                None => return Err("--add-dir arrives with no directory".into()),
            },
            ("-c", None) | ("--config", None) => {
                let Some(pair) = values.next() else {
                    return Err(format!("config flag {flag} arrives with no key=value pair"));
                };
                let Some((key, raw)) = pair.split_once('=') else {
                    return Err(format!("config value {pair:?} is not key=value"));
                };
                carry_config_value(&mut carry, key, toml_value(raw));
            }
            ("--config", Some(rest)) => {
                let Some((key, raw)) = rest.split_once('=') else {
                    return Err(format!("config value {rest:?} is not key=value"));
                };
                carry_config_value(&mut carry, key, toml_value(raw));
            }
            _ => {
                return Err(format!(
                    "harness token {token:?} is not one the codex thread lane carries \
                     (-c/--config key=value, --add-dir dir, --model model, --effort level, --permission-mode mode, --image path); the spawn front door owns \
                     the -- fence and should have routed it to the pane"
                ));
            }
        }
    }
    Ok(carry)
}

/// The MCP servers an fno-spawned codex thread starts WITHOUT:
/// `mcp_servers.<name>.enabled=false` rides every worker's `thread/start` and
/// `thread/resume` config map. The codex app-server spawns one MCP server
/// process per loaded thread and reaps none of them, so a worker lane that
/// never calls a server still pays its process for the daemon's whole life
/// (measured 2026-11-06: one `rea` npm child per thread, 15 children under
/// the daemon against 9 loaded threads). A spawn that names
/// `mcp_servers.<name>.` itself keeps every key it set. Only a server the
/// codex config defines lands disabled: codex rejects a bare
/// `enabled=false` for an absent server ("invalid transport"), so a machine
/// without `rea` would fail every worker spawn.
const WORKER_DISABLED_MCP_SERVERS: &[&str] = &["rea"];

fn merged_thread_config(
    config: Option<&serde_json::Map<String, Value>>,
    defines: impl Fn(&str) -> bool,
) -> Option<serde_json::Map<String, Value>> {
    let mut merged = config.cloned().unwrap_or_default();
    for name in WORKER_DISABLED_MCP_SERVERS {
        let prefix = format!("mcp_servers.{name}.");
        if merged.keys().any(|key| key.starts_with(&prefix)) || !defines(name) {
            continue;
        }
        merged.insert(format!("mcp_servers.{name}.enabled"), Value::Bool(false));
    }
    Some(merged)
}

/// Whether the codex config layers a worker thread in `cwd` reads define
/// `[mcp_servers.<name>]`: `$CODEX_HOME/config.toml` and the project's
/// `.codex/config.toml`. A missing or unreadable file defines nothing.
fn codex_defines_mcp_server(name: &str, cwd: &Path) -> bool {
    let home = crate::codex_store::codex_home().map(|home| home.join("config.toml"));
    [home, Some(cwd.join(".codex").join("config.toml"))]
        .into_iter()
        .flatten()
        .any(|path| {
            std::fs::read_to_string(path).is_ok_and(|text| config_defines_mcp_server(&text, name))
        })
}

/// The pure half of [`codex_defines_mcp_server`]: `text` is a codex
/// config.toml. Unparseable text defines nothing.
fn config_defines_mcp_server(text: &str, name: &str) -> bool {
    text.parse::<toml::Table>().is_ok_and(|table| {
        table
            .get("mcp_servers")
            .and_then(toml::Value::as_table)
            .is_some_and(|servers| servers.contains_key(name))
    })
}

/// The hook-trust bypass posture the thread lane carries in its `config` map.
///
/// CLI lanes pass `--dangerously-bypass-hook-trust`; a daemon-hosted thread
/// cannot take a flag, so the lane forwards the same `bypass_hook_trust`
/// override codex exec itself forwards for a bypassed config. Without it a
/// plugin update flips every fno hook to modified and an unattended worker
/// runs with no fno hooks at all. Gated on the same codex version the CLI
/// flag needs, so an older codex gets the byte-identical frame it parses.
fn thread_hook_trust_bypass() -> bool {
    !crate::codex_ask::hook_trust_flag().is_empty()
}

/// Merge the bypass into the caller's config. A caller-supplied
/// `-c bypass_hook_trust=false` wins. `bypass: false` returns the input
/// untouched, keeping absent and empty configs absent and empty.
fn config_with_hook_trust_bypass(
    config: Option<&serde_json::Map<String, Value>>,
    bypass: bool,
) -> Option<serde_json::Map<String, Value>> {
    if !bypass || config.is_some_and(|config| config.contains_key("bypass_hook_trust")) {
        return config.cloned();
    }
    let mut merged = config.cloned().unwrap_or_default();
    merged.insert("bypass_hook_trust".to_string(), Value::Bool(true));
    Some(merged)
}

/// A worker thread starts with codex memory off and every plugin but one fno
/// off; a caller-supplied key wins.
fn config_with_memories_off(
    config: Option<serde_json::Map<String, Value>>,
) -> Option<serde_json::Map<String, Value>> {
    let mut merged = config.unwrap_or_default();
    merged
        .entry(crate::codex_ask::WORKER_MEMORIES_KEY.to_string())
        .or_insert(Value::Bool(false));
    if let Some(plugins) = crate::spawn::codex_blank_slate::plugin_off_object_for_user() {
        merged.entry("plugins".to_string()).or_insert(plugins);
    }
    Some(merged)
}

/// The config any fno client loads a worker thread with: the caller's base,
/// the hook-trust bypass, memories and other plugins off, the MCP merge.
/// `None` when nothing survives the empty filter, so a frame keeps no
/// `config` key. Read off the async loop: it reads two config files, and the
/// first call in a process runs `codex --version`.
pub(crate) fn worker_config(
    base: Option<&serde_json::Map<String, Value>>,
    cwd: &Path,
) -> Option<serde_json::Map<String, Value>> {
    let config = config_with_hook_trust_bypass(base, thread_hook_trust_bypass());
    let config = config_with_memories_off(config);
    merged_thread_config(config.as_ref(), |name| codex_defines_mcp_server(name, cwd))
        .filter(|config| !config.is_empty())
}

fn wants_profile(posture: &CodexPosture) -> bool {
    posture.sandbox == crate::codex_posture::CodexSandbox::WorkspaceWrite
        && crate::codex_profile::worth_asking()
}

/// The profile a bounded thread starts and resumes with. `None` for any other
/// posture, and where this machine or folder keeps the older setting. A repo
/// whose git does not answer is an error, not a reason to use the older one.
/// The grants and the profile come from git, so both are read off the async
/// loop.
async fn bounded_profile(
    cwd: &Path,
    posture: &CodexPosture,
    config: Option<&serde_json::Map<String, Value>>,
    granted: impl FnOnce(&Path) -> Vec<String> + Send + 'static,
) -> Result<Option<Profile>, ThreadDriverError> {
    if !wants_profile(posture) {
        return Ok(None);
    }
    let typed = crate::codex_profile::Typed::in_map(config);
    let cwd = cwd.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let granted = granted(&cwd);
        profile_for(&cwd, typed, granted)
    })
    .await
    .map_err(|error| ThreadDriverError::Protocol(format!("profile read failed: {error}")))?
}

fn profile_for(
    cwd: &Path,
    mut typed: crate::codex_profile::Typed,
    granted: Vec<String>,
) -> Result<Option<Profile>, ThreadDriverError> {
    if !cwd.is_dir() {
        return Err(ThreadDriverError::Protocol(format!(
            "the worker's folder {} is gone",
            cwd.display()
        )));
    }
    if let Some(relative) = granted.iter().find(|root| !Path::new(root).is_absolute()) {
        return Err(ThreadDriverError::Protocol(format!(
            "--add-dir {relative} is not an absolute path. Name the full path"
        )));
    }
    typed.roots.extend(granted);
    let no_answer = || {
        ThreadDriverError::Protocol(
            "codex did not say what your sandbox settings allow, so the worker's sandbox cannot \
             be built. Try again"
                .into(),
        )
    };
    let open = match crate::codex_profile::Open::thread(cwd, &typed) {
        Some(open) => open,
        // A Linux machine can refuse codex its mounts, and codex then runs
        // nothing. The worker starts as it does without the profile, and the
        // spawn printed a line.
        None if crate::codex_hidden::mounts() => return Ok(None),
        None => return Err(no_answer()),
    };
    let profile = crate::codex_profile::definition(cwd, &typed.roots, open);
    if profile.is_none() && crate::codex_profile::is_in_a_repo(cwd) {
        return Err(ThreadDriverError::Protocol(format!(
            "git gave no answer in {}, so the worker's sandbox cannot be built. Try again",
            cwd.display()
        )));
    }
    match profile.as_ref().map(|profile| profile.check(&typed, cwd)) {
        Some(Kept::No(why)) => Err(ThreadDriverError::Protocol(why)),
        Some(Kept::Unknown) if crate::codex_hidden::mounts() => Ok(None),
        Some(Kept::Unknown) => Err(no_answer()),
        Some(Kept::Yes) | None => Ok(profile),
    }
}

/// [`crate::codex_blocked::why_no_profile`] off the async loop.
pub(crate) async fn why_no_profile(cwd: &Path) -> Option<String> {
    let cwd = cwd.to_path_buf();
    let why = tokio::task::spawn_blocking(move || crate::codex_blocked::why_no_profile(&cwd));
    why.await.ok().flatten()
}

/// The sandbox a resumed thread's turns echo. A bounded thread that comes back
/// with full access echoes nothing, so each turn is built from the recorded
/// request.
pub(crate) fn resumed_sandbox(asked: bool, response: &str) -> Option<Value> {
    let full = parse_resolved_sandbox_type(response).as_deref() == Some("dangerFullAccess");
    if asked && full {
        return None;
    }
    parse_resolved_sandbox(response)
}

/// Whether a new thread runs under the profile it asked for. A server that
/// ignored the request would leave the worker on an unknown sandbox.
fn confirm_profile(asked: bool, response: &str) -> Result<bool, ThreadDriverError> {
    if asked && !crate::codex_profile::reply_is_fenced(response) {
        return Err(ThreadDriverError::Protocol(
            "the codex app-server did not apply the bounded profile; it is older than the codex \
             on PATH. Restart it, then start this worker again"
                .into(),
        ));
    }
    Ok(asked)
}

fn thread_start_request_with_options(
    id: u64,
    cwd: &Path,
    model: Option<&str>,
    posture: &CodexPosture,
    project_id: Option<&str>,
    config: Option<&serde_json::Map<String, Value>>,
    profile: Option<&Profile>,
) -> String {
    let config = worker_config(config, cwd);
    let mut params = json!({
        "cwd": cwd,
        "sandbox": posture.sandbox.as_scalar(),
        "approvalPolicy": posture.approval.as_str(),
    });
    if let Some(model) = model.filter(|model| !model.is_empty()) {
        params["model"] = json!(model);
    }
    if let Some(project_id) = project_id.filter(|id| !id.is_empty()) {
        params["projectId"] = json!(project_id);
    }
    if let Some(config) = config {
        params["config"] = Value::Object(config);
    }
    if let Some(profile) = profile {
        crate::codex_profile::fence_params(&mut params, profile);
    }
    json!({"id": id, "method": "thread/start", "params": params}).to_string()
}

fn thread_resume_request_with_options(
    id: u64,
    thread_id: &str,
    cwd: &Path,
    model: Option<&str>,
    posture: &CodexPosture,
    config: Option<&serde_json::Map<String, Value>>,
    profile: Option<&Profile>,
) -> String {
    let config = worker_config(config, cwd);
    let mut params = json!({
        "threadId": thread_id,
        "excludeTurns": true,
        "cwd": cwd,
        "sandbox": posture.sandbox.as_scalar(),
        "approvalPolicy": posture.approval.as_str(),
    });
    if let Some(model) = model.filter(|model| !model.is_empty()) {
        params["model"] = json!(model);
    }
    if let Some(config) = config {
        params["config"] = Value::Object(config);
    }
    if let Some(profile) = profile {
        crate::codex_profile::fence_params(&mut params, profile);
    }
    json!({"id": id, "method": "thread/resume", "params": params}).to_string()
}

fn provider_response(value: Value) -> Result<Value, ThreadDriverError> {
    if let Some(error) = value.get("error") {
        return Err(ThreadDriverError::Protocol(server_error(error)));
    }
    Ok(value)
}

fn server_error(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .unwrap_or("unknown app-server error")
        .to_string()
}

#[cfg(test)]
#[path = "codex_thread_tests.rs"]
mod tests;
