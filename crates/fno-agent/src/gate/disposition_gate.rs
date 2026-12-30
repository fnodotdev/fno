//! The disposition-complete pass condition, Rust gate side.
//!
//! Locked Decision 1: a head is covered when the chain tiles AND every
//! finding in that chain is TERMINAL. Locked Decision 6: the gate re-derives
//! blocking from the per-finding primitives with its own copy of the rule and
//! never trusts the producer's `findings_blocking` count.
//!
//! The chain itself is collected by [`crate::loopcheck::in_scope_chain`]; the
//! predicates here answer one question: which blocking findings in that chain
//! are non-terminal?

use serde_json::Value;
use std::collections::HashSet;

/// The gate answers blocking by CALLING the producer rule
/// (`FindingRecord::blocking`) on the primitive parsed once into the typed
/// record, so one copy of the rule decides cost at classify time and here.
/// A paraphrased copy would silently disagree with the producer the next
/// time the rule grows (the blame-provenance arm did exactly that). The
/// ONE shipped allowlist stays the producer's
/// (`review_findings::DEFAULT_NONBLOCKING_CATEGORIES`) and the gate still
/// never reads the config key: a configured extension widens the producer,
/// not the gate.
pub(crate) fn gate_finding_blocks(primitive: &Value) -> bool {
    // serde reads the primitive's own fields, so the carried booleans are
    // trusted without re-derivation and no string-key read is added.
    let Ok(fields) =
        serde_json::from_value::<crate::review_findings::PrimitiveFields>(primitive.clone())
    else {
        return true; // fail closed on a shape the vocabulary cannot read
    };
    let record = crate::review_findings::FindingRecord::from_primitive_fields(
        fields.has_required_fields == Some(true),
        fields.verdict,
        fields.category,
        fields.pre_existing,
        fields.repeat,
    );
    record.blocking(&shipped_allow())
}

fn shipped_allow() -> Vec<String> {
    static ALLOW: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ALLOW
        .get_or_init(|| {
            crate::review_findings::DEFAULT_NONBLOCKING_CATEGORIES
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        })
        .clone()
}

/// Why the gate still refuses a finding whose disposition row EXISTS: the
/// post itself is the defect, and the refusal names the fix so one retry is
/// enough.
#[derive(Debug, Clone, PartialEq)]
pub enum Diagnosis {
    /// The disposition was posted under a key missing the raised key's
    /// final `:category` segment, so the lookup missed and the finding
    /// still reads open. `posted` is the key the row actually carries.
    KeyMissingCategory { posted: String },
    /// A later unstamped row's disposition entry replaced an earlier
    /// `verify_fixes`-stamped one for this key, so a fixed disposition
    /// lost its scoped-verification witness.
    UnstampedOverwroteStamped,
}

impl Diagnosis {
    /// The refusal clause that names the exact fix. Rendered by the
    /// coverage gate's composer; kept beside the derivation it diagnoses.
    pub fn clause(&self, finding_key: &str) -> String {
        match self {
            Diagnosis::KeyMissingCategory { posted } => format!(
                "the disposition for {finding_key} was posted as '{posted}', \
                 missing the ':category' suffix; re-post it under the exact \
                 raised key"
            ),
            Diagnosis::UnstampedOverwroteStamped => format!(
                "the fixed disposition for {finding_key} rides an unstamped \
                 row that overwrote the stamped one; re-run the review pass \
                 with --verify-fixes so the disposing row carries the stamp"
            ),
        }
    }
}

/// One non-terminal blocking finding, named by its finding_key plus the axis
/// that failed, for the block message and the emitted row.
#[derive(Debug, Clone, PartialEq)]
pub struct DispositionBlocker {
    pub finding_key: String,
    /// "open", "fixed-unreviewed", "declined-without-reason", or
    /// "truncated-remainder".
    pub axis: &'static str,
    /// A CONFIRMED correctness or security finding (or the truncated
    /// remainder, which cannot be inspected). Recorded on the receipt and
    /// gates nothing: at the configured rounds the budget discharges every
    /// open finding, hard included.
    pub hard: bool,
    /// Set when the disposition row for this key is itself the defect;
    /// `None` on the plain open finding, which the standing fix-delta
    /// remedy already covers.
    pub diagnosis: Option<Diagnosis>,
}

/// The two categories a finding the reviewer CONFIRMED as a correctness or
/// security defect can carry. Recorded on the blocker for the receipt; it
/// reads the same primitive fields `gate_finding_blocks` re-derives from,
/// never the producer's count.
const HARD_CATEGORIES: &[&str] = &["correctness", "security"];

fn hard_finding(primitive: &Value) -> bool {
    let verdict = primitive
        .get("verdict")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !verdict.trim().eq_ignore_ascii_case("confirmed") {
        return false;
    }
    let category = primitive
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    HARD_CATEGORIES.contains(&category.as_str())
}

/// Whether the blockers still withhold `reviewed`: any open finding
/// withholds below the cap, and at the cap nothing does - the configured
/// rounds are the whole review gate, so the PR merges on green CI.
pub fn blockers_withhold(blockers: &[DispositionBlocker], rounds_exhausted: bool) -> bool {
    !rounds_exhausted && !blockers.is_empty()
}

/// The head an attestation row pinned, for the delta-witness read.
fn row_head(row: &Value) -> &str {
    row.pointer("/data/head_sha")
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

/// The non-terminal blocking findings in an already-collected attestation
/// chain (the caller that parsed the events once passes the same chain to
/// every predicate).
///
/// `verify_invocations` names the invocation ids whose `review_invocation`
/// row carried `--verify-fixes`. A finding disposed `fixed` by one of those
/// rows is terminal at the disposing round's own head: a scoped
/// fix-verification re-read the finding's site there, so no later commit is
/// owed - and when the fix landed before the first attested head, the fix
/// delta is empty and no later head can ever exist to witness it. The
/// disposing row's own `data.verify_fixes` stamp (written by the attest
/// emitter from the same resolved flags its empty-diff carve-out reads) is a
/// second, join-free witness for the same acceptance: the invocation join
/// dies when the review-hold claim expires before the attest read it, and
/// the lost join must not strand a scoped verification the attest side
/// already accepted. A caller that holds only the chain passes an empty set
/// and keeps the head-move requirement: fail closed.
///
/// Terminal means: fixed (and a LATER round reviewed a head the finding's
/// last raise did not sit on, or the disposing round carried --verify-fixes),
/// non-blocking by the gate's own re-derivation, or declined WITH a recorded
/// reason. Origin never gates: whoever attested
/// the disposition, the terminality is the same. Pure: no IO. An empty chain
/// has no findings and blocks nothing.
pub fn disposition_blockers_on_chain(
    chain: &[Value],
    verify_invocations: &HashSet<String>,
) -> Vec<DispositionBlocker> {
    if chain.is_empty() {
        return Vec::new();
    }

    let mut findings: Vec<(String, &Value, usize, String)> = Vec::new(); // key, primitive, raised round, raised head
                                                                         // key -> (disposition, reason, disposing row's invocation_id, row stamped
                                                                         // verify_fixes, an unstamped row replaced a stamped entry for this key)
    let mut dispositions: std::collections::HashMap<
        String,
        (&str, &str, Option<&str>, bool, bool),
    > = std::collections::HashMap::new();
    let mut truncated = false;
    for (index, val) in chain.iter().enumerate() {
        if val
            .pointer("/data/findings_truncated")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            truncated = true;
        }
        let head = row_head(val).to_string();
        for primitive in val
            .pointer("/data/findings")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[])
        {
            if let Some(key) = primitive.get("finding_key").and_then(|v| v.as_str()) {
                if !key.is_empty() {
                    if let Some(slot) = findings.iter_mut().find(|(k, _, _, _)| k == key) {
                        slot.1 = primitive;
                        slot.2 = index;
                        slot.3 = head.clone();
                    } else {
                        findings.push((key.to_string(), primitive, index, head.clone()));
                    }
                }
            }
        }
        let row_stamped = val.pointer("/data/verify_fixes").and_then(|v| v.as_bool()) == Some(true);
        for entry in val
            .pointer("/data/dispositions")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[])
        {
            let key = entry
                .get("finding_key")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let disposition = entry
                .get("disposition")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let reason = entry.get("reason").and_then(|v| v.as_str()).unwrap_or("");
            let invocation = val
                .pointer("/data/invocation_id")
                .and_then(|v| v.as_str())
                .filter(|id| !id.is_empty() && *id != "UNJOINED");
            if !key.is_empty() {
                let overwrote = match dispositions.get(key) {
                    Some((_, _, _, prev_stamped, prev_overwrote)) => {
                        !row_stamped && (*prev_stamped || *prev_overwrote)
                    }
                    None => false,
                };
                dispositions.insert(
                    key.to_string(),
                    (disposition, reason, invocation, row_stamped, overwrote),
                );
            }
        }
    }

    let mut blockers: Vec<DispositionBlocker> = Vec::new();
    if truncated {
        blockers.push(DispositionBlocker {
            finding_key: "(truncated remainder)".to_string(),
            axis: "truncated-remainder",
            hard: true,
            diagnosis: None,
        });
    }
    for (key, primitive, raised, raised_head) in &findings {
        if !gate_finding_blocks(primitive) {
            continue; // non-blocking by class: no action clears the gate
        }
        match dispositions.get(key) {
            None => {
                // A row posted under a key that misses only the raised key's
                // final ':category' segment is the retry-loop defect: the
                // worker's fix landed but the gate can never match it.
                let diagnosis = key.rsplit_once(':').and_then(|(prefix, _)| {
                    dispositions
                        .contains_key(prefix)
                        .then(|| Diagnosis::KeyMissingCategory {
                            posted: prefix.to_string(),
                        })
                });
                blockers.push(DispositionBlocker {
                    finding_key: key.clone(),
                    axis: "open",
                    hard: hard_finding(primitive),
                    diagnosis,
                })
            }
            Some(("fixed", _, disposed_by, row_stamped, overwrote)) => {
                // Terminal when a LATER round reviewed the fix delta, or the
                // disposing round itself carried --verify-fixes: the scoped
                // fix-verification re-read the finding's site at the head it
                // attested, which is the witness when the fix delta is empty
                // (a fix that landed before the first attested head can never
                // produce a later head to review). The delta witness reads the
                // rows AFTER the last raise, not the disposition entry: the
                // disposition rides one event, so a last-wins copy of its
                // head pinned the gate to a stale same-head dispose forever
                // when the real fix's round re-emitted nothing. The row stamp
                // (`data.verify_fixes`, written by emit-attestation from the
                // same resolved flags its empty-diff carve-out reads) is the
                // second witness: it survives the join being
                // lost when the review-hold claim expired before the attest
                // read it - the attestation carries its own scoped-verify
                // declaration, so the join is not the only path.
                let verify_witnessed = *row_stamped
                    || match disposed_by {
                        Some(id) => verify_invocations.contains(*id),
                        None => false,
                    };
                let delta_witnessed = verify_witnessed
                    || chain[*raised + 1..]
                        .iter()
                        .any(|row| row_head(row) != raised_head.as_str());
                if !delta_witnessed {
                    blockers.push(DispositionBlocker {
                        finding_key: key.clone(),
                        axis: "fixed-unreviewed",
                        hard: hard_finding(primitive),
                        diagnosis: (!row_stamped && *overwrote)
                            .then_some(Diagnosis::UnstampedOverwroteStamped),
                    });
                }
            }
            Some(("declined", reason, _, _, _)) => {
                if reason.trim().is_empty() {
                    blockers.push(DispositionBlocker {
                        finding_key: key.clone(),
                        axis: "declined-without-reason",
                        hard: hard_finding(primitive),
                        diagnosis: None,
                    });
                }
            }
            // A "nonblocking" disposition over a gate-blocking finding: the
            // gate's re-derivation wins (Locked Decision 6).
            Some(_) => blockers.push(DispositionBlocker {
                finding_key: key.clone(),
                axis: "open",
                hard: hard_finding(primitive),
                diagnosis: None,
            }),
        }
    }
    blockers
}

#[cfg(test)]
#[path = "disposition_gate_tests.rs"]
mod tests;
