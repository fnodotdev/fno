use super::{disposition_blockers_on_chain, gate_finding_blocks, Diagnosis};
use std::collections::HashSet;

/// The merge gate re-derives `blocking` from the 4 named `PrimitiveFields`
/// plus `repeat` (Locked Decision 6): a historical primitive the producer
/// already marked `repeat: true` must re-derive nonblocking here too, or
/// the two copies of the one rule disagree.
#[test]
fn the_gate_agrees_with_the_producer_on_a_repeat_finding() {
    use serde_json::json;
    let not_repeated = json!({
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
    });
    assert!(gate_finding_blocks(&not_repeated));
    let repeated = json!({
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
        "repeat": true,
    });
    assert!(!gate_finding_blocks(&repeated));
}

#[test]
fn same_head_rerun_never_clears_a_fixed_finding() {
    // A fixed disposition is terminal only when a later round attested a
    // head the finding's last raise did not sit on. A same-head re-run is
    // one more row under the same branch invocation with no new commit;
    // keyed on the round index alone, an author clears a CONFIRMED
    // finding by re-attesting the head that raised it.
    use serde_json::json;
    let finding = json!({
        "finding_key": "f.py:1:correctness",
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
    });
    let row = |head: &str,
               verdict: &str,
               findings: Vec<serde_json::Value>,
               dispositions: Vec<serde_json::Value>| {
        json!({
            "type": "review_attestation",
            "data": {
                "head_sha": head,
                "verdict": verdict,
                "branch": "feature/x",
                "findings": findings,
                "dispositions": dispositions,
            }
        })
    };
    let fixed_disp = json!({
        "finding_key": "f.py:1:correctness",
        "disposition": "fixed",
        "reason": "re-attested at the same head",
    });
    // Same head, two rounds: the clearance must NOT read terminal.
    let chain = vec![
        row("h1", "fail", vec![finding.clone()], vec![]),
        row("h1", "pass", vec![], vec![fixed_disp.clone()]),
    ];
    let blockers = disposition_blockers_on_chain(&chain, &HashSet::new());
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].axis, "fixed-unreviewed");

    // A different head on the disposing round reviews the fix delta.
    let chain = vec![
        row("h1", "fail", vec![finding], vec![]),
        row("h2", "pass", vec![], vec![fixed_disp]),
    ];
    assert!(disposition_blockers_on_chain(&chain, &HashSet::new()).is_empty());
}

#[test]
fn a_verify_fixes_disposition_is_terminal_at_the_head_it_reviewed() {
    // The fix landed before the first attested head: round 1 raises at
    // h1 with the fix already in it, and the --verify-fixes round
    // re-attests h1 recording the fixed disposition. The fix delta is
    // empty, so no later row can ever sit on a different head; the
    // scoped verification itself is the witness. The same chain with no
    // verify invocation in evidence stays blocked (fail closed).
    use serde_json::json;
    let finding = json!({
        "finding_key": "s.rs:82:security",
        "category": "security",
        "verdict": null,
        "has_required_fields": true,
    });
    let row = |head: &str,
               verdict: &str,
               invocation: &str,
               findings: Vec<serde_json::Value>,
               dispositions: Vec<serde_json::Value>| {
        json!({
            "type": "review_attestation",
            "data": {
                "head_sha": head,
                "verdict": verdict,
                "branch": "feature/x",
                "invocation_id": invocation,
                "findings": findings,
                "dispositions": dispositions,
            }
        })
    };
    let fixed_disp = json!({
        "finding_key": "s.rs:82:security",
        "disposition": "fixed",
        "reason": "verified at h1 by the scoped pass",
    });
    let chain = vec![
        row("h1", "fail", "v1", vec![finding], vec![]),
        row("h1", "pass", "v2", vec![], vec![fixed_disp]),
    ];
    let mut verify = HashSet::new();
    verify.insert("v2".to_string());
    assert!(disposition_blockers_on_chain(&chain, &verify).is_empty());
    assert_eq!(
        disposition_blockers_on_chain(&chain, &HashSet::new()).len(),
        1
    );
}

#[test]
fn a_stamped_same_head_row_clears_without_a_join() {
    // The attest emitter stamps data.verify_fixes on the row whose
    // dispositions came from a scoped --verify-fixes round - the same
    // evidence the empty-diff carve-out accepts. The raise and the fix
    // share one head and the
    // invocation join is lost (UNJOINED: the review-hold claim expired
    // before the attest read it), yet the scoped verification is the
    // witness - the same acceptance the attest side already gives.
    // Fail closed: the identical chain without the stamp still blocks.
    use serde_json::json;
    let finding = json!({
        "finding_key": "f.py:1:correctness",
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
    });
    let row = |head: &str,
               verdict: &str,
               stamped: bool,
               findings: Vec<serde_json::Value>,
               dispositions: Vec<serde_json::Value>| {
        let mut data = json!({
            "head_sha": head,
            "verdict": verdict,
            "branch": "feature/x",
            "invocation_id": "UNJOINED",
            "findings": findings,
            "dispositions": dispositions,
        });
        if stamped {
            data.as_object_mut()
                .unwrap()
                .insert("verify_fixes".into(), json!(true));
        }
        json!({"type": "review_attestation", "data": data})
    };
    let fixed_disp = json!({
        "finding_key": "f.py:1:correctness",
        "disposition": "fixed",
        "reason": "verified in place by the scoped pass",
    });
    let stamped_chain = vec![
        row("h1", "fail", false, vec![finding.clone()], vec![]),
        row("h1", "pass", true, vec![], vec![fixed_disp.clone()]),
    ];
    assert!(disposition_blockers_on_chain(&stamped_chain, &HashSet::new()).is_empty());

    let unstamped_chain = vec![
        row("h1", "fail", false, vec![finding], vec![]),
        row("h1", "pass", false, vec![], vec![fixed_disp]),
    ];
    let blockers = disposition_blockers_on_chain(&unstamped_chain, &HashSet::new());
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].axis, "fixed-unreviewed");
}

#[test]
fn a_declined_finding_with_a_reason_is_terminal() {
    // Origin never gates: the author's own decline with a recorded
    // reason reads exactly like a second session's.
    use serde_json::json;
    let finding = json!({
        "finding_key": "s.rs:1:security",
        "category": "security",
        "verdict": null,
        "blocking": true,
        "has_required_fields": true,
    });
    let chain = vec![json!({"type": "review_attestation", "data": {
        "head_sha": "h1", "verdict": "fail", "branch": "feature/x",
        "findings": [finding],
        "dispositions": [{"finding_key": "s.rs:1:security",
                          "disposition": "declined",
                          "reason": "not applicable here"}],
    }})];
    assert!(disposition_blockers_on_chain(&chain, &HashSet::new()).is_empty());

    // A reason-less decline stays non-terminal.
    let chain = vec![json!({"type": "review_attestation", "data": {
        "head_sha": "h1", "verdict": "fail", "branch": "feature/x",
        "findings": [finding],
        "dispositions": [{"finding_key": "s.rs:1:security",
                          "disposition": "declined",
                          "reason": "  "}],
    }})];
    assert_eq!(
        disposition_blockers_on_chain(&chain, &HashSet::new()).len(),
        1
    );
}

#[test]
fn a_suffix_less_key_names_the_exact_repost_fix() {
    // The disposition was posted under the raised key minus its
    // ':category' segment: the fix landed, but the map can never match,
    // so the blocker names the posted key instead of reading open.
    use serde_json::json;
    let finding = json!({
        "finding_key": "f.py:1:correctness",
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
    });
    let row =
        |head: &str, findings: Vec<serde_json::Value>, dispositions: Vec<serde_json::Value>| {
            json!({
                "type": "review_attestation",
                "data": {
                    "head_sha": head,
                    "verdict": "fail",
                    "branch": "feature/x",
                    "invocation_id": "v1",
                    "findings": findings,
                    "dispositions": dispositions,
                }
            })
        };
    let suffix_less = json!({
        "finding_key": "f.py:1",
        "disposition": "fixed",
        "reason": "the guard is gone",
    });
    let blockers = disposition_blockers_on_chain(
        &vec![row("h1", vec![finding], vec![suffix_less])],
        &HashSet::new(),
    );
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].axis, "open");
    assert_eq!(
        blockers[0].diagnosis,
        Some(Diagnosis::KeyMissingCategory {
            posted: "f.py:1".to_string(),
        })
    );
    // An unrelated posted key is no near-miss: the blocker stays plain.
    let wrong = json!({
        "finding_key": "g.rs:9:security",
        "disposition": "fixed",
        "reason": "not this finding",
    });
    let plain = disposition_blockers_on_chain(
        &vec![
            row("h1", vec![], vec![wrong]),
            row(
                "h1",
                vec![json!({
                    "finding_key": "f.py:1:correctness",
                    "category": "correctness",
                    "verdict": "CONFIRMED",
                    "has_required_fields": true,
                })],
                vec![],
            ),
        ],
        &HashSet::new(),
    );
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].diagnosis, None);
}

#[test]
fn an_unstamped_overwrite_names_the_restamped_fix() {
    // The stamped row's disposition was last-wins-replaced by an
    // unstamped re-attest: the finding keeps its fixed-unreviewed axis
    // and the diagnosis names the stamp as the fix, not the code.
    use serde_json::json;
    let finding = json!({
        "finding_key": "f.py:1:correctness",
        "category": "correctness",
        "verdict": "CONFIRMED",
        "has_required_fields": true,
    });
    let row =
        |stamped: bool, findings: Vec<serde_json::Value>, dispositions: Vec<serde_json::Value>| {
            let mut data = json!({
                "head_sha": "h1",
                "verdict": "fail",
                "branch": "feature/x",
                "invocation_id": "UNJOINED",
                "findings": findings,
                "dispositions": dispositions,
            });
            if stamped {
                data.as_object_mut()
                    .unwrap()
                    .insert("verify_fixes".into(), json!(true));
            }
            json!({"type": "review_attestation", "data": data})
        };
    let fixed_disp = json!({
        "finding_key": "f.py:1:correctness",
        "disposition": "fixed",
        "reason": "verified in place by the scoped pass",
    });
    // The fix predates the first attested head, so no later row can
    // move the head: the stamp (or the invocation join) is the only
    // witness. Last-wins: the stamped row clears the gate, and an
    // unstamped re-attest at the same head overwrites the stamped
    // entry and loses the witness.
    let chain = vec![
        row(false, vec![finding.clone()], vec![fixed_disp.clone()]),
        row(true, vec![], vec![fixed_disp.clone()]),
    ];
    assert!(
        disposition_blockers_on_chain(&chain, &HashSet::new()).is_empty(),
        "the stamped row wins the map: the witness survives"
    );
    let overwritten = vec![
        row(false, vec![finding], vec![]),
        row(true, vec![], vec![fixed_disp.clone()]),
        row(false, vec![], vec![fixed_disp]),
    ];
    let blockers = disposition_blockers_on_chain(&overwritten, &HashSet::new());
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].axis, "fixed-unreviewed");
    assert_eq!(
        blockers[0].diagnosis,
        Some(Diagnosis::UnstampedOverwroteStamped)
    );
}
