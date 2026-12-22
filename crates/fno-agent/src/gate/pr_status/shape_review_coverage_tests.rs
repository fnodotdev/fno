use super::*;

/// The row shape the producer writes: one reviewed verdict whose
/// freshness and chain membership the shaper re-derives from.
fn row(
    freshness: &str,
    reviewed_sha: &str,
    tiling: Option<(bool, Vec<&str>)>,
    spent: Option<bool>,
) -> Value {
    let mut data = json!({
        "pr": 1,
        "coverage": "covered",
        "reviewed_count": 1,
        "head_sha": reviewed_sha,
        "verdicts": [{
            "producer": "local_attestation",
            "name": "code-review",
            "verdict": "reviewed",
            "reviewed_sha": reviewed_sha,
            "freshness": freshness,
            "scope": "attested_branch",
        }],
    });
    if let Some((tiled, chain)) = tiling {
        data["range_tiling"] = json!({
            "tiled": tiled,
            "gaps": if tiled { json!([]) } else { json!(["c1..c3"]) },
            "dropped": [],
            "chain_heads": chain,
        });
    }
    if let Some(spent) = spent {
        data["rounds_exhausted"] = json!(spent);
    }
    data
}

#[test]
fn stale_verdict_inside_the_tiled_chain_stays_covered() {
    let shaped = shape_review_coverage(
        &row("stale", "c3", Some((true, vec!["c3"])), None),
        None,
        false,
    );
    assert_eq!(shaped["coverage"], "covered");
    assert_eq!(shaped["review_state"], "reviewed");
    assert_eq!(shaped["reviewed_count"], 1);
}

#[test]
fn stale_verdict_without_tiling_reads_uncovered() {
    let shaped = shape_review_coverage(&row("stale", "c3", None, None), None, false);
    assert_eq!(shaped["coverage"], "uncovered");
    assert_eq!(shaped["review_state"], "unreviewed");
}

#[test]
fn verdict_outside_the_chain_is_not_rescued() {
    let shaped = shape_review_coverage(
        &row("stale", "c3", Some((true, vec!["c9"])), None),
        None,
        false,
    );
    assert_eq!(shaped["coverage"], "uncovered");
}

#[test]
fn every_golden_table_row_derives_its_expected_word() {
    let table: Value = serde_json::from_str(include_str!(
        "../../../../../tests/py/config/review_state_table.json"
    ))
    .unwrap();
    for row in table["rows"].as_array().unwrap() {
        let spent = row["rounds_exhausted"] == true;
        let data = json!({
            "coverage": if spent { "covered" } else { "uncovered" },
            "verdicts": row["verdicts"],
            "rounds_exhausted": spent,
            "fail_at_head": row["fail_at_head"],
        });
        let shaped = shape_review_coverage(&data, None, false);
        // No verdict and no fail: the stored row fails closed, the one
        // place this leg stays silent where the report answers.
        let silent = row["verdicts"] == json!([]) && row["fail_at_head"] != true;
        let expected = if silent {
            &Value::Null
        } else {
            &row["expected_state"]
        };
        assert_eq!(shaped["review_state"], *expected, "{}", row["name"]);
    }
}

#[test]
fn a_same_number_coverage_row_of_another_repo_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.jsonl");
    let global = dir.path().join("global.jsonl");
    let mut inputs =
        resolve_review_inputs(dir.path(), Some(&project), Some(&global), None, None, None);
    inputs.repo_slug = "github.com/Docs/Repo".into();
    std::fs::write(&project, concat!(
        "{\"type\":\"review_coverage\",\"ts\":\"1\",\"data\":{\"pr\":469,\"repo\":\"github.com/Docs/Repo\",\"coverage\":\"uncovered\"}}\n",
        "{\"type\":\"review_coverage\",\"ts\":\"2\",\"data\":{\"pr\":469,\"repo\":\"github.com/Code/Repo\",\"coverage\":\"covered\"}}\n",
    )).unwrap();
    std::fs::write(&global, "{\"type\":\"review_coverage\",\"ts\":\"3\",\"data\":{\"pr\":469,\"coverage\":\"covered\"}}\n").unwrap();
    let (row, _) = latest_coverage_row(dir.path(), &inputs, 469);
    assert_eq!(row.unwrap()["coverage"], "uncovered");
}
