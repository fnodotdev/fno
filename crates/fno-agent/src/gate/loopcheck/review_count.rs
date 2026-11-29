//! How many reviews a coverage row reports. A round is a review whatever it
//! concluded, so the count never reads below the rounds the chain already
//! spent. `loopcheck.rs` is far over the file budget and shrink-only, so the
//! count lives here with the tests that pin it.

use super::*;

pub(super) fn reviewed_count(rep: &CoverageReport, tiling: Option<&RangeTiling>) -> usize {
    let verdicts = match rep.coverage {
        Coverage::Covered(n) => n,
        Coverage::Unknown => rep
            .verdicts
            .iter()
            .filter(|v| {
                v.verdict == CoverageVerdict::Reviewed
                    && human_approval_counts(v, rep.github_approval_satisfies)
            })
            .count(),
    };
    let rounds = tiling.map_or(0, |t| usize::try_from(t.rounds_used).unwrap_or(0));
    verdicts.max(rounds)
}

/// The parsed reviewer-count floor. `Stock` is the absent key (floor 1),
/// `Set` a parsed integer at or above 1, `Invalid` the reason a value is
/// refused; the refusal fails closed. Typed on purpose: the value-reads
/// ratchet holds string-typed errors shrink-only on this crate (R6).
#[derive(Debug)]
pub(super) enum MinReviewersFloor {
    Stock,
    Set(i64),
    Invalid(String),
}

/// The configured reviewer-count floor, `config.review.min_reviewers`.
/// Absent reads `Stock` (floor 1): today's covered read already implies at
/// least one reviewer (`Coverage::Covered(n > 0)`), so a stock install is
/// byte-identical. A value below 1, or one that does not parse, is
/// `Invalid` naming the floor: fail closed rather than silently running
/// at the default, because a floor that quietly does nothing is a gate the
/// operator believes is raised while it is not.
pub(super) fn min_reviewers_floor(cwd: &Path) -> MinReviewersFloor {
    match crate::agents_config::config_value_deep(cwd, &["review", "min_reviewers"]) {
        None => MinReviewersFloor::Stock,
        Some(v) => match v.as_integer() {
            Some(n) if n >= 1 => MinReviewersFloor::Set(n),
            Some(n) => MinReviewersFloor::Invalid(format!("{n} is below the floor of 1")),
            None => MinReviewersFloor::Invalid(format!("not an integer: {v}")),
        },
    }
}

/// The floor verdict: Some(text) names the shortfall and rides the coverage
/// report and event; None clears. The parse verdict folds in, so an
/// invalid floor fails closed even when the count would pass. Floor 1 is
/// the stock read and never shortfalls.
pub(super) fn min_reviewers_shortfall(floor: &MinReviewersFloor, counted: usize) -> Option<String> {
    match floor {
        MinReviewersFloor::Invalid(e) => Some(format!(
            "review.min_reviewers invalid ({e}) - failing closed"
        )),
        MinReviewersFloor::Set(n) if *n > 1 && counted < *n as usize => Some(format!(
            "review.min_reviewers: {n} required, {counted} found"
        )),
        _ => None,
    }
}

/// Stamp the floor verdict onto the report right after classification, so
/// every downstream reader - the loop gate's terminal, the coverage event,
/// and the merge gate's event read - sees one verdict instead of
/// re-deriving it. The count is `reviewed_count` (verdicts max rounds), the
/// same number the event already publishes. A spent round budget discharges
/// the review obligation before any evidence arm (the classify-time rule),
/// so an exhausted tiling never shortfalls: a floor the round cap could
/// never satisfy is a gate nobody can clear, the defect the revived count
/// gate was written to avoid.
pub(super) fn apply_min_reviewers_floor(
    rep: &mut CoverageReport,
    cwd: &Path,
    tiling: Option<&RangeTiling>,
) {
    if tiling.is_some_and(|t| t.rounds_exhausted) {
        rep.min_reviewers_shortfall = None;
        return;
    }
    let counted = reviewed_count(rep, tiling);
    let floor = min_reviewers_floor(cwd);
    rep.min_reviewers_shortfall = min_reviewers_shortfall(&floor, counted);
}

#[cfg(test)]
mod tests {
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
}
