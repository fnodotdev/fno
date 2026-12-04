//! The ask-not-surfaced condition. The ask door writes the project journal
//! first and the recall index second, and the board reads the index only, so
//! an index write that failed leaves an ask no one sees. The daemon sweeps
//! each graph-named project journal and writes the index row an open ask is
//! missing, once it has waited out its grace.

use crate::signal;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// An ask younger than this is the ask door's own write still landing.
const GRACE_S: i64 = 300;

enum Seen {
    Surfaced,
    Incomplete(Vec<String>),
}

struct Ask {
    qid: String,
    session: Option<String>,
    seen: Seen,
}

/// One daemon pass: surface what is missing, tell each asker once.
pub fn sweep(cwd: &Path) {
    let src = crate::outstanding::sources(cwd);
    let journals: Vec<PathBuf> = crate::outstanding::capture_project_roots(&src)
        .iter()
        .map(|root| crate::outstanding::project_log(root, "events.jsonl"))
        .collect();
    let store = signal::Store::from_env();
    let cond = signal::condition(signal::ASK_NOT_SURFACED, cwd);
    let runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
    if let Err(e) = surface(
        &src.questions,
        &journals,
        signal::now_epoch(),
        store.as_ref().map(|s| (s, &cond)),
        &mut |sid, text| {
            let _ =
                crate::burn_watch::wake_with_text(sid, false, text, "fno/questions", &mut *runner);
        },
    ) {
        eprintln!("ask-surface: {e}");
    }
}

/// The fold and the announcements. A complete ask lands in the index; an
/// incomplete one never does, since no door files a question the board would
/// print as `missing:`.
fn surface(
    index: &Path,
    journals: &[PathBuf],
    now: i64,
    store: Option<(&signal::Store, &signal::Condition)>,
    wake: &mut dyn FnMut(&str, &str),
) -> Result<(), Box<dyn std::error::Error>> {
    let mut asks: Vec<Ask> = Vec::new();
    // A close the index already holds skips the fold's admit, so it seeds
    // the set: a closed ask is never announced as waiting.
    let mut closed: HashSet<String> = crate::event_store::journal_text_checked(
        index,
        &crate::event_store::EventQuery::of_types(&["operator_question_closed"]),
    )
    .map_err(|e| e.to_string())?
    .lines()
    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    .filter_map(|v| {
        v.pointer("/data/question_id")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
    .collect();
    let mut admit = |line: &str| {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let qid = row
            .pointer("/data/question_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        match row.get("type").and_then(Value::as_str) {
            Some("operator_question_closed") => {
                closed.insert(qid);
                true
            }
            Some("operator_question") => {
                let waited = row
                    .get("ts")
                    .and_then(Value::as_str)
                    .and_then(crate::event_store::parse_rfc3339_ms)
                    .is_some_and(|ms| now - ms / 1000 >= GRACE_S);
                if !waited {
                    return false;
                }
                let defects = crate::attention::envelope_problems(&row);
                let complete = defects.is_empty();
                asks.push(Ask {
                    qid,
                    session: row
                        .pointer("/data/session_id")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    seen: if complete {
                        Seen::Surfaced
                    } else {
                        Seen::Incomplete(defects)
                    },
                });
                complete
            }
            _ => false,
        }
    };
    crate::outstanding_cmds::reindex_fold(index, journals, &mut admit)?;
    for ask in asks.iter().filter(|a| !closed.contains(&a.qid)) {
        let (state, text) = match &ask.seen {
            Seen::Surfaced => (
                "surfaced",
                format!(
                    "Your ask {} sat in the project journal with no board row. The daemon wrote \
                     it to the index; nothing to resend.",
                    crate::numbers::display(&ask.qid)
                ),
            ),
            Seen::Incomplete(defects) => (
                "incomplete",
                format!(
                    "Your ask {} never reached the board: {}. File it again with every field: \
                     fno inbox outstanding ask --question-file template",
                    crate::numbers::display(&ask.qid),
                    defects.join(", ")
                ),
            ),
        };
        let key = format!("{}:{}", signal::ASK_NOT_SURFACED, ask.qid);
        let speaks = store.is_none_or(|(s, cond)| s.speak(cond, &key, state, "daemon", now));
        if let (true, Some(sid)) = (speaks, ask.session.as_deref()) {
            wake(sid, &text);
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "ask_surface_tests.rs"]
mod tests;
