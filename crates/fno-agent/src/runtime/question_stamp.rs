//! The question-stamp arm: while a first-party operator question is open for
//! a registry row, the row reads Blocked everywhere.
//!
//! Philip's ruling (PR 346 item 2): Blocked comes from the SAME source the
//! sidebar's needs-input mark already reads - the needs projection's open
//! items - one source for glyph, toast and Dock badge. A pane-hosted agent
//! parks on an operator ask, its harness may never publish an inside-leg
//! report (measured: pane `claude` sessions wrote none all window), so the
//! leg-less row fell to liveness-only and no transition ever existed for the
//! app's diff. This arm closes that gap at the source: each pass folds the
//! open operator questions for a row's own cwd (`crate::needs::question_journals`
//! through `crate::attention::project`, the same stores the needs panel
//! reads), matches them to the row's `harness_session_id`, and writes
//! `question_rung` onto the row ONLY when the stamped set changes. The write
//! bumps the registry version, `agent.watch` serves the new doc, the mux
//! server's 1s reader derives the badge through
//! `crate::blocked_rung::question_rung_badge`, and the app's existing
//! Event::Layout diff fires the toast. A closed question drops the field on
//! the next pass, so the badge falls back without a TTL.
//!
//! Cadence and cost: 1s. A pass reads the shared question snapshot, which
//! takes only the event rows it has not seen, once per project.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::paths::AgentsHome;

pub const QUESTION_STAMP_INTERVAL_S: u64 = 1;

/// The registry field this arm writes. The projection
/// (`crate::blocked_rung::question_rung_badge`) reads the same name.
pub const RUNG_FIELD: &str = "question_rung";

pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    /// fnv1a of the last stamped set ("cwd:session" pairs, sorted); `None`
    /// until the first pass, which always writes (or confirms) the truth.
    last_set: Arc<Mutex<Option<u64>>>,
}

impl Default for Arm {
    fn default() -> Self {
        Self {
            last_tick: Mutex::new(None),
            in_flight: Arc::new(AtomicBool::new(false)),
            last_set: Arc::new(Mutex::new(None)),
        }
    }
}

/// The harness sessions that have an ask open on the user's board.
pub fn open_askers(text: &str, now: u64) -> BTreeSet<String> {
    let no_notes: &[(String, String)] = &[];
    crate::attention::project(text, no_notes, "", now)
        .into_iter()
        .filter(|item| item.state == "open")
        .filter_map(|item| item.asker.and_then(|asker| asker.session_id))
        .collect()
}

/// The open-question facts one pass needs, pure so the fold is unit-testable
/// without files: which (cwd, harness session id) pairs are open-asked. An
/// exited row never reaches the badge fold (the projection derives exit
/// senior to every rung), so the stamp carries no exit filter itself.
pub fn desired_stamps(
    rows: &[crate::runtime::state::RegistryEntry],
    open_by_cwd: &HashMap<String, Rc<BTreeSet<String>>>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for row in rows {
        let Some(session) = row.harness_session_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if open_by_cwd
            .get(row.cwd.as_str())
            .is_some_and(|open| open.contains(session))
        {
            out.insert(format!("{}\u{1f}{}", row.cwd, session));
        }
    }
    out
}

/// One pass, pure over its inputs so tests drive the write. Returns whether
/// any rung fact moved: a registry already conforming to the desired set
/// reads false even on the first pass, and a write error reads false with
/// the digest unset, so the next pass retries. `last` is the previously
/// written set's digest.
pub fn apply_stamps(
    home: &AgentsHome,
    rows: &[crate::runtime::state::RegistryEntry],
    open_by_cwd: &HashMap<String, Rc<BTreeSet<String>>>,
    last: &mut Option<u64>,
) -> bool {
    let desired = desired_stamps(rows, open_by_cwd);
    let digest = {
        let mut h: u64 = 0xcbf29ce484222325;
        for pair in &desired {
            for byte in pair.as_bytes() {
                h ^= u64::from(*byte);
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        h
    };
    if last.is_some_and(|prev| prev == digest) {
        return false;
    }
    let outcome = crate::runtime::state::update_registry(&home.registry_json(), |r| {
        let mut transitions = 0usize;
        for entry in r.entries.iter_mut() {
            let session = entry.harness_session_id.as_deref().unwrap_or("");
            let cwd = entry.cwd.as_str();
            let key = format!("{cwd}\u{1f}{session}");
            let wanted = desired.contains(&key) && !session.is_empty();
            let has = entry.extra.get(RUNG_FIELD).is_some_and(|v| !v.is_null());
            if wanted && !has {
                entry.extra.insert(
                    RUNG_FIELD.to_string(),
                    serde_json::json!({
                        "state": "open",
                        "rule": "operator_question",
                        "at": crate::daemon::now_rfc3339_like(),
                    }),
                );
                transitions += 1;
            } else if !wanted && has {
                entry.extra.remove(RUNG_FIELD);
                transitions += 1;
            }
        }
        transitions
    });
    match outcome {
        // A write error must not be masked: the digest stays unset, so the
        // next pass retries instead of declaring the set already written.
        Ok(transitions) => {
            *last = Some(digest);
            transitions > 0
        }
        Err(_) => false,
    }
}

/// The sessions with an open ask, for each folder a worker row names. Folders
/// of one project share one read, and the shared snapshot reads only the rows
/// it has not seen, so an idle pass parses no history.
fn open_by_cwd(
    fno_dir: &std::path::Path,
    rows: &[crate::runtime::state::RegistryEntry],
    now: u64,
) -> HashMap<String, Rc<BTreeSet<String>>> {
    let mut by_journals: HashMap<Vec<std::path::PathBuf>, Rc<BTreeSet<String>>> = HashMap::new();
    let mut out = HashMap::new();
    for row in rows {
        if row.harness_session_id.as_deref().is_none_or(str::is_empty) || out.contains_key(&row.cwd)
        {
            continue;
        }
        let cwd = if row.cwd.is_empty() {
            fno_dir
        } else {
            std::path::Path::new(&row.cwd)
        };
        let askers = by_journals
            .entry(crate::needs::question_journals(fno_dir, cwd))
            .or_insert_with_key(|journals| {
                Rc::new(open_askers(
                    &crate::needs::open_questions_raw(journals),
                    now,
                ))
            });
        out.insert(row.cwd.clone(), Rc::clone(askers));
    }
    out
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    let interval = Duration::from_secs(QUESTION_STAMP_INTERVAL_S);
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < interval)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let last_set = Arc::clone(&arm.last_set);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "question_stamp", interval);
        let fno_dir = home
            .root()
            .parent()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(".fno"));
        let Ok(registry) = crate::runtime::state::load_registry(&home.registry_json()) else {
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let open = open_by_cwd(&fno_dir, &registry.entries, now);
        let mut last = last_set.lock().unwrap_or_else(|e| e.into_inner()).take();
        let changed = apply_stamps(&home, &registry.entries, &open, &mut last);
        *last_set.lock().unwrap_or_else(|e| e.into_inner()) = last;
        if changed {
            let journal = crate::loop_runtime::Journal::new_raw(
                home.events_jsonl(),
                crate::daemon::global_events_path(&home),
            );
            drop(journal.append(
                "question_stamp_applied",
                serde_json::json!({"changed": true}),
            ));
        }
    });
}

#[cfg(test)]
#[path = "question_stamp_tests.rs"]
mod tests;
