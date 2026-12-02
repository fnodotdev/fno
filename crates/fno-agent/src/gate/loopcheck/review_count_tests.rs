use super::*;
use crate::loopcheck::{classify_coverage, coverage_event_data_tiled, Freshness};
use std::fs;

/// One declaration under the G3 net-zero cap; every row below
/// still runs, byte-identical (the house fold pattern).
#[test]
fn all_contracts_in_one_declaration() {
    the_max_never_lowers_a_two_reviewer_count();
    min_reviewers_floor_parses_strict();
    min_reviewers_shortfall_names_the_gap();
}

fn the_max_never_lowers_a_two_reviewer_count() {
    let events = format!(
        "{}\n{}",
        serde_json::json!({
            "type": "review_attestation",
            "data": {"reviewer": "code-review", "head_sha": "h", "verdict": "pass"}
        }),
        serde_json::json!({
            "type": "review_attestation",
            "data": {"reviewer": "peer-review", "head_sha": "h", "verdict": "pass"}
        })
    );
    let rep = classify_coverage(
        &[],
        &[],
        &events,
        &[],
        true,
        None,
        &|_| Freshness::Fresh,
        "",
        "h",
    );
    assert_eq!(rep.coverage, Coverage::Covered(2));
    let tiling = RangeTiling {
        rounds_used: 1,
        ..Default::default()
    };
    let data = coverage_event_data_tiled(826, &rep, "h", "", None, Some(&tiling));
    assert_eq!(data["reviewed_count"], serde_json::json!(2));
}

/// AC4: the floor parse is strict. Absent reads 1 (stock
/// byte-identical); a present value parses and must clear 1; an
/// unparseable or below-floor value is `Invalid` naming the floor.
fn min_reviewers_floor_parses_strict() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path();
    assert!(
        matches!(min_reviewers_floor(cwd), MinReviewersFloor::Stock),
        "absent reads the stock floor"
    );
    fs::create_dir_all(cwd.join(".fno")).unwrap();
    fs::write(
        cwd.join(".fno/config.toml"),
        "[review]\nmin_reviewers = 2\n",
    )
    .unwrap();
    assert!(
        matches!(min_reviewers_floor(cwd), MinReviewersFloor::Set(2)),
        "a parsed integer reads Set"
    );
    fs::write(
        cwd.join(".fno/config.toml"),
        "[review]\nmin_reviewers = 0\n",
    )
    .unwrap();
    match min_reviewers_floor(cwd) {
        MinReviewersFloor::Invalid(e) => assert!(
            e.contains("below the floor of 1"),
            "below-floor must name the floor; got: {e}"
        ),
        other => panic!("below-floor must refuse; got: {other:?}"),
    }
    fs::write(
        cwd.join(".fno/config.toml"),
        "[review]\nmin_reviewers = \"many\"\n",
    )
    .unwrap();
    match min_reviewers_floor(cwd) {
        MinReviewersFloor::Invalid(e) => assert!(
            e.contains("not an integer"),
            "unparseable must refuse; got: {e}"
        ),
        other => panic!("unparseable must refuse; got: {other:?}"),
    }
}

/// AC4: the verdict names the shortfall shape.
/// Floor 2 with count 1 shortfalls; count 2 clears; floor unset or 1
/// never shortfalls; an invalid floor fails closed.
fn min_reviewers_shortfall_names_the_gap() {
    let two = MinReviewersFloor::Set(2);
    let err = min_reviewers_shortfall(&two, 1).unwrap();
    assert!(
        err.contains("2 required, 1 found"),
        "refusal names the shortfall: {err}"
    );
    assert!(
        min_reviewers_shortfall(&two, 2).is_none(),
        "clears at the floor"
    );
    let one = MinReviewersFloor::Stock;
    assert!(
        min_reviewers_shortfall(&one, 1).is_none(),
        "floor 1 is the stock read and never shortfalls"
    );
    let bad = MinReviewersFloor::Invalid("0 is below the floor of 1".to_string());
    let err = min_reviewers_shortfall(&bad, 3).unwrap();
    assert!(
        err.contains("failing closed"),
        "invalid floor fails closed: {err}"
    );
}
