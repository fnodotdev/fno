// bindings parse fail-closed, validate structurally, and evaluate
// to criterion-level coverage in the probe-run payload and the session
// gate's event map.
use super::*;
use std::time::Duration;

fn fm(body: &str) -> String {
    format!("---\ntitle: t\n{body}\n---\n\n# doc\n")
}

fn decl_of(doc: &str) -> EvidenceDecl {
    parse_acceptance_evidence(doc)
}

#[test]
fn a_binding_block_parses_to_bound_criteria() {
    let doc = fm(
            "acceptance_evidence:\n  required: true\n  bindings:\n    AC1-HP: done_probes[0]\n    AC2-HP: close_probes[0]",
        );
    match decl_of(&doc) {
        EvidenceDecl::Evidence { required, bindings } => {
            assert!(required);
            assert_eq!(bindings.len(), 2);
            assert_eq!(bindings[0].ac, "AC1-HP");
            assert_eq!(bindings[0].key, "done_probes");
            assert_eq!(bindings[0].index, 0);
            assert_eq!(bindings[1].key, "close_probes");
            assert_eq!(bindings[1].index, 0);
        }
        other => panic!("expected Evidence, got {other:?}"),
    }
}

#[test]
fn session_gate_refuses_a_required_plan_with_no_done_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let plan = tmp.path().join("plan.md");
    std::fs::write(&plan, fm("acceptance_evidence:\n  required: true")).unwrap();
    let events = tmp.path().join("events.jsonl");
    match evaluate_done_probes(
        plan.to_str(),
        None,
        tmp.path(),
        &events,
        "s1",
        Duration::from_secs(10),
    ) {
        ProbeGate::Fail { reason, .. } => assert!(reason.contains("unarmed"), "{reason}"),
        other => panic!("unarmed required must refuse, got {other:?}"),
    }
}

#[test]
fn session_gate_passes_with_coverage_when_a_bound_probe_satisfies() {
    let tmp = tempfile::tempdir().unwrap();
    let plan = tmp.path().join("plan.md");
    std::fs::write(
            &plan,
            fm("done_probes:\n  - \"echo runs-marker\"\nacceptance_evidence:\n  required: true\n  bindings:\n    AC1-HP: done_probes[0]"),
        )
        .unwrap();
    let events = tmp.path().join("events.jsonl");
    match evaluate_done_probes(
        plan.to_str(),
        None,
        tmp.path(),
        &events,
        "s1",
        Duration::from_secs(10),
    ) {
        ProbeGate::Pass(results) => {
            let rows = results["_acceptance_coverage"].as_array().unwrap();
            assert_eq!(rows[0]["status"], "satisfied");
            assert_eq!(rows[0]["ac"], "AC1-HP");
        }
        other => panic!("a satisfied required binding must pass, got {other:?}"),
    }
}
