//! The loop-termination vocabulary: the one definition `fno-agent` and the
//! `fno` contract build both name, so no second copy of the wire strings exists.

use serde::{Deserialize, Serialize};

/// Why the loop terminated. Serialized as the exact string enum the spec names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminationReason {
    DonePRGreen,
    /// The PR merged (a human, the queue, or a worker) while checks at its
    /// head had not passed: some pending, some failing. The merge IS the
    /// delivery, so it ships, frees the claim and closes the node like
    /// `DonePRGreen`, but it never reads as green and never arms a merge.
    /// The message names the counts.
    DoneMergedUnsettled,
    DoneAdvisory,
    DoneDelivery,
    /// A batch-lane member (batch-lane Wave 2/3): its commits live on a shared
    /// batch branch and ship via the batch PR, not its own, so there is no
    /// per-node PR to go green. Terminal, but NOT a ship reason - the batch's
    /// own `/fno:ship pr create` graduates the plan; a member must not.
    DoneBatched,
    /// Work complete (PR open, mergeable, reviewed, HEAD shipped) but `done()`
    /// fails SOLELY on CI-green because main itself is red on the same checks,
    /// and a bg agent cannot merge. Proven pre-existing main-red (strict
    /// check-name subset against current main HEAD) terminates the loop with a
    /// one-shot merge-recommendation notify instead of burning to NoProgress.
    /// Terminal, but NOT a ship reason (like DoneBatched): never merges, never
    /// marks the node done - a human merge then the out-of-band-merge reconcile
    /// path closes it, and DonePRGreen always wins when observable.
    DoneAwaitingMerge,
    /// A PR is green, mergeable, and nothing objected - but nothing reviewed it
    /// either (coverage 0 or Unknown; the old conjuncts all asked "did anyone
    /// object", never "did anyone review", ). Terminal on the first
    /// evaluation (no iteration spent waiting) and NOT a ship reason, shaped
    /// like `DoneAwaitingMerge`: `should_arm_auto_merge` arms only on
    /// `DonePRGreen`, so a human merge plus reconcile closes it. The
    /// discriminator is coverage, NOT the `attended` manifest field (:
    /// that field lies for spawned workers).
    DoneUnreviewed,
    /// Work complete (PR open, green, HEAD shipped) but `done()` fails because a
    /// required review bot is rate-limited: it posted a usage-limit (quota)
    /// comment instead of a review, so the gate cannot be auto-satisfied. The
    /// agent cannot make a rate-limited bot recover, so holding would wedge to
    /// budget death (the PR #214 shape); instead the loop terminates cleanly.
    /// Terminal, but NOT a ship reason (like DoneAwaitingMerge): never merges,
    /// never graduates - a human merges after a real review (or quota recovery
    /// / a local review and a re-run), then the out-of-band-merge reconcile
    /// path closes it. This is the fail-closed flip of the old "drop the bot
    /// and proceed" behavior that let ~10 PRs (#890-#912) merge unreviewed
    ///.
    DoneAwaitingReview,
    /// The question gate's second fire on a question that is still genuinely
    /// open (ask row present, no close row on any substrate the gate folds):
    /// the work sits complete but the only missing input is the user's
    /// ruling, so the loop stops clean instead of classifying the wait as a
    /// stuck abort. Shaped like `DoneAwaitingMerge`: NOT a ship reason, never
    /// arms auto-merge, never closes the node - the user answers, a later
    /// run ships. Kept apart from `HeldOnQuestion`, which stays the terminal
    /// for the held-refusal and gh-auth parks (dispatch cap, unauthenticated
    /// gh): those are refusals, not ruling waits.
    DoneAwaitingRuling,
    /// A plan-only thread reached the plan boundary cleanly (manifest `planned`
    /// flag + a promise). It produced planning output, not a delivery, so it is
    /// terminal but deliberately NOT a ship reason (out of finalize.SHIP_REASONS
    /// -> no plan stamp/graduate) and NOT a postmortem reason (a plan is not
    /// stuck). Benign like NoWork; distinct from DoneAdvisory, which DOES
    /// graduate. The scoreboard's `planned` bucket is keyed on the phase set,
    /// never on this terminal.
    DonePlanned,
    NoWork,
    Budget,
    NoProgress,
    /// A run held by a refusal, not a ruling wait: the dispatch hold (every
    /// dispatch refused on a cap - lead share, provider - while the node
    /// reads undispatched blocks once naming the hold, then terminates here
    /// instead of re-waking into the same refusal until budget) and the
    /// gh-unauthenticated park. The question gate's ruling wait terminated
    /// `DoneAwaitingRuling` instead, so a postmortem can tell a wait for the
    /// user from a hold the fleet refused.
    HeldOnQuestion,
    Interrupted,
    Aborted,
}

impl TerminationReason {
    /// Whether a run ending on this reason counts as DELIVERED for telemetry.
    /// The one vocabulary, so the ledger promotion gate and the scoreboard
    /// fold cannot drift into two delivered sets. `DoneAwaitingMerge` is
    /// deliberately absent: the work is complete but the PR is not merged
    /// (human-gated), so counting it would inflate delivery metrics before
    /// the work lands. `DoneUnreviewed` is absent for the same reason: it
    /// means waiting, not landed. `DoneBatched` stays - it delivers via the
    /// shared batch PR. Looser than the plan-graduate ship set
    /// (DonePRGreen | DoneAdvisory): "delivered for telemetry" and "graduate
    /// the plan" differ.
    pub fn is_delivered(&self) -> bool {
        matches!(
            self,
            TerminationReason::DonePRGreen
                | TerminationReason::DoneMergedUnsettled
                | TerminationReason::DoneAdvisory
                | TerminationReason::DoneDelivery
                | TerminationReason::DoneBatched
        )
    }

    /// The terminals that free the node: work is FINISHED (a merge, advisory,
    /// delivery, or NoWork terminal). The six `Done*` that keep the claim
    /// (DoneBatched, DoneAwaitingMerge, DoneUnreviewed, DoneAwaitingReview,
    /// DoneAwaitingRuling, DonePlanned) return false - a
    /// stopped-but-resumable session must not hand the node to a twin (the
    /// shim's hand-maintained shell list, replaced).
    pub fn releases_claim(&self) -> bool {
        matches!(
            self,
            TerminationReason::DonePRGreen
                | TerminationReason::DoneMergedUnsettled
                | TerminationReason::DoneAdvisory
                | TerminationReason::DoneDelivery
                | TerminationReason::NoWork
        )
    }

    /// The string-path twin: whether a wire reason (the string the shim hands
    /// finalize) frees the node. An unknown string reads as NOT releasing -
    /// an unparseable reason keeps the seat, the fail-safe direction.
    pub fn releases_claim_str(reason: &str) -> bool {
        serde_json::from_value::<TerminationReason>(serde_json::Value::String(reason.to_string()))
            .map(|r| r.releases_claim())
            .unwrap_or(false)
    }
}
