use super::*;

fn node(extra: Value) -> Value {
    let mut base = json!({"id": "x-aaaa"});
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

/// A link counts as stored on its repo and its number together.
#[test]
fn a_stored_link_is_the_repo_and_the_number() {
    let stored = |number: i64, url: Value| {
        let rows = [node(json!({"pr_number": number, "pr_url": url}))];
        links_are_stored(&rows, &["x-aaaa".to_string()], 7, None, Some("o/r"))
    };
    assert!(stored(7, json!("https://github.com/o/r/pull/7")));
    assert!(!stored(8, json!("https://github.com/o/r/pull/8")));
    assert!(!stored(7, json!("https://github.com/o/other/pull/7")));
    assert!(!stored(7, Value::Null), "a number with no repo");

    let url = "https://github.com/o/r/pull/7";
    let rows = [
        node(json!({"additional_prs": [{"number": 7, "url": url}]})),
        json!({"id": "x-bbbb"}),
    ];
    let claims = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    assert!(links_are_stored(
        &rows,
        &claims(&["x-aaaa"]),
        7,
        Some(url),
        None
    ));
    assert!(!links_are_stored(
        &rows,
        &claims(&["x-aaaa", "x-bbbb"]),
        7,
        Some(url),
        None
    ));
}

#[test]
fn an_unknown_claim_refuses_before_any_row_changes() {
    let mut entries = vec![node(json!({}))];
    let claimed = vec!["x-aaaa".to_string(), "x-missing".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        7,
        None,
        None,
        false,
        false,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "refused");
    assert_eq!(result.refusal.as_deref(), Some("unknown node: x-missing"));
    let first = entries.first().expect("one row");
    assert!(first["pr_number"].is_null(), "no partial binding");
}

#[test]
fn a_primary_fill_and_an_additional_append_bind_together() {
    let mut entries = vec![
        node(json!({"id": "x-aaaa"})),
        node(json!({"id": "x-bbbb", "pr_number": 2, "pr_url": "https://github.com/o/r/pull/2"})),
    ];
    let claimed = vec!["x-aaaa".to_string(), "x-bbbb".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        7,
        Some("https://github.com/o/r/pull/7"),
        Some("o/r"),
        false,
        false,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "bound", "{:?}", result.refusal);
    assert_eq!(result.bindings[0].action, "filled_primary");
    assert_eq!(result.bindings[1].action, "appended_additional");
    assert_eq!(result.bound_ids(), vec!["x-aaaa", "x-bbbb"]);
    assert_eq!(entries[0]["pr_number"], 7);
    let additional = &entries[1]["additional_prs"];
    assert_eq!(additional[0]["number"], 7);
    // The pre-existing primary stays put.
    assert_eq!(entries[1]["pr_number"], 2);
}

#[test]
fn an_open_pr_on_a_finished_node_records_as_additional() {
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "status": "done",
        "completed_at": "2026-09-12T00:00:00Z",
        "pr_number": 1720,
        "pr_url": "https://github.com/o/r/pull/1720",
        "merge_status": "merged",
    }))];
    let claimed = vec!["x-aaaa".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        1813,
        Some("https://github.com/o/r/pull/1813"),
        Some("o/r"),
        false,
        true,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "bound", "{:?}", result.refusal);
    assert_eq!(result.bindings[0].action, "appended_additional");
    // The finished row's primary and closure facts stay untouched.
    assert_eq!(entries[0]["pr_number"], 1720);
    assert_eq!(entries[0]["merge_status"], "merged");
    let additional = &entries[0]["additional_prs"];
    assert_eq!(additional[0]["number"], 1813);
    assert_eq!(additional[0]["url"], "https://github.com/o/r/pull/1813");
}

#[test]
fn a_closing_claim_on_a_finished_node_still_skips() {
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "status": "done",
        "completed_at": "2026-09-12T00:00:00Z",
        "pr_number": 1720,
        "pr_url": "https://github.com/o/r/pull/1720",
    }))];
    let claimed = vec!["x-aaaa".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        1813,
        Some("https://github.com/o/r/pull/1813"),
        Some("o/r"),
        false,
        false,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "bound");
    assert_eq!(result.bindings[0].action, "already_done");
    assert!(result.bound_ids().is_empty());
    assert!(entries[0].get("additional_prs").is_none(), "no write");
    assert_eq!(entries[0]["pr_number"], 1720);
}

#[test]
fn a_docs_noted_foreign_ref_does_not_block_the_bind() {
    // The twin the docs step recorded (note "Docs", case-insensitive on
    // purpose) is an ancillary companion, never a claim about the
    // delivery PR: the bind proceeds and the row survives untouched.
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "additional_prs": [
            {"number": 9, "url": "https://github.com/other/repo/pull/9", "note": "Docs"},
        ],
    }))];
    let claimed = vec!["x-aaaa".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        7,
        Some("https://github.com/o/r/pull/7"),
        Some("o/r"),
        false,
        false,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "bound", "{:?}", result.refusal);
    assert_eq!(result.bindings[0].action, "filled_primary");
    let first = entries.first().expect("one row");
    assert_eq!(first["pr_number"], 7);
    let rows = first["additional_prs"].as_array().expect("the twin kept");
    assert_eq!(rows.len(), 1);
    let twin = rows.first().expect("the twin row");
    assert_eq!(twin["number"], 9);
    assert_eq!(twin["note"], "Docs");
}

#[test]
fn a_folded_or_unnoted_foreign_ref_still_refuses() {
    for note in [Some("folded"), None] {
        let mut extra = json!({"number": 9, "url": "https://github.com/other/repo/pull/9"});
        if let Some(note) = note {
            if let Some(obj) = extra.as_object_mut() {
                obj.insert("note".to_string(), json!(note));
            }
        }
        let mut entries = vec![node(json!({"id": "x-aaaa", "additional_prs": [extra]}))];
        let claimed = vec!["x-aaaa".to_string()];
        let result = bind_pr_rows(
            &mut entries,
            &claimed,
            7,
            Some("https://github.com/o/r/pull/7"),
            Some("o/r"),
            false,
            false,
            &BTreeMap::new(),
        );
        assert_eq!(result.outcome, "refused", "note {note:?} must refuse");
        assert_eq!(
                result.refusal.as_deref(),
                Some("x-aaaa already carries a other/repo PR ref; this PR is o/r - refusing a cross-repo claim")
            );
        let first = entries.first().expect("one row");
        assert!(first["pr_number"].is_null(), "no partial binding");
    }
}

#[test]
fn a_docs_twin_in_the_primary_slot_refuses_and_names_the_repair() {
    // The 404-hint state: the twin won the primary. The binder cannot
    // prove the primary is docs from shape alone, so it refuses and
    // names the sanctioned repair instead of binding over it.
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "pr_number": 288,
        "pr_url": "https://github.com/fnodotdev/fno-web/pull/288",
        "additional_prs": [
            {"number": 288, "url": "https://github.com/fnodotdev/fno-web/pull/288", "note": "docs"},
        ],
    }))];
    let claimed = vec!["x-aaaa".to_string()];
    let result = bind_pr_rows(
        &mut entries,
        &claimed,
        548,
        Some("https://github.com/fnodotdev/fno/pull/548"),
        Some("fnodotdev/fno"),
        false,
        false,
        &BTreeMap::new(),
    );
    assert_eq!(result.outcome, "refused");
    let refusal = result.refusal.as_deref().unwrap_or("");
    assert!(refusal.contains("--repair-docs-twin"), "{refusal}");
    assert!(refusal.contains("docs-twin primary"), "{refusal}");
    let first = entries.first().expect("one row");
    assert_eq!(first["pr_number"], 288, "no partial binding");
}

#[test]
fn the_docs_twin_repair_demotes_a_twin_primary_and_refuses_the_rest() {
    // Happy arm: the primary number sits in additional_prs with note
    // docs, so the demotion clears the primary keys and keeps the twin.
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "pr_number": 288,
        "pr_url": "https://github.com/fnodotdev/fno-web/pull/288",
        "additional_prs": [
            {"number": 288, "url": "https://github.com/fnodotdev/fno-web/pull/288", "note": "docs"},
        ],
    }))];
    let result = repair_docs_twin_primary(&mut entries, "x-aaaa");
    assert_eq!(result.action, "repaired");
    let first = entries.first().expect("one row");
    assert!(first["pr_number"].is_null());
    assert!(first["pr_url"].is_null());
    assert!(first["merge_status"].is_null());
    let rows = first["additional_prs"].as_array().expect("the twin kept");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.first().expect("the twin row")["note"], "docs");
}

#[test]
fn the_repair_proves_a_twin_across_the_transfer_alias() {
    // The exact row the incident left: the primary re-pointed to the
    // transferred docs repo's live name, the twin still carrying the
    // recorded pre-transfer name. The alias map joins the two names,
    // so the proof holds and the repair proceeds.
    let mut entries = vec![node(json!({
        "id": "x-aaaa",
        "pr_number": 288,
        "pr_url": "https://github.com/footnote-sh/fno-web/pull/288",
        "additional_prs": [
            {"number": 288, "url": "https://github.com/fnodotdev/fno-web/pull/288", "note": "docs"},
        ],
    }))];
    let result = repair_docs_twin_primary(&mut entries, "x-aaaa");
    assert_eq!(result.action, "repaired");
    let first = entries.first().expect("one row");
    assert!(first["pr_number"].is_null());
    assert!(first["pr_url"].is_null());
    let rows = first["additional_prs"].as_array().expect("the twin kept");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.first().expect("the twin row")["note"], "docs");
}

#[test]
fn the_repair_refuses_a_code_primary_and_a_twinless_docs_primary() {
    let cases = [
        (
            json!({
                "id": "x-aaaa",
                "pr_number": 548,
                "pr_url": "https://github.com/fnodotdev/fno/pull/548",
            }),
            "not a proven docs twin",
        ),
        (
            json!({
                "id": "x-aaaa",
                "pr_number": 288,
                "pr_url": "https://github.com/fnodotdev/fno-web/pull/288",
            }),
            "no additional_prs row names it",
        ),
        (
            // A code PR and a docs PR can share a number across repos:
            // the number alone is no proof, the url names the repo too.
            json!({
                "id": "x-aaaa",
                "pr_number": 288,
                "pr_url": "https://github.com/fnodotdev/fno/pull/288",
                "additional_prs": [
                    {"number": 288, "url": "https://github.com/footnote-sh/fno-web/pull/288", "note": "docs"},
                ],
            }),
            "not a proven docs twin",
        ),
    ];
    for (row, why) in cases {
        let mut entries = vec![node(row)];
        let result = repair_docs_twin_primary(&mut entries, "x-aaaa");
        assert_eq!(result.action, "refused");
        let detail = result.detail.as_deref().unwrap_or("");
        assert!(detail.contains(why), "{detail}");
    }
}
