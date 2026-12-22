use super::*;

fn fixture(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("scope-review-{tag}-{}", std::process::id()))
}

fn row(id: &str, tags: &[&str], audience: &str, completed_at: &str) -> Value {
    serde_json::json!({
        "id": id,
        "title": "Ship the persona page",
        "project": "fno",
        "tags": tags,
        "audience": audience,
        "why": "the user asked why nodes carry no customers",
        "done_means": "pr create refuses a body without a Serves section",
        "completed_at": completed_at,
    })
}

#[test]
fn apply_stamps_drops_and_leaves_the_rest_to_the_review_file() {
    let dir = fixture("apply");
    let review = dir.join("scope-review.md");
    let rows = vec![
        row("ab-1", &["audience:internal"], "", ""),
        row("ab-5", &["audience:contributor"], "", ""),
        row("ab-2", &["shaped-note"], "", ""),
        row("ab-3", &[], "internal", ""),
        row("ab-4", &["audience:user"], "", "2026-11-19T00:00:00Z"),
    ];
    let mut updates: Vec<Vec<String>> = Vec::new();
    let (code, mapped, unstamped) =
        backfill_into(&rows, true, Some(&review), &mut |cmd: &[String]| {
            updates.push(cmd.to_vec());
            Ok(())
        });
    assert_eq!(code, 0);
    // The count is the defect's visible symptom: --apply counts too.
    assert_eq!(mapped, 3, "--apply counts every ruled row it stamps");
    assert_eq!(unstamped, 1);
    // One store write per ruled row: the scope stamp, the ruling why
    // and the tag drop in the one update.
    assert_eq!(updates.len(), 3, "the store hears every ruled row");
    assert!(
        updates
            .iter()
            .any(|c| c.contains(&"ab-4".to_string())
                && c.contains(&"audience=customers".to_string())),
        "completed tagged rows are backfilled: {updates:?}"
    );
    assert!(updates.iter().any(|c| {
        c.contains(&"audience=internal".to_string())
            && c.contains(&"tags-=audience:internal".to_string())
    }));
    // The ruled Q1 mapping: contributor maps to internal; the docs-row
    // exception holds no rule, so no persona scope ever stamps.
    assert!(updates.iter().any(|c| {
        c.contains(&"tags-=audience:contributor".to_string())
            && c.contains(&"audience=internal".to_string())
    }));
    assert!(
        updates
            .iter()
            .all(|c| !c.contains(&"customer:contributor".to_string())),
        "{updates:?}"
    );
    assert!(updates
        .iter()
        .all(|c| c.iter().any(|a| a.starts_with("why=backfill: ruled"))));
    // The unmapped row's id reaches the review file, never the store.
    assert!(updates.iter().all(|c| !c.contains(&"ab-2".to_string())));
    let text = std::fs::read_to_string(&review).unwrap();
    assert!(text.contains("## ab-2"), "{text:?}");
    assert!(text.contains("audience"), "{text:?}");
    assert!(text.contains("why:"), "{text:?}");
    assert!(text.contains("done-means"), "{text:?}");
    assert!(text.contains("Spot-check ask: sample 30"), "{text:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_review_file_names_audience_why_and_done_means() {
    let dir = fixture("review");
    let review = dir.join("nested").join("scope-review.md");
    // An unmapped row carries all three facts for the user to rule;
    // a second apply pass over settled rows writes nothing new. The
    // row builds inline with empty why and done_means so the
    // placeholder path renders.
    let rows = vec![serde_json::json!({
        "id": "ab-9",
        "title": "Ship the persona page",
        "project": "fno",
        "tags": ["some-other-tag"],
        "audience": "",
        "why": "",
        "done_means": "",
        "completed_at": "",
    })];
    let mut updates: Vec<Vec<String>> = Vec::new();
    let (_, mapped, unstamped) =
        backfill_into(&rows, true, Some(&review), &mut |cmd: &[String]| {
            updates.push(cmd.to_vec());
            Ok(())
        });
    assert_eq!(mapped, 0);
    assert_eq!(unstamped, 1);
    assert!(updates.is_empty(), "no store write for an unmapped row");
    let text = std::fs::read_to_string(&review).unwrap();
    assert!(text.contains("## ab-9"), "{text:?}");
    assert!(
        text.contains("none on the row; draft one before stamping"),
        "the why placeholder: {text:?}"
    );
    assert!(
        text.contains("none on the row; state how done is verified"),
        "the done-means placeholder: {text:?}"
    );
    // Idempotence: the row settled (audience set) reruns as a skip.
    let settled = vec![row("ab-9", &["some-other-tag"], "customers", "")];
    let (code, mapped, unstamped) =
        backfill_into(&settled, true, Some(&review), &mut |cmd: &[String]| {
            updates.push(cmd.to_vec());
            Ok(())
        });
    assert_eq!(code, 0);
    assert_eq!(mapped, 0, "a settled row maps no more");
    assert_eq!(unstamped, 0, "a settled row proposes no more");
    std::fs::remove_dir_all(&dir).ok();
}
