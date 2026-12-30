//! Late bind of a pane-hosted codex row's session id, and the project
//! assignment that rides it.

use super::{apply_session_transition, json_obj, pid_is_ours};
use crate::events::EventEmitter;
use crate::harness::Harness;
use crate::identity::canonical_handle;
use crate::paths::AgentsHome;
use crate::state;
use serde_json::Value;
use std::path::PathBuf;

/// Late bind (task 2): resolve a pane-hosted codex row's session id on
/// the reconcile tick, keyed on the PANE, not on cwd. `(harness, cwd)` is not
/// a join key -- 43 of 49 registry rows share a `(harness, cwd)` bucket with
/// a sibling on this machine, so joining on it would light every sibling
/// alive off one live transcript. The pane-tree rollout probe already used at
/// spawn time (`_codex_session_id_for_pid`) identifies a session down to the
/// exact pane, because each pane's process tree holds a distinct rollout.
///
/// A codex spawn's 8-second bind window (`_BINDING_WINDOW_S`) is real and is
/// NOT widened here: widening blocks the spawn caller longer, still loses the
/// race whenever codex is slower than whatever number is picked, and does
/// nothing for rows already on disk. This runs the same probe later instead,
/// bounded to rows that still need it (a live pid, a mux ref, no session id
/// yet -- a handful of rows, never the full registry), and NEVER from a
/// render path: `fno agent session list --json` already shells one Python
/// subprocess per row and is not getting a second.
///
/// `probe` is injected so this is testable without shelling out.
fn predecessor_reachability(session_id: &str) -> Option<bool> {
    crate::truth_probe::family1_truth_probe(session_id).and_then(|probe| {
        match probe.reachability.as_deref() {
            Some("reachable") => Some(true),
            Some("unreachable") => Some(false),
            _ => None,
        }
    })
}

pub(super) fn late_bind_codex_sessions(
    home: &AgentsHome,
    emitter: &EventEmitter,
    probe: &dyn Fn(u32) -> Option<String>,
) -> Result<(), String> {
    late_bind_codex_sessions_with_transition(
        home,
        emitter,
        probe,
        &predecessor_reachability,
        &assign_bound_thread_project,
    )
}

/// A pane's codex TUI mints its thread in-process, so the project cannot ride
/// `thread/start` the way the thread lane's does. The late bind is the first
/// moment fno holds the thread id: assign the thread to its repo's project
/// then, fire-and-forget. Detached because the sweep runs on the blocking pool
/// under a 5s budget, and every failure folds away (`ensure_project_for_cwd`
/// and `assign_thread_to_project` both fail open).
fn assign_bound_thread_project(cwd: &str, thread_id: &str) {
    let cwd = PathBuf::from(cwd);
    let thread_id = thread_id.to_string();
    std::thread::Builder::new()
        .name("codex-pane-project".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                if let Some(project_id) = crate::codex_inject::ensure_project_for_cwd(&cwd).await {
                    let _ = crate::codex_inject::assign_thread_to_project(&thread_id, &project_id)
                        .await;
                }
            });
        })
        .ok();
}

pub(super) fn late_bind_codex_sessions_with_transition(
    home: &AgentsHome,
    emitter: &EventEmitter,
    probe: &dyn Fn(u32) -> Option<String>,
    transition_probe: &dyn Fn(&str) -> Option<bool>,
    assign_project: &dyn Fn(&str, &str),
) -> Result<(), String> {
    let registry = state::load_registry(&home.registry_json()).unwrap_or_default();
    let candidates: Vec<(String, u32, Option<String>, String)> = registry
        .entries
        .iter()
        .filter(|e| {
            e.harness_kind() == Harness::Codex
                && e.mux.is_some()
                && e.pid.is_some_and(|p| pid_is_ours(p, e.pid_start_time))
        })
        .filter_map(|e| {
            e.pid.map(|p| {
                (
                    e.name.clone(),
                    p,
                    e.harness_session_id.clone(),
                    e.cwd.clone(),
                )
            })
        })
        .collect();
    // A collision on one candidate must not starve the rest: every candidate
    // in this tick gets attempted, and the first write failure is what's
    // returned (code-review finding on this commit) -- returning early on the
    // first `Err` left a persistently-colliding row at the front of the scan
    // starving every sibling candidate's bind, forever, since candidates are
    // rescanned in the same registry order on every subsequent sweep.
    let mut first_error: Option<String> = None;
    for (name, pid, predecessor, cwd) in candidates {
        let Some(sid) = probe(pid) else { continue };
        if predecessor.as_deref() == Some(sid.as_str()) {
            continue;
        }
        let predecessor_reachable = predecessor.as_deref().and_then(transition_probe);
        let classification = predecessor.as_deref().map(|previous| {
            state::classify_session_transition(previous, &sid, predecessor_reachable)
        });
        if predecessor.is_some() && predecessor_reachable.is_none() {
            continue;
        }
        let branch_name = format!("{name}-branch-{}", canonical_handle(&sid));
        let mut applied_transition: Option<state::SessionTransition> = None;
        let bound = match state::update_registry(&home.registry_json(), |r| {
            // A concurrent writer may have bound this row (or reaped it) since
            // the candidate scan above; never clobber a session id that
            // arrived in between.
            let current = r
                .find(&name)
                .and_then(|entry| entry.harness_session_id.clone());
            match (
                current.as_deref(),
                predecessor.as_deref(),
                classification,
                predecessor_reachable,
            ) {
                (None, None, None, None) => {
                    let Some(e) = r.find_mut(&name) else {
                        return false;
                    };
                    e.harness_session_id = Some(sid.clone());
                    true
                }
                (Some(previous), Some(sampled_predecessor), Some(_), Some(reachable))
                    if previous == sampled_predecessor && previous != sid =>
                {
                    match apply_session_transition(r, &name, &sid, Some(reachable), &branch_name) {
                        Ok(applied) => {
                            applied_transition = Some(applied);
                            true
                        }
                        Err(_) => false,
                    }
                }
                _ => false,
            }
        }) {
            Ok(bound) => bound,
            Err(error) => {
                let message = format!("late-bind registry write failed for {name}: {error}");
                let _ = emitter.emit_fields(
                    "agent_late_bind_failed",
                    json_obj(&[
                        ("name", Value::String(name)),
                        ("pid", Value::Number(pid.into())),
                        ("harness_session_id", Value::String(sid)),
                        ("error", Value::String(error.to_string())),
                    ]),
                );
                first_error.get_or_insert(message);
                continue;
            }
        };
        if bound {
            // First bind only: a succession or branch rebinds an
            // already-bound row, and that rebirth is not the birth this mark
            // records. The origin gate keeps an adopted pane unmarked.
            if applied_transition.is_none() {
                if let Some(row) = registry.find(&name) {
                    if let Some(harness) = row.harness.as_deref() {
                        crate::join_marker::mark_spawned_session(
                            home.root(),
                            row.origin.as_deref(),
                            harness,
                            &sid,
                        );
                    }
                }
            }
            assign_project(&cwd, &sid);
            let transition = applied_transition.map(|value| {
                Value::String(
                    match value {
                        state::SessionTransition::Succession => "succession",
                        state::SessionTransition::Branch => "branch",
                        state::SessionTransition::Deferred => "deferred",
                    }
                    .to_string(),
                )
            });
            let mut fields = vec![
                ("name", Value::String(name)),
                ("pid", Value::Number(pid.into())),
                ("harness_session_id", Value::String(sid)),
            ];
            if let (Some(predecessor), Some(transition)) = (predecessor, transition) {
                fields.push(("predecessor_session_id", Value::String(predecessor)));
                fields.push(("transition", transition));
            }
            let _ = emitter.emit_fields("agent_late_bind", json_obj(&fields));
        }
    }
    match first_error {
        Some(message) => Err(message),
        None => Ok(()),
    }
}
