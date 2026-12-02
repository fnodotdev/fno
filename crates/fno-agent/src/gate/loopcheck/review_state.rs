//! The coverage row's one-word answer: reviewed, refused, findings open, or
//! unreviewed. A module named by its question: `loopcheck.rs` is far over the
//! file budget and shrink-only, so the state deriver lives here with the tests
//! that pin it.
//!
//! The predicate that gives the answer its politics: a refusal names the
//! state only when the verdict was OWED. An optional GitHub App is honored
//! when it responds and owed nothing when it does not, so its quota bounce
//! must not rename an uncovered row after a reviewer nobody was waiting on.
//!
//! A failed review is a review, so a fail round at the head never reads
//! unreviewed. Both derivations (the report here and the stored row in
//! `pr_status::reviews`) share one precedence and walk one golden table,
//! `tests/py/config/review_state_table.json`.

use super::*;

impl ReviewState {
    /// The one precedence. Refusal outranks an open fail because the coverage
    /// gate prescribes reviewer recovery from that word, and `reviewed_count`
    /// still shows the round.
    pub(crate) fn from_evidence(reviewed: bool, refusal_owed: bool, fail_at_head: bool) -> Self {
        if reviewed {
            Self::Reviewed
        } else if refusal_owed {
            Self::ReviewerRefused
        } else if fail_at_head {
            Self::FindingsOpen
        } else {
            Self::Unreviewed
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Reviewed => "reviewed",
            Self::ReviewerRefused => "reviewer_refused",
            Self::FindingsOpen => "findings_open",
            Self::Unreviewed => "unreviewed",
        }
    }
}

impl CoverageReport {
    pub fn review_state(&self) -> Option<ReviewState> {
        if matches!(self.coverage, Coverage::Unknown) {
            return None;
        }
        let reviewed = self.verdicts.iter().any(|verdict| {
            verdict.verdict == CoverageVerdict::Reviewed
                && human_approval_counts(verdict, self.github_approval_satisfies)
        });
        let refusal_owed = self
            .verdicts
            .iter()
            .any(|verdict| verdict.verdict == CoverageVerdict::Refused && verdict.required);
        Some(ReviewState::from_evidence(
            reviewed,
            refusal_owed,
            self.fail_at_head,
        ))
    }

    /// The state read at the round budget (d-0fa92eb9): a spent budget on a
    /// covered row IS reviewed, whatever the verdict freshness says. Under
    /// the budget, or on an uncovered row, the plain derivation stands.
    pub fn review_state_at(&self, budget_spent: bool) -> Option<ReviewState> {
        if budget_spent && matches!(self.coverage, Coverage::Covered(n) if n > 0) {
            return Some(ReviewState::Reviewed);
        }
        self.review_state()
    }

    pub fn refused_reviewers(&self) -> Vec<&str> {
        self.verdicts
            .iter()
            .filter(|verdict| verdict.verdict == CoverageVerdict::Refused)
            .map(|verdict| verdict.name.as_str())
            .collect()
    }
}

#[cfg(test)]
#[path = "review_state_tests.rs"]
mod tests;
