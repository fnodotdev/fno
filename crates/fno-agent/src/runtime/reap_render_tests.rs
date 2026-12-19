//! `reap` outcome rendering: every bucket, at every pass, including zero.
use super::*;
use serde_json::{json, Value};

fn summary(retired: &[(&str, &str)]) -> GcSummary {
    GcSummary {
        retired: retired
            .iter()
            .map(|(id, basis)| ((*id).to_string(), (*basis).to_string()))
            .collect(),
        ..Default::default()
    }
}

/// The doc's key list: every backticked snake_case token in the first
/// cell of a row under `## Every JSON key` in docs/reaping-faq.md. The
/// doc is the one list; this parser is how the tests read it.
fn doc_json_keys(doc: &str) -> Vec<String> {
    let mut in_table = false;
    let mut keys = Vec::new();
    for line in doc.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            in_table = heading.trim() == "Every JSON key";
            continue;
        }
        if !in_table {
            continue;
        }
        let Some(cell) = line.strip_prefix("| ").and_then(|r| r.split('|').next()) else {
            continue;
        };
        for (i, segment) in cell.split('`').enumerate() {
            if i % 2 == 0 {
                continue;
            }
            let snake = segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if snake {
                keys.push(segment.to_string());
            }
        }
    }
    keys
}

#[test]
fn census_rows() {
    // A key that vanishes at zero makes every consumer write a default,
    // and one of them will default to "no retirements ever happened".
    // The doc table is the one list of keys; this test carries no
    // second copy of it.
    let out = render_reap_with_inventory(
        &summary(&[]),
        Some(&crate::gc_inventory::Inventory::default()),
        Some(&MuxSweep::Skipped),
        true,
        false,
    );
    let v: Value = serde_json::from_str(out.trim()).expect("valid json");
    for key in doc_json_keys(include_str!("../../../../docs/reaping-faq.md")) {
        assert!(
            v.get(&key).is_some(),
            "bucket {key} missing from json: {out}"
        );
    }

    // A sweep that filters its candidate set prints what it never looked
    // at: the census count beside the judged count, in text exactly as
    // the JSON read already carries it.
    let inv = crate::gc_inventory::Inventory {
        sessions: vec![
            inv_session(
                "claude",
                "11111111-1111-4111-8111-111111111111",
                &[crate::gc_inventory::Source::Registry],
            ),
            inv_session(
                "claude",
                "22222222-2222-4222-8222-222222222222",
                &[
                    crate::gc_inventory::Source::Registry,
                    crate::gc_inventory::Source::Store,
                ],
            ),
            inv_session(
                "claude",
                "33333333-3333-4333-8333-333333333333",
                &[crate::gc_inventory::Source::Store],
            ),
            inv_session(
                "codex",
                "44444444-4444-4444-8444-444444444444",
                &[crate::gc_inventory::Source::Mux],
            ),
        ],
        ..Default::default()
    };
    let text = render_reap_with_inventory(
        &summary(&[]),
        Some(&inv),
        Some(&MuxSweep::Skipped),
        false,
        true,
    );
    assert!(
        text.contains(
            "session inventory: enumerated 4 session(s), 2 never judged (no registry row)"
        ),
        "{text}"
    );
    let json = render_reap_with_inventory(
        &summary(&[]),
        Some(&inv),
        Some(&MuxSweep::Skipped),
        true,
        true,
    );
    let v: Value = serde_json::from_str(json.trim()).unwrap();
    assert_eq!(v["inventory"]["sessions"].as_array().map(Vec::len), Some(4));

    // An incomplete census has NOT enumerated the world (AC1-EDGE), so
    // the text receipt names the unread source and the root gap the way
    // the JSON already does.
    let inv = crate::gc_inventory::Inventory {
        sessions: vec![inv_session(
            "claude",
            "55555555-5555-4555-8555-555555555555",
            &[crate::gc_inventory::Source::Store],
        )],
        incomplete: vec![(
            "registry".to_string(),
            "registry unreadable: boom".to_string(),
        )],
        root_coverage: Some(crate::gc_inventory::RootCoverage {
            complete: false,
            enumerated: 2,
            configured: 3,
        }),
    };
    let text = render_reap_with_inventory(
        &summary(&[]),
        Some(&inv),
        Some(&MuxSweep::Skipped),
        false,
        true,
    );
    assert!(
        text.contains("session inventory (incomplete): registry: registry unreadable: boom"),
        "{text}"
    );
    assert!(
        text.contains("session inventory (partial): transcript roots 2 of 3 readable"),
        "{text}"
    );

    // When the registry read fails, NO session carries the Registry
    // source, so a printed count would read every session as never
    // judged. The receipt says unknown instead of diagnosing a scoping
    // bug that never happened.
    let inv = crate::gc_inventory::Inventory {
        sessions: vec![
            inv_session(
                "claude",
                "66666666-6666-4666-8666-666666666666",
                &[crate::gc_inventory::Source::Store],
            ),
            inv_session(
                "codex",
                "77777777-7777-4777-8777-777777777777",
                &[crate::gc_inventory::Source::Mux],
            ),
        ],
        incomplete: vec![(
            "registry".to_string(),
            "registry unreadable: permission denied".to_string(),
        )],
        ..Default::default()
    };
    let text = render_reap_with_inventory(
        &summary(&[]),
        Some(&inv),
        Some(&MuxSweep::Skipped),
        false,
        true,
    );
    assert!(
            text.contains(
                "session inventory: enumerated 2 session(s), never-judged count unknown (registry unreadable)"
            ),
            "{text}"
        );
    assert!(
        !text.contains("never judged"),
        "no count may read as a measured zero: {text}"
    );

    // Apply-mode receipts build no census; the renderer must stay silent
    // rather than print a default-shaped zero.
    let text =
        render_reap_with_inventory(&summary(&[]), None, Some(&MuxSweep::Skipped), false, true);
    assert!(!text.contains("session inventory"), "{text}");
}

fn inv_session(
    harness: &str,
    sid: &str,
    sources: &[crate::gc_inventory::Source],
) -> crate::gc_inventory::InventorySession {
    crate::gc_inventory::InventorySession {
        harness: harness.to_string(),
        session_id: sid.to_string(),
        registry_name: None,
        sources: sources.to_vec(),
        transcripts: Vec::new(),
        transcript_age_s: None,
    }
}

#[test]
fn receipt_rows() {
    let out = render_reap(
        &summary(&[("a1", "every named node done: N1")]),
        false,
        false,
    );
    assert!(
        out.starts_with("retired 1 row(s); pruned 0 worktree(s)"),
        "{out}"
    );
    assert!(
        out.contains("  retired a1 (every named node done: N1)"),
        "{out}"
    );

    // `--dry-run` must never claim past tense on a row nothing removed.
    let out = render_reap(
        &summary(&[("a1", "every named node done: N1")]),
        false,
        true,
    );
    assert!(out.starts_with("would retire 1 row(s)"));
    assert!(out.contains("  would retire a1"));
    assert!(
        !out.contains("retired a1"),
        "must not also say retired: {out}"
    );
    assert!(out.contains("(dry-run: no changes made)"));

    // A rehearsal never confirms a removal - the `pruned` line must
    // carry the same "would" command the `retired` line already does.
    let s = GcSummary {
        pruned: vec![("a1".into(), "/tmp/wt".into())],
        ..Default::default()
    };
    let dry = render_reap(&s, false, true);
    assert!(dry.contains("would prune a1"), "{dry}");
    assert!(!dry.contains("  pruned a1"), "must not say pruned: {dry}");
    let live = render_reap(&s, false, false);
    assert!(live.contains("  pruned a1"), "{live}");
    assert!(!live.contains("would prune"), "{live}");

    // an unread probe is its own bucket, never `active` - the
    // render must show both the text line and the JSON key.
    let mut s = GcSummary::default();
    s.kept_probe_unread.push((
        "bp-x-1".into(),
        "truth probe answered nothing within its bound; no inside-leg report on the row".into(),
    ));
    let text = render_reap(&s, false, false);
    assert!(
            text.contains(
                "  kept bp-x-1 (probe unread: truth probe answered nothing within its bound; no inside-leg report on the row)"
            ),
            "{text}"
        );
    let out = render_reap(&s, true, false);
    let v: Value = serde_json::from_str(out.trim()).expect("valid json");
    assert_eq!(
        v.get("kept_probe_unread")
            .and_then(|k| k.as_array())
            .map(|a| a.len()),
        Some(1),
        "{out}"
    );
    assert_eq!(
        v.get("kept_active")
            .and_then(|k| k.as_array())
            .map(|a| a.len()),
        Some(0),
        "kept_active stays empty: {out}"
    );

    let out = render_reap(&summary(&[("a1", "x")]), true, true);
    let v: Value = serde_json::from_str(out.trim()).expect("valid json");
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["retired"], json!([{"id": "a1", "basis": "x"}]));

    let out = render_reap(&summary(&[]), true, false);
    let v: Value = serde_json::from_str(out.trim()).expect("valid json");
    assert_eq!(v["dry_run"], json!(false));
}
