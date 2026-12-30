//! PermissionRequest hook: answer a worker's EnterWorktree ask.
//!
//! Claude Code asks before EnterWorktree moves the session to a path outside
//! its own managed worktree dir in the repo ("permission-root relocation").
//! Only bypassPermissions skips that ask: no permission rule, allow rule or
//! add-dir grant suppresses it, so an auto-mode worker that launches from
//! the repo root stops at the prompt. A PermissionRequest hook is the one
//! programmatic answer short of bypassPermissions. The claim, not the
//! working directory, names the worktree: a sibling under the same base
//! keeps its ask.
//!
//! Three answers. Allow the session's own claimed worktree. Deny a target
//! that does not exist: nobody can enter it, so the ask has no legitimate
//! approval, and the deny message names the claimed worktree so a typo'd
//! worker retries instead of parking at a prompt it cannot answer.
//! Everything else prints `{}`, which leaves the prompt in place for the
//! human.
//!
//! The claim has three sources, tried in order. A spawned worker's registry
//! row names its node. A session that ran `fno do target init` holds a
//! target manifest instead, whose `harness_session_id` names the session;
//! an interactive session's enter is the case that used to prompt every
//! time. The third source is the claims store: a live `node:<id>` claim
//! whose holder names this session admits the entered
//! `<base>/<folder>/<id>`. Init claims as `target-session:<harness session
//! id>` on every run, so a redirected or respawned worker - whose registry
//! row names a stale node and whose manifest id the owned-identity
//! collision refused to `null` - still resolves its own tree, including one
//! the record round-trip cannot yet verify. A fresh spawn whose start has
//! not swapped in the session claim still holds the dispatch's
//! `spawn-handover:<worker>` window, which admits when `FNO_WORKER_NAME` or
//! claude's job record for the session names that worker. An earlier source
//! that names another tree does not stop the search, so a stale registry
//! row whose old worktree still exists cannot shadow the claim. `fno do
//! target start` also rebinds the row to the new node. A sibling, an outside
//! dir, or a session no source names keeps its ask.
//!
//! Paths are canonicalized before the compare, so a symlink cannot point the
//! session elsewhere.
//!
//! Routine file work is not answered here. When `user.auto_approve_routine`
//! is on, the spawn writes plain `permissions.allow` and `ask` rules into its
//! own settings file (`spawn/auto_approve.rs`), and Claude Code applies its
//! own deny, ask, allow order.

use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};

/// The PermissionRequest fields this hook reads, parsed once. A payload that
/// does not parse reads as the default, which never allows.
#[derive(Deserialize, Default)]
struct Payload {
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    tool_input: ToolInput,
}

#[derive(Deserialize, Default)]
struct ToolInput {
    #[serde(default)]
    path: String,
}

/// Entry: read one PermissionRequest payload, decide, print, always exit 0.
pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let cwd = payload_cwd(&payload);
    let started = std::time::Instant::now();
    let own = resolve_own(&payload, own_worktree(&payload.session_id, &cwd), || {
        claims_leg(&payload.session_id, &cwd, &payload.tool_input.path)
    });
    let expired = started.elapsed() >= RESOLVE_BUDGET;
    let own_ref = own.as_ref().map(|(p, s)| (p.as_path(), *s));
    let Some((decision, reason)) = classify(&payload, own_ref, expired) else {
        return super::emit_allow();
    };
    let reason = row_reason(&payload, decision, reason);
    super::emit_guard_row_reason(&cwd, GUARD, "EnterWorktree", decision, &reason);
    match decision {
        "allow" => {
            let out = json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {"behavior": "allow"}
                }
            });
            println!("{out}");
            0
        }
        "deny" => {
            // No prompt is left standing, so this leg skips the blocked
            // report: the worker reads the message and can retry.
            let message = if reason == "timeout" {
                timeout_message(&payload)
            } else {
                deny_message(&payload, own_ref.map(|(p, _)| p))
            };
            let out = json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "deny",
                        "message": message
                    }
                }
            });
            println!("{out}");
            0
        }
        _ => {
            // The prompt stays up, so this leg reports it as blocked: the
            // generic claude PermissionRequest report skips EnterWorktree.
            let footnote = std::env::var("FNO_HARNESS_NAME").is_ok_and(|h| h == "footnote");
            let whole = serde_json::from_str::<serde_json::Value>(raw.trim());
            if let (false, "EnterWorktree", Ok(whole)) =
                (footnote, payload.tool_name.as_str(), whole)
            {
                super::session_state::process("claude", "PermissionRequest", &whole);
            }
            super::emit_allow()
        }
    }
}

const GUARD: &str = "worktree-relocation-allow";

/// The worktree this session claims, from the first source that resolves:
/// the registry row a spawn wrote, then the target manifest init wrote for
/// the session. The tag names the source on the allow row, so a later
/// reader tells a spawn-lane allow from a manifest-lane one.
fn own_worktree(session: &str, cwd: &Path) -> Option<(PathBuf, &'static str)> {
    if session.is_empty() {
        return None;
    }
    registry_claim(session, cwd)
        .map(|p| (p, "own_worktree"))
        .or_else(|| manifest_claim(session, cwd).map(|p| (p, "own_manifest")))
}

/// The claim that answers this call. A registry or manifest claim that names
/// another tree does not end the search: a redirected worker's row can still
/// name its first node, whose worktree exists, so the claims leg runs
/// whenever the earlier sources do not allow the target. The stale claim is
/// kept when no claim allows, so the deny message still names a worktree.
fn resolve_own(
    payload: &Payload,
    own: Option<(PathBuf, &'static str)>,
    claims: impl FnOnce() -> Option<(PathBuf, &'static str)>,
) -> Option<(PathBuf, &'static str)> {
    match own {
        Some(own) if allows(payload, &own.0) => Some(own),
        other => claims().or(other),
    }
}

/// The claims-store leg: the live `node:<id>` claim whose holder names this
/// session admits the entered `<base>/<folder>/<id>`. The entered path names
/// the node; the pid-probed claim only authorizes it. No record round-trip
/// here on purpose: a killed `worktree add` leaves a dir no record can
/// verify, and that construction site is exactly what a re-run worker must
/// enter. A sibling, an outside dir, or another session's claim keeps its
/// ask.
///
/// The dispatch's `spawn-handover:<worker>` claim also admits the worker
/// the spawn named, even past its TTL. Two proofs name it: `FNO_WORKER_NAME`
/// in the hook's env, or claude's job record for the session, whose `--name`
/// a thread spawn sets where the env var may not reach. Under launch delay
/// `fno do target start` can outrun its bound before init swaps in the
/// session claim, and the worker still enters the tree start built; the
/// handover stays the newest word on the node until another holder takes
/// it. A handover older than [`HANDOVER_ADMIT_MS`] admits nobody, so a reused
/// worker name cannot reach a node an earlier spawn of that name held.
fn claims_leg(session: &str, cwd: &Path, raw: &str) -> Option<(PathBuf, &'static str)> {
    let worker = std::env::var("FNO_WORKER_NAME").ok();
    let now = chrono::Utc::now().timestamp_millis();
    let claude = crate::claude_ask::ClaudeHome::from_env();
    claims_leg_in(session, worker.as_deref(), now, cwd, raw, None, &claude)
}

const HANDOVER_ADMIT_MS: i64 = 2 * 60 * 60 * 1000;

/// [`claims_leg`] with the worker name, the clock, the claims root and the
/// claude home as parameters, so the tests seed private stores instead of
/// the ambient ones.
fn claims_leg_in(
    session: &str,
    worker: Option<&str>,
    now_ms: i64,
    cwd: &Path,
    raw: &str,
    root: Option<&Path>,
    claude: &crate::claude_ask::ClaudeHome,
) -> Option<(PathBuf, &'static str)> {
    if session.is_empty() || raw.is_empty() {
        return None;
    }
    let real = cwd.join(raw).canonicalize().ok()?;
    let (candidate, node) = candidate_under(&bases(cwd), &real)?;
    let key = format!("node:{node}");
    let (state, record) = crate::claims::status(&key, root);
    let record = record?;
    use crate::claims::ClaimState::{Live, Stale, Suspect};
    let held = matches!(state, Live | Suspect);
    if held && record.holder == format!("target-session:{session}") {
        return Some((candidate, "own_claim"));
    }
    let fresh = now_ms.saturating_sub(record.acquired_at) < HANDOVER_ADMIT_MS;
    if !(matches!(state, Live | Suspect | Stale) && fresh) {
        return None;
    }
    let worker = worker.map(str::trim).filter(|w| !w.is_empty());
    let handed = record
        .holder
        .strip_prefix(crate::claim_commands::HANDOVER_HOLDER_PREFIX);
    let named = (handed.is_some() && handed == worker)
        || crate::gate::target_start::handover_job_names_holder(claude, &record.holder, session);
    named.then_some((candidate, "own_handover"))
}

/// The ask row names the session and the target, so the next parked worker is
/// one events query to diagnose instead of one transcript crawl. Allow and
/// deny rows keep their bare tags: the deny already names the path in its
/// worker-facing message, and the allow tags are the source diagnosis.
fn row_reason(payload: &Payload, decision: &str, reason: &str) -> String {
    if decision != "ask" {
        return reason.to_string();
    }
    let target = path_call(payload).unwrap_or_default();
    format!(
        "{reason} session={} target={}",
        payload.session_id.chars().take(12).collect::<String>(),
        target.chars().take(120).collect::<String>()
    )
}

/// The registry-row claim: `<base>/<repo>/<node>` for the node the spawn
/// wrote. No row, no node or no such folder means no claim here.
fn registry_claim(session: &str, cwd: &Path) -> Option<PathBuf> {
    let home = crate::paths::AgentsHome::from_env_opt()?;
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let node = claimed_node(&registry, session)?;
    own_worktree_in(&bases(cwd), &crate::paths::canonical_repo_root(cwd)?, &node)
}

/// The target-manifest claim: the spaces manifest whose
/// `harness_session_id` names this session. Init wrote it, so the session
/// id match is the binding; the record round-trip and the owner_cwd
/// equality still decide the path, the same as the registry leg.
fn manifest_claim(session: &str, cwd: &Path) -> Option<PathBuf> {
    let dir = crate::paths::space_dir_opt(cwd)?.join("worktrees");
    let bases = bases(cwd);
    let repo = crate::paths::canonical_repo_root(cwd)?;
    manifest_claim_in(session, &dir, &bases, &repo)
}

/// [`manifest_claim`] with the directories as parameters, so the tests
/// exercise the predicate with no spaces root in the loop.
fn manifest_claim_in(session: &str, dir: &Path, bases: &[PathBuf], repo: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let Ok(content) = std::fs::read_to_string(entry.path().join("target-state.md")) else {
            continue;
        };
        if super::stop::first_raw_field(&content, &["harness_session_id"]).as_deref()
            != Some(session)
        {
            continue;
        }
        let node = super::stop::first_raw_field(&content, &["graph_node_id"]);
        let real = node
            .filter(|node| node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .and_then(|node| own_worktree_in(bases, repo, &node));
        if let Some(real) = real {
            let owner = super::stop::first_raw_field(&content, &["owner_cwd"])
                .and_then(|owner| PathBuf::from(owner).canonicalize().ok());
            if owner.is_some_and(|owner| owner == real) {
                return Some(real);
            }
        }
    }
    None
}

/// True when the registry row is this session's: the one row join the hook
/// reads and `fno do target start` rebinds.
pub(crate) fn row_names_session(e: &crate::state::RegistryEntry, session: &str) -> bool {
    e.harness_session_id.as_deref() == Some(session) || e.session_id.as_deref() == Some(session)
}

pub(crate) fn claimed_node(registry: &crate::state::Registry, session: &str) -> Option<String> {
    registry
        .entries
        .iter()
        .find(|e| row_names_session(e, session))
        .and_then(|e| e.node.clone())
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// The checkout `<base>/<any folder>/<node>` that belongs to this repo. Its
/// `.git` file must name a record under the repo's worktree records, and that
/// record's `gitdir` must point back at the checkout's own `.git` file. A
/// planted folder can name a record, but it cannot make the record name it.
fn own_worktree_in(bases: &[PathBuf], repo_root: &Path, node: &str) -> Option<PathBuf> {
    let records = repo_root.canonicalize().ok()?.join(".git/worktrees");
    bases
        .iter()
        .filter_map(|base| std::fs::read_dir(base).ok())
        .flatten()
        .flatten()
        .find_map(|folder| {
            let real = folder.path().join(node).canonicalize().ok()?;
            let pointer = std::fs::read_to_string(real.join(".git")).ok()?;
            let record = PathBuf::from(pointer.trim().strip_prefix("gitdir:")?.trim());
            let record = record.canonicalize().ok()?;
            if record.parent()? != records {
                return None;
            }
            let back = std::fs::read_to_string(record.join("gitdir")).ok()?;
            let back = PathBuf::from(back.trim()).canonicalize().ok()?;
            (back == real.join(".git").canonicalize().ok()?).then_some(real)
        })
}

/// `<base>/<repo>/<node>` for the base `real` (a canonical cwd) sits under,
/// with the node's name.
pub(crate) fn candidate_under(bases: &[PathBuf], real: &Path) -> Option<(PathBuf, String)> {
    bases.iter().find_map(|base| {
        let base = base.canonicalize().ok()?;
        let rest = real.strip_prefix(&base).ok()?;
        let mut parts = rest.components().take(2);
        let (repo, node) = (parts.next()?, parts.next()?);
        let name = node.as_os_str().to_str()?.to_string();
        Some((base.join(repo).join(node), name))
    })
}

/// A spawn that names a node must run in that node's own folder.
fn names_this_node(named: Option<&str>, folder: &str) -> bool {
    match named.filter(|n| !n.is_empty()) {
        Some(n) => n == folder,
        None => true,
    }
}

/// The worktree a spawn at `cwd` runs in, when it is a recorded worktree of
/// this repo. The registry row does not exist yet when a spawn writes its
/// settings, so the repo's worktree records stand in for the claim. `named`
/// is the node the spawn payload names for the child, never the spawner's
/// own `FNO_NODE`, which a lead passes down to every worker it starts.
pub(crate) fn verified_worktree(cwd: &Path, named: Option<&str>) -> Option<PathBuf> {
    verified_in(
        &bases(cwd),
        &crate::paths::canonical_repo_root(cwd)?,
        &cwd.canonicalize().ok()?,
        named,
    )
}

fn verified_in(all: &[PathBuf], repo: &Path, real: &Path, named: Option<&str>) -> Option<PathBuf> {
    let (candidate, node) = candidate_under(all, real)?;
    if !names_this_node(named, &node) {
        return None;
    }
    let found = own_worktree_in(all, repo, &node)?;
    (found == candidate).then_some(found)
}

/// The `path` of an EnterWorktree call, the only shape that relocates. The
/// create form (`name`) stays inside the repo and never prompts.
fn path_call(payload: &Payload) -> Option<&str> {
    (payload.tool_name == "EnterWorktree" && !payload.tool_input.path.is_empty())
        .then_some(payload.tool_input.path.as_str())
}

/// The decision a path call earns, with the reason the row carries: `allow`
/// for the session's own claimed worktree, `deny` for a target that does not
/// exist, `ask` with a reason for every prompt that stays. Claude Code logs
/// only a hook's decisions, so without the row a parked worker looks the
/// same as one whose hook never ran, and without the reason the residual
/// asks cannot be classified after the fact.
fn classify(
    payload: &Payload,
    own: Option<(&Path, &'static str)>,
    expired: bool,
) -> Option<(&'static str, &'static str)> {
    let raw = path_call(payload)?;
    if let Some((own, source)) = own {
        if allows(payload, own) {
            return Some(("allow", source));
        }
    }
    let exists = payload_cwd(payload).join(raw).canonicalize().is_ok();
    let reason = if !exists {
        "nonexistent"
    } else if expired && own.is_none() {
        "timeout"
    } else if own.is_none() {
        "own_unresolved"
    } else {
        "not_own"
    };
    let decision = if reason == "nonexistent" || reason == "timeout" {
        "deny"
    } else {
        "ask"
    };
    Some((decision, reason))
}

/// The deadline a claim resolution carries: the hook's registered timeout
/// (hooks.json) must absorb one slow call whole, so the loud degrade fires
/// only for a fire that outran it. A resolved claim always wins the allow,
/// however slow the resolution ran.
const RESOLVE_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// Why a timeout deny names: the target exists, so the deny is not the
/// missing-path case; the worker must retry the same call, and the message
/// says so instead of sending it hunting for a typo.
fn timeout_message(payload: &Payload) -> String {
    let raw = path_call(payload).unwrap_or_default();
    format!(
        "EnterWorktree target {raw} exists, but this session's claim did not resolve within {:?} under machine load; retry EnterWorktree",
        RESOLVE_BUDGET
    )
}

/// Why the deny names, so a typo'd worker retries at the right path instead
/// of parking: the claimed worktree when it resolves, the unresolved claim
/// otherwise.
fn deny_message(payload: &Payload, own: Option<&Path>) -> String {
    let raw = path_call(payload).unwrap_or_default();
    match own {
        Some(own) => format!(
            "EnterWorktree target {raw} does not exist; this session's claimed worktree is {}",
            own.display()
        ),
        None => format!(
            "EnterWorktree target {raw} does not exist, and no claimed worktree resolves for this session"
        ),
    }
}

/// Every base fno has written checkouts to: the configured (or default) base,
/// plus both state-root defaults. An override moves new checkouts, yet
/// worktrees made before it, or by a peer repo with another config, still sit
/// under a default base and must not stop at the prompt.
pub(crate) fn bases(cwd: &Path) -> Vec<PathBuf> {
    let state = crate::paths_cli::state_root_for_worktrees(cwd);
    bases_for(crate::paths_cli::worktrees_base(cwd), &state)
}

fn bases_for(configured: PathBuf, state: &Path) -> Vec<PathBuf> {
    vec![
        configured,
        crate::paths_cli::default_worktrees_base(state),
        crate::paths_cli::legacy_worktrees_base(state),
    ]
}

fn payload_cwd(payload: &Payload) -> PathBuf {
    Some(payload.cwd.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// True when the payload is an EnterWorktree `path` call whose real target
/// is the worker's own claimed worktree. Separated from `run` so the tests
/// exercise the same predicate with no stdin or config in the loop.
fn allows(payload: &Payload, own: &Path) -> bool {
    let Some(raw) = path_call(payload) else {
        return false;
    };
    let target = payload_cwd(payload).join(raw);
    let (Ok(target), Ok(own)) = (target.canonicalize(), own.canonicalize()) else {
        return false;
    };
    target == own
}

#[cfg(test)]
#[path = "worktree_relocation_allow_tests.rs"]
mod tests;
