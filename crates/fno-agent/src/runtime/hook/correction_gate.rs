//! The correction gate (law d-2d9ee096): a turn the user typed that the
//! classifier reads as a correction or a request must land as a node, a
//! law, or a code, doc or gate change before this session's turn ends in a
//! tracked project or a governed session. Elsewhere - untracked or
//! unreadable tracking alike - it blocks only on the first queued turn that
//! reads as a correction of fno itself ([`crate::correction_detect::about_fno`]),
//! and the decision store never switches the block on. A session fno has no
//! part in is read only while `user.learn_from_conversations` is on, inside a
//! tracked project too. The refusal names the turn and the disposition commands, so
//! the block carries its own exit. Worker sessions are skipped (their
//! queued turn is the dispatch prompt, not the operator talking), and an
//! unreadable queue fails open.

use std::path::Path;

pub(super) fn correction_gate(
    cwd: &Path,
    session_id: &str,
    transcript_path: &Path,
    resolve_harness_id: &str,
    harness: Option<&str>,
) -> Option<String> {
    let session = if resolve_harness_id.is_empty() {
        session_id
    } else {
        resolve_harness_id
    };
    if session.is_empty() || transcript_path.as_os_str().is_empty() {
        return None;
    }
    // The nudge's audience: a worker session reads as no queue.
    let home = crate::paths::AgentsHome::from_env();
    if crate::owner_ladder::role_now(session, &home, cwd) == crate::owner_ladder::Role::Worker {
        return None;
    }
    if !crate::own_conversations::may_read(home.root(), session) {
        return None;
    }
    let capture_dir = crate::operator_turns::capture_dir(cwd)?;
    let outcome = crate::operator_turns::read_queue(
        session,
        transcript_path,
        &capture_dir,
        chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
    )
    .ok()?;
    // `corrections_in` first: an empty queue is the common case, and
    // `chosen`/`governed` cost a repo-config read plus a possible SQLite
    // open, so they run only once a correction actually exists to report.
    let turns = crate::operator_turns::corrections_in(&outcome);
    if turns.is_empty() {
        return None;
    }
    let tracked = matches!(
        crate::backlog::tracking::chosen(cwd),
        crate::backlog::tracking::Choice::On
    ) || crate::backlog::tracking::governed(
        home.root(),
        harness.unwrap_or_default(),
        session,
        cwd,
    );
    let turn = if tracked {
        turns.into_iter().next()?
    } else {
        turns.into_iter().find(|t| t.about_fno)?
    };
    let law = correction_law(crate::decision_index::default_store_live().ok());
    if tracked {
        Some(format!(
            "operator turn {} reads as a {} and is undispositioned: \"{}\". {law} Record it with \
             `fno backlog idea --source-kind operator_request`, `fno backlog capture add`, or \
             `fno inbox decisions set`, then run `fno inbox user ack {} \
             --outcome law:<id>|capture:<fu-id>|node:<id>|nothing` before this turn ends.",
            turn.turn_id, turn.kind, turn.excerpt, turn.turn_id
        ))
    } else {
        Some(format!(
            "operator turn {} reads as a {} about fno itself and is undispositioned: \"{}\". {law} \
             This project is not tracked, so file nothing unless the user asks. Ack it with \
             `fno inbox user ack {} --outcome nothing`, record a rule with `fno inbox decisions set` \
             then ack it, or file a node only if the user asks for one, then ack with \
             `fno inbox user ack {} --outcome node:<id>` before this turn ends.",
            turn.turn_id, turn.kind, turn.excerpt, turn.turn_id, turn.turn_id
        ))
    }
}

pub(super) const CORRECTION_SUBJECT: &str = "user-corrections-are-product-fixes";

/// The live law the correction gate stands on, read from the store at the
/// refusal so a superseded copy never speaks for it. An unreadable store
/// names the subject and the read command instead.
/// The three decision-row fields the correction refusal reads.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct LawRow {
    subject: String,
    ts: String,
    decision: String,
}

pub(super) fn correction_law(store: Option<crate::decision_index::Index>) -> String {
    let newest = store.and_then(|index| {
        index
            .rows
            .into_iter()
            .filter_map(|r| serde_json::from_value::<LawRow>(r).ok())
            .filter(|r| r.subject == CORRECTION_SUBJECT && !r.decision.is_empty())
            .max_by(|a, b| a.ts.cmp(&b.ts))
    });
    match newest {
        Some(row) => format!("The live law ({CORRECTION_SUBJECT}): {}", row.decision),
        None => format!(
            "The live law sits under decision {CORRECTION_SUBJECT}; read it with \
             `fno inbox decisions {CORRECTION_SUBJECT}`."
        ),
    }
}
