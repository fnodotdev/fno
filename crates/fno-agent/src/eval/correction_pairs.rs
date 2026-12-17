//! Correction pairs: `fno doctor evals export --pairs --out FILE [--days N]`.
//!
//! One row per typed correction a person made to a coding agent: the context
//! (the last typed prompt before it), the rejected act (the assistant turn and
//! its last call), the user's words, and the accepted next act (what the agent
//! did after the words, up to the next boundary). Rows come from the
//! transcripts through the corpus builder, because the `agent_corrected`
//! event scrubs its `source_file` and cannot locate a transcript.
//!
//! A pair is clean when all four parts are present and no turn of it touched a
//! sensitive path. Rows are scrubbed like the corpus rows. Each session lands
//! wholly in `train` or `heldout`, chosen by a hash of its id, so one
//! conversation never feeds both sides. The summary counts clean pairs per
//! ISO week.

use crate::correction_detect::{scrub_row, ScrubCounts};
use crate::intel_corpus::{row_id, session_rows, ExportCtx};
use crate::provenance::TranscriptSource;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::Path;

const CONTEXT_CAP: usize = 1_200;
const TEXT_CAP: usize = 2_000;
const ACCEPTED_CALLS_CAP: usize = 8;
/// One session in this many is held out whole.
const HELDOUT_ONE_IN: u8 = 5;

pub(crate) fn split_of(session: &str) -> &'static str {
    if blake3::hash(session.as_bytes()).as_bytes()[0] % HELDOUT_ONE_IN == 0 {
        "heldout"
    } else {
        "train"
    }
}

fn clip(s: &str, cap: usize) -> String {
    let mut out: String = s.chars().take(cap).collect();
    if s.chars().count() > cap {
        out.push_str(" [...]");
    }
    out
}

struct Open {
    turn: String,
    ts: Option<String>,
    context: String,
    rejected_text: String,
    rejected_call: String,
    words: String,
    accepted_text: String,
    accepted_calls: Vec<String>,
    sensitive: bool,
}

/// The pair state one session's builder carries.
#[derive(Default)]
pub(crate) struct PairTracker {
    last_typed: String,
    open: Option<Open>,
}

impl PairTracker {
    pub(crate) fn note_typed(&mut self, text: &str) {
        self.last_typed = text.to_string();
    }

    pub(crate) fn open(
        &mut self,
        turn: &str,
        ts: Option<String>,
        rejected: (&str, &str),
        words: &str,
        sensitive: bool,
    ) {
        self.open = Some(Open {
            turn: turn.to_string(),
            ts,
            context: clip(&self.last_typed, CONTEXT_CAP),
            rejected_text: clip(rejected.0, TEXT_CAP),
            rejected_call: rejected.1.to_string(),
            words: clip(words, TEXT_CAP),
            accepted_text: String::new(),
            accepted_calls: Vec::new(),
            sensitive,
        });
    }

    pub(crate) fn assistant(&mut self, text: &str) {
        if let Some(o) = self.open.as_mut() {
            if o.accepted_text.chars().count() >= TEXT_CAP {
                return;
            }
            if !o.accepted_text.is_empty() {
                o.accepted_text.push('\n');
            }
            o.accepted_text.push_str(text);
        }
    }

    /// The accepted act is the agent's first moves after the words, not the
    /// whole run that follows: calls past the cap are dropped, but a
    /// sensitive one still taints the pair.
    pub(crate) fn call(&mut self, line: String, sensitive: bool) {
        if let Some(o) = self.open.as_mut() {
            o.sensitive |= sensitive;
            if o.accepted_calls.len() < ACCEPTED_CALLS_CAP {
                o.accepted_calls.push(line);
            }
        }
    }

    /// Close the open pair at a boundary. A pair missing a part or touching a
    /// sensitive path is dropped, never half-written.
    pub(crate) fn close(&mut self, session: &str, harness: &str, out: &mut Vec<Value>) {
        let Some(o) = self.open.take() else {
            return;
        };
        let rejected = !o.rejected_text.trim().is_empty() || !o.rejected_call.is_empty();
        let accepted = !o.accepted_text.trim().is_empty() || !o.accepted_calls.is_empty();
        if o.sensitive || !rejected || !accepted || o.words.trim().is_empty() {
            return;
        }
        out.push(json!({
            "context": o.context,
            "rejected": {"text": o.rejected_text, "call": o.rejected_call},
            "user_words": o.words,
            "accepted": {"text": clip(&o.accepted_text, TEXT_CAP), "calls": o.accepted_calls},
            "_meta": {
                "id": row_id(session, &o.turn, "correction_pair", "0"),
                "session": session, "harness": harness, "turn": o.turn, "ts": o.ts,
            },
        }));
    }
}

fn iso_week(ts: &str) -> Option<String> {
    use chrono::Datelike;
    let d = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let w = d.iso_week();
    Some(format!("{}-W{:02}", w.year(), w.week()))
}

pub(crate) fn export_pairs(
    sources: &[Box<dyn TranscriptSource>],
    days: u64,
    ctx: &mut ExportCtx,
    out_path: &Path,
) -> Result<Value, String> {
    let fail = |e: std::io::Error| format!("fno-agent evals: {}: {e}", out_path.display());
    let mut w = std::io::BufWriter::new(std::fs::File::create(out_path).map_err(fail)?);
    let mut scrub = ScrubCounts::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut sessions: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    let mut per_week: BTreeMap<String, u64> = BTreeMap::new();
    let mut counts = BTreeMap::from([("train", 0u64), ("heldout", 0u64)]);
    for source in sources {
        for file in source.sessions(days) {
            let built = session_rows(source.harness(), &file, &ctx.bus, &mut ctx.witness);
            for pair in built.pairs {
                let Some(mut row) = scrub_row(pair, &mut scrub) else {
                    continue;
                };
                let id = row["_meta"]["id"].as_str().unwrap_or_default().to_string();
                if !seen.insert(id) {
                    continue;
                }
                let session = row["_meta"]["session"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let split = split_of(&session);
                row["split"] = json!(split);
                if let Some(week) = row["_meta"]["ts"].as_str().and_then(iso_week) {
                    *per_week.entry(week).or_insert(0) += 1;
                }
                *counts.entry(split).or_insert(0) += 1;
                sessions.entry(split).or_default().insert(session);
                writeln!(w, "{row}").map_err(fail)?;
            }
        }
    }
    w.flush().map_err(fail)?;
    let overlap = match (sessions.get("train"), sessions.get("heldout")) {
        (Some(a), Some(b)) => a.intersection(b).count(),
        _ => 0,
    };
    Ok(json!({
        "pairs": counts["train"] + counts["heldout"],
        "train": counts["train"],
        "heldout": counts["heldout"],
        "sessions_in_both_splits": overlap,
        "clean_pairs_per_week": per_week,
        "residual_drops": scrub.residual_drops,
        "out": out_path.display().to_string(),
    }))
}

#[cfg(test)]
#[path = "correction_pairs_tests.rs"]
mod tests;
