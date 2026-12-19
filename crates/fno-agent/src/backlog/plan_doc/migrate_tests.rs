use super::*;

fn plan(fm_lines: &str) -> String {
    format!("---\n{fm_lines}\n---\n\n# Title\n\nbody text\n")
}

#[test]
fn renames_all_legacy_keys_body_intact() {
    let text =
        &plan("graph_node_id: x-1\ncreated_at: 2026-07-08\ndepends_on: [x-2]\nkind: feature");
    let (out, notes) = migrate_text(text);
    let out = out.unwrap();
    assert!(out.contains("\nnode: x-1\n"), "{out}");
    assert!(out.contains("\ncreated: 2026-07-08\n"), "{out}");
    assert!(out.contains("\nblocked_by: [x-2]\n"), "{out}");
    assert!(out.contains("\ntype: feature\n"), "{out}");
    assert!(!out.contains("graph_node_id") && !out.contains("created_at"));
    assert!(out.ends_with("\n\n# Title\n\nbody text\n")); // body byte-intact
    assert_eq!(notes.len(), 4);
}

#[test]
fn no_rename_when_canonical_target_present() {
    // kind + type both present -> keep kind (never create a duplicate type key).
    let text = &plan("type: feature\nkind: task\nnode: x-1");
    let (out, notes) = migrate_text(text);
    assert!(out.is_none()); // nothing safely renamable
    assert!(
        notes.iter().any(|n| n.contains("kind (type also present)")),
        "{notes:?}"
    );
}

/// AC5-HP + AC5-ERR: the gate-records lift is byte-preserving and reads
/// back to the same values; a body already carrying the section refuses
/// with a review note and an untouched file.
#[test]
fn gate_records_lift_round_trips_and_refuses_an_existing_section() {
    let text = "---\nstatus: ready\nnode: x-1\nconsolidation:\n  outcome: proceed_alone\n  rejected:\n    - id: x-2\n      reason: r\nsurface:\n  question: \"why?\"\n  sweep: s\n  answerers: []\n  count: 1\n  count_after: 0\n---\n\n# T\n\nbody\n";
    let (out, notes) = gate_records_text(text);
    let out = out.unwrap();
    let fm = &out[..out.find("\n---\n").unwrap()];
    assert!(!fm.contains("consolidation"), "{fm}");
    assert!(!fm.contains("surface:"), "{fm}");
    assert!(out.contains("status: ready\nnode: x-1"), "{fm}");
    let fence = "```yaml\nconsolidation:\n  outcome: proceed_alone\n  rejected:\n    - id: x-2\n      reason: r\nsurface:\n  question: \"why?\"\n  sweep: s\n  answerers: []\n  count: 1\n  count_after: 0\n```";
    assert!(out.ends_with(&format!("{fence}\n")), "{out}");
    assert!(notes.contains(&"consolidation -> ## Gate records".to_string()));
    assert!(notes.contains(&"surface -> ## Gate records".to_string()));
    // Validation parity: the lifted map reads the same values.
    let doc = crate::plan_doc::doc::load_plan_text(&out).unwrap();
    let v = serde_json::Value::Object(doc.validation_map().unwrap());
    assert_eq!(
        v.pointer("/consolidation/outcome")
            .and_then(serde_json::Value::as_str),
        Some("proceed_alone")
    );
    assert_eq!(
        v.pointer("/surface/question")
            .and_then(serde_json::Value::as_str),
        Some("why?")
    );
    // Re-running on a migrated file lifts nothing.
    let (again, _) = gate_records_text(&out);
    assert!(again.is_none());
    // AC6-ERR: a key in both frontmatter and the fence stays untouched.
    let guarded = "---\nstatus: ready\nconsolidation:\n  outcome: absorb\n---\n\n## Gate records\n\n```yaml\nconsolidation:\n  outcome: absorb\n```\n";
    let (out2, notes2) = gate_records_text(guarded);
    assert!(out2.is_none());
    assert!(notes2.iter().any(|n| n.contains("review")), "{notes2:?}");
    // AC6-HP: the six moved keys splice into an existing fence byte for
    // byte, the newest url stays as a scalar pr_url, and a re-run is a no-op.
    let moved = "kill_criteria:\n  - name: iteration_ceiling\n    predicate: iteration > 15\n    reason: r\ncode_index:\n  main_sha: ee5e0754ad\n  providers: []\ndone_probes:\n  - \"true\"\nurls:\n- https://github.com/o/r/pull/1\n- https://github.com/o/r/pull/2\nsession_ids: [s-1]\nsources:\n  - a.md";
    let text = format!("---\nstatus: ready\n{moved}\npriority: p2\n---\n\n# T\n\n## Gate records\n\n```yaml\nconsolidation:\n  outcome: absorb\n```\n\n## After\n\ntail\n");
    let before = crate::plan_doc::doc::load_plan_text(&text).unwrap();
    let (out3, notes3) = gate_records_text(&text);
    let out3 = out3.unwrap_or_else(|| panic!("{notes3:?}"));
    assert!(
        out3.starts_with(
            "---\nstatus: ready\npriority: p2\npr_url: https://github.com/o/r/pull/2\n---\n"
        ),
        "{out3}"
    );
    assert!(
        out3.contains(&format!(
            "```yaml\nconsolidation:\n  outcome: absorb\n{moved}\n```\n\n## After\n\ntail\n"
        )),
        "{out3}"
    );
    let after = crate::plan_doc::doc::load_plan_text(&out3).unwrap();
    let lifted = after.validation_map().unwrap();
    for key in [
        "kill_criteria",
        "code_index",
        "done_probes",
        "urls",
        "session_ids",
        "sources",
    ] {
        assert_eq!(lifted.get(key), before.frontmatter.get(key), "{key}");
    }
    assert!(gate_records_text(&out3).0.is_none());
}
