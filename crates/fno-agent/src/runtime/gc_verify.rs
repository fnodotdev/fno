//! The retirement verifier: a READ-ONLY audit of the receipts store that
//! answers "did a writer that promised the current retirement contract
//! actually retire, resumably, in this window" - and refuses everything
//! else.
//!
//! A pass requires, for every receipt in the window: a contract stamp
//! naming the CURRENT retirement contract (a receipt from a writer that
//! never promised the required op set never counts), the FULL required op
//! set (`native-stop`, `active-surface`, `resume-evidence`, `mux-member`,
//! each at a confirmed or measured not-applicable outcome), and nothing
//! unconfirmed. An empty store, an unreadable receipt, a partial effect
//! set: each is a named refusal with a nonzero exit - this command must fail
//! before its evidence exists, because it is the plan's done probe. The
//! required set is what closes the synthetic-receipt hole: the auditor's
//! receipt carried one op and the gate certified it; a pass now means the
//! promised outcome, not a nonempty list.
//!
//! The gate also derives its cohort: every in-window
//! `agent_row_reaped` event that does not carry `receipt_staged` names a
//! session that must have a receipt file on disk, checked by existence, so
//! a retirement that dropped a row without persisting its receipt is
//! visible without anyone passing `--expect-sessions`.
//!
//! The pin is the CONTRACT the writer promised, not its build. The build
//! moves on every merge that touches `crates/` (post-merge sync reinstalls
//! after each merge), so a build pin reads a correct retirement as stale
//! whenever an unrelated merge lands between the write and the audit. A
//! receipt on another contract (including one written before the stamp
//! existed) SKIPS: it can never verify, and it must not rebrand the
//! fleet's rollout tail as failure - during any rollout the window holds
//! both contracts' receipts, and those refusals would hold the probe red
//! for a full window. Only current-contract receipts enter `verified`, so
//! a window of nothing but other-contract receipts still fails on empty
//! evidence. The writer build stays on the receipt and in the report as
//! provenance.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::paths::AgentsHome;
use crate::receipt::read_reap_receipt;

/// One receipt's audit line.
#[derive(Debug)]
pub struct VerifiedRetirement {
    pub harness: String,
    pub session_id: String,
    pub row_name: String,
    pub reaped_at: String,
    pub writer_build: String,
    pub effects: Vec<String>,
}

/// Why one receipt in the window does not verify.
#[derive(Debug)]
pub struct VerifyProblem {
    pub receipt: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct VerifyReport {
    pub checked: usize,
    pub verified: Vec<VerifiedRetirement>,
    pub problems: Vec<VerifyProblem>,
    /// Receipts not this verifier's population (stale build): named, never
    /// verified, and never a refusal.
    pub skipped: Vec<VerifyProblem>,
    /// The expected cohort (`--expect-sessions`), as given (AC2). Empty
    /// contributes nothing.
    pub expected: Vec<String>,
    /// Expected sessions with no verified retirement (AC2-HP).
    pub missing: Vec<String>,
    /// In-window `agent_row_reaped` events the derived cohort examined
    /// A zero names itself, so "checked the log, found nothing"
    /// never reads as "the log was not read".
    pub reaped_events: usize,
}

impl VerifyReport {
    /// A pass needs at least one verified retirement and zero problems: an
    /// empty window is not a clean bill, it is no evidence at all.
    pub fn passes(&self) -> bool {
        !self.verified.is_empty() && self.problems.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "passes": self.passes(),
            "checked": self.checked,
            "verified": self.verified.iter().map(|v| json!({
                "harness": v.harness,
                "session_id": v.session_id,
                "row_name": v.row_name,
                "reaped_at": v.reaped_at,
                "writer_build": v.writer_build,
                "effects": v.effects,
            })).collect::<Vec<_>>(),
            "problems": self.problems.iter().map(|p| json!({
                "receipt": p.receipt,
                "reason": p.reason,
            })).collect::<Vec<_>>(),
            "skipped": self.skipped.iter().map(|p| json!({
                "receipt": p.receipt,
                "reason": p.reason,
            })).collect::<Vec<_>>(),
            "expected": self.expected,
            "missing": self.missing,
            "reaped_events": self.reaped_events,
            "build": current_build(),
            "contract": retirement_contract(),
        })
    }
}

/// The identity of the BUILD that wrote a receipt: provenance, not the
/// audit pin. The pin is `retirement_contract`.
///
/// The writer and the verifier are never the same file. `fno-agent-daemon`
/// writes the receipt; `fno-agent` runs `reap --verify`. One `cargo install`
/// lays down three separate executables, so any identity read off the
/// running exe (its path, its mtime, its own hash) differs between writer
/// and reader. The build sidesteps that: it is what the whole triad bakes
/// at compile time - the crates/ subtree rev from build.rs, the same
/// quantity `fno doctor update` already uses to prove the three bins are
/// ONE build. Two deployments of the same package version still differ
/// whenever the source moved. A rebuild of identical source shares a
/// stamp, which is correct - it is the same build. The `-dirty` suffix
/// names an uncommitted tree so a dev build never passes itself off as
/// the committed rev.
///
/// The known limit: a build with no git checkout to read (a crates.io
/// tarball) bakes the rev `unknown`, so every such build of one package
/// version shares a stamp. Provenance then reads at version granularity
/// there. That is the weaker end of the trade, and it is the end that
/// still works.
pub fn current_build() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!("fno-agent {version} rev {}", current_rev())
}

/// The crates rev this binary was built from, `-dirty` when the tree was.
pub fn current_rev() -> String {
    let rev = env!("FNO_AGENT_CRATES_REV");
    let dirty = if env!("FNO_AGENT_GIT_DIRTY") == "1" {
        "-dirty"
    } else {
        ""
    };
    format!("{rev}{dirty}")
}

/// The ops every verified retirement must carry: a pass means the promised
/// outcome, not a nonempty list. The
/// auditor's synthetic receipt carried `active-surface` alone and the old
/// nonempty check certified it. `resume-evidence` is what makes the receipt
/// a recovery record instead of an obituary: absent or failed, the gate
/// refuses. `mux-member` is the squad-store half: a session still
/// held in the shared mux store is not retired, and `not-applicable` is the
/// measured answer for a row with no membership.
pub const REQUIRED_OPS: [&str; 4] = [
    "native-stop",
    "active-surface",
    "resume-evidence",
    "mux-member",
];

/// The retirement contract a receipt's writer promised: the required op
/// set. Derived from `REQUIRED_OPS`, so adding an op changes the stamp in
/// the same commit and receipts written before it skip instead of
/// refusing.
pub fn retirement_contract() -> String {
    REQUIRED_OPS.join(",")
}

/// The outcomes that count as applied (or measured not-applicable) for a
/// required op.
fn outcome_confirmed(outcome: &str) -> bool {
    matches!(
        outcome,
        "confirmed-removed" | "confirmed-already-absent" | "not-applicable"
    )
}

/// Audit the receipts store over the window. Read-only: nothing here writes.
/// `expected` names the cohort: when nonempty, every named session must
/// appear among the verified retirements (AC2) - absent, the check
/// contributes nothing.
pub fn verify(home: &AgentsHome, since_secs: u64, expected: &[String]) -> VerifyReport {
    let mut report = VerifyReport::default();
    report.expected = expected.to_vec();
    let dir = home.root().join("reap-receipts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        report.problems.push(VerifyProblem {
            receipt: dir.to_string_lossy().to_string(),
            reason: "receipts store absent: no retirement has ever been applied".into(),
        });
        // An absent store verifies nothing, so a named cohort is entirely
        // missing: name it, or the JSON reads expected-without-missing and
        // a consumer re-derives the gap the gate already knows.
        audit_cohort(&mut report);
        audit_event_cohort(&mut report, home, chrono::Utc::now(), since_secs);
        return report;
    };
    let now = chrono::Utc::now();
    let contract = retirement_contract();
    let mut skipped_writers: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        audit_receipt(
            &mut report,
            &path,
            &name,
            now,
            since_secs,
            contract.as_str(),
            &mut skipped_writers,
        );
    }
    // A window that verified nothing and refused nothing reads as a silent
    // red: `problems` empty, `passes` false, and no reason on the page. Name
    // the shape, with the counts that separate its causes. On the live fleet
    // this exact output (523 checked, 0 verified, 0 problems) hid a pin
    // that could never match, and reading it took a source dive.
    if report.verified.is_empty() && report.problems.is_empty() {
        // Every in-window receipt read here was written on another
        // contract: name it and the remedy, since this string is the only
        // thing an operator reads when the window is red. Deploying still
        // fixes it - a writer daemon on an older contract is an older
        // build.
        let remedy = if skipped_writers.is_empty() {
            String::new()
        } else {
            format!(
                ". Written by: {}. Run `fno doctor update` to deploy the current contract ({contract:?}).",
                skipped_writers.into_iter().collect::<Vec<_>>().join(", ")
            )
        };
        report.problems.push(VerifyProblem {
            receipt: format!("window of {since_secs}s"),
            reason: format!(
                "no retirement on the current contract to verify: {} receipt(s) read, \
                 {} on another contract, none stamped {contract:?}{remedy}",
                report.checked,
                report.skipped.len()
            ),
        });
    }
    audit_cohort(&mut report);
    audit_event_cohort(&mut report, home, now, since_secs);
    report
}

/// Audit one receipt: window, population, contract stamp, and the
/// required op set. Each unmet condition is a named refusal; only a
/// receipt stamped with the current contract and carrying every required
/// op at a confirmed or not-applicable outcome verifies.
fn audit_receipt(
    report: &mut VerifyReport,
    path: &std::path::Path,
    name: &str,
    now: chrono::DateTime<chrono::Utc>,
    since_secs: u64,
    contract: &str,
    skipped_writers: &mut std::collections::BTreeSet<String>,
) {
    report.checked += 1;
    let receipt = match read_reap_receipt(path) {
        Ok(r) => r,
        Err(err) => {
            report.problems.push(VerifyProblem {
                receipt: name.to_string(),
                reason: format!("unreadable: {err}"),
            });
            return;
        }
    };
    let Some(reaped) = chrono::DateTime::parse_from_rfc3339(&receipt.reaped_at)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
    else {
        report.problems.push(VerifyProblem {
            receipt: name.to_string(),
            reason: "reaped_at missing or unparseable".into(),
        });
        return;
    };
    if (now - reaped).num_seconds() > since_secs as i64 {
        return; // outside the window: not this report's population
    }
    // The sweep is the only writer that runs the four retirement effects,
    // so it is the only writer this audit has an opinion about. Any OTHER
    // non-empty stamp (roster-reap, the argv command of an `rm` door) is a
    // removal receipt and skips, exactly as before. An EMPTY stamp is the
    // pre-stamp tail (every receipt written before `removed_by` was
    // required) and stays in the population until the retention window
    // rolls it out.
    if !receipt.removed_by.is_empty()
        && receipt.removed_by != crate::receipt::Writer::GcSweep.surface()
    {
        return;
    }
    // The pin is the contract the writer promised, never its build: the
    // build moves on every merge that touches crates/, and a build pin
    // would read a correct retirement as stale after any unrelated
    // reinstall. A writer that promised a different contract (or none -
    // every pre-stamp receipt) skips as the rollout tail.
    let writer_build = receipt
        .writer_build
        .clone()
        .unwrap_or_else(|| "(unstamped)".into());
    let stamped = receipt.retirement_contract.as_deref().unwrap_or_default();
    if stamped != contract {
        skipped_writers.insert(writer_build.clone());
        report.skipped.push(VerifyProblem {
            receipt: name.to_string(),
            reason: format!(
                "other contract: receipt promised {:?} (written by {writer_build:?}), this verifier requires {contract:?}",
                if stamped.is_empty() { "(unstamped)" } else { stamped }
            ),
        });
        return;
    }
    // The gate: every required op must be present and confirmed (or
    // measured not-applicable). A missing op names itself and what the
    // receipt carries, so the refusal is evidence, not a bare red.
    let mut missing: Vec<&str> = Vec::new();
    for required in REQUIRED_OPS {
        let rec = receipt.effects.iter().find(|e| e.op == required);
        match rec {
            None => missing.push(required),
            Some(e) if !outcome_confirmed(&e.outcome) => {
                report.problems.push(VerifyProblem {
                    receipt: name.to_string(),
                    reason: format!(
                        "required effect op {required:?} carries unconfirmed outcome {:?}",
                        e.outcome
                    ),
                });
                return;
            }
            Some(_) => {}
        }
    }
    if !missing.is_empty() {
        let carried: Vec<&str> = receipt.effects.iter().map(|e| e.op.as_str()).collect();
        report.problems.push(VerifyProblem {
            receipt: name.to_string(),
            reason: format!(
                "required effect op(s) {} absent (this receipt carries: {})",
                missing
                    .iter()
                    .map(|o| format!("{o:?}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                carried.join(", ")
            ),
        });
        return;
    }
    // Any EXTRA op beyond the required set must still be confirmed: a
    // partial retirement is never readable as a full one.
    let unconfirmed: Vec<&str> = receipt
        .effects
        .iter()
        .map(|e| e.outcome.as_str())
        .filter(|o| !outcome_confirmed(o))
        .collect();
    if !unconfirmed.is_empty() {
        report.problems.push(VerifyProblem {
            receipt: name.to_string(),
            reason: format!("unconfirmed effects: {}", unconfirmed.join(", ")),
        });
        return;
    }
    report.verified.push(VerifiedRetirement {
        harness: receipt.harness,
        session_id: receipt.harness_session_id,
        row_name: receipt.row_name,
        reaped_at: receipt.reaped_at,
        writer_build,
        effects: receipt
            .effects
            .iter()
            .map(|e| format!("{}={}", e.op, e.outcome))
            .collect(),
    });
}

/// The cohort gate (AC2): every named session must appear among the
/// verified retirements, by session id, case-insensitively. Absent
/// expectations contribute nothing; each missing name is a problem.
fn audit_cohort(report: &mut VerifyReport) {
    for expected in &report.expected {
        let found = report
            .verified
            .iter()
            .any(|v| v.session_id.eq_ignore_ascii_case(expected));
        if !found {
            report.missing.push(expected.clone());
            report.problems.push(VerifyProblem {
                receipt: "cohort".into(),
                reason: format!(
                    "expected session {expected:?} has no verified retirement in this window"
                ),
            });
        }
    }
}

/// The derived cohort, always on: every in-window
/// `agent_row_reaped` event whose door did not stamp `receipt_staged`
/// (roster-reap stamps it; the sweep and merge doors write the receipt
/// before the row drop) names a session that must have a receipt FILE on
/// disk. Existence is the test, so a stale-build receipt is accounted for
/// and only a genuinely lost receipt reddens. An absent log contributes
/// nothing; an unread log is not an empty one.
fn audit_event_cohort(
    report: &mut VerifyReport,
    home: &AgentsHome,
    now: chrono::DateTime<chrono::Utc>,
    since_secs: u64,
) {
    let file = home.events_jsonl();
    let raw = match crate::event_store::journal_text_checked(
        &file,
        &crate::event_store::EventQuery::of_types(&["agent_row_reaped"]),
    ) {
        Ok(raw) => raw,
        Err(err) => {
            report.problems.push(VerifyProblem {
                receipt: file.to_string_lossy().to_string(),
                reason: format!("events log unreadable: {err}"),
            });
            return;
        }
    };
    for line in raw.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("agent_row_reaped") {
            continue;
        }
        let Some(ts) = event
            .get("ts")
            .and_then(Value::as_str)
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc))
        else {
            continue;
        };
        if (now - ts).num_seconds() > since_secs as i64 {
            continue; // outside the window: not this report's population
        }
        report.reaped_events += 1;
        let Some(data) = event.get("data") else {
            continue;
        };
        if data.get("receipt_staged").is_some() {
            continue; // roster-reap door: carries its own accounting
        }
        let harness = data.get("harness").and_then(Value::as_str).unwrap_or("");
        let session_id = data
            .get("harness_session_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if harness.is_empty() || session_id.is_empty() {
            continue;
        }
        let name = data.get("name").and_then(Value::as_str).unwrap_or("");
        if !crate::receipt::reap_receipt_path_for(home, harness, session_id).exists() {
            report.problems.push(VerifyProblem {
                receipt: "events".into(),
                reason: format!(
                    "session {harness}:{session_id} ({name}) reaped at {ts} with no receipt on disk"
                ),
            });
        }
    }
}

#[cfg(test)]
#[path = "gc_verify_tests.rs"]
mod tests;
