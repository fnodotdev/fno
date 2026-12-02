//! Where an unflagged spawn seats when the caller works inside a mux pane:
//! the pane-origin default. The client is the only process in the spawn
//! chain that still holds the spawning session's env, so the caller's pane
//! is resolved here, and the anchor rides the request as a number string
//! the daemon's mux child never has to resolve from FNO_PANE.

use super::pane_spawn::{resolve_mux_session, MuxCli};
use serde_json::{Map, Value};

/// Lane and geometry keys whose presence means the caller already chose a
/// seat; the default never overrides an explicit choice.
const PANE_ORIGIN_GUARD_KEYS: [&str; 10] = [
    "split",
    "at",
    "tab",
    "tab_id",
    "from",
    "pane",
    "portal",
    "portal_new",
    "squad",
    "bounded_placement",
];

/// The caller's own pane id from FNO_PANE (trimmed, `%N` stripped), or None
/// when the caller has no pane of its own.
pub fn caller_pane_id() -> Option<u64> {
    std::env::var("FNO_PANE")
        .ok()
        .and_then(|s| s.trim().trim_start_matches('%').parse::<u64>().ok())
}

/// One row of `fno mux tab ls --json` (the wire's TabInfo, trimmed to the
/// fields the probe reads; serde ignores the rest).
#[derive(serde::Deserialize)]
struct TabRow {
    #[serde(default)]
    active: bool,
    #[serde(default)]
    pane_ids: Vec<u64>,
}

/// The pane ids of the target session's active tab: the leaves a bare split
/// actually lands in (`resolve_squad` defaults the workspace to the
/// session's active squad, and the placement to that squad's active tab).
/// `fno mux tab ls` with no `--workspace` resolves exactly that tab, and its
/// rows carry `active` plus `pane_ids`. None means the mux answered nothing
/// usable: spawn error, non-zero exit, or unparseable output.
fn active_tab_leaves(session: &str, mux: &dyn MuxCli) -> Option<Vec<u64>> {
    let proc = mux
        .run(
            &[
                "mux".into(),
                "tab".into(),
                "ls".into(),
                "--server".into(),
                session.into(),
                "--json".into(),
            ],
            &[],
        )
        .ok()?;
    if !proc.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&proc.stdout);
    let rows: Vec<TabRow> = serde_json::from_str(stdout.trim()).ok()?;
    let active = rows.iter().find(|row| row.active)?;
    Some(active.pane_ids.clone())
}

/// The caller's pane id, but only when FNO_PANE names a leaf of the target
/// session's active tab. This is the occupancy evidence the bare number
/// lacks: a bg session inherits the launching shell's FNO_PANE, and that
/// pane is gone or in another workspace's tab by spawn time, while the
/// split it drives targets whatever tab is active at spawn time. Passing
/// None here keeps the settled thread lane instead of a placement refusal
/// no thread fallback exists for.
///
/// An unanswerable mux read is not evidence, so it keeps the bare pane:
/// today's flip survives a lazily started daemon (`pane run` self-spawns
/// one), and the explicit-geometry refusal stays the named failure mode.
/// One mux read runs, and only on the about-to-flip path (a paneless caller
/// never spawns the subprocess).
pub fn seatable_caller_pane(mux: &dyn MuxCli) -> Option<u64> {
    seatable_caller_pane_in(resolve_mux_session(None), caller_pane_id(), mux)
}

/// The env-free core of `seatable_caller_pane`: the resolved session name
/// and the raw FNO_PANE read ride in, so tests need no process env.
fn seatable_caller_pane_in(session: String, pane: Option<u64>, mux: &dyn MuxCli) -> Option<u64> {
    let pane = pane?;
    match active_tab_leaves(&session, mux) {
        Some(leaves) => leaves.contains(&pane).then_some(pane),
        None => Some(pane),
    }
}

/// A spawn typed inside a mux pane with no lane and no geometry seats the
/// worker as a split beside the caller: substrate `pane`, `--split right`,
/// and a numeric `--at` anchor on the caller's pane. The server splits
/// beside the anchor and falls back to a new tab at min size, never a dead
/// end. Paneless callers (threads, scripts, CI) and every explicit lane or
/// geometry flag keep today's behavior; dispatch composes explicit
/// substrate daemon-side and never reaches this arm. The caller's pane
/// arrives as a closure so the mux read behind it runs only after every
/// guard passes: an explicit-lane or geometry-flagged spawn never pays the
/// subprocess.
pub fn apply_pane_origin_default(
    params: &mut Map<String, Value>,
    lane_unflagged: bool,
    pty_capable: bool,
    caller_pane: impl FnOnce() -> Option<u64>,
) {
    if !lane_unflagged
        || !pty_capable
        || params.contains_key("once")
        || PANE_ORIGIN_GUARD_KEYS
            .iter()
            .any(|k| params.contains_key(*k))
    {
        return;
    }
    let Some(pane) = caller_pane() else {
        return;
    };
    params.insert("substrate".into(), Value::String("pane".into()));
    params.insert("split".into(), Value::String("right".into()));
    params.insert("at".into(), Value::String(pane.to_string()));
}

#[cfg(test)]
#[path = "pane_origin_default_tests.rs"]
mod pane_origin_default_tests;

#[cfg(test)]
#[path = "seatable_caller_pane_tests.rs"]
mod seatable_caller_pane_tests;
