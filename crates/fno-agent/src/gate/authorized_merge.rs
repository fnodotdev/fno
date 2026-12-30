//! One authorized merge operation for both merge paths.
//!
//! Two callers used to answer "may this exact PR head be merged?" on their own.
//! `fno do pr merge` ran a long guard chain and then merged. `finalize` armed
//! GitHub's auto-merge queue after a shorter, different chain: it never read the
//! in-flight review hold, and it dropped the head pin when the covered head was
//! unreadable, which armed the queue on whatever head landed next.
//!
//! This module is the single owner. Both callers hand it a [`Request`] and read
//! one [`Outcome`] back. The decision is the same for an immediate merge and a
//! queue arm; only the effect differs, and the receipt keeps them apart:
//! `Armed` is a queue entry, never proof that a merge landed.
//!
//! Authority and integrity probes keep their failure polarity. Process
//! evidence travels as warnings and never substitutes for a merge decision.

use crate::backlog::row_facts::RowFacts;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::backlog_ready::detect_project;
use crate::claims::{self, ClaimState};
use crate::main_ci::main_ci_red_run;
use crate::org_board::prs::{pr_binding_keys, retarget_binding_refusal};
use crate::paths::canonical_repo_root;

/// A rebase, this repo's measured rust-ci max (31.3m), and one sweep tick
/// (600s) round up with margin to 60 minutes.
const MERGE_SLOT_TTL_MS: i64 = 60 * 60 * 1000;
/// The receipt text derives its minute count from here, so a retuned TTL
/// never leaves the wording stale.
const MERGE_SLOT_TTL_MINUTES: i64 = MERGE_SLOT_TTL_MS / 60_000;
/// The marker the three slot-machinery holds carry in their reason so
/// `Outcome::keeps_slot` can spare the lease they exist to keep.
const SLOT_HOLD_MARKER: &str = "holds the merge slot";

/// What the caller wants to happen once the decision clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Merge,
    Arm,
    /// Answer "may this PR head merge now?" and run nothing, write nothing:
    /// never takes, renews or releases the merge slot. `fno do pr status`
    /// reads this receipt as `ready`.
    Preview,
}

impl Effect {
    fn word(self) -> &'static str {
        match self {
            Effect::Merge => "merge",
            Effect::Preview => "preview",
            Effect::Arm => "arm",
        }
    }

    fn parse(raw: &str) -> Option<Effect> {
        match raw {
            "merge" => Some(Effect::Merge),
            "preview" => Some(Effect::Preview),
            "arm" => Some(Effect::Arm),
            _ => None,
        }
    }
}

/// One gate's answer, named so a reader can key on the word a status read
/// has always shown (`review_in_flight`, `merge_slot_held`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub code: String,
    pub class: BlockerClass,
    pub detail: String,
}

/// How a blocked preview reads. The classes mirror the receipt words a
/// caller already knows, so the verdict doc keeps one vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerClass {
    /// Retryable: the same command later can succeed.
    Held,
    /// Needs an operator action. Retrying changes nothing.
    Refused,
    /// An instrument could not answer. Never a verdict.
    Unknown,
}

impl Blocker {
    pub fn held(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            class: BlockerClass::Held,
            detail: detail.into(),
        }
    }

    pub fn refused(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            class: BlockerClass::Refused,
            detail: detail.into(),
        }
    }

    pub fn unknown(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            class: BlockerClass::Unknown,
            detail: detail.into(),
        }
    }
}

/// Advisory evidence that never changes whether the merge may proceed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Warning {
    pub code: String,
    pub detail: String,
}

impl From<Blocker> for Warning {
    fn from(blocker: Blocker) -> Self {
        Self {
            code: blocker.code,
            detail: blocker.detail,
        }
    }
}

impl Warning {
    pub(crate) fn new(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }

    pub(crate) fn note(&self) -> String {
        format!("warn: {}: {}", self.code, self.detail)
    }
}

/// The receipt. `Armed` and `Merged` never collapse into one another: a queue
/// entry is a promise GitHub may keep later, and reporting it as a merge is how
/// a caller stops watching a PR that has not landed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Merged {
        head: String,
        /// How the merge landed, when it was not the plain path. The REST
        /// recovery for a worktree-held branch sets it. The caller renders it
        /// as the success reason, never as trouble.
        note: Option<String>,
        /// Set only when the merge landed and something around it did NOT: a
        /// local post-merge step that failed after the server-side merge. The
        /// caller renders it as a partial outcome. Keeping it apart from
        /// `note` is load-bearing: a recovery that worked is not a failure,
        /// and reporting it as one made every worktree-first merge read
        /// partial.
        cleanup_failure: Option<String>,
        /// Named on the receipt when a head-scoped user grant cleared the
        /// per-run no-merge layer.
        merge_grant: Option<String>,
        warnings: Vec<Warning>,
    },
    Armed {
        head: String,
        merge_grant: Option<String>,
        warnings: Vec<Warning>,
        /// The fno merge queue, not GitHub, owns the landing.
        queued: bool,
    },
    /// The decision cleared and the caller asked to stop there. Nothing ran.
    Authorized {
        head: String,
        warnings: Vec<Warning>,
    },
    /// Retryable. The same command later can succeed.
    Held {
        reason: String,
        warnings: Vec<Warning>,
    },
    /// Needs an operator action. Retrying changes nothing.
    Refused {
        reason: String,
        warnings: Vec<Warning>,
    },
    /// The head moved between validation and the effect.
    HeadChanged {
        expected: String,
        actual: String,
        warnings: Vec<Warning>,
    },
    /// An instrument could not answer. Never a verdict.
    Unknown {
        reason: String,
        warnings: Vec<Warning>,
    },
    /// The effect ran and failed.
    Failed {
        reason: String,
        warnings: Vec<Warning>,
    },
}

impl Outcome {
    pub fn word(&self) -> &'static str {
        match self {
            Outcome::Merged { .. } => "merged",
            Outcome::Armed { .. } => "armed",
            Outcome::Authorized { .. } => "authorized",
            Outcome::Held { .. } => "held",
            Outcome::Refused { .. } => "refused",
            Outcome::HeadChanged { .. } => "head_changed",
            Outcome::Unknown { .. } => "unknown",
            Outcome::Failed { .. } => "failed",
        }
    }

    /// The reason line, or the head for the arms that carry one.
    pub fn detail(&self) -> String {
        match self {
            Outcome::Merged { head, .. } => head.clone(),
            Outcome::Armed {
                head, queued: true, ..
            } => format!("{head} queued in the fno merge queue, which lands it"),
            Outcome::Armed { head, .. } | Outcome::Authorized { head, .. } => head.clone(),
            Outcome::Held { reason, .. }
            | Outcome::Refused { reason, .. }
            | Outcome::Unknown { reason, .. }
            | Outcome::Failed { reason, .. } => reason.clone(),
            Outcome::HeadChanged {
                expected, actual, ..
            } => format!(
                "the PR head moved from {expected} to {actual} between validation and the effect"
            ),
        }
    }

    pub fn warnings(&self) -> &[Warning] {
        match self {
            Self::Merged { warnings, .. }
            | Self::Armed { warnings, .. }
            | Self::Authorized { warnings, .. }
            | Self::Held { warnings, .. }
            | Self::Refused { warnings, .. }
            | Self::HeadChanged { warnings, .. }
            | Self::Unknown { warnings, .. }
            | Self::Failed { warnings, .. } => warnings,
        }
    }

    fn with_warnings(mut self, evidence: Vec<Warning>) -> Self {
        let warnings = match &mut self {
            Self::Merged { warnings, .. }
            | Self::Armed { warnings, .. }
            | Self::Authorized { warnings, .. }
            | Self::Held { warnings, .. }
            | Self::Refused { warnings, .. }
            | Self::HeadChanged { warnings, .. }
            | Self::Unknown { warnings, .. }
            | Self::Failed { warnings, .. } => warnings,
        };
        *warnings = evidence;
        self
    }

    /// True when the hold is one of the slot-machinery waits whose whole
    /// point is the lease: the PR waits out its own rebased CI while
    /// others queue behind it. The three walk sites' reasons carry the
    /// marker below; every other Err outcome of the walk frees a
    /// self-held lease at once, and the test pins the marker
    /// into the walk's literals by running each hold.
    fn keeps_slot(&self) -> bool {
        matches!(
            self,
            Outcome::Held { reason, .. } if reason.contains(SLOT_HOLD_MARKER)
        )
    }

    pub fn to_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("outcome".into(), json!(self.word()));
        out.insert("detail".into(), json!(self.detail()));
        match self {
            Outcome::Merged {
                head,
                note,
                cleanup_failure,
                merge_grant,
                ..
            } => {
                out.insert("head".into(), json!(head));
                if let Some(note) = note {
                    out.insert("note".into(), json!(note));
                }
                if let Some(cleanup_failure) = cleanup_failure {
                    out.insert("cleanup_failure".into(), json!(cleanup_failure));
                }
                if let Some(g) = merge_grant {
                    out.insert("merge_grant".into(), json!(g));
                }
            }
            Outcome::Armed {
                head,
                merge_grant,
                queued,
                ..
            } => {
                out.insert("head".into(), json!(head));
                if *queued {
                    out.insert("queued".into(), json!(true));
                }
                if let Some(g) = merge_grant {
                    out.insert("merge_grant".into(), json!(g));
                }
            }
            Outcome::Authorized { head, .. } => {
                out.insert("head".into(), json!(head));
            }
            Outcome::HeadChanged {
                expected, actual, ..
            } => {
                out.insert("expected_head".into(), json!(expected));
                out.insert("actual_head".into(), json!(actual));
            }
            _ => {}
        }
        if !self.warnings().is_empty() {
            out.insert("warnings".into(), json!(self.warnings()));
        }
        Value::Object(out)
    }
}

/// One authorized-merge ask.
#[derive(Debug, Clone)]
pub struct Request {
    pub cwd: PathBuf,
    /// The PR number, or `None` to resolve the current branch's open PR.
    pub pr: Option<u64>,
    pub effect: Effect,
    /// The caller's manifest fold of `auto_merge_approved`. `Some(false)` is a
    /// per-run refusal and outranks every grant. `None` means no manifest said
    /// anything, so the live config decides on its own.
    pub approved: Option<bool>,
    /// `auto_merge_source` from the same manifest, named in the refusal so an
    /// operator can see which layer said no.
    pub auto_merge_source: Option<String>,
    /// Verify CI before the effect. The queue enforces checks server-side, so
    /// the arm path leaves this false; `fno do pr merge` sets it from
    /// `auto_merge.require_checks_pass`.
    pub require_checks: bool,
    /// The caller's exact head pin, when supplied. Without one, the owner
    /// pins its freshly read PR facts even when review coverage is absent.
    pub covered_head: Option<String>,
    /// Authorize and stop. The caller runs its own pre-effect side effects (the
    /// coverage status receipt) and then asks again for the effect, which
    /// re-runs the whole chain. Nothing is merged or armed on this pass.
    pub decide_only: bool,
    /// Which caller asks: `"durable_grant"` (the watcher's merge phase) or
    /// absent/`"manifest"` (the interactive command). On the durable-grant lane a
    /// red verdict is the state a working session is in while it pushes fixes,
    /// so it holds; spending a retry on it parked six open PRs in one
    /// afternoon. The interactive lane keeps `Failed`, where the
    /// `merge_status=failed` stamp is the worker's signal to stop.
    pub authority: Option<String>,
    /// Merge-side flake acceptance, passed by the merge command (`--accept-flake`).
    pub accept_flake: bool,
    /// Preview-supplied facts, so a preview ask never spawns `fno do pr
    /// status` for what its caller already computed. When a field is absent
    /// the walk reads its own probes instead.
    pub supplied_verdict: Option<String>,
    /// The rollup counts behind `supplied_verdict`, so the walk can name the
    /// KIND of red (`ci_cancelled_retrigger`, `commit_status_red`) the way
    /// the status read always has.
    pub supplied_counts: Option<Value>,
    pub supplied_rerun_recovered: Option<bool>,
    /// `Some(Some(n))` = n unresolved; `Some(None)` = the read answered
    /// unknown; None = not supplied (probe instead).
    pub supplied_optional_unresolved: Option<Option<i64>>,
    /// GitHub's own merge-hold words, as status computed them (`github_blocked`,
    /// `github_behind`, ...). Absent: the walk derives them from `checks_read`.
    pub supplied_github_blockers: Option<Vec<String>>,
    /// The unmeasured reason the caller (the status read) already computed
    /// from the runs listing: present only when no run on the head
    /// has completed. Absent = measured (or the listing was never read: the
    /// GraphQL route), the walk probes instead.
    pub supplied_unmeasured: Option<String>,
    /// The dispatch-hold answer the caller (the status read) already probed.
    /// `Some(None)` = probed clear; `Some(Some(reason))` = held; `None` = not
    /// supplied (the walk probes, and a real merge NEVER sees a supplied
    /// value: only the preview walk reads this, decide's own chain always
    /// probes live).
    pub supplied_dispatch_hold: Option<Option<String>>,
    /// The review-hold answer the caller already probed (`review_activity`
    /// reads the same registry the `review-hold check` command does), as a
    /// refusal sentence in `review_hold_refusal`'s own shape. `Some(None)` =
    /// probed clear; `None` = not supplied (probe). Preview-only, same law as
    /// the dispatch-hold answer above.
    pub supplied_review_hold: Option<Option<String>>,
    /// The caller's own PR read (the status payload's projection), parsed by
    /// [`facts_from_pulls`] in place of the `fno do pr info` spawn. A payload
    /// too old to parse stays a fallback to the spawn, never a wrong fact.
    /// Preview-only.
    pub supplied_facts: Option<Value>,
    /// The evals/gate row the caller already read from the rollup, tri-state
    /// like the hold answers: absent key = probe; null = no row at this head;
    /// object = the `{state, description}` row itself.
    pub supplied_evals_gate: Option<Option<EvalsGateRead>>,
}

/// A probe that either cleared, refused, or could not evaluate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Refused(String),
    Clear,
    /// The probe ran and could not evaluate. NEVER maps to Clear.
    Inconclusive(String),
}

impl ProbeOutcome {
    /// An unevaluated probe refuses. The hold probes take this polarity: a merge
    /// taken while something unseen was still writing is the whole defect.
    pub fn fail_closed(self) -> Option<String> {
        match self {
            ProbeOutcome::Refused(reason) | ProbeOutcome::Inconclusive(reason) => Some(reason),
            ProbeOutcome::Clear => None,
        }
    }

    /// An unevaluated probe proceeds, with a breadcrumb. The lineage probe takes
    /// this polarity: refusing on a gh hiccup turns auto-merge into something
    /// that silently never works, which reads exactly like nobody opting in.
    pub fn fail_open(self) -> Option<String> {
        match self {
            ProbeOutcome::Refused(reason) => Some(reason),
            ProbeOutcome::Clear | ProbeOutcome::Inconclusive(_) => None,
        }
    }
}

/// What one guarded fetch of the PR says.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
pub struct PrFacts {
    pub number: u64,
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    /// The PR page URL, as the payload carried it.
    pub url: String,
    /// The PR body, the third binding key's source. `None` only when the
    /// payload carried no body key at all, which is how an out-of-date
    /// deployed `fno` looks; a null body reads as an empty string.
    pub body: Option<String>,
    /// `OPEN`, `MERGED`, or `CLOSED`.
    pub state: String,
    /// GitHub's auto-merge queue already owns this PR. Rides the same pulls
    /// payload as the head, so no second probe can disagree with it about which
    /// head it describes.
    pub armed: bool,
    /// How many issue comments the PR has, so a PR without any costs no
    /// comment read. `None` when the payload carried no count.
    pub comments: Option<u64>,
}

/// One `fno do pr status` read, both facts. `verdict` is the CI word the
/// checks arm has always matched on. `github_block` is GitHub's own hold on
/// the merge, named with the context it is missing, from the same payload:
/// the door used to parse this JSON and keep one key of twenty-six.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecksRead {
    pub verdict: String,
    pub github_block: Option<String>,
    /// From the same status payload: unresolved OPTIONAL review findings.
    /// `Some(None)` = the payload answered unknown; None = no answer at all.
    pub optional_unresolved: Option<Option<i64>>,
    /// From the same status payload: CI was red, then green on rerun without
    /// a fresh review. Some(false) or None never holds.
    pub rerun_recovered: Option<bool>,
    /// The check names the rerun recovered from, for the hold's own reason.
    pub rerun_failures: Option<Vec<String>>,
    /// The evals/gate row at this head: `None` when the daemon never posted
    /// one. Eval red and CI red are separate facts: the CI verdict judges CI
    /// alone (a red gate can no longer turn the verdict red and cancel the
    /// head's runs), and the merge holds on this row instead.
    pub evals_gate_row: Option<EvalsGateRead>,
    /// The unmeasured reason from the same status payload: present
    /// only when no run on the head has completed.
    pub unmeasured: Option<String>,
}

/// One evals/gate commit status, as the rollup carried it. `state` is
/// GitHub's own word (SUCCESS, FAILURE, PENDING, ERROR, ... uppercased).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalsGateRead {
    pub state: String,
    pub description: String,
}

impl EvalsGateRead {
    /// The settled-fail states, per the parse that fed the field before it
    /// carried the whole row.
    const RED_STATES: [&'static str; 2] = ["FAILURE", "ERROR"];

    fn red(&self) -> Option<&str> {
        EvalsGateRead::RED_STATES
            .contains(&self.state.as_str())
            .then_some(self.description.as_str())
    }

    fn pending(&self) -> bool {
        self.state == "PENDING"
    }
}

impl ChecksRead {
    /// Some(why) when the evals gate reads red at this head.
    pub(crate) fn evals_gate_red(&self) -> Option<&str> {
        self.evals_gate_row.as_ref().and_then(EvalsGateRead::red)
    }

    /// True when the gate status exists but is still running. The doc holds
    /// a merge on it ("pending holds it too"); the field is what proves the
    /// status exists, so a missing row never reads as pending.
    pub(crate) fn evals_gate_pending(&self) -> bool {
        self.evals_gate_row
            .as_ref()
            .is_some_and(EvalsGateRead::pending)
    }
}

/// The outside world, injectable so the decision is testable without a network.
pub trait Probes {
    fn architect_evidence(
        &self,
        _cwd: &Path,
        _facts: &PrFacts,
        _run: bool,
        _warnings: &[Warning],
    ) -> Option<Blocker> {
        None
    }
    fn pr_facts(&self, cwd: &Path, pr: Option<u64>) -> Result<PrFacts, String>;
    /// Does the graph see this PR? `Refused` when no binding key names a
    /// node, `Inconclusive` when the graph or the body cannot be read.
    fn node_binding(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome;
    fn dispatch_hold(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome;
    fn review_hold(&self, cwd: &Path, pr: u64) -> ProbeOutcome;
    fn base_lineage(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome;
    /// Compile the merge result (merge-tree + the repo-wide static step).
    fn merge_result(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome;
    /// `merge_clean` is the merge-result proof: a clean merge clears.
    fn ci_base(&self, cwd: &Path, facts: &PrFacts, merge_clean: bool) -> ProbeOutcome;
    fn require_fresh_ci(&self, cwd: &Path) -> bool;
    /// The PR number holding `merge-slot:<base_ref>` when the claim reads
    /// `Live` or `Suspect`. `Free`/`Stale` read `Ok(None)`. `Corrupted` or an
    /// unparseable holder is `Err`.
    fn slot_holder(&self, cwd: &Path, base_ref: &str) -> Result<Option<u64>, String>;
    /// Take the merge slot for `pr` on a bounded TTL lease.
    fn take_slot(&self, cwd: &Path, base_ref: &str, pr: u64) -> Result<(), String>;
    /// Release the merge slot if `pr` still holds it. Errors are ignored:
    /// release is best-effort, and the TTL is the backstop.
    fn release_slot(&self, cwd: &Path, base_ref: &str, pr: u64);
    /// A paint PR merged with no recorded look at its head: route the look
    /// request to the territory lead so the shots reach the project's Visual
    /// Log page. Best-effort: the merge already landed either way.
    fn look_request(&self, cwd: &Path, facts: &PrFacts, detail: &str) -> bool;
    /// Has `pr` already had one base-retest this slot hold? `false` on a
    /// fresh or unreadable claim - every miss re-tries rather than
    /// wrongly skipping to a merge.
    fn slot_retested(&self, cwd: &Path, base_ref: &str, pr: u64) -> bool;
    /// Note that the one retest for this slot hold has been triggered
    /// (whether or not the `update-branch` call itself succeeded). Never
    /// touches the lease: see [`crate::claims::mark_metadata`].
    fn mark_slot_retested(&self, cwd: &Path, base_ref: &str, pr: u64);
    /// The four verdict words `green` | `red` | `pending` | `unknown`, plus
    /// GitHub's own ruleset hold when the same payload names one.
    fn checks_read(&self, cwd: &Path, pr: u64) -> ChecksRead;
    /// Does this head owe an evals/gate status it does not have? True when
    /// the diff touches a gated path or a `covers:` prefix of main's bank
    /// and gate state exists (a head grades on its own pass rate before any
    /// baseline is seated, so gate state alone puts it on the hook). Default
    /// false: an impl that cannot answer never manufactures the
    /// missing-status hold, so pre-existing stubs keep their behavior.
    fn evals_gate_expected(&self, _cwd: &Path, _facts: &PrFacts) -> bool {
        false
    }
    fn auto_merge_enabled(&self, cwd: &Path) -> bool;
    fn posture_floor_block(&self, cwd: &Path) -> Option<String>;
    fn strategy(&self, cwd: &Path) -> String;
    /// Run `gh` with these arguments. `Ok((success, output))` where output
    /// is stdout alone on success and stdout followed by stderr on failure:
    /// the JSON-parsing consumers read the success string, and the proxy's
    /// stderr banner must never ride a 200 read.
    fn run_gh(&self, cwd: &Path, args: &[String]) -> Result<(bool, String), String>;
    /// Shell the `fno` CLI for a gate probe: `Ok((exit_code, stdout, stderr))`,
    /// None code = signal death. The fidelity gate rides this, so Fake-based
    /// tests answer the gate without a network.
    fn fno_shell(
        &self,
        cwd: &Path,
        args: &[String],
    ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String>;
    /// The review-coverage verdict for one PR, answered in process. The merge
    /// gate reads the verdict instead of shelling the coverage-check command: one
    /// computation now serves the command, the publisher and the merge, and a
    /// fake answers it directly so tests need no network.
    fn coverage_verdict(&self, cwd: &Path, pr: u64)
        -> crate::loopcheck::coverage_gate::GateVerdict;
    /// Live parallel-lane claims. The default 0 keeps the overlap gate
    /// disarmed wherever an impl does not count lanes (the sequential default).
    fn live_lanes(&self, _cwd: &Path) -> usize {
        0
    }
    /// The base branch `main`'s CI verdict, read by the lead check-in's own
    /// reduction (`main_ci::main_ci_reading`, behind a short TTL row cache):
    /// a red object naming the failed workflow and head sha, or the
    /// `green`/`pending` word. `Err` = the read could not answer, which never
    /// reads as red. Default `pending` keeps the gate disarmed wherever an
    /// impl does not read main.
    fn main_ci_token(&self, _cwd: &Path) -> Result<Value, String> {
        Ok(Value::String("pending".to_string()))
    }
    /// The main-repair exemption: `None` when this PR's node carries the
    /// `main-repair` tag (the declared repair lands through a red main);
    /// `Some(lane)` otherwise, the repair-lane sentence the refusal quotes.
    /// Default `None` = exempt, so an impl that does not read the graph never
    /// manufactures a refusal.
    fn main_repair_hold(&self, _cwd: &Path, _facts: &PrFacts) -> Option<String> {
        None
    }
    /// The outside-PR gate: fleet automation never acts on outside code, and
    /// no admit door exists. Default `Clear` keeps an impl that does not read
    /// origin facts inert.
    fn outside_pr(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// The owner's per-PR hold, an operator law row at `pr-hold:<slug>#<n>`.
    /// Default `Clear` keeps an impl that does not read law rows inert.
    fn pr_hold(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// A review record that a permission check refused, and nobody lifted.
    /// Default `Clear` keeps an impl that does not read the log inert.
    fn review_refused(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// The merge freeze: an off-pin PR holds until the user lifts the pin.
    /// Default `Clear` keeps an impl that does not read the record inert.
    fn merge_freeze(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// The bound node's open `blocked_by` edge. Default `Clear` keeps an impl
    /// that does not read the graph inert.
    fn blocked_by(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// The rule engine's read of this merge: a block verdict holds with
    /// blocker `rule`. Default `Clear` keeps an impl that does not read
    /// rule sources inert.
    fn rules(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// Has the round attested at `reviewed_head` (the newest branch
    /// attestation's own head, not necessarily `facts.head_sha` - a carried
    /// round never gets a fresh attestation at the new head) landed as a
    /// GitHub review on `facts.number` yet? `Refused` (not yet - held,
    /// self-clears once `publish-review` runs) vs `Inconclusive` (the `gh`
    /// read itself failed) vs `Clear` (found). Default `Clear` keeps an impl
    /// that does not read GitHub reviews inert.
    fn review_posted(&self, _cwd: &Path, _facts: &PrFacts, _reviewed_head: &str) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// Is a frontier-model review owed at this head? `Refused` owed,
    /// `Inconclusive` owed but lapsed (the seat is down or the wait is spent),
    /// `Clear` not owed. Default `Clear` keeps an impl that reads no lanes inert.
    fn frontier_verdict(&self, _cwd: &Path, _facts: &PrFacts) -> ProbeOutcome {
        ProbeOutcome::Clear
    }
    /// Queue this head in place of the merge. `None`: no queue owns this
    /// base (`merge_queue.enabled` off), so the effect merges. `Some(Ok(None))`
    /// queued; `Some(Ok(Some(reason)))` the queue ejected this head. Default
    /// `None` keeps every impl that does not read the config merging.
    fn merge_queue(
        &self,
        _cwd: &Path,
        _facts: &PrFacts,
        _head: &str,
    ) -> Option<Result<Option<String>, String>> {
        None
    }
}

/// A cleared decision: the effect may run, pinned to this head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorized {
    pub facts: PrFacts,
    pub head: String,
    pub strategy: String,
    pub warnings: Vec<Warning>,
    /// Named when a head-scoped user grant cleared the per-run no-merge layer
    /// of `authority_refusal`. Reaches the effect receipt verbatim.
    pub merge_grant: Option<String>,
}

/// An explicit caller pin wins. Missing coverage never removes the pin
/// supplied by fresh PR facts. An explicitly empty pin remains unreadable.
fn resolved_covered_head(request: &Request, facts: &PrFacts) -> Option<String> {
    request
        .covered_head
        .clone()
        .or_else(|| Some(facts.head_sha.clone()))
        .filter(|sha| !sha.is_empty())
}

/// The whole authorization. Order matters: the refusals that need an operator
/// come first, then the holds, then the head pin, then the effect's own
/// preconditions.
pub fn decide<P: Probes>(probes: &P, request: &Request) -> Result<Authorized, Outcome> {
    decide_observed(probes, request, &mut None)
}

fn decide_observed<P: Probes>(
    probes: &P,
    request: &Request,
    observed_head: &mut Option<String>,
) -> Result<Authorized, Outcome> {
    let mut warnings = Vec::new();
    decide_with_warnings(
        probes,
        request,
        observed_head,
        &mut warnings,
        JudgmentPolicy::Run,
    )
    .map_err(|outcome| {
        // A merge attempt that ends without merging frees the
        // slot it took in an earlier attempt, instead of starving the
        // queue until the TTL. The three slot-machinery holds keep the
        // lease on purpose (`keeps_slot`), an Arm keeps its lease until
        // the merge lands, and only a Merge-effect attempt that ends
        // here frees one. A faulted facts or holder read keeps the
        // slot: fail-open, for the same reason the eviction read is.
        if !outcome.keeps_slot() {
            release_self_slot_on_err(probes, request);
        }
        outcome.with_warnings(warnings)
    })
}

/// The holder-matched release behind `decide_observed`'s Err arm. The
/// facts re-read names the slot's base_ref; a held merge has already
/// paid many reads, so one more on this cold path is noise.
fn release_self_slot_on_err<P: Probes>(probes: &P, request: &Request) {
    if request.effect != Effect::Merge {
        return;
    }
    let Some(pr) = request.pr else {
        return;
    };
    let cwd = request.cwd.as_path();
    let Ok(facts) = probes.pr_facts(cwd, request.pr) else {
        return;
    };
    if let Ok(Some(holder)) = probes.slot_holder(cwd, &facts.base_ref) {
        if holder == pr {
            probes.release_slot(cwd, &facts.base_ref, pr);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JudgmentPolicy {
    Run,
    Defer,
}

fn decide_with_warnings<P: Probes>(
    probes: &P,
    request: &Request,
    observed_head: &mut Option<String>,
    warnings: &mut Vec<Warning>,
    judgment_policy: JudgmentPolicy,
) -> Result<Authorized, Outcome> {
    let _exact = crate::gc_sweep::graph_snapshot::exact();
    let cwd = request.cwd.as_path();
    let facts = probes
        .pr_facts(cwd, request.pr)
        .map_err(|reason| Outcome::Unknown {
            reason,
            warnings: Vec::new(),
        })?;
    *observed_head = Some(facts.head_sha.clone());

    // The preview arm answers the same gates read-only and never reaches an
    // effect: `fno do pr status` reads its receipt as `ready`.
    if request.effect == Effect::Preview {
        return match preview_walk(probes, request, &facts) {
            PreviewVerdict::Go { warnings, .. } => {
                let head = facts.head_sha.clone();
                Ok(Authorized {
                    facts,
                    head,
                    strategy: probes.strategy(cwd),
                    warnings,
                    // Preview never runs an effect, so a receipt grant note
                    // would name nothing; the merge receipt is the one that
                    // must carry it.
                    merge_grant: None,
                })
            }
            PreviewVerdict::Blocked {
                blockers,
                warnings: preview_warnings,
            } => {
                *warnings = preview_warnings;
                Err(Outcome::Held {
                    reason: blockers
                        .iter()
                        .map(|b| b.detail.as_str())
                        .collect::<Vec<_>>()
                        .join("; "),
                    warnings: Vec::new(),
                })
            }
        };
    }

    // A merged or closed PR has no would-merge left. Every guard below protects
    // what WOULD merge, so answering "unreviewed" here sends a caller hunting a
    // defect that is blocking nothing.
    if is_terminal_state(&facts.state) {
        return Err(Outcome::Held {
            reason: format!(
                "PR {} is already {}; nothing to merge",
                facts.number,
                facts.state.to_lowercase()
            ),
            warnings: Vec::new(),
        });
    }

    // The outside-PR gate: outside is final. An unreadable origin read is
    // Unknown (fail closed), never a quiet Clear.
    match probes.outside_pr(cwd, &facts) {
        ProbeOutcome::Clear => {}
        ProbeOutcome::Refused(reason) => {
            return Err(Outcome::Refused {
                reason,
                warnings: Vec::new(),
            })
        }
        ProbeOutcome::Inconclusive(reason) => {
            return Err(Outcome::Unknown {
                reason,
                warnings: Vec::new(),
            })
        }
    }

    if let Some((_, reason)) = authority_refusal(probes, cwd, request, &facts) {
        return Err(Outcome::Refused {
            reason,
            warnings: Vec::new(),
        });
    }

    // The graph must see the PR. An unbound PR is Refused (retrying without
    // binding changes nothing, so Held would be a lie about the remedy); an
    // unreadable graph is Unknown, never a bound-or-unbound verdict.
    match probes.node_binding(cwd, &facts) {
        ProbeOutcome::Clear => {}
        ProbeOutcome::Refused(reason) => {
            return Err(Outcome::Refused {
                reason,
                warnings: Vec::new(),
            })
        }
        ProbeOutcome::Inconclusive(reason) => {
            return Err(Outcome::Unknown {
                reason,
                warnings: Vec::new(),
            })
        }
    }

    if let Some(outcome) = main_authority_refusal(probes, cwd, &facts) {
        return Err(outcome);
    }
    if let Some(outcome) = authority_hold(probes, cwd, &facts) {
        return Err(outcome);
    }

    // A fresh head always pins the effect, independently of review evidence.
    let Some(head) = resolved_covered_head(request, &facts) else {
        return Err(Outcome::Unknown {
            reason: format!(
                "no usable head pin for PR {}; refusing an unpinned {}",
                facts.number,
                request.effect.word()
            ),
            warnings: Vec::new(),
        });
    };
    if head != facts.head_sha {
        return Err(Outcome::HeadChanged {
            expected: head,
            actual: facts.head_sha,
            warnings: Vec::new(),
        });
    }

    if let Some(reason) = probes.base_lineage(cwd, &facts).fail_open() {
        return Err(Outcome::Refused {
            reason: format!("stale base: {reason}"),
            warnings: Vec::new(),
        });
    }

    // Two green parents can merge red: git joins hunks that never met on one
    // machine (3334b826a133 broke main with F821 out of a clean textual
    // merge). Held, not refused: the remedy is rebase, fix, push, retry.
    let merge_result_read = probes.merge_result(cwd, &facts);
    // Clear is the mergeable-with-no-conflict proof: a stale PR whose
    // merge is proven merges at slot time instead of folding the base in.
    let merge_proven = merge_result_read == ProbeOutcome::Clear;
    if let Some(reason) = merge_result_read.fail_open() {
        return Err(Outcome::Held {
            reason: format!("red merge result: {reason}"),
            warnings: Vec::new(),
        });
    }

    let mut checks = probes.checks_read(cwd, facts.number);
    let (evidence, holds) = decision_warnings(probes, request, &facts, &checks);
    *warnings = evidence;
    if let Some(blocker) = holds.into_iter().next() {
        return Err(Outcome::Held {
            reason: blocker.detail,
            warnings: Vec::new(),
        });
    }
    let stored_architect = probes.architect_evidence(cwd, &facts, false, warnings);
    let reader_needed = judgment_policy == JudgmentPolicy::Run
        && request.effect != Effect::Preview
        && stored_architect.as_ref().is_some_and(|blocker| {
            matches!(
                blocker.code.as_str(),
                "architect_not_run" | "architect_unavailable"
            )
        });
    let architect = if reader_needed {
        probes.architect_evidence(cwd, &facts, true, warnings)
    } else {
        stored_architect
    };
    if request.effect != Effect::Preview && (reader_needed || checks.verdict == "unknown") {
        checks = probes.checks_read(cwd, facts.number);
        let (evidence, holds) = decision_warnings(probes, request, &facts, &checks);
        *warnings = evidence;
        if let Some(blocker) = holds.into_iter().next() {
            return Err(Outcome::Held {
                reason: blocker.detail,
                warnings: Vec::new(),
            });
        }
    }
    if let Some(blocker) = architect {
        if crate::merge_architect::holds(&blocker)
            && !(judgment_policy == JudgmentPolicy::Defer && blocker.code == "architect_not_run")
        {
            return Err(Outcome::Held {
                reason: blocker.detail,
                warnings: Vec::new(),
            });
        }
        warnings.push(Warning::from(blocker));
    }
    if request.effect == Effect::Merge {
        if let Some(blocker) = walk_entries(cwd).and_then(|entries| {
            crate::merge_gates::stub_manifest_gate(&repo_root(cwd), &entries, facts.number)
        }) {
            return Err(Outcome::Held {
                reason: blocker.detail,
                warnings: Vec::new(),
            });
        }
    }

    // The docs hold: law D2707's enforcement arm, last in the gate order.
    // A user-surface PR with no `Docs:` line holds the merge door through
    // the warning process_warnings already computed, so a decline that
    // surfaces late keeps outranking it and an unreadable changed-file
    // list (docs_surface_unknown) never holds. Preview folds the same
    // hold as a blocker (the parity arm in preview_walk), so
    // `fno do pr status` never reads ready for a PR the merge door holds.
    if request.effect == Effect::Merge {
        if let Some(docs) = warnings.iter().find(|w| w.code == "docs_line_missing") {
            return Err(Outcome::Held {
                reason: docs.detail.clone(),
                warnings: Vec::new(),
            });
        }
    }

    // The GitHub hold rides the same status read the checks arm already paid
    // for, and outranks the require_checks flag: a ruleset hold is not a
    // question about CI greenness, and gating it on that flag repeats the
    // category error this arm exists to close. Held, not Failed - a required
    // check that is merely pending still arrives, and the reason names the
    // missing context so a human can narrow the ruleset when it never can.
    // Merge only: Arm hands the PR to GitHub's own queue, which is designed
    // to wait out a missing requirement, so arming on a ruleset hold is the
    // right move and this hold must not stand in its way.
    if request.effect == Effect::Merge {
        if let Some(missing) = &checks.github_block {
            return Err(Outcome::Held {
                reason: format!(
                    "GitHub holds this merge: required checks missing at the head ({missing})"
                ),
                warnings: Vec::new(),
            });
        }
    }
    // Arm holds a pending head whatever `require_checks` says. `--auto` waits
    // only on the checks the ruleset REQUIRES: on a repo that requires one
    // check, an armed PR with eleven others running merges at once, and a
    // run that then fails lands on main. The finalize arm passes
    // `require_checks: false`, so this cannot ride that flag.
    if request.effect == Effect::Arm && checks.verdict == "pending" {
        return Err(Outcome::Held {
            reason: "checks are pending; arming auto-merge waits only on the checks the \
                     ruleset requires, so the PR could land while its own CI still runs; \
                     arm again once the checks settle"
                .to_string(),
            warnings: Vec::new(),
        });
    }
    if request.require_checks {
        match checks.verdict.as_str() {
            "green" => {
                // Arm is gated too: without a ruleset that demands an
                // up-to-date branch, GitHub merges an armed green PR at once.
                if request.effect != Effect::Preview && probes.require_fresh_ci(cwd) {
                    // A proven merge result clears: behind-but-conflict-free
                    // is not stale, and main CI plus the main-red hold catch a
                    // combined break. An unreadable read warns without
                    // manufacturing a stale-base verdict.
                    let stale = match probes.ci_base(cwd, &facts, merge_proven) {
                        ProbeOutcome::Inconclusive(reason) => {
                            warnings.push(Warning::new("ci_base_unreadable", reason));
                            None
                        }
                        outcome => outcome.fail_open(),
                    };
                    let n = facts.number;
                    match probes.slot_holder(cwd, &facts.base_ref) {
                        // A claims io fault never blocks merges: fall back to
                        // the pre-slot behavior and take no slot. The hold
                        // carries the manual remedy, never the auto-retest:
                        // a faulted read must not side-effect the branch, or
                        // an unproven merge under a persistent fault restarts
                        // CI on every settle.
                        Err(_) => {
                            if let Some(reason) = stale {
                                return Err(Outcome::Held {
                                    reason: format!(
                                        "{reason}; {}",
                                        stale_remedy(n, &facts.base_ref)
                                    ),
                                    warnings: Vec::new(),
                                });
                            }
                        }
                        Ok(mut holder) => {
                            // A holder that merged, closed, went red, or took
                            // a dispatch hold frees its slot now instead of
                            // waiting out the TTL. The hold read is fail_open:
                            // evicting on an unreadable read would collapse the
                            // ordering the slot exists to keep.
                            if let Some(m) = holder {
                                if m != n {
                                    let stale_holder = match probes.pr_facts(cwd, Some(m)) {
                                        Ok(holder_facts) => {
                                            probes
                                                .dispatch_hold(cwd, &holder_facts)
                                                .fail_open()
                                                .is_some()
                                                || is_terminal_state(&holder_facts.state)
                                                || probes.checks_read(cwd, m).verdict == "red"
                                        }
                                        // Unreadable holder PR keeps the
                                        // slot; the TTL bounds it.
                                        Err(_) => false,
                                    };
                                    if stale_holder {
                                        probes.release_slot(cwd, &facts.base_ref, m);
                                        holder = None;
                                    }
                                }
                            }
                            match holder {
                                Some(m) if m != n => {
                                    return Err(Outcome::Held {
                                        reason: format!(
                                            "{ci}merge_slot_held: PR {m} holds the merge slot; \
                                             PR {n} waits so PR {m}'s rebased CI stays current; \
                                             the slot frees when PR {m} merges, closes, goes red, \
                                             takes a dispatch hold, or its {ttl}m lease ends",
                                            ci = if stale.is_some() {
                                                "ci_base_stale; "
                                            } else {
                                                ""
                                            },
                                            ttl = MERGE_SLOT_TTL_MINUTES
                                        ),
                                        warnings: Vec::new(),
                                    });
                                }
                                Some(_self_held) => {
                                    // `stale` is already None above when
                                    // proven. Otherwise, one retest per
                                    // hold: a busy base can move faster
                                    // than CI completes, so a holder that
                                    // already spent its retest stops
                                    // chasing it and falls through to the
                                    // real merge attempt below instead.
                                    let already_retested =
                                        probes.slot_retested(cwd, &facts.base_ref, n);
                                    if let Some(reason) = stale.filter(|_| !already_retested) {
                                        // Never re-acquire: it could extend
                                        // the TTL. Marking metadata does not.
                                        let remedy = retest_on_current_base(probes, cwd, &facts);
                                        probes.mark_slot_retested(cwd, &facts.base_ref, n);
                                        return Err(Outcome::Held {
                                            reason: format!(
                                                "{reason}; PR {n} holds the merge slot; {remedy}"
                                            ),
                                            warnings: Vec::new(),
                                        });
                                    }
                                }
                                None => {
                                    if let Some(reason) = stale {
                                        match probes.take_slot(cwd, &facts.base_ref, n) {
                                            Ok(()) => {
                                                let remedy =
                                                    retest_on_current_base(probes, cwd, &facts);
                                                probes.mark_slot_retested(cwd, &facts.base_ref, n);
                                                return Err(Outcome::Held {
                                                    reason: format!(
                                                        "{reason}; PR {n} now holds the merge \
                                                         slot for {ttl}m; {remedy}",
                                                        ttl = MERGE_SLOT_TTL_MINUTES,
                                                    ),
                                                    warnings: Vec::new(),
                                                });
                                            }
                                            Err(_) => {
                                                return Err(Outcome::Held {
                                                    reason: format!(
                                                        "{reason}; {}",
                                                        stale_remedy(n, &facts.base_ref)
                                                    ),
                                                    warnings: Vec::new(),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "red" => return Err(red_checks_outcome(request)),
            // A pending read fell through with only an advisory warning, a
            // PR merged while its rerun was still in flight, and main went
            // red (2026-11-10). Pending holds on merge, and on arm above.
            // Unknown keeps its fall-through (a docs-only PR with no
            // check-run CI keeps its merge door; law D3173).
            "pending" if request.effect == Effect::Merge => {
                return Err(Outcome::Held {
                    reason: "checks are pending; require_checks_pass merges only the \
                             newest attempt's settled green"
                        .to_string(),
                    warnings: Vec::new(),
                })
            }
            _ => {}
        }
    }
    // A red head never merges, whatever `require_checks_pass` says. Every fno
    // merge door (the command, the pr-watch drain, the finalize arm) runs this
    // walk, and the finalize arm carries `require_checks: false` on purpose, so
    // the red refusal cannot ride that flag. Pending and unmeasured heads stay
    // warnings (law D3173).
    if !request.require_checks && checks.verdict == "red" {
        return Err(red_checks_outcome(request));
    }
    let strategy = probes.strategy(cwd);
    // Reaching here with `approved == Some(false)` means a head-scoped user
    // grant cleared the per-run refusal, so the receipt names it. The grant
    // is the user's voice whichever door recorded it: operator, chat, or the
    // Visual Log reader.
    let merge_grant = (request.approved == Some(false)).then(|| {
        format!(
            "user head grant {}",
            facts.head_sha.chars().take(8).collect::<String>()
        )
    });
    // The reader can wait minutes. Recheck live authority and cached
    // exceptions after that wait, before authorizing any side effect.
    if let Some(blocker) = probes.architect_evidence(cwd, &facts, false, warnings) {
        if crate::merge_architect::holds(&blocker)
            && !(judgment_policy == JudgmentPolicy::Defer && blocker.code == "architect_not_run")
        {
            return Err(Outcome::Held {
                reason: blocker.detail,
                warnings: Vec::new(),
            });
        }
    }
    if let Some((_, reason)) = authority_refusal(probes, cwd, request, &facts) {
        return Err(Outcome::Refused {
            reason,
            warnings: Vec::new(),
        });
    }
    if let Some(outcome) =
        main_authority_refusal(probes, cwd, &facts).or_else(|| authority_hold(probes, cwd, &facts))
    {
        return Err(outcome);
    }
    if let Some(blocker) =
        crate::merge_gates::visual_approval_blocker(probes, cwd, facts.number, &head)
            .filter(|b| crate::merge_gates::visual_holds_merge(&b.code))
    {
        return Err(Outcome::Held {
            reason: blocker.detail,
            warnings: Vec::new(),
        });
    }
    Ok(Authorized {
        facts,
        head,
        strategy,
        warnings: std::mem::take(warnings),
        merge_grant,
    })
}

/// The posture fold, in the order init folds it. A per-run refusal outranks
/// every grant; an explicit per-run env grant satisfies the standing arm on its
/// own; otherwise the LIVE config decides, so a manifest snapshot never outlives
/// an operator flipping the switch off mid-flight.
/// The preview's verdict shape: authorized, or every blocker the gates could
/// evaluate. The one receipt `fno do pr status` reads as `ready`.
#[derive(Debug)]
pub enum PreviewVerdict {
    Go {
        waiver: Option<String>,
        warnings: Vec<Warning>,
    },
    Blocked {
        blockers: Vec<Blocker>,
        warnings: Vec<Warning>,
    },
}

impl PreviewVerdict {
    pub fn warnings(&self) -> &[Warning] {
        match self {
            Self::Go { warnings, .. } | Self::Blocked { warnings, .. } => warnings,
        }
    }

    pub fn to_json(&self, head: &str) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("head".into(), json!(head));
        match self {
            Self::Go { waiver, .. } => {
                out.insert("outcome".into(), json!("authorized"));
                out.insert("blockers".into(), json!([]));
                if let Some(waiver) = waiver {
                    out.insert("coverage_waiver".into(), json!(waiver));
                }
            }
            Self::Blocked { blockers, .. } => {
                out.insert("outcome".into(), json!("held"));
                out.insert(
                    "blockers".into(),
                    json!(blockers
                        .iter()
                        .map(|b| json!({
                            "code": b.code, "detail": b.detail,
                            "class": match b.class {
                                BlockerClass::Held => "held", BlockerClass::Refused => "refused",
                                BlockerClass::Unknown => "unknown",
                            },
                        }))
                        .collect::<Vec<_>>()),
                );
            }
        }
        if !self.warnings().is_empty() {
            out.insert("warnings".into(), json!(self.warnings()));
        }
        Value::Object(out)
    }
}

/// The read-only preview walk: same gates, same order as the effect path's
/// first-refusal chain, all collected. Preview never writes: take_slot and
/// release_slot have no preview call site, so a stale PR owing a retest
/// reads `ci_base_stale` with the slot untouched (AC1); a proven merge, or
/// a self-held slot whose one retest is already spent, reads none,
/// mirroring the merge the effect path takes on the same settle.
pub fn preview_walk<P: Probes>(probes: &P, request: &Request, facts: &PrFacts) -> PreviewVerdict {
    preview_walk_with(probes, request, facts, Lanes::default())
}

/// The lineage and merge-result reads, run by a caller that started them
/// beside the walk. Both take the cwd and the facts alone, so they never wait
/// on a gh read.
pub(crate) struct GitReads {
    pub lineage: ProbeOutcome,
    pub merge_result: ProbeOutcome,
}

/// The reads a caller started beside the walk. The walk calls each once, as
/// late as it can, and a lane left out runs inline.
#[derive(Default)]
pub(crate) struct Lanes<'a> {
    pub git: Option<Box<dyn FnOnce() -> GitReads + 'a>>,
    pub coverage: Option<Box<dyn FnOnce() -> CoverageAnswer + 'a>>,
}

/// [`crate::merge_gates::coverage_gate`]'s answer: the blocker, the waiver.
pub(crate) type CoverageAnswer = (Option<Blocker>, Option<String>);

/// `preview_walk` with its slow lanes supplied. The blocker order is decide's
/// order, whatever order the answers arrive in.
pub(crate) fn preview_walk_with<P: Probes>(
    probes: &P,
    request: &Request,
    facts: &PrFacts,
    lanes: Lanes<'_>,
) -> PreviewVerdict {
    let cwd = request.cwd.as_path();
    let mut blockers: Vec<Blocker> = Vec::new();
    let mut entries: Option<Vec<Value>> = None;
    let mut checks: Option<ChecksRead> = None;

    // (1) terminal. AC3: the blockers are exactly [pr_terminal].
    if is_terminal_state(&facts.state) {
        return PreviewVerdict::Blocked {
            warnings: Vec::new(),
            blockers: vec![Blocker::held(
                "pr_terminal",
                format!(
                    "PR {} is already {}; nothing to merge",
                    facts.number,
                    facts.state.to_lowercase()
                ),
            )],
        };
    }

    // (2) authority: per-run refusal and live merge consent. The code
    // comes from authority_refusal itself, so a preview can never label a
    // blocker differently from the merge command on the same head.
    if let Some((code, reason)) = authority_refusal(probes, cwd, request, facts) {
        blockers.push(match code {
            "auto_merge_disabled" => Blocker::refused("auto_merge_disabled", reason),
            _ => Blocker::refused("per_run_no_merge", reason),
        });
    }

    // (3) node binding: unbound is refused, unreadable is unknown.
    match probes.node_binding(cwd, facts) {
        ProbeOutcome::Clear => {}
        ProbeOutcome::Refused(reason) => {
            blockers.push(Blocker::refused("node_unbound", reason));
        }
        ProbeOutcome::Inconclusive(reason) => {
            blockers.push(Blocker::unknown("node_binding_unknown", reason));
        }
    }

    // (3b) main red: the same refusal the effect path raises, as a blocker.
    if facts.base_ref == "main" {
        let token = probes.main_ci_token(cwd);
        if let Some((workflow, sha)) = token.as_ref().ok().and_then(main_ci_red_run) {
            if let Some(lane) = probes.main_repair_hold(cwd, facts) {
                blockers.push(Blocker::refused(
                    "main_red",
                    main_red_reason(&workflow, &sha, &lane),
                ));
            }
        }
    }

    // (3c) the outside-PR gate, the same refusal the effect path raises, so
    // `fno do pr status` never says ready where merge refuses.
    match probes.outside_pr(cwd, facts) {
        ProbeOutcome::Clear => {}
        ProbeOutcome::Refused(reason) => {
            blockers.push(Blocker::refused("outside_pr", reason));
        }
        ProbeOutcome::Inconclusive(reason) => {
            blockers.push(Blocker::unknown("outside_pr_unreadable", reason));
        }
    }

    // (4) holds, in decide's order. A preview ask may carry the dispatch-hold
    // answer its caller already probed; the supplied value rides only the
    // preview (advisory) walk, never decide's own merge chain.
    let dispatch_hold_outcome = match &request.supplied_dispatch_hold {
        Some(None) => ProbeOutcome::Clear,
        Some(Some(reason)) => ProbeOutcome::Refused(reason.clone()),
        None => probes.dispatch_hold(cwd, facts),
    };
    match dispatch_hold_outcome {
        ProbeOutcome::Refused(reason) => blockers.push(Blocker::held("dispatch_hold", reason)),
        ProbeOutcome::Inconclusive(reason) => {
            blockers.push(Blocker::unknown("dispatch_hold_unreadable", reason))
        }
        ProbeOutcome::Clear => {}
    }
    if let Some(reason) = probes.pr_hold(cwd, facts).fail_closed() {
        blockers.push(Blocker::held("pr_hold", reason));
    }
    match probes.review_refused(cwd, facts) {
        ProbeOutcome::Refused(reason) => blockers.push(Blocker::held("review_refused", reason)),
        ProbeOutcome::Inconclusive(reason) => {
            blockers.push(Blocker::unknown("review_refused_unreadable", reason))
        }
        ProbeOutcome::Clear => {}
    }
    if let Some(reason) = probes.blocked_by(cwd, facts).fail_closed() {
        blockers.push(Blocker::held("blocked_by", reason));
    }
    match probes.merge_freeze(cwd, facts) {
        ProbeOutcome::Refused(reason) => blockers.push(Blocker::held("merge_freeze", reason)),
        ProbeOutcome::Inconclusive(reason) => blockers.push(Blocker::unknown(
            crate::merge_freeze::MERGE_FREEZE_UNREADABLE,
            reason,
        )),
        ProbeOutcome::Clear => {}
    }
    if let Some(reason) = probes.rules(cwd, facts).fail_closed() {
        blockers.push(Blocker::held("rule", reason));
    }

    // (5) the pin.
    if let Some(head) = resolved_covered_head(request, facts) {
        if head != facts.head_sha {
            blockers.push(Blocker::unknown(
                "head_moved",
                format!(
                    "the PR head moved from {head} to {} between validation and the effect",
                    facts.head_sha
                ),
            ));
        }
    } else {
        blockers.push(Blocker::unknown(
            "head_not_covered",
            format!(
                "no covered head is readable for PR {}; refusing an unpinned merge",
                facts.number
            ),
        ));
    }

    // (6) lineage + merge result, in decide's order. The git lane is the
    // longest one, so the gates below run first and its blockers land here.
    let git_at = blockers.len();

    // (7) the status payload: supplied facts win, so a preview ask never
    // spawns `fno do pr status` for a fact its caller computed. The gate row
    // rides the ask as `evals_gate` (fact or null): the composer read the
    // rollup, so present means a row and null means none.
    let checks = checks.get_or_insert_with(|| match &request.supplied_verdict {
        Some(word) => ChecksRead {
            verdict: word.clone(),
            github_block: None,
            optional_unresolved: request.supplied_optional_unresolved,
            rerun_recovered: request.supplied_rerun_recovered,
            rerun_failures: None,
            evals_gate_row: request.supplied_evals_gate.clone().unwrap_or(None),
            unmeasured: request.supplied_unmeasured.clone(),
        },
        None => probes.checks_read(cwd, facts.number),
    });
    let (mut warnings, holds) = process_warnings(probes, request, facts, checks);
    blockers.extend(holds);
    // Preview parity with the merge door: the docs hold is not
    // a read receipt. The warning stays so the receipt still renders it;
    // the blocker is what `fno do pr status` ready reads, and it names
    // the same gate the merge door holds on at the docs arm below.
    if let Some(docs) = warnings.iter().find(|w| w.code == "docs_line_missing") {
        blockers.push(Blocker::held("docs_line_missing", docs.detail.clone()));
    }

    // (7b) the ported gates, always in preview (the effect path runs them
    // only for Merge). Fidelity reads the ledger, not the graph rows, so it
    // runs even when the store is unreadable: the gate list must not shrink
    // with an ingredient the gate does not use.
    if entries.is_none() {
        entries = walk_entries(cwd);
    }
    let repo_root_path = repo_root(cwd);
    let (coverage_blocker, waiver) = match lanes.coverage {
        Some(lane) => lane(),
        None => crate::merge_gates::coverage_gate(probes, cwd, facts.number),
    };
    if let Some(blocker) = coverage_blocker {
        if crate::merge_gates::review_holds_merge(&blocker.code) {
            blockers.push(blocker);
        } else {
            warnings.push(Warning::from(blocker));
        }
    }
    crate::merge_gates::frontier_fold(probes, cwd, facts, &mut warnings);
    if let Some(blocker) = probes.architect_evidence(cwd, facts, false, &warnings) {
        if crate::merge_architect::holds(&blocker) {
            blockers.push(blocker);
        } else {
            warnings.push(Warning::from(blocker));
        }
    }
    if let Some(entry_slice) = entries.as_deref() {
        if let Some(blocker) =
            crate::merge_gates::stub_manifest_gate(&repo_root_path, entry_slice, facts.number)
        {
            blockers.push(blocker);
        }
    }
    // (8) GitHub's own hold: supplied words, else the parsed github_block.
    let github_words: Vec<String> = request.supplied_github_blockers.clone().unwrap_or_else(|| {
        checks
            .github_block
            .clone()
            .map(|_m| vec!["github_blocked".to_string()])
            .unwrap_or_default()
    });
    for word in &github_words {
        let (code, detail): (&str, String) = match word.as_str() {
            "github_blocked" => (
                "github_blocked",
                match &checks.github_block {
                    Some(m) => format!(
                        "GitHub holds this merge: required checks missing at the head ({m})"
                    ),
                    None => "GitHub holds this merge".to_string(),
                },
            ),
            other => (other, other.to_string()),
        };
        blockers.push(Blocker::held(code, detail));
    }

    // The answers to step (6), at the place it kept for them.
    let git = match lanes.git {
        Some(lane) => lane(),
        None => GitReads {
            lineage: probes.base_lineage(cwd, facts),
            merge_result: probes.merge_result(cwd, facts),
        },
    };
    // Mirrors decide's own proof below, before fail_open consumes the read.
    let merge_proven = git.merge_result == ProbeOutcome::Clear;
    let stacked = git
        .lineage
        .fail_open()
        .map(|reason| Blocker::refused("stacked_base", format!("stale base: {reason}")));
    let red = git
        .merge_result
        .fail_open()
        .map(|reason| Blocker::held("red_merge_result", format!("red merge result: {reason}")));
    drop(blockers.splice(git_at..git_at, stacked.into_iter().chain(red)));

    // (9) the CI verdict gate, same precondition as the effect path.
    if checks.verdict == "red" {
        let word = ci_blocker_word(&checks.verdict, request.supplied_counts.as_ref());
        if request.authority.as_deref() == Some("durable_grant") {
            // The durable-grant lane holds on red (a working session pushes
            // fixes); the interactive lane refuses. Class follows the lane.
            blockers.push(Blocker::held(word.as_str(), RED_CI_HELD_DETAIL));
        } else {
            blockers.push(Blocker::refused(word.as_str(), RED_CI_REFUSED_DETAIL));
        }
    }

    // (10) the slot gate, read-only: same precondition (fresh-CI posture,
    // green) and same eviction readability as the effect path, but take_slot
    // and release_slot have no preview call site.
    if request.require_checks && checks.verdict == "green" && probes.require_fresh_ci(cwd) {
        let n = facts.number;
        // One slot_holder read, reused below: two reads could observe two
        // different slot states under concurrent churn.
        let holder = probes.slot_holder(cwd, &facts.base_ref);
        // Parity with the effect walk: neither a proven merge nor a
        // self-held slot with its retest spent owes the fold.
        let self_retested = match &holder {
            Ok(Some(m)) if *m == n => probes.slot_retested(cwd, &facts.base_ref, *m),
            _ => false,
        };
        match probes.ci_base(cwd, facts, merge_proven) {
            ProbeOutcome::Refused(reason) if !self_retested => blockers.push(Blocker::held(
                "ci_base_stale",
                format!("{reason}; {}", stale_remedy(n, &facts.base_ref)),
            )),
            ProbeOutcome::Refused(_) => {}
            ProbeOutcome::Inconclusive(reason) => {
                warnings.push(Warning::new("ci_base_unreadable", reason))
            }
            ProbeOutcome::Clear => {}
        }
        match holder {
            Err(_) => {}
            Ok(Some(m)) if m != n => {
                let evictable = match probes.pr_facts(cwd, Some(m)) {
                    Ok(hf) => {
                        probes.dispatch_hold(cwd, &hf).fail_open().is_some()
                            || is_terminal_state(&hf.state)
                            || probes.checks_read(cwd, m).verdict == "red"
                    }
                    Err(_) => false,
                };
                if !evictable {
                    blockers.push(Blocker::held(
                        "merge_slot_held",
                        format!(
                            "merge_slot_held: PR {m} holds the merge slot; PR {n} waits so \
                             PR {m}'s rebased CI stays current; the slot frees when PR {m} \
                             merges, closes, goes red, takes a dispatch hold, or its {ttl}m lease ends",
                            ttl = MERGE_SLOT_TTL_MINUTES
                        ),
                    ));
                }
            }
            _ => {}
        }
    }
    if blockers.is_empty() {
        PreviewVerdict::Go { waiver, warnings }
    } else {
        PreviewVerdict::Blocked { blockers, warnings }
    }
}

/// The `review_in_flight` answer. Held is a review still running at this head,
/// so it has not finished. Every other word of the probe (an older head, a
/// dirty worktree, an unread hold) is Unknown and only warns. An unread hold
/// record is read once more before it is reported unread.
fn running_review<P: Probes>(probes: &P, request: &Request, facts: &PrFacts) -> Option<Blocker> {
    let cwd = request.cwd.as_path();
    let supplied = match request.effect {
        Effect::Preview => request.supplied_review_hold.as_ref(),
        _ => None,
    };
    let mut review = match supplied {
        Some(None) => ProbeOutcome::Clear,
        Some(Some(reason)) => ProbeOutcome::Refused(reason.clone()),
        None => probes.review_hold(cwd, facts.number),
    };
    let unread = match &review {
        ProbeOutcome::Inconclusive(_) => true,
        ProbeOutcome::Refused(reason) => crate::pr_status::reviews::review_hold_unread(reason),
        ProbeOutcome::Clear => false,
    };
    if unread {
        std::thread::sleep(crate::merge_gates::REVIEW_RETRY_PAUSE);
        review = probes.review_hold(cwd, facts.number);
    }
    let reason = review.fail_closed()?;
    if crate::pr_status::reviews::review_runs_at(&reason, &facts.head_sha) {
        Some(Blocker::held("review_in_flight", reason))
    } else {
        Some(Blocker::unknown("review_in_flight", reason))
    }
}

/// The evidence both walks collect: warnings, and the holds in the order the
/// merge door raises them.
fn process_warnings<P: Probes>(
    probes: &P,
    request: &Request,
    facts: &PrFacts,
    checks: &ChecksRead,
) -> (Vec<Warning>, Vec<Blocker>) {
    let cwd = request.cwd.as_path();
    let mut warnings = Vec::new();
    let mut holds = Vec::new();
    if let Some(reason) = probes.posture_floor_block(cwd) {
        warnings.push(Warning::new("posture_floor", reason));
    }
    if let Some(review) = running_review(probes, request, facts) {
        if review.class == BlockerClass::Held {
            holds.push(review);
        } else {
            warnings.push(Warning::from(review));
        }
    }
    let optional = request
        .supplied_optional_unresolved
        .or(checks.optional_unresolved);
    let (visual, carry_warning) =
        crate::merge_gates::visual_approval_verdict(probes, cwd, facts.number, &facts.head_sha);
    if let Some(warning) = carry_warning {
        warnings.push(warning);
    }
    // A user decline is authority and holds its named head; an open look ask
    // holds until the user answers it. A missing look with no ask is a
    // process condition: it warns and never holds; after the merge the
    // warning routes to the lead as a look request.
    let visual_warning = match visual {
        Some(blocker) if crate::merge_gates::visual_holds_merge(&blocker.code) => {
            holds.insert(0, blocker);
            None
        }
        other => other,
    };
    for evidence in [
        visual_warning,
        crate::docs_gate::docs_gate_blocker(probes, cwd, facts),
        crate::merge_gates::review_posted_gate(probes, cwd, facts),
        crate::merge_gates::plan_fidelity_blocker(probes, cwd, facts.number),
        crate::merge_gates::overlap_blocker(probes, cwd, facts.number),
        flake_blocker(request, checks),
        optional_reviews_blocker(optional),
    ]
    .into_iter()
    .flatten()
    {
        warnings.push(Warning::from(evidence));
    }
    if request.require_checks && checks.verdict != "green" && checks.verdict != "red" {
        warnings.push(Warning::new(
            &ci_blocker_word(&checks.verdict, request.supplied_counts.as_ref()),
            format!(
                "checks are {}; no completed code-test failure is available",
                checks.verdict
            ),
        ));
    }
    // The unmeasured warning (lead ruling 2026-11-12 02:06Z): law D3173 keeps
    // pending runs off the merge decision, so an unmeasured head warns by
    // name and never reads ready:false - PR 82 merged ready with all 7 head
    // runs queued. The loop's done() owns the hard half: it never reports
    // DonePRGreen on a head where no run completed.
    if request.require_checks {
        if let Some(reason) = &checks.unmeasured {
            warnings.push(Warning::new("ci_unmeasured", reason.clone()));
        }
    }
    if optional == Some(None) {
        warnings.push(Warning::new(
            "optional_reviews_unknown",
            "optional review findings unreadable",
        ));
    }
    if let Some(description) = checks.evals_gate_red() {
        warnings.push(Warning::new(
            "evals_gate_red",
            format!("evals gate red at this head: {description}; CI is judged separately"),
        ));
    }
    if checks.evals_gate_pending() {
        let description = checks
            .evals_gate_row
            .as_ref()
            .map(|r| r.description.as_str())
            .unwrap_or("");
        warnings.push(Warning::new("evals_gate_pending", format!(
            "evals gate pending at this head: {description}; retry evidence with fno-agent evals gate-retry {}",
            short(&facts.head_sha)
        )));
    }
    if checks.evals_gate_row.is_none() && probes.evals_gate_expected(cwd, facts) {
        warnings.push(Warning::new("evals_gate_missing", format!(
            "no evals/gate status at this gated head; retry evidence with fno-agent evals gate-retry {}",
            short(&facts.head_sha)
        )));
    }
    (warnings, holds)
}

/// The one place both red-CI detail strings live, so a test can pin
/// pr.md's quoted prose against them instead of restating them blind.
pub(crate) const RED_CI_HELD_DETAIL: &str =
    "checks are red; the healer or the worker owns the next push";
pub(crate) const RED_CI_REFUSED_DETAIL: &str = "checks are red; a red head never merges";

/// The refusal for a red head. The durable-grant lane holds (a working
/// session pushes the fix); every other lane fails.
fn red_checks_outcome(request: &Request) -> Outcome {
    match request.authority.as_deref() {
        Some("durable_grant") => Outcome::Held {
            reason: RED_CI_HELD_DETAIL.to_string(),
            warnings: Vec::new(),
        },
        _ => Outcome::Failed {
            reason: RED_CI_REFUSED_DETAIL.to_string(),
            warnings: Vec::new(),
        },
    }
}

/// The status-side name for a non-green verdict: the KIND of red, never a
/// generic one. A red whose every failure is a taken-away run is a
/// cancelled-retrigger; one whose every failure is a StatusContext is a
/// status red; anything else is the generic word. Unreadable counts
/// degrade to the generic name - the verdict itself stays authoritative.
fn ci_blocker_word(verdict: &str, counts: Option<&Value>) -> String {
    if verdict != "red" {
        return format!("ci_{verdict}");
    }
    if let Some(c) = counts {
        let uf = c.get("unsettled_fail").and_then(Value::as_i64).unwrap_or(0);
        let f = c.get("fail").and_then(Value::as_i64).unwrap_or(0);
        let fs = c.get("fail_statuses").and_then(Value::as_i64).unwrap_or(0);
        if uf > 0 && uf == f {
            return "ci_cancelled_retrigger".to_string();
        }
        if fs > 0 && fs == f {
            return "commit_status_red".to_string();
        }
    }
    "ci_red".to_string()
}

/// A rerun-recovered green carries advisory evidence. `accept_flake` acknowledges it.
fn flake_blocker(request: &Request, checks: &ChecksRead) -> Option<Blocker> {
    if request.accept_flake {
        return None;
    }
    if checks.rerun_recovered != Some(true) {
        return None;
    }
    let failed = checks
        .rerun_failures
        .as_ref()
        .map(|names| names.join(", "))
        .unwrap_or_else(|| "unknown checks".to_string());
    Some(Blocker::held(
        "rerun_recovered_green",
        format!("rerun-recovered green (earlier failed attempt: {failed})"),
    ))
}

/// Optional findings and unreadable counts are evidence for both walks.
/// Required reviewers still gate through coverage.
fn optional_reviews_blocker(value: Option<Option<i64>>) -> Option<Blocker> {
    match value {
        None => Some(Blocker::unknown(
            "optional_reviews_unknown",
            "the status read carried no optional review count",
        )),
        Some(None) | Some(Some(0)) => None,
        Some(Some(_)) => Some(Blocker::held(
            "optional_reviews_unresolved",
            "optional review findings unresolved",
        )),
    }
}

/// Contract rows for the stub-manifest gate. An unreadable store degrades to
/// None (the default hard merge path), as the Python did.
fn walk_entries(cwd: &Path) -> Option<Vec<Value>> {
    let graph_path = crate::org_board::scope::graph_json_path(cwd);
    crate::graph_store::read_contract_rows(&graph_path).ok()
}

/// The repo top-level for manifest lookups: manifests live at the project
/// root's `.fno/`, never under a subdirectory cwd.
fn repo_root(cwd: &Path) -> PathBuf {
    canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

/// Is this manifest posture init's `default-off` stamp? Init stamps
/// `default-off` when its config read found nothing (a yq-less dotted-key
/// read fails on every tier), so the field records a FAILED LOOKUP, not a
/// decision. Consumers must treat it as unset and fall through to the live
/// config, where an explicit refusal (`flag-no-merge`, or config set false)
/// still wins: `flag-no-merge` and a config refusal never carry this source.
pub(crate) fn posture_is_default_off(approved: Option<bool>, source: Option<&str>) -> bool {
    approved == Some(false) && source.map(str::trim) == Some("default-off")
}

fn main_authority_refusal<P: Probes>(probes: &P, cwd: &Path, facts: &PrFacts) -> Option<Outcome> {
    if facts.base_ref == "main" {
        if let Some((workflow, sha)) = probes
            .main_ci_token(cwd)
            .as_ref()
            .ok()
            .and_then(main_ci_red_run)
        {
            if let Some(lane) = probes.main_repair_hold(cwd, facts) {
                return Some(Outcome::Refused {
                    reason: main_red_reason(&workflow, &sha, &lane),
                    warnings: Vec::new(),
                });
            }
        }
    }
    None
}

fn authority_hold<P: Probes>(probes: &P, cwd: &Path, facts: &PrFacts) -> Option<Outcome> {
    // A crashed dispatch-hold probe is unreadable, not a declared hold: it
    // answers Unknown, the class the preview walk gives dispatch_hold_unreadable.
    let dispatch_hold = match probes.dispatch_hold(cwd, facts) {
        ProbeOutcome::Inconclusive(reason) => {
            return Some(Outcome::Unknown {
                reason,
                warnings: Vec::new(),
            })
        }
        other => other.fail_closed(),
    };
    dispatch_hold
        .or_else(|| probes.pr_hold(cwd, facts).fail_closed())
        .or_else(|| probes.review_refused(cwd, facts).fail_closed())
        .or_else(|| probes.blocked_by(cwd, facts).fail_closed())
        .or_else(|| probes.merge_freeze(cwd, facts).fail_closed())
        .or_else(|| probes.rules(cwd, facts).fail_closed())
        .map(|reason| Outcome::Held {
            reason,
            warnings: Vec::new(),
        })
}

fn decision_warnings<P: Probes>(
    probes: &P,
    request: &Request,
    facts: &PrFacts,
    checks: &ChecksRead,
) -> (Vec<Warning>, Vec<Blocker>) {
    let (mut warnings, mut holds) = process_warnings(probes, request, facts, checks);
    if let Some(blocker) = crate::merge_gates::coverage_gate(probes, &request.cwd, facts.number).0 {
        if crate::merge_gates::review_holds_merge(&blocker.code) {
            holds.push(blocker);
        } else {
            warnings.push(Warning::from(blocker));
        }
    }
    crate::merge_gates::frontier_fold(probes, &request.cwd, facts, &mut warnings);
    (warnings, holds)
}

/// The authority fold, in the order init folds it. A per-run refusal outranks
/// every grant - EXCEPT a head-scoped user grant: an operator row recorded by
/// a person at a terminal, the user's own chat approval through the law door,
/// or a Visual Log approval row written by the trusted reader. Each grant
/// clears only the per-run layer; the live-config refusal still runs, and a
/// push to a new head invalidates the grant by subject construction.
fn authority_refusal<P: Probes>(
    probes: &P,
    cwd: &Path,
    request: &Request,
    facts: &PrFacts,
) -> Option<(&'static str, String)> {
    // The PR's own bound target manifest folds first when the caller carried
    // no posture: a status read never read it, and the merge command's
    // spaces-aware read arrives here as `approved` when it did. A manifest
    // false is a per-run refusal like any caller-supplied one; a present but
    // unreadable manifest at the PR's branch fails closed. The exact-head
    // operator grant below stays the one sanctioned remedy.
    let mut approved = request.approved;
    let mut folded_source = request.auto_merge_source.clone();
    if approved.is_none() {
        match crate::merge_grant::bound_posture_for_caller(cwd, &facts.head_ref) {
            crate::merge_grant::BoundFold::Folds(approved_in, source_in) => {
                approved = approved_in;
                folded_source = source_in;
            }
            crate::merge_grant::BoundFold::Unreadable(why) => {
                return Some((
                    "manifest_unreadable",
                    format!(
                        "the PR's bound target manifest is present but unreadable ({why}); \
                         refusing without a readable posture"
                    ),
                ));
            }
            // Another session's refusal is that session's dispatch brief,
            // not this caller's: nothing folds and the caller's own gates
            // decide.
            crate::merge_grant::BoundFold::OtherSession => {}
        }
    }
    // A `default-off` stamp is init's failed config read, never a refusal:
    // normalize to unset so the live-config arm below decides, the same
    // fall-through an absent field already gets.
    if posture_is_default_off(approved, folded_source.as_deref()) {
        approved = None;
        folded_source = None;
    }
    let source = folded_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown (pre-provenance manifest)")
        .to_string();
    if approved == Some(false) {
        let Some(slug) = crate::merge_grant::repo_slug_from_pr_url(&facts.url) else {
            return Some((
                "per_run_no_merge",
                "per-run no-merge: PR repository identity is unreadable. A head-scoped grant cannot authorize it".into(),
            ));
        };
        let subject =
            crate::merge_grant::head_grant_subject(&slug, facts.number as i64, &facts.head_sha);
        let args: Vec<String> = [
            "inbox",
            "decisions",
            subject.as_str(),
            "--lane",
            "law",
            "--state",
            "live",
            "--json",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let stdout = probes
            .fno_shell(cwd, &args)
            .ok()
            .and_then(|(code, out, _)| (code == Some(0)).then_some(out));
        match crate::merge_grant::head_grant_status(stdout.as_deref()) {
            crate::merge_grant::HeadGrant::Granted => {}
            other => {
                let visual_tap_grant = pr_bound_entry(cwd, facts.number)
                    .and_then(|entry| RowFacts::id_of(&entry).map(str::to_owned))
                    .is_some_and(|node| {
                        crate::merge_gates::visual_tap_clears_pr(
                            probes,
                            cwd,
                            facts.number,
                            &facts.head_sha,
                            &node,
                        )
                    });
                if !visual_tap_grant {
                    let (state_word, detail) = match &other {
                        crate::merge_grant::HeadGrant::Absent => (
                            "absent",
                            "no row carrying the user's ruling records a grant at this head"
                                .to_string(),
                        ),
                        crate::merge_grant::HeadGrant::Conflict => (
                            "conflicting",
                            "rows carrying the user's ruling at this head disagree or carry no \
                         decision"
                                .to_string(),
                        ),
                        crate::merge_grant::HeadGrant::Unreadable(d) => ("unreadable", d.clone()),
                        crate::merge_grant::HeadGrant::Granted => unreachable!("matched above"),
                    };
                    return Some((
                        "per_run_no_merge",
                        format!(
                            "per-run no-merge (manifest auto_merge_approved is not true; \
                             auto_merge_source: {source}); the user head grant reads \
                             {state_word} ({detail}); sanctioned overrides: {} (a person at a \
                             terminal), the user's own chat approval recorded at this head: {}, or a \
                             matching Visual Log approval on the bound node",
                            crate::merge_grant::attended_grant_command(
                                &slug,
                                facts.number as i64,
                                &facts.head_sha
                            ),
                            crate::merge_grant::chat_grant_command(
                                &slug,
                                facts.number as i64,
                                &facts.head_sha
                            )
                        ),
                    ));
                }
            }
        }
    }
    let env_grant = approved == Some(true) && source == "env-target-auto-merge";
    if !env_grant && !probes.auto_merge_enabled(cwd) {
        return Some((
            "auto_merge_disabled",
            "auto_merge disabled (live config resolves auto_merge.enabled=false, or autonomy.mode holds merge); sanctioned \
             override (operator levers): `fno config set auto_merge.enabled true` plus an autonomy.mode that allows merge, or start the \
             run with TARGET_AUTO_MERGE=1 from the operator's shell"
                .to_string(),
        ));
    }
    None
}

/// Decide, then run the effect unless the caller asked to stop at the decision.
pub fn run<P: Probes>(probes: &P, request: &Request) -> Outcome {
    run_observed(probes, request, &mut None)
}

fn run_observed<P: Probes>(
    probes: &P,
    request: &Request,
    observed_head: &mut Option<String>,
) -> Outcome {
    match decide_observed(probes, request, observed_head) {
        Ok(authorized) if request.decide_only || request.effect == Effect::Preview => {
            Outcome::Authorized {
                head: authorized.head,
                warnings: authorized.warnings,
            }
        }
        Ok(authorized) => {
            let outcome =
                effect(probes, request, &authorized).with_warnings(authorized.warnings.clone());
            crate::merge_provenance::record_outcome(request, &authorized.facts, &outcome);
            // Only a Merge hands the slot back. Every terminal effect() outcome of a Merge
            // - landed, durably Failed, HeadChanged, or Unknown - releases it
            // here rather than starving the queue for the rest of the lease.
            // An arm leaves GitHub to merge later; a slot dropped here lets a
            // racer restale the queue the armed PR is still waiting in, and a
            // holder that arms keeps the slot until its merge lands, which the
            // eviction above then reads as terminal. A PR that never held the
            // slot releases nothing (holder-matched).
            if request.effect == Effect::Merge {
                probes.release_slot(
                    request.cwd.as_path(),
                    &authorized.facts.base_ref,
                    authorized.facts.number,
                );
                // The look is a process condition, never a hold: a paint PR
                // that merged with no recorded look still owes the user its
                // shots, so the warning routes to the territory lead as a
                // look request for the Visual Log page.
                if outcome.word() == "merged" {
                    if let Some(detail) = outcome
                        .warnings()
                        .iter()
                        .find(|w| w.code == "visual_approval")
                        .map(|w| w.detail.clone())
                    {
                        probes.look_request(request.cwd.as_path(), &authorized.facts, &detail);
                    }
                }
            }
            outcome
        }
        Err(outcome) => outcome,
    }
}

/// Mail the look request for a merged paint PR to the territory lead. The
/// lead resolves from the bound node: a team whose scope answers the node's
/// territory holds it, resolved at send time. The merge door and the
/// reconcile sweep that finds a merge the door never saw both call this.
pub(crate) fn mail_look_request(
    cwd: &Path,
    pr: u64,
    node_id: Option<&str>,
    head_sha: &str,
    detail: &str,
) -> bool {
    #[derive(serde::Deserialize)]
    struct BoundNode {
        id: String,
    }
    let bound = match node_id {
        Some(id) => Some(BoundNode { id: id.to_string() }),
        None => {
            pr_bound_entry(cwd, pr).and_then(|node| serde_json::from_value::<BoundNode>(node).ok())
        }
    };
    let Some(bound) = bound else {
        eprintln!("look request not mailed: PR {pr} binds no node");
        return false;
    };
    let text = format!(
        "look request: PR {pr} merged at {} with no recorded look at that head. Publish its shots on the project's Visual Log page (decisions D2511 and D3268). {detail}",
        head_sha.get(..8).unwrap_or(head_sha),
    );
    match crate::runtime::lead_mail::send("merge-gate", &bound.id, &text) {
        Ok(holders) => {
            eprintln!("look request mailed to {}", holders.join(", "));
            true
        }
        Err(error) => {
            eprintln!("look request not mailed: {error}");
            false
        }
    }
}

fn effect<P: Probes>(probes: &P, request: &Request, authorized: &Authorized) -> Outcome {
    let cwd = request.cwd.as_path();
    let number = authorized.facts.number;
    if authorized.facts.armed {
        return match request.effect {
            // Preview never reaches an effect (run() short-circuits it).
            Effect::Preview => {
                return Outcome::Unknown {
                    reason: "preview never runs an effect".to_string(),
                    warnings: Vec::new(),
                }
            }
            // Re-arming is a no-op on GitHub's side, so the receipt says armed
            // without spending a request.
            Effect::Arm => Outcome::Armed {
                head: authorized.head.clone(),
                merge_grant: authorized.merge_grant.clone(),
                warnings: authorized.warnings.clone(),
                queued: false,
            },
            // Merging now would race the queue that already owns this PR.
            Effect::Merge => Outcome::Held {
                reason: format!(
                    "PR {number} is already armed in GitHub's auto-merge queue; \
                     the queue merges it when checks pass"
                ),
                warnings: Vec::new(),
            },
        };
    }

    // Every gate above still decided. The queue only changes who lands it.
    if let Some(queued) = probes.merge_queue(cwd, &authorized.facts, &authorized.head) {
        return match queued {
            Ok(None) => Outcome::Armed {
                head: authorized.head.clone(),
                merge_grant: authorized.merge_grant.clone(),
                warnings: authorized.warnings.clone(),
                queued: true,
            },
            Ok(Some(reason)) => Outcome::Held {
                reason,
                warnings: Vec::new(),
            },
            Err(reason) => Outcome::Unknown {
                reason,
                warnings: Vec::new(),
            },
        };
    }

    let strategy = &authorized.strategy;
    let mut args = vec!["pr".to_string(), "merge".to_string(), number.to_string()];
    if request.effect == Effect::Arm {
        args.push("--auto".to_string());
    }
    args.push(format!("--{strategy}"));
    // Never optional. gh refuses the whole call if the head moved, which is the
    // last guard between this decision and a racing push.
    args.push("--match-head-commit".to_string());
    args.push(authorized.head.clone());

    let (ok, output) = match probes.run_gh(cwd, &args) {
        Ok(result) => result,
        Err(error) => {
            return Outcome::Failed {
                reason: format!("gh {} failed to run: {error}", request.effect.word()),
                warnings: Vec::new(),
            }
        }
    };
    if ok {
        return match request.effect {
            Effect::Arm => Outcome::Armed {
                head: authorized.head.clone(),
                merge_grant: authorized.merge_grant.clone(),
                warnings: authorized.warnings.clone(),
                queued: false,
            },
            Effect::Merge => Outcome::Merged {
                head: authorized.head.clone(),
                note: None,
                cleanup_failure: None,
                merge_grant: authorized.merge_grant.clone(),
                warnings: authorized.warnings.clone(),
            },
            Effect::Preview => Outcome::Unknown {
                reason: "preview never runs an effect".to_string(),
                warnings: Vec::new(),
            },
        };
    }

    // gh exits non-zero on an already-merged PR, and on a post-merge step that
    // failed after the server-side merge landed. Re-read rather than match the
    // error phrasing: the durable signal is the PR's own state.
    match probes.pr_facts(cwd, Some(number)) {
        Ok(after) if after.state == "MERGED" => Outcome::Merged {
            head: authorized.head.clone(),
            note: Some("merged server-side".to_string()),
            cleanup_failure: Some(format!(
                "gh {} exited non-zero after the server-side merge: {}",
                request.effect.word(),
                first_line(&output)
            )),
            merge_grant: authorized.merge_grant.clone(),
            warnings: authorized.warnings.clone(),
        },
        Ok(after) if after.head_sha != authorized.head => Outcome::HeadChanged {
            expected: authorized.head.clone(),
            actual: after.head_sha,
            warnings: Vec::new(),
        },
        Ok(_) => {
            // gh refuses before merging when the branch is checked out in
            // another worktree, which is every worktree-first run. And when
            // the refusal names the graphql channel - a drained bucket, or
            // fno's own hold on it - rather than the merge itself, the REST
            // merge endpoint is untouched and serves the write. Both retries
            // carry the same pin: `sha` is that endpoint's
            // `--match-head-commit`, so the retry cannot quietly land a head
            // the decision never saw.
            if request.effect == Effect::Merge
                && (checkout_refused(&output) || graphql_channel_refused(&output))
            {
                let api = vec![
                    "api".to_string(),
                    "--method".to_string(),
                    "PUT".to_string(),
                    format!("repos/{{owner}}/{{repo}}/pulls/{number}/merge"),
                    "-f".to_string(),
                    format!("merge_method={strategy}"),
                    "-f".to_string(),
                    format!("sha={}", authorized.head),
                ];
                if let Ok((true, _)) = probes.run_gh(cwd, &api) {
                    // The recovery WORKED, so it carries no cleanup failure.
                    let note = if checkout_refused(&output) {
                        "merged server-side (worktree fallback)"
                    } else {
                        "merged server-side (rest fallback)"
                    };
                    return Outcome::Merged {
                        head: authorized.head.clone(),
                        note: Some(note.to_string()),
                        cleanup_failure: None,
                        merge_grant: authorized.merge_grant.clone(),
                        warnings: authorized.warnings.clone(),
                    };
                }
            }
            classify_failure(request.effect, strategy, &output)
        }
        // The state never became readable, so a landed merge and a failed one
        // look the same. Unknown keeps that in the receipt.
        Err(reason) => Outcome::Unknown {
            reason: format!(
                "merge state unreadable after a failed {}: {reason}",
                request.effect.word()
            ),
            warnings: Vec::new(),
        },
    }
}

/// gh's two spellings for "that branch is checked out somewhere else". Matching
/// phrasing is only safe here because the state read above already proved the
/// merge did NOT land, so a wrong guess costs one refused API call.
fn checkout_refused(output: &str) -> bool {
    let lower = output.to_lowercase();
    lower.contains("is already used by worktree") || lower.contains("already checked out")
}

/// The merge write rides GitHub's GraphQL mutation, so two refusals name the
/// channel, not the merge: fno's own budget hold on a drained graphql bucket
/// ("gh budget: ... held locally ... this command did not reach GitHub",
/// gh_budget's refusal_line), and GitHub's primary graphql exhaustion ("API
/// rate limit exceeded"). Both leave the REST merge endpoint (core bucket)
/// untouched, so the retry routes there - the law that a tight channel routes
/// to another instead of refusing. "secondary rate limit" stays out: that
/// limiter is token-wide and the REST retry would trip it too.
fn graphql_channel_refused(output: &str) -> bool {
    output.contains("gh budget: GitHub rate limit held locally")
        || output.to_lowercase().contains("api rate limit exceeded")
}

/// The fno gh proxy prefixes its own stderr lines with `fno config:`,
/// `gh proxy:`, or `gh budget:` when it reports on itself (an unmodeled
/// config key, a fail-open admit, a budget read). An `fno config:` line is
/// always noise. A `gh proxy:`/`gh budget:` line is noise ONLY when it
/// announces an admit (contains "admitting"): the proxy prints that banner
/// to stderr right before `os.execve` replaces it with the real `gh`, so
/// both share one stderr stream and the banner lands as line one, ahead of
/// gh's own refusal. The SAME prefix also carries the proxy's own terminal
/// refusals (`--draft refused`, `re-entered itself`, `real gh executable not
/// found`) when it never admits - those never contain "admitting" and must
/// never be skipped, because they are the entire story, not noise ahead of
/// one.
pub(crate) fn is_proxy_noise_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("fno config:") {
        return true;
    }
    (trimmed.starts_with("gh proxy:") || trimmed.starts_with("gh budget:"))
        && trimmed.contains("admitting")
}

/// The first non-blank line of a command's output, capped for a receipt.
/// Leading proxy-noise lines (see [`is_proxy_noise_line`]) are skipped so the
/// reason names the real gh error; output that is only proxy noise still
/// reports its first line.
fn first_line(output: &str) -> String {
    let line = output
        .lines()
        .find(|line| !line.trim().is_empty() && !is_proxy_noise_line(line))
        .or_else(|| output.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or("no error output");
    // Truncate by CHARACTER. A byte slice panics when the cut lands inside a
    // multi-byte character, and gh output carries them (a PR title, a branch
    // name, a localized git message).
    line.chars().take(200).collect()
}

fn classify_failure(effect: Effect, strategy: &str, output: &str) -> Outcome {
    let lower = output.to_lowercase();
    if lower.contains("secondary rate limit") {
        // A burst (a fleet undrafting many PRs at once) trips GitHub's
        // secondary limiter. The same command succeeds after the backoff, so
        // it holds like any other retryable state - never a merge-method
        // fault.
        return Outcome::Held {
            reason: format!(
                "GitHub secondary rate limit; wait out the backoff, then retry the {}: {}",
                effect.word(),
                first_line(output)
            ),
            warnings: Vec::new(),
        };
    }
    let reason = if lower.contains("fno/review-coverage") {
        // This command published that status itself moments ago. GitHub has not
        // observed it yet, so the refusal clears on a retry.
        "fno/review-coverage is still required after its success status was published; \
         GitHub may not have observed the update yet - retry the merge"
            .to_string()
    } else if lower.contains("not mergeable") {
        "not mergeable (conflicts or base changed)".to_string()
    } else if lower.contains("protected") {
        "branch protected".to_string()
    } else if lower.contains("required review") {
        "required review pending".to_string()
    } else {
        format!(
            "gh {} with --{strategy} failed (check the repo allows that merge method): {}",
            effect.word(),
            first_line(output)
        )
    };
    Outcome::Failed {
        reason,
        warnings: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// The real probes.
// ---------------------------------------------------------------------------

/// The rules read for one merge ask: one `door:merge` event, the PR named
/// as `<slug>#<n>` (the same subject shape the pr-hold rows use) plus the
/// node the body binds. A block holds; a warn or unread source prints and
/// the merge proceeds (AC14).
fn merge_rules_probe(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    let ev = crate::rules::Event {
        kind: "door:merge".to_string(),
        node: facts
            .body
            .as_deref()
            .and_then(crate::rules_source::node_in_text),
        project: crate::law_match::resolve_project(
            Some(cwd),
            &crate::law_match::settings_sources(),
        )
        .ok(),
        subjects: crate::merge_grant::repo_slug_from_pr_url(&facts.url)
            .map(|slug| vec![format!("{slug}#{}", facts.number)])
            .unwrap_or_default(),
        ..crate::rules::Event::default()
    };
    let ruling = crate::rules_source::rule(cwd, &ev);
    if let Some(sentence) = crate::rules_source::block_sentence(&ruling) {
        return ProbeOutcome::Refused(sentence);
    }
    for line in crate::rules_source::advisory_lines(&ruling) {
        eprintln!("{line}");
    }
    ProbeOutcome::Clear
}

/// The production [`Probes`]: one guarded `fno do pr info` fetch, the shipped
/// hold and lineage commands, and the repo's own config readers.
pub struct RealProbes;

impl RealProbes {
    pub(crate) fn fno_env(
        cwd: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
        let out = crate::loopcheck::bounded_read_env_unadmitted(
            &crate::scrape::fno_bin(),
            args,
            cwd,
            "merge fno read",
            std::time::Duration::from_secs(crate::agents_config::merge_gh_read_secs(cwd)),
            env,
        )
        .map_err(|error| crate::loopcheck::bounded_read_diagnostic("merge fno read", &error))?;
        Ok((out.status.code(), out.stdout, out.stderr_tail))
    }

    fn fno_strings(cwd: &Path, args: &[String]) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
        // The decisions reads answer in process from the one cached store
        // read in process: six spawns per decide pass became zero, and the
        // decide+effect double pass answers from the same cache. Non-hooks
        // argv and an unreadable-store line keep the spawn path.
        if let Some(out) = crate::backlog::decisions_cache::as_cli_output(args) {
            return Ok(out);
        }
        Self::fno_env(
            cwd,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            &[],
        )
    }
}

/// Lifts `RealProbes`' two-tuple `run_gh` onto the shared `GhProbe` shape
/// `pr_file_paths` takes (the evals gate's `DepsProbe` seam, same lift):
/// cwd passes through, argv converts, a spawn that could not run at all
/// reads as a failed call.
struct RunGhProbe<'a>(&'a RealProbes);

impl crate::pr_status_facts::GhProbe for RunGhProbe<'_> {
    fn run_gh(&self, cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        let (ok, stdout) = self.0.run_gh(cwd, args)?;
        Ok((ok, stdout, String::new()))
    }

    fn run_gh_batch(
        &self,
        cwd: &Path,
        calls: &[Vec<String>],
    ) -> Vec<crate::pr_status_facts::GhReply> {
        // The status transport's batch: a refused token is not asked again, and
        // the reads stop when both refuse.
        let _step = step_timer::step("gh batch");
        crate::pr_status_facts::GhProbe::run_gh_batch(
            &crate::pr_status_facts::RealGhProbe,
            cwd,
            calls,
        )
    }
}

/// The merge-result probe over real git. The merge passes `Live`; only the
/// preview lane may pass `Reuse`.
fn merge_result_with(
    cwd: &Path,
    facts: &PrFacts,
    reads: crate::gate_probes::RefReads,
) -> ProbeOutcome {
    let _step = step_timer::step("merge_result");
    let run = |args: &[&str], dir: &Path| {
        crate::gate_probes::run_probe(fno_proto::git::argv_in(args, dir))
    };
    crate::gate_probes::merge_result(cwd, facts, reads, &run)
}

impl Probes for RealProbes {
    fn architect_evidence(
        &self,
        cwd: &Path,
        facts: &PrFacts,
        run: bool,
        warnings: &[Warning],
    ) -> Option<Blocker> {
        crate::merge_architect::evidence(self, cwd, facts, run, warnings)
    }
    fn pr_facts(&self, cwd: &Path, pr: Option<u64>) -> Result<PrFacts, String> {
        let _step = step_timer::step("pr_facts");
        head_probe::read(cwd, pr)
    }

    fn coverage_verdict(
        &self,
        cwd: &Path,
        pr: u64,
    ) -> crate::loopcheck::coverage_gate::GateVerdict {
        let _step = step_timer::step("coverage_verdict");
        crate::loopcheck::coverage_gate::verdict(self, cwd, pr, true)
    }

    fn frontier_verdict(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("frontier_verdict");
        let gh = |args: &[String]| match self.run_gh(cwd, args) {
            Ok((true, out)) => Some(out),
            _ => None,
        };
        let fno = |args: &[String]| match self.fno_shell(cwd, args) {
            Ok((Some(0), out, _)) => String::from_utf8(out).ok(),
            _ => None,
        };
        match crate::frontier_review::verdict(cwd, facts, &gh, &fno) {
            Ok(verdict) => verdict.outcome(facts.number),
            Err(error) => ProbeOutcome::Inconclusive(format!(
                "PR {} frontier review unread: {error}",
                facts.number
            )),
        }
    }

    fn node_binding(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("node_binding");
        node_binding_probe(cwd, facts)
    }

    fn main_ci_token(&self, cwd: &Path) -> Result<Value, String> {
        let _step = step_timer::step("main_ci_token");
        crate::main_ci::main_ci_reading_cached(cwd)
    }

    fn main_repair_hold(&self, cwd: &Path, facts: &PrFacts) -> Option<String> {
        let _step = step_timer::step("main_repair_hold");
        main_repair_hold_probe(cwd, facts)
    }

    fn outside_pr(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("outside_pr");
        crate::pr_admission::outside_pr(cwd, facts)
    }

    fn pr_hold(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("pr_hold");
        crate::pr_admission::pr_hold(cwd, facts)
    }

    fn review_refused(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("review_refused");
        crate::review_refusal::probe(cwd, facts)
    }

    fn blocked_by(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("blocked_by");
        blocked_by_probe(cwd, facts)
    }

    fn merge_freeze(&self, _cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("merge_freeze");
        crate::merge_freeze::probe(facts)
    }

    fn rules(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("rules");
        merge_rules_probe(cwd, facts)
    }

    fn review_posted(&self, cwd: &Path, facts: &PrFacts, reviewed_head: &str) -> ProbeOutcome {
        let _step = step_timer::step("review_posted");
        let marker = crate::publish_review::round_marker(&facts.head_ref, reviewed_head);
        #[derive(serde::Deserialize)]
        struct Review {
            body: Option<String>,
        }
        let unread = |why: &str| {
            ProbeOutcome::Inconclusive(format!("could not read #{}'s reviews: {why}", facts.number))
        };
        // Literalized, so each page rides the ETag door: this scan repeats on
        // every merge-decide tick. The coverage gate spells the same pages, so
        // one preview reads them once.
        for page in 1..=100u32 {
            let path = crate::gate::pr_push::literalize(
                cwd,
                &format!(
                    "repos/{{owner}}/{{repo}}/pulls/{}/reviews?per_page=100&page={page}",
                    facts.number
                ),
            );
            let output = match self.run_gh(cwd, &["api".to_string(), path]) {
                Ok((true, output)) => output,
                Ok((false, why)) | Err(why) => return unread(&why),
            };
            let reviews: Vec<Review> = match serde_json::from_str(&output) {
                Ok(reviews) => reviews,
                Err(why) => return unread(&why.to_string()),
            };
            if reviews
                .iter()
                .any(|review| review.body.as_deref().is_some_and(|b| b.contains(&marker)))
            {
                return ProbeOutcome::Clear;
            }
            if reviews.len() < 100 {
                break;
            }
        }
        ProbeOutcome::Refused(format!(
            "the attested review round at {} has not landed as a GitHub review on #{}. \
             If authorized, run `fno do pr publish-review --pr-number {}`. \
             Do not retry a denied post.",
            &reviewed_head[..reviewed_head.len().min(8)],
            facts.number,
            facts.number
        ))
    }

    fn dispatch_hold(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("dispatch_hold");
        crate::gate_probes::dispatch_hold(cwd, facts)
    }

    fn review_hold(&self, cwd: &Path, pr: u64) -> ProbeOutcome {
        let _step = step_timer::step("review_hold");
        // `review-hold check` is the one owner of "a review is RUNNING":
        // clear, held, or unreadable. The probe reads the PR's head ref
        // through the trait's gh read and answers IN PROCESS (d-e11b2b3e:
        // the seam crossing to the Python command retires with the Python leg).
        let read = crate::gate::pr_push::gh_api(
            "gh",
            cwd,
            &format!("repos/{{owner}}/{{repo}}/pulls/{pr}"),
            &[],
        )
        .and_then(|body| super::merge_reads::head(&body).map_err(|error| error.to_string()));
        let pr_json = match read {
            Ok(value) => value,
            Err(error) => {
                return ProbeOutcome::Inconclusive(format!(
                    "review-activity-unreadable ({error}); refusing to assume no review is running"
                ));
            }
        };
        in_process_review_hold(cwd, &pr_json)
    }

    fn base_lineage(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        let _step = step_timer::step("base_lineage");
        let run = |args: &[&str], dir: &Path| {
            crate::gate_probes::run_probe(fno_proto::git::argv_in(args, dir))
        };
        crate::gate_probes::base_lineage(cwd, facts, &run)
    }

    fn merge_result(&self, cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
        merge_result_with(cwd, facts, crate::gate_probes::RefReads::Live)
    }

    fn ci_base(&self, cwd: &Path, facts: &PrFacts, merge_clean: bool) -> ProbeOutcome {
        let _step = step_timer::step("ci_base");
        let endpoint = |path: String, jq: &str| {
            self.run_gh(
                cwd,
                &["api".to_string(), path, "--jq".to_string(), jq.to_string()],
            )
        };
        let compare = match endpoint(
            format!(
                "repos/{{owner}}/{{repo}}/compare/{}...{}",
                facts.base_ref, facts.head_sha
            ),
            ".behind_by",
        ) {
            // The line scan predates the clean-stdout contract and survives
            // it: gh --jq prints the bare value, and a stray non-numeric
            // line is skipped either way.
            Ok((true, output)) => match output.lines().find_map(|l| l.trim().parse::<u64>().ok()) {
                Some(value) => value,
                None => {
                    return ProbeOutcome::Inconclusive(format!(
                        "ci base compare unreadable: expected behind_by, got {}",
                        first_line(&output)
                    ))
                }
            },
            Ok((false, output)) => {
                return ProbeOutcome::Inconclusive(format!(
                    "ci base compare unreadable: {}",
                    first_line(&output)
                ))
            }
            Err(error) => {
                return ProbeOutcome::Inconclusive(format!("ci base compare unreadable: {error}"))
            }
        };
        if compare == 0 || merge_clean {
            return ProbeOutcome::Clear;
        }
        let overlap = crate::merge_gates::base_move_paths_between(
            self,
            cwd,
            &facts.base_ref,
            &facts.head_sha,
        )
        .zip(crate::merge_gates::pr_file_paths(self, cwd, facts.number))
        // Every path counts, docs included: the stacked-base-guard CI check
        // reads the same unfiltered set, so the two never disagree.
        .map(|(base, pr)| {
            let base: std::collections::BTreeSet<String> = base.into_iter().collect();
            let pr: std::collections::BTreeSet<String> = pr.into_iter().collect();
            base.intersection(&pr).cloned().collect::<Vec<_>>()
        });
        ci_base_verdict(compare, merge_clean, overlap.as_deref())
    }

    fn require_fresh_ci(&self, cwd: &Path) -> bool {
        let _step = step_timer::step("require_fresh_ci");
        crate::agents_config::auto_merge_require_fresh_ci(cwd)
    }

    fn slot_holder(&self, cwd: &Path, base_ref: &str) -> Result<Option<u64>, String> {
        let _step = step_timer::step("slot_holder");
        slot_holder_read(cwd, base_ref)
    }

    fn take_slot(&self, cwd: &Path, base_ref: &str, pr: u64) -> Result<(), String> {
        let _step = step_timer::step("take_slot");
        // The slot is repo-local, so the rootless key names this repo's
        // space and every worktree of the repo mints the same one.
        let key = slot_key(cwd, base_ref);
        let legacy_key = legacy_slot_key(base_ref);
        let holder = slot_holder_key(pr);
        let (state, record) = claims::status(&key, None);
        let primary_holder = slot_holder_from_record(&key, state, record)?;
        if primary_holder.is_some_and(|existing| existing != pr) {
            return Err(format!(
                "merge slot already held by pr:{}",
                primary_holder.unwrap()
            ));
        }
        let legacy_holder = legacy_slot_holder(cwd, &legacy_key)?;
        if legacy_holder.is_some_and(|existing| existing != pr) {
            return Err(format!(
                "merge slot already held by pr:{}",
                legacy_holder.unwrap()
            ));
        }
        if primary_holder.is_none() && legacy_holder.is_some() {
            return Ok(());
        }
        let opts = crate::claims::AcquireOpts {
            pid_unavailable: true,
            ttl_ms: Some(MERGE_SLOT_TTL_MS),
            root: None,
            reason: Some("ci_base_stale merge slot".to_string()),
            ..Default::default()
        };
        match crate::claims::acquire(&key, &holder, opts) {
            crate::claims::AcquireOutcome::Acquired(_) if primary_holder.is_some() => Ok(()),
            crate::claims::AcquireOutcome::Acquired(_) => {
                match legacy_slot_holder(cwd, &legacy_key) {
                    Ok(None) => Ok(()),
                    Ok(Some(existing)) => {
                        let _ = crate::claims::release(&key, &holder, None, None);
                        if existing == pr {
                            Ok(())
                        } else {
                            Err(format!("merge slot already held by pr:{existing}"))
                        }
                    }
                    Err(error) => {
                        let _ = crate::claims::release(&key, &holder, None, None);
                        Err(error)
                    }
                }
            }
            crate::claims::AcquireOutcome::HeldByOther { holder, .. } => {
                Err(format!("merge slot already held by {holder}"))
            }
            crate::claims::AcquireOutcome::Error(error) => Err(error),
        }
    }

    fn release_slot(&self, cwd: &Path, base_ref: &str, pr: u64) {
        let _step = step_timer::step("release_slot");
        let key = slot_key(cwd, base_ref);
        let holder = slot_holder_key(pr);
        let _ = crate::claims::release(&key, &holder, None, None);
        if let Some(root) = canonical_repo_root(cwd) {
            let key = legacy_slot_key(base_ref);
            let _ = crate::claims::release(&key, &holder, Some(&root), None);
        }
    }

    fn look_request(&self, cwd: &Path, facts: &PrFacts, detail: &str) -> bool {
        let _step = step_timer::step("look_request");
        mail_look_request(cwd, facts.number, None, &facts.head_sha, detail)
    }

    fn slot_retested(&self, cwd: &Path, base_ref: &str, pr: u64) -> bool {
        let _step = step_timer::step("slot_retested");
        // The migration window can hold the live slot in the legacy
        // repo-root store while the primary reads empty, so both stores
        // answer; take_slot accepts a self-held legacy row without creating
        // a primary one, and the retest cap must bind in that window too.
        fn retested(record: Option<crate::claims::ClaimRecord>, holder: &str) -> bool {
            record.is_some_and(|r| {
                r.holder == holder && r.metadata.get("retested") == Some(&json!(true))
            })
        }
        let key = slot_key(cwd, base_ref);
        let holder = slot_holder_key(pr);
        let (_, record) = crate::claims::status(&key, None);
        if retested(record, &holder) {
            return true;
        }
        match canonical_repo_root(cwd) {
            Some(root) => {
                let (_, legacy) = crate::claims::status(&legacy_slot_key(base_ref), Some(&root));
                retested(legacy, &holder)
            }
            None => false,
        }
    }

    fn mark_slot_retested(&self, cwd: &Path, base_ref: &str, pr: u64) {
        let _step = step_timer::step("mark_slot_retested");
        let key = slot_key(cwd, base_ref);
        let holder = slot_holder_key(pr);
        let mut metadata = serde_json::Map::new();
        metadata.insert("retested".to_string(), json!(true));
        // Write every store the slot may live in: a miss returns Ok(false)
        // and costs one open, so covering the legacy window is unconditional.
        let _ = crate::claims::mark_metadata(&key, &holder, &metadata, None);
        if let Some(root) = canonical_repo_root(cwd) {
            let key = legacy_slot_key(base_ref);
            let _ = crate::claims::mark_metadata(&key, &holder, &metadata, Some(&root));
        }
    }

    fn checks_read(&self, cwd: &Path, pr: u64) -> ChecksRead {
        let _step = step_timer::step("checks_read");
        let Some(slug) = crate::pr_status::cache::git_slug(cwd) else {
            return parse_checks_read(b"");
        };
        match crate::pr_status::merge_checks_payload(&RunGhProbe(self), cwd, &slug, pr) {
            Ok((head, payload)) => {
                let checks = parse_checks_read(payload.to_string().as_bytes());
                crate::green_carry::carried_checks(cwd, pr, Some(&head), checks)
            }
            Err(_) => parse_checks_read(b""),
        }
    }

    fn evals_gate_expected(&self, cwd: &Path, facts: &PrFacts) -> bool {
        let _step = step_timer::step("evals_gate_expected");
        // The same file read the daemon tick pays for, answered in process:
        // slug from the checkout, files paginated straight from GitHub. A
        // read that cannot run answers false (fail-open, like the lineage
        // probe): the door never manufactures the missing-status hold from a
        // probe that could not see.
        let Some(slug) = crate::pr_status::cache::git_slug(cwd) else {
            return false;
        };
        let files = match crate::pr_status::lists::pr_file_paths(
            &RunGhProbe(self),
            cwd,
            &slug,
            facts.number,
        ) {
            Ok(files) => files,
            Err(_) => return false,
        };
        crate::evals_gate::head_owes_status(cwd, &crate::evals::history_path(), &files)
    }

    fn fno_shell(
        &self,
        cwd: &Path,
        args: &[String],
    ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
        let _step = step_timer::step(format!(
            "fno {}",
            args.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
        ));
        Self::fno_strings(cwd, args)
    }

    fn live_lanes(&self, cwd: &Path) -> usize {
        let _step = step_timer::step("live_lanes");
        // The parallel-lane count the Python hold derived (`claims.lanes.
        // active_lane_count`): live `lane-slot:` claims at the canonical
        // repo's own claims root. The global root is other repos' lanes and
        // must not count. A probe miss answers 0 - the Python miss contract
        // that disarms the overlap hold rather than blocking on our own read.
        let Some(repo) = canonical_repo_root(cwd) else {
            return 0;
        };
        let dir = repo.join(crate::claims::CLAIMS_DIRNAME);
        crate::claims::list_in(std::slice::from_ref(&dir), Some("lane-slot:"), false)
            .map(|records| records.len())
            .unwrap_or(0)
    }

    fn auto_merge_enabled(&self, cwd: &Path) -> bool {
        let _step = step_timer::step("auto_merge_enabled");
        crate::agents_config::auto_merge_enabled(cwd)
    }

    fn posture_floor_block(&self, cwd: &Path) -> Option<String> {
        let _step = step_timer::step("posture_floor_block");
        crate::agents_config::automerge_posture_floor_block_reason(cwd)
    }

    fn strategy(&self, cwd: &Path) -> String {
        let _step = step_timer::step("strategy");
        crate::agents_config::auto_merge_strategy(cwd)
    }

    fn run_gh(&self, cwd: &Path, args: &[String]) -> Result<(bool, String), String> {
        let _step = step_timer::step(format!(
            "gh {}",
            args.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
        ));
        if let Some(answer) = crate::gate::gh_files_cache::answer(cwd, args) {
            return Ok(answer);
        }
        if let [command, view, number, json_flag, fields] = args {
            if command == "pr" && view == "view" && json_flag == "--json" && fields == "labels" {
                let body = crate::gate::pr_push::gh_api(
                    "gh",
                    cwd,
                    &format!("repos/{{owner}}/{{repo}}/pulls/{number}"),
                    &[],
                )?;
                let value = super::merge_reads::labels(&body).map_err(|error| error.to_string())?;
                let answer = (true, value.to_string());
                crate::gate::gh_files_cache::remember(cwd, args, answer.clone());
                return Ok(answer);
            }
        }
        // pulls/<n>/files reads memoize per process: one decide pass
        // paginated the same PR files 3-4 times, and the gate pins the head,
        // so the answer is stable for the process. A failed read stores
        // nothing; the reviews read never memoizes.
        if let Some(answer) = super::merge_reads::files(cwd, args) {
            let answer = (true, answer.map_err(|error| error.to_string())?);
            crate::gate::gh_files_cache::remember(cwd, args, answer.clone());
            return Ok(answer);
        }
        // The decide path is polled, so its plain-GET reads ride the ETag
        // door: an unchanged resource costs no fresh core point. Shapes the
        // door does not serve (writes, --jq, gh templates) fall through to
        // the raw spawn below, unchanged.
        if let Some(answer) = crate::gh_etag::route(args, cwd, &|spawn_args: &[&str]| {
            if let Some((ok, out, err)) =
                crate::gate::gh_curl::get(cwd, spawn_args, crate::gate_probes::PROBE_TIMEOUT)
            {
                return Ok((ok, out.into_bytes(), err));
            }
            let cmd = fno_proto::git::tool_in("gh", spawn_args, cwd);
            let out = crate::gh_budget::output(cmd).map_err(|error| error.to_string())?;
            Ok((
                out.status.success(),
                out.stdout,
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ))
        }) {
            let (ok, text) = match answer {
                Ok((ok, stdout, stderr)) => {
                    let text = if ok {
                        stdout
                    } else {
                        format!("{stdout}{stderr}")
                    };
                    (ok, text)
                }
                Err(why) => (false, why),
            };
            crate::gate::gh_files_cache::remember_page(cwd, args, (ok, text.clone()));
            return Ok((ok, text));
        }
        let cmd = fno_proto::git::tool_in("gh", args, cwd);
        let out = crate::gh_budget::output(cmd).map_err(|error| error.to_string())?;
        // stdout rides alone on success: every success-path consumer parses
        // it as JSON, and the fno gh proxy's stderr banner appended to a
        // 200 read is how "page was not JSON" fired on a healthy PR (and how
        // an override-label read silently answered false). stderr appends
        // only to a FAILED read, where every consumer reads a message tail.
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            text.push_str(&String::from_utf8_lossy(&out.stderr));
        }
        let answer = (out.status.success(), text);
        crate::gate::gh_files_cache::remember(cwd, args, answer.clone());
        Ok(answer)
    }
    fn merge_queue(
        &self,
        cwd: &Path,
        facts: &PrFacts,
        head: &str,
    ) -> Option<Result<Option<String>, String>> {
        let _step = step_timer::step("merge_queue");
        if facts.base_ref != crate::merge_queue::QUEUE_BASE {
            return None;
        }
        // GitHub's queue (auto on a capable repo, or provider=github) and
        // queue-less repos fall through to the arm path below, whose
        // `gh pr merge --auto` is GitHub's own queue entry. Only fno's own
        // queue intercepts here.
        if crate::merge_queue::queue_kind(cwd) != Some(crate::merge_queue::QueueKind::Fno) {
            return None;
        }
        let node = pr_bound_entry(cwd, facts.number);
        let mut repair = node
            .as_ref()
            .is_some_and(|e| node_carries_tag(e, MAIN_REPAIR_TAG));
        // The release workflow's own pin and version-sync PRs carry no
        // backlog node - nothing to tag main-repair on - yet a stuck one
        // (no work item, so it ranks last) blocks every other PR the
        // publish-freshness gate needs it to clear first. Grant the same
        // rank by branch shape instead, gated on the repo's own release
        // bot as the PR author: naming a branch this way claims nothing
        // for anyone else.
        if !repair && release_bot_repair_branch(&facts.head_ref) {
            repair = self
                .run_gh(
                    cwd,
                    &[
                        "api".to_string(),
                        format!("repos/{{owner}}/{{repo}}/pulls/{}", facts.number),
                        "--jq".to_string(),
                        ".user.login".to_string(),
                    ],
                )
                .map(|(ok, out)| ok && out.trim() == RELEASE_BOT_LOGIN)
                .unwrap_or(false);
        }
        let priority = node
            .as_ref()
            .and_then(|e| e.get("priority")?.as_str()?.strip_prefix('p')?.parse().ok())
            .unwrap_or(2);
        Some(crate::merge_queue::enqueue(
            cwd,
            facts.number,
            head,
            &facts.head_ref,
            repair,
            priority,
        ))
    }
}

/// The CI word from one status payload. A degraded read (the status cache
/// lock busy, or a stale cached row) answers `unknown` yet still carries the
/// counts it last measured. A failed or running check in those counts is
/// positive evidence, not a missing answer: a failure reads `red`, a running
/// or cancelled check reads `pending`, and the merge and arm holds fire. A
/// read with neither keeps `unknown` and its fall-through (law D3173).
fn verdict_word(v: &Value) -> String {
    let verdict = v
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let count = |key: &str| {
        v.pointer(&format!("/checks/{key}"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    if verdict != "unknown" {
        verdict
    } else if count("fail") > 0 {
        "red"
    } else if count("unsettled") > 0 {
        "pending"
    } else {
        verdict
    }
    .to_string()
}

/// Parse one `fno do pr status` stdout into both facts the door needs. An
/// unreadable read claims neither: `unknown` holds under `require_checks`
/// exactly as before, and no GitHub hold is asserted from output that never
/// named one.
fn parse_checks_read(stdout: &[u8]) -> ChecksRead {
    let unknown = ChecksRead {
        verdict: "unknown".to_string(),
        github_block: None,
        optional_unresolved: None,
        rerun_recovered: None,
        rerun_failures: None,
        evals_gate_row: None,
        unmeasured: None,
    };
    let Ok(v) = serde_json::from_slice::<Value>(stdout) else {
        return unknown;
    };
    let optional_unresolved = v.get("optional_reviews_unresolved").map(|raw| {
        if let Some(n) = raw.as_i64() {
            Some(n)
        } else {
            None
        }
    });
    let rerun_recovered = v.get("rerun_recovered").and_then(Value::as_bool);
    let rerun_failures = v.get("recovered_failures").and_then(|raw| {
        let rows = raw.as_array()?;
        Some(
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    });
    let verdict = verdict_word(&v);
    let state = v.get("github_merge_state");
    let source = || {
        state
            .and_then(|s| s.get("source"))
            .and_then(Value::as_str)
            .unwrap_or("github_blocked")
            .to_string()
    };
    let github_block = v
        .get("ready_blockers")
        .and_then(Value::as_array)
        .filter(|b| b.iter().any(|b| b.as_str() == Some("github_blocked")))
        .map(|_| {
            match state
                .and_then(|s| s.get("missing_required_checks"))
                .and_then(Value::as_array)
            {
                Some(names) if !names.is_empty() => {
                    let joined = names
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if joined.is_empty() {
                        source()
                    } else {
                        joined
                    }
                }
                _ => source(),
            }
        });
    let evals_gate_row = v.get("evals_gate").and_then(|fact| {
        let state = fact.get("state").and_then(Value::as_str).unwrap_or("");
        (!state.is_empty()).then(|| EvalsGateRead {
            state: state.to_string(),
            description: fact
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    });
    ChecksRead {
        verdict,
        github_block,
        optional_unresolved,
        rerun_recovered,
        rerun_failures,
        evals_gate_row,
        // The unmeasured fact, from the same payload the verdict
        // came off: the walk warns on it under require_checks.
        unmeasured: v
            .pointer("/ci_unmeasured")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

/// The `evals_gate_missing` / `evals_gate_pending` remedies name the head the
/// way the daemon's own status descriptions do.
fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// A merged or closed PR has no would-merge left, for the PR under decision
/// and for a merge-slot holder alike.
fn is_terminal_state(state: &str) -> bool {
    state == "MERGED" || state == "CLOSED"
}

/// The `ci_base_stale` remedy, shared by every `Held` reason that ends in it.
/// A merge, never a rebase: the branch is already pushed.
fn stale_remedy(n: u64, base: &str) -> String {
    format!(
        "remedy: merge origin/{base} into the branch and push (fno do pr merge {n} does this \
         once it holds the merge slot), then fno do pr wait {n} --until settled, then retry"
    )
}

/// The slot holder's retest: GitHub merges the base into the PR branch (a
/// merge commit, never a rebase), pinned to the head this decision read, so
/// CI reruns against the current base. The next attempt reads that run.
fn retest_on_current_base<P: Probes>(probes: &P, cwd: &Path, facts: &PrFacts) -> String {
    let n = facts.number;
    let args = vec![
        "api".to_string(),
        "-X".to_string(),
        "PUT".to_string(),
        format!("repos/{{owner}}/{{repo}}/pulls/{n}/update-branch"),
        "-f".to_string(),
        format!("expected_head_sha={}", facts.head_sha),
    ];
    match probes.run_gh(cwd, &args) {
        Ok((true, _)) => format!(
            "merged {base} into PR {n}'s branch; CI reruns on the new head; \
             fno do pr wait {n} --until settled, then retry",
            base = facts.base_ref
        ),
        Ok((false, output)) => format!(
            "update-branch failed ({}); {}",
            first_line(&output),
            stale_remedy(n, &facts.base_ref)
        ),
        Err(error) => format!(
            "update-branch failed ({error}); {}",
            stale_remedy(n, &facts.base_ref)
        ),
    }
}

pub(crate) const MERGE_SLOT_PREFIX: &str = "merge-slot:";

/// The merge-slot claim key for a base branch. It is repo-local: every repo
/// has a `main`, and claims share one store, so the key carries the repo's
/// space slug and every worktree of one repo mints the same key.
pub(crate) fn slot_key(cwd: &Path, base_ref: &str) -> String {
    crate::claims_root::scoped_key_in(MERGE_SLOT_PREFIX, base_ref, cwd)
}

/// The prefix of every merge-slot key in the repo `cwd` belongs to.
pub(crate) fn slot_prefix(cwd: &Path) -> String {
    slot_key(cwd, "")
}

/// The key a slot held in the repo-root store (the migration window) carries:
/// that store is per repo already, so it never took the slug.
fn legacy_slot_key(base_ref: &str) -> String {
    format!("{MERGE_SLOT_PREFIX}{base_ref}")
}

fn slot_holder_key(pr: u64) -> String {
    format!("pr:{pr}")
}

pub(crate) fn parse_slot_holder(holder: &str) -> Option<u64> {
    holder.strip_prefix("pr:")?.parse::<u64>().ok()
}

/// The one merge-slot claim read. Strict polarity kept: a corrupted claim or
/// an unparseable holder is an Err (the merge path refuses on an unreadable
/// slot rather than merging past it); the fail-open consumer
/// ([`merge_slot_holder`]) maps Err to None at its own boundary. The primary
/// read uses the repo-space lockfile; a pre-move lockfile at the canonical root
/// remains a migration fallback until its lease ends.
fn slot_holder_read(cwd: &Path, base_ref: &str) -> Result<Option<u64>, String> {
    let key = slot_key(cwd, base_ref);
    let (state, record) = claims::status(&key, None);
    match slot_holder_from_record(&key, state, record)? {
        Some(holder) => Ok(Some(holder)),
        None => legacy_slot_holder(cwd, &legacy_slot_key(base_ref)),
    }
}

fn legacy_slot_holder(cwd: &Path, key: &str) -> Result<Option<u64>, String> {
    let Some(root) = canonical_repo_root(cwd) else {
        return Ok(None);
    };
    let (state, record) = claims::status(key, Some(&root));
    slot_holder_from_record(key, state, record)
}

fn slot_holder_from_record(
    key: &str,
    state: ClaimState,
    record: Option<claims::ClaimRecord>,
) -> Result<Option<u64>, String> {
    match state {
        ClaimState::Corrupted => Err(format!("merge slot claim corrupted: {key}")),
        ClaimState::Live | ClaimState::Suspect => {
            let record = record
                .ok_or_else(|| format!("merge slot claim {key} read {state:?} with no record"))?;
            parse_slot_holder(&record.holder)
                .map(Some)
                .ok_or_else(|| format!("merge slot holder unparseable: {}", record.holder))
        }
        _ => Ok(None),
    }
}
/// The live merge-slot holder for `base_ref`, fail-open: any claims fault
/// reads as None so a consumer that only decides whether idling is safe (the
/// loopcheck classifier) never blocks on a claims io error. Some(pr) only for
/// a LIVE or SUSPECT slot whose holder parses; a self-held slot stays
/// Some(self) and the caller filters it.
pub(crate) fn merge_slot_holder(cwd: &Path, base_ref: &str) -> Option<u64> {
    slot_holder_read(cwd, base_ref).ok().flatten()
}

/// The graph tag that declares a repair lane: a node carrying it may merge
/// through a red main, because it IS the repair. The visual gate reads it
/// too: the lane's whole point is merging without further ceremony.
pub(crate) const MAIN_REPAIR_TAG: &str = "main-repair";

/// The identity `release.yml` stamps on every commit its pin and
/// version-sync steps make (`git config user.email
/// 41898282+github-actions[bot]@users.noreply.github.com`), and so the
/// author GitHub records for the PRs those steps open.
const RELEASE_BOT_LOGIN: &str = "github-actions[bot]";

/// A head ref shaped like the release workflow's own pin or version-sync
/// branch (`plugin-pin/vX` / `version-sync/vX`, see `.github/workflows/release.yml`).
/// Shape alone names nothing: [`RELEASE_BOT_LOGIN`] still gates the rank.
fn release_bot_repair_branch(head_ref: &str) -> bool {
    head_ref.starts_with("plugin-pin/") || head_ref.starts_with("version-sync/")
}

/// The refusal: the red run named, then the repair lane.
fn main_red_reason(workflow: &str, sha: &str, lane: &str) -> String {
    format!(
        "main is red: {workflow} failed at {}; merges hold while main's latest \
         settled run is red. {lane}",
        sha.chars().take(8).collect::<String>()
    )
}

/// Does one graph entry carry the tag?
pub(crate) fn node_carries_tag(entry: &Value, tag: &str) -> bool {
    entry
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().filter_map(Value::as_str).any(|t| t == tag))
}

/// The graph entry bound to this PR: the node whose `pr_number` it is, else
/// the node that lists it in `additional_prs`, as the later half of a split
/// PR does. `None` on an unreadable graph or no bound node: callers above
/// treat absent as "not bound", which for every gate here must hold rather
/// than release.
pub(crate) fn pr_bound_entry(cwd: &Path, pr: u64) -> Option<Value> {
    let graph_path = crate::org_board::scope::graph_json_path(cwd);
    // The version is read before the rows, so a write between the two leaves
    // an old key and the next call reads again.
    let version = crate::backlog::api_version(&graph_path).ok();
    let Some(version) = version.filter(|version| *version > 0) else {
        return read_pr_bound_entry(cwd, &graph_path, pr);
    };
    let key = (graph_path, version, cwd.to_path_buf(), pr);
    let known = || BOUND_ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, entry)) = known()
        .iter()
        .find(|(held, at, _)| *held == key && at.elapsed() < BOUND_ENTRY_REUSE)
    {
        return Some(entry.clone());
    }
    // No node can also mean a read that failed, so it is not remembered.
    let entry = read_pr_bound_entry(cwd, &key.0, pr)?;
    let mut known = known();
    known.retain(|(held, at, _)| *held != key && at.elapsed() < BOUND_ENTRY_REUSE);
    if known.len() >= BOUND_ENTRY_CAP {
        known.clear();
    }
    known.push((key, std::time::Instant::now(), entry.clone()));
    Some(entry)
}

/// One pass over a PR asks for its node from five places. The graph version
/// is in the key. The bound keeps the origin and the aliases current.
const BOUND_ENTRY_REUSE: std::time::Duration = std::time::Duration::from_secs(5);
const BOUND_ENTRY_CAP: usize = 16;

type BoundEntryKey = (PathBuf, i64, PathBuf, u64);
static BOUND_ENTRIES: std::sync::Mutex<Vec<(BoundEntryKey, std::time::Instant, Value)>> =
    std::sync::Mutex::new(Vec::new());

fn read_pr_bound_entry(cwd: &Path, graph_path: &Path, pr: u64) -> Option<Value> {
    let rows = pr_bound_rows(graph_path, pr)?;
    let here = crate::pr_list::origin_slug(cwd, None).ok();
    // A node filed under the repo's former name carries old-name refs; seed
    // the alias map (one bounded probe per unknown old slug, cached) before
    // the bind read, or the gate refuses a PR it should bind.
    let ref_slugs = rows
        .iter()
        .flat_map(crate::merge_gates::pr_refs_of)
        .filter_map(|r| crate::backlog::pr_link::repo_slug_from_url(r.url.as_deref()));
    let aliases =
        crate::backlog::pr_link::aliases_with_probe(Some(cwd), here.as_deref(), ref_slugs);
    let at = pr_bound_index(&rows, pr, here.as_deref(), &aliases)?;
    rows.into_iter().nth(at)
}

/// The graph rows the bind rank reads: the typed PR carriers and the
/// raw-carried candidate ids, materialized through the defaulted read that
/// owns the id universe. `None` when any leg errors, the same answer the
/// whole-graph read gave an unreadable graph.
fn pr_bound_rows(graph_path: &Path, pr: u64) -> Option<Vec<Value>> {
    let mut ids = crate::backlog::read_pr_entry_ids(graph_path, pr as i64).ok()?;
    ids.extend(crate::graph_store::read_pr_bound_candidate_ids(graph_path, pr).ok()?);
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Some(Vec::new());
    }
    crate::graph_store::read_rows_where(
        graph_path,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .ok()
}

/// The pure half of [`pr_bound_entry`]. PR numbers collide across
/// repositories, and `additional_prs` may name any of them, so a ref whose
/// URL names a repository other than `here` belongs to that repository.
/// Within a rank a located ref (a URL that names a repo) outranks a bare
/// number, and several bare rows refuse: after a name-consuming cutover the
/// new repo reuses old numbers, and a url-less row bound by number alone
/// would steal the new PR's bind. A lone bare row keeps the legacy number
/// bind.
pub(crate) fn pr_bound_index(
    entries: &[Value],
    pr: u64,
    here: Option<&str>,
    aliases: &BTreeMap<String, String>,
) -> Option<usize> {
    let located = |url: Option<&str>| crate::backlog::pr_link::repo_slug_from_url(url).is_some();
    let ours = |url: Option<&str>| match (here, crate::backlog::pr_link::repo_slug_from_url(url)) {
        (Some(here), Some(theirs)) => {
            crate::backlog::pr_link::same_repo_slug(&theirs, here, aliases)
        }
        _ => true,
    };
    // One rank: the first located ref of ours wins, else the single bare
    // number, else (nothing | a bare tie). The bool says which: a bare tie
    // refuses the whole bind, it never falls through to the next rank.
    let rank = |primary: bool| -> (Option<usize>, bool) {
        let mut hit: Option<usize> = None;
        let mut exact: Option<usize> = None;
        let mut bare: Vec<usize> = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            for r in crate::merge_gates::pr_refs_of(e) {
                if r.number != pr || r.primary != primary {
                    continue;
                }
                if located(r.url.as_deref()) {
                    if ours(r.url.as_deref()) {
                        hit.get_or_insert(i);
                        if crate::backlog::pr_link::repo_slug_from_url(r.url.as_deref())
                            .as_deref()
                            .zip(here)
                            .is_some_and(|(repo, here)| repo.eq_ignore_ascii_case(here))
                        {
                            exact.get_or_insert(i);
                        }
                    }
                } else {
                    bare.push(i);
                }
            }
        }
        if hit.is_some() {
            return (exact.or(hit), false);
        }
        match bare.as_slice() {
            [] => (None, false),
            [only] => (Some(*only), false),
            _ => (None, true),
        }
    };
    let (hit, ambiguous) = rank(true);
    if hit.is_some() || ambiguous {
        return hit;
    }
    let (hit, ambiguous) = rank(false);
    if ambiguous {
        return None;
    }
    hit
}

/// The main-repair exemption probe over the live graph: `None` when this
/// PR's node carries the [`MAIN_REPAIR_TAG`], else the repair-lane sentence.
/// The slice already carries tags and status on every row, so one read
/// answers both the bound-node exemption and the lane sentence.
fn main_repair_hold_probe(cwd: &Path, facts: &PrFacts) -> Option<String> {
    let graph_path = crate::org_board::scope::graph_json_path(cwd);
    let Some(entries) = node_binding_entries(&graph_path, cwd, facts) else {
        return Some(format!(
            "the graph is unreadable; tag the repair node: \
             fno backlog update <node> tags+={MAIN_REPAIR_TAG}"
        ));
    };
    main_repair_hold_from_entries(cwd, &entries, facts)
}

/// The pure half of [`main_repair_hold_probe`], over already-read entries.
/// The PR's node is found by the same binding keys the node-binding gate
/// trusts; any one of them carrying the tag exempts the PR.
fn main_repair_hold_from_entries(cwd: &Path, entries: &[Value], facts: &PrFacts) -> Option<String> {
    let keys = pr_binding_keys(
        facts.number as i64,
        &facts.head_ref,
        Some(&facts.url),
        facts.body.as_deref(),
        entries,
    );
    let entry_of = |nid: &str| entries.iter().find(|e| RowFacts::id_of(e) == Some(nid));
    let bound: Vec<&Value> = keys
        .branch
        .iter()
        .chain(&keys.backrefs)
        .chain(&keys.trailer)
        .filter_map(|nid| entry_of(nid))
        .collect();
    if bound.iter().any(|e| node_carries_tag(e, MAIN_REPAIR_TAG)) {
        return None;
    }
    // The lane is named within the PR's own project: another project's
    // main-repair tag declares that project's main, never this one.
    let root = canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let entry_refs: Vec<&Value> = entries.iter().collect();
    let project = detect_project(&entry_refs, &root.to_string_lossy()).or_else(|| {
        bound
            .iter()
            .find_map(|e| e.get("project").and_then(Value::as_str).map(str::to_string))
    });
    let lanes: Vec<&str> = entries
        .iter()
        .filter(|e| node_carries_tag(e, MAIN_REPAIR_TAG))
        .filter(|e| match project.as_deref() {
            Some(p) => e.get("project").and_then(Value::as_str) == Some(p),
            None => false,
        })
        // A done node cannot be the repair lane: its repair landed, so a
        // pointer that still names one is stale; the sentence names a live
        // node or none.
        .filter(|e| {
            !matches!(
                e.get("status").and_then(Value::as_str),
                Some("done" | "superseded" | "deferred")
            )
        })
        .filter_map(|e| RowFacts::id_of(e))
        .collect();
    Some(if lanes.is_empty() {
        format!(
            "no node is declared the repair lane; tag the repair node: \
             fno backlog update <node> tags+={MAIN_REPAIR_TAG}"
        )
    } else {
        format!("the declared repair lane is {}", lanes.join(", "))
    })
}

/// The node-binding gate over the live graph. The scope is the canonical repo
/// root: a repo whose graph names no node under it (a stock install that
/// never used the backlog, an external-tracker project) has nothing to bind
/// to and merges as before.
fn node_binding_probe(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    let root = canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let graph_path = crate::org_board::scope::graph_json_path(cwd);
    match node_binding_entries(&graph_path, cwd, facts) {
        None => {
            ProbeOutcome::Inconclusive("graph unreadable; refusing to assume bound".to_string())
        }
        Some(entries) => node_binding_from_entries(&root, &entries, facts),
    }
}

/// The graph slice the binding decision reads, without materializing every
/// node body: the light (id, cwd, project, tags, status) projection the
/// project detection and the tag reads walk, the nodes whose pull_requests
/// rows name this PR (the SQL-narrowed read the grant ops share), and the
/// exact-id rows the head ref and the closure line name. tags and status
/// ride on the projection because callers look rows up by id with a
/// first-match find: the row they land on must answer the tag and done
/// questions, or a tagged node reads as a tag-less twin of itself. The
/// union answers every question the full read answered for this PR; the
/// rest of the store never enters the decision.
fn node_binding_entries(graph_path: &Path, cwd: &Path, facts: &PrFacts) -> Option<Vec<Value>> {
    let mut entries = node_projection(graph_path).ok()?.as_ref().clone();
    let mut carriers = bound_node_rows(graph_path, cwd, facts)?;
    entries.append(&mut carriers);
    Some(entries)
}

/// Exact callers get the store's current rows; advisory callers can get rows
/// of a bounded age.
pub(crate) fn node_projection(
    graph_path: &Path,
) -> Result<std::sync::Arc<Vec<Value>>, crate::graph_store::StoreError> {
    crate::gc_sweep::graph_snapshot::binding_rows(graph_path).map_err(|error| {
        crate::graph_store::StoreError::Unreadable(
            graph_path.display().to_string(),
            error.to_string(),
        )
    })
}

/// Full rows of every node the PR binds to: the nodes whose pull_requests
/// rows name it, plus the exact ids its head ref and closure line name.
fn bound_node_rows(graph_path: &Path, cwd: &Path, facts: &PrFacts) -> Option<Vec<Value>> {
    let carriers = crate::backlog::read_pr_entries(graph_path, Some(facts.number as i64)).ok()?;
    let here = crate::backlog::pr_link::repo_slug_from_url(Some(&facts.url));
    let aliases = crate::backlog::pr_link::repo_alias_map(Some(cwd));
    let root = canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let project = node_projection(graph_path).ok().and_then(|entries| {
        let refs: Vec<&Value> = entries.iter().collect();
        detect_project(&refs, &root.to_string_lossy())
    });
    let mut carriers = carriers_in_repo(
        carriers,
        facts.number,
        here.as_deref(),
        &aliases,
        project.as_deref(),
    );
    let mut named = crate::backlog::node_branch::node_ids(&facts.head_ref);
    if let Some(body) = facts.body.as_deref() {
        named.extend(crate::org_board::pr_closure::parse(body));
    }
    named.retain(|id| {
        !carriers
            .iter()
            .any(|row| RowFacts::id_of(row) == Some(id.as_str()))
    });
    named.sort();
    named.dedup();
    if !named.is_empty() {
        let mut rows = crate::graph_store::read_rows_where(
            graph_path,
            &crate::backlog::RowQuery {
                filter: crate::backlog::api::NodeFilter {
                    id_in: Some(named.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .ok()?;
        // id_in matches slugs too; the keys name ids only, so a slug
        // collision must not pass the existence check.
        rows.retain(|row| {
            named
                .iter()
                .any(|id| RowFacts::id_of(row) == Some(id.as_str()))
        });
        carriers.append(&mut rows);
    }
    Some(carriers)
}

/// The PR-number carrier rows [`read_pr_entries`] found that actually
/// belong to this PR's repository. PR numbers collide across the repos
/// this graph spans (the specimen: one repo's PR read `blocked_by` because
/// another repo's PR, its docs pair on a different node, carried the same
/// number), so a plain number match is a superset, never a bind. A
/// located ref (its url names a repository) keeps only when it names this
/// one, renames included, OR when this PR's own url did not resolve to a
/// slug (an unreadable own url must not drop a real blocker). A bare ref
/// (no url) keeps only inside its own project: a graph that names no
/// project for this root scopes nothing, so every bare row stays a
/// candidate.
fn carriers_in_repo(
    carriers: Vec<Value>,
    pr_number: u64,
    here: Option<&str>,
    aliases: &BTreeMap<String, String>,
    project: Option<&str>,
) -> Vec<Value> {
    carriers
        .into_iter()
        .filter(|row| {
            crate::merge_gates::pr_refs_of(row).iter().any(|r| {
                r.number == pr_number
                    && match crate::backlog::pr_link::repo_slug_from_url(r.url.as_deref()) {
                        // A readable carrier URL that matches `here` is kept outright.
                        // When OUR OWN url did not resolve to a slug, we cannot rule
                        // the carrier out either: keep the row rather than silently
                        // drop a real blocker because our own repo is unreadable.
                        Some(theirs) => match here {
                            Some(here) => {
                                crate::backlog::pr_link::same_repo_slug(&theirs, here, aliases)
                            }
                            None => true,
                        },
                        None => crate::backlog_ready::row_matches_project(row, project),
                    }
            })
        })
        .collect()
}

/// A PR whose bound node waits on an open `blocked_by` node does not merge.
/// The edge is the whole hold: no decision row, no question. It lifts when
/// the blocker closes, so the verdict is `Held`, never `Refused`.
fn blocked_by_probe(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    let graph_path = crate::org_board::scope::graph_json_path(cwd);
    let Some(bound) = bound_node_rows(&graph_path, cwd, facts) else {
        return ProbeOutcome::Inconclusive(
            "blocked_by: graph unreadable; refusing to assume unblocked".to_string(),
        );
    };
    let mut waits: Vec<(String, String)> = Vec::new();
    for row in &bound {
        let Some(facts_row) = RowFacts::of(row) else {
            continue;
        };
        let Some(owner) = facts_row.id().as_str() else {
            continue;
        };
        for blocker in facts_row.blocked_by().str_items() {
            waits.push((owner.to_string(), blocker.to_string()));
        }
    }
    if waits.is_empty() {
        return ProbeOutcome::Clear;
    }
    let ids: Vec<String> = waits.iter().map(|(_, b)| b.clone()).collect();
    let Ok(rows) = crate::graph_store::read_rows_where(
        &graph_path,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            ..Default::default()
        },
    ) else {
        return ProbeOutcome::Inconclusive(
            "blocked_by: graph unreadable; refusing to assume unblocked".to_string(),
        );
    };
    blocked_by_verdict(facts.number, &waits, &rows)
}

/// The pure half of [`blocked_by_probe`]. A blocker the graph no longer
/// holds reads closed: nothing is left to wait for.
fn blocked_by_verdict(pr: u64, waits: &[(String, String)], rows: &[Value]) -> ProbeOutcome {
    let open: Vec<String> = waits
        .iter()
        .filter(|(_, blocker)| {
            rows.iter().any(|row| {
                RowFacts::id_of(row) == Some(blocker.as_str())
                    && crate::backlog_ready::node_is_open(row)
            })
        })
        .map(|(owner, blocker)| format!("{owner} waits on {blocker}"))
        .collect();
    if open.is_empty() {
        return ProbeOutcome::Clear;
    }
    ProbeOutcome::Refused(format!(
        "blocked_by: PR {pr} waits on an open node ({}); it merges once the blocker closes",
        open.join(", ")
    ))
}

/// The binding decision over already-read graph entries: the pure half of
/// [`node_binding_probe`], so a unit test needs no filesystem. The three
/// keys are the board classifier's own (`org_board::prs::pr_binding_keys`).
fn node_binding_from_entries(root: &Path, entries: &[Value], facts: &PrFacts) -> ProbeOutcome {
    let entry_refs: Vec<&Value> = entries.iter().collect();
    if detect_project(&entry_refs, &root.to_string_lossy()).is_none() {
        return ProbeOutcome::Clear;
    }
    let Some(body) = facts.body.as_deref() else {
        return ProbeOutcome::Inconclusive(
            "PR body was not in the fetch (deployed fno predates the body field; \
             fno update); refusing to assume bound"
                .to_string(),
        );
    };
    let keys = pr_binding_keys(
        facts.number as i64,
        &facts.head_ref,
        Some(&facts.url),
        Some(body),
        entries,
    );
    if let Some(detail) = keys.unbound_detail() {
        if facts.url.is_empty() {
            // The backref key scopes by url; with none it was unevaluable,
            // not empty, so the answer is Unknown rather than a refusal.
            return ProbeOutcome::Inconclusive(
                "PR carried no comparable url, so the graph back-pointer key \
                 could not be scoped; refusing to assume unbound"
                    .to_string(),
            );
        }
        return ProbeOutcome::Refused(format!(
            "PR {n} is unbound: {detail}. A merge the graph cannot see is refused. \
             Bind it: pick or file the node (fno backlog idea \"...\"), run \
             fno do pr closure-trailer <id> [--extra <id> ...], append the \
             printed ONE line to the PR \
             body, then retry. A revert or hotfix binds the same way; no flag \
             bypasses this gate.",
            n = facts.number
        ));
    }
    if let Some(detail) = retarget_binding_refusal(&keys, body, facts.number as i64, &facts.url) {
        return ProbeOutcome::Refused(detail);
    }
    ProbeOutcome::Clear
}

/// Parse the status read's own pull projection into [`PrFacts`]: the same
/// facts the `fno do pr info` spawn answers, from the payload the read
/// already fetched. A projection older than the `url`/`body` fields is NOT a
/// fact - the caller falls back to the spawn rather than walking with an
/// unevaluable backref key or a dead-instrument head.
pub fn facts_from_pulls(pulls: &Value, fallback_pr: Option<u64>) -> Result<PrFacts, String> {
    let number = pulls
        .get("number")
        .and_then(Value::as_u64)
        .or(fallback_pr)
        .ok_or_else(|| "the pull payload carried no PR number".to_string())?;
    let head_sha = pulls
        .get("headRefOid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if head_sha.is_empty() {
        return Err(format!(
            "the pull payload carried no head sha for PR {number}"
        ));
    }
    let url = pulls
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let body = pulls.get("body").and_then(Value::as_str);
    if url.is_empty() || body.is_none() {
        return Err("the pull payload predates the url/body fields".to_string());
    }
    Ok(PrFacts {
        number,
        head_sha,
        head_ref: pulls
            .get("headRefName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        base_ref: pulls
            .get("baseRefName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        url,
        body: Some(body.unwrap_or("").to_string()),
        state: pulls
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("OPEN")
            .to_string(),
        armed: pulls
            .get("auto_merge")
            .map(|v| !v.is_null())
            .unwrap_or(false),
        comments: pulls.pointer("/comments").and_then(Value::as_u64),
    })
}

/// The same facts from GitHub's own `pulls/{n}` payload. A null body there is
/// an empty body; a payload with no body key is no such payload.
pub(crate) fn facts_from_rest(pulls: &Value) -> Option<PrFacts> {
    let at = |path: &str| pulls.pointer(path).cloned().unwrap_or(Value::Null);
    let body = match pulls.pointer("/body") {
        Some(Value::Null) => Value::String(String::new()),
        Some(body) => body.clone(),
        None => Value::Null,
    };
    facts_from_pulls(
        &serde_json::json!({
            "number": at("/number"),
            "headRefOid": at("/head/sha"),
            "headRefName": at("/head/ref"),
            "baseRefName": at("/base/ref"),
            "html_url": at("/html_url"),
            "body": body,
            "auto_merge": at("/auto_merge"),
            "comments": at("/comments"),
            "state": crate::pr_status::cache::pr_state_word(pulls),
        }),
        None,
    )
    .ok()
}

/// Parse `fno do pr info`. An error field, a missing number, or a missing head
/// sha is a dead instrument, never a PR with no head.
pub fn parse_pr_facts(payload: &Value) -> Result<PrFacts, String> {
    if let Some(error) = payload.get("error").and_then(Value::as_str) {
        return Err(error.to_string());
    }
    let number = payload
        .get("pr")
        .and_then(Value::as_u64)
        .ok_or_else(|| "fno do pr info carried no PR number".to_string())?;
    let head_sha = payload
        .get("head_sha")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if head_sha.is_empty() {
        return Err(format!(
            "fno do pr info carried no head sha for PR {number}"
        ));
    }
    Ok(PrFacts {
        number,
        head_sha,
        head_ref: payload
            .get("head_ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        base_ref: payload
            .get("base_ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        url: payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        // The body rides this same payload. `None` means the key was absent:
        // an out-of-date deployed `fno`, not a bodyless PR.
        body: payload
            .get("body")
            .map(|v| v.as_str().unwrap_or("").to_string()),
        state: payload
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("OPEN")
            .to_string(),
        // The armed flag rides this same payload. A second `gh pr view` probe
        // could answer about a head this one never saw.
        armed: payload
            .get("auto_merge")
            .map(|v| !v.is_null())
            .unwrap_or(false),
        comments: payload.pointer("/comments").and_then(Value::as_u64),
    })
}

/// A moved command spelling prints one teaching line to stderr. It is not a refusal
/// reason: kept, it would lead the operator message with noise and permanently
/// mask the empty-output fallback below.
pub fn classify_hold_probe(success: bool, stdout: &[u8], stderr: &[u8]) -> ProbeOutcome {
    if success {
        return ProbeOutcome::Clear;
    }
    let stripped: String = String::from_utf8_lossy(stderr)
        .lines()
        .filter(|line| !(line.starts_with("fno ") && line.contains(" is now fno ")))
        .collect::<Vec<&str>>()
        .join("\n");
    let detail = if stripped.trim().is_empty() {
        stdout
    } else {
        stripped.as_bytes()
    };
    let message = String::from_utf8_lossy(detail).trim().to_string();
    ProbeOutcome::Refused(if message.is_empty() {
        "dispatch hold state unreadable; refusing to assume unheld".to_string()
    } else {
        message
    })
}

/// Did the CI at this head test a tree close enough to the merge? A head that
/// holds the base tip clears. A behind head clears when its merge into the
/// base has no conflicts (`merge_clean`), or when the newer base commits touch
/// no file the PR changes (`overlap` is `Some(&[])`). A shared file refuses.
/// An unreadable file set (`None`) is inconclusive: the caller retries later.
pub fn ci_base_verdict(
    behind_by: u64,
    merge_clean: bool,
    overlap: Option<&[String]>,
) -> ProbeOutcome {
    match (behind_by, overlap) {
        (0, _) | (_, Some([])) => ProbeOutcome::Clear,
        _ if merge_clean => ProbeOutcome::Clear,
        (_, Some(shared)) => ProbeOutcome::Refused(format!(
            "ci_base_stale: PR is {behind_by} behind its base and the newer commits touch files it changes ({})",
            shared.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
        )),
        (_, None) => ProbeOutcome::Inconclusive(format!(
            "ci_base_unreadable: PR is {behind_by} behind its base and the file overlap is unreadable"
        )),
    }
}

// ---------------------------------------------------------------------------
// The `authorized-merge` command: one JSON payload in, one receipt out.
// ---------------------------------------------------------------------------

pub fn run_authorized_merge(args: &[String]) -> i32 {
    // The operand argv door (`authorized-merge merge <pr> [flags]`): the
    // client passes post-command args, so a door word in the lead position is
    // the native-flow form, never a payload path.
    if matches!(
        args.first().map(String::as_str),
        Some("merge") | Some("merge-result-check") | Some("hold-check")
    ) {
        return crate::merge_command::run_operand(args);
    }
    let (code, stdout, stderr) = run_authorized_merge_capture(args);
    if !stdout.is_empty() {
        print!("{stdout}");
    }
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    code
}

/// The merges hold, read the way the spawn gate reads its breaker: a stop
/// holding merges (or an unreadable record, fail closed) refuses the merge
/// primitive with the breaker generation and reason. `None` admits.
fn merges_breaker_refusal() -> Option<(i32, String)> {
    match crate::fleet_incident::verdict_for("merges") {
        crate::fleet_incident::Verdict::Clear(_) => None,
        crate::fleet_incident::Verdict::Stopped(r) => Some((
            crate::spawn_gate::EXIT_FLEET_STOP,
            format!(
                "refused: fleet incident stop holds merges (generation {}, reason: {}); \
                 reopen with `fno agent audit incident clear --reason <text>`\n",
                r.generation, r.reason
            ),
        )),
        crate::fleet_incident::Verdict::Unavailable(d) => Some((
            crate::spawn_gate::EXIT_FLEET_STOP_UNAVAILABLE,
            format!(
                "refused: fleet incident state is unreadable ({d}); the merge primitive fails closed\n"
            ),
        )),
    }
}

/// Test-friendly variant: returns (exit_code, stdout, stderr) without printing.
pub fn run_authorized_merge_capture(args: &[String]) -> (i32, String, String) {
    let payload: Value = match read_payload(args) {
        Ok(value) => value,
        Err(message) => return (2, String::new(), message),
    };
    // The check-stage door: `{"op": "hold-check", "pr": ..., "cwd": ...}`
    // answers the plan-hold read in process, the transport the status
    // cache-key op and the seams probe ride instead of spawning the Python
    // leaf.
    if payload.get("op").and_then(Value::as_str) == Some("hold-check") {
        return match crate::merge_command::run_op("hold-check", &payload) {
            Ok(answer) => (0, format!("{answer}\n"), String::new()),
            Err(message) => (3, String::new(), message),
        };
    }
    // The hold ops are merge-authority writes and reads riding this command's
    // payload, not a new top-level root: `{"op": "hold-set"|"hold-verdict"|...,
    // ...}` answers with one receipt instead of a merge verdict.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("hold-"))
    {
        let out = crate::merge_hold::run(
            payload.get("op").and_then(Value::as_str).unwrap_or(""),
            &payload,
        );
        return (0, out, String::new());
    }
    // The freeze ops are the merge freeze's transport, riding the same payload
    // the hold ops use: `{"op": "freeze-set"|"freeze-clear"|"freeze-check",
    // ...}` writes and reads the freeze record. The gate reads the freeze as
    // a probe in `decide_observed`.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("freeze-"))
    {
        let out = crate::merge_freeze::run(
            payload.get("op").and_then(Value::as_str).unwrap_or(""),
            &payload,
        );
        return (0, out, String::new());
    }
    // The release ops write and read the release record (`release_record.rs`):
    // `{"op": "release-pin"|"release-join"|"release-show", ...}`. A pin also
    // moves a live freeze's sha.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("release-"))
    {
        let out = crate::release_record::run(
            payload.get("op").and_then(Value::as_str).unwrap_or(""),
            &payload,
        );
        return (0, out, String::new());
    }
    // The grant ops are the durable-grant reader riding this command's payload,
    // the same transport the hold ops use: `{"op": "grant-verdict", ...}`
    // answers one PR, `{"op": "grant-queue", ...}` answers the merge queue.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("grant-"))
    {
        let out = crate::merge_grant::run_op(
            payload.get("op").and_then(Value::as_str).unwrap_or(""),
            &payload,
        );
        return (0, out, String::new());
    }
    // The queue-merge finisher's cleanup write (pr port 7): the deleted
    // `_merge._post_merge_remote_delete` helper's native owner. Warn-only,
    // gated on `auto_merge.delete_branch_on_merge` exactly as the verify
    // flow's cleanup leg is.
    if payload.get("op").and_then(Value::as_str) == Some("merge-remote-delete") {
        let out = crate::pr_verify::remote_delete_cleanup_op(&payload);
        return (0, out, String::new());
    }
    // The effect ops are the effect-classification door the ported Python
    // approvals callers route through, the same transport the grant ops use:
    // `{"op": "effect-classify"|"effect-submit"|"effect-verdict", ...}`.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("effect-"))
    {
        let out = crate::effect_gate::run_op(
            payload.get("op").and_then(Value::as_str).unwrap_or(""),
            &payload,
        );
        return (0, out, String::new());
    }
    // The status ops are the pr-status fact readers riding this command's
    // payload, the same transport the hold and grant ops use:
    // `{"op": "status-merge-blocker"|"status-failure-cause", ...}`.
    if payload
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| op.starts_with("status-"))
    {
        let op = payload.get("op").and_then(Value::as_str).unwrap_or("");
        // The command-shaped door ops answer with the command's own streams and
        // exit; the fact ops keep their JSON-receipt contract.
        if matches!(
            op,
            "status-read" | "status-wait" | "status-logs" | "status-ci"
        ) {
            return crate::pr_status::cache::run_door(op, &payload);
        }
        let out = crate::pr_status_facts::run_op(op, &payload);
        return (0, out, String::new());
    }
    // The merge operand's dispatch lane: the pr-watch queue and the Python
    // thin forwarder send `{"op": "merge", "argv": [...], "authority": ...}`
    // and get the flow receipt plus `exit` back. A refused op answers exit 3,
    // the owner-unreachable shape the flow itself treats as unavailable.
    if payload.get("op").and_then(Value::as_str) == Some("merge") {
        return match crate::merge_command::run_op("merge", &payload) {
            Ok(answer) => (0, format!("{answer}\n"), String::new()),
            Err(message) => (3, String::new(), message),
        };
    }
    let request = match parse_request(&payload) {
        Ok(request) => request,
        Err(message) => return (2, String::new(), format!("authorized-merge: {message}\n")),
    };
    #[derive(serde::Deserialize, Default)]
    struct JudgmentOp {
        op: Option<String>,
        facts: Option<PrFacts>,
        warnings: Option<Vec<Warning>>,
    }
    let judgment_op: JudgmentOp = crate::lenient_de::parse(&payload);
    if judgment_op.op.as_deref() == Some("merge-preflight") {
        let mut warnings = Vec::new();
        let result = decide_with_warnings(
            &RealProbes,
            &request,
            &mut None,
            &mut warnings,
            JudgmentPolicy::Defer,
        );
        let receipt = match result {
            Ok(authorized) => json!({
                "outcome": if authorized.warnings.iter().any(|w| w.code == "architect_not_run") { "judgment_needed" } else { "authorized" },
                "detail": "no stored judgment at this head; run the merge again if the head changed",
                "facts": authorized.facts,
                "warnings": authorized.warnings,
                "observed_head": authorized.head,
            }),
            Err(outcome) => {
                if !outcome.keeps_slot() {
                    release_self_slot_on_err(&RealProbes, &request);
                }
                outcome.with_warnings(warnings).to_json()
            }
        };
        return (0, format!("{receipt}\n"), String::new());
    }
    if judgment_op.op.as_deref() == Some("merge-judgment") {
        let Some(facts) = judgment_op.facts else {
            return (2, String::new(), "merge-judgment: missing facts".into());
        };
        let live = RealProbes.pr_facts(&request.cwd, Some(facts.number));
        if !matches!(live, Ok(ref current) if current.head_sha == facts.head_sha && current.state == "OPEN")
        {
            return (
                2,
                String::new(),
                "merge-judgment: PR head or state changed".into(),
            );
        }
        let warnings: Vec<Warning> = judgment_op
            .warnings
            .unwrap_or_default()
            .into_iter()
            .filter(|warning| warning.code != "architect_not_run")
            .collect();
        let blocker = RealProbes.architect_evidence(&request.cwd, &facts, true, &warnings);
        let receipt = match blocker {
            Some(blocker) if crate::merge_architect::holds(&blocker) => {
                json!({"outcome": "held", "detail": blocker.detail})
            }
            _ => json!({"outcome": "judged"}),
        };
        return (0, format!("{receipt}\n"), String::new());
    }
    // The merges hold: the one merge primitive refuses like the spawn gate
    // does, naming the breaker generation and reason, before any probe or
    // queue work. Reads stay reads: preview and decide-only asks answer
    // normally, and the quota ops above never touch the breaker.
    if !request.decide_only && matches!(request.effect, Effect::Merge | Effect::Arm) {
        if let Some((code, message)) = merges_breaker_refusal() {
            return (code, String::new(), message);
        }
    }
    // A preview ask answers with the structured receipt: `ready` is the
    // receipt's `blockers` being empty, so the command prints the list itself
    // instead of the joined-prose Outcome form the effect arms render.
    if request.effect == Effect::Preview {
        let receipt = preview_receipt(&request);
        return (0, format!("{}\n", receipt), String::new());
    }
    // The receipt is the verdict, so the exit code answers only whether the command
    // RAN: 0 with a receipt on stdout, 2 when the payload was unusable. A code
    // that also encoded refusal would make a held merge indistinguishable from a
    // binary that could not start, and the caller reads the receipt either way.
    let mut observed_head = None;
    let outcome = run_observed(&RealProbes, &request, &mut observed_head);
    let mut receipt = outcome.to_json();
    receipt["observed_head"] = json!(observed_head);
    let notes = outcome
        .warnings()
        .iter()
        .map(Warning::note)
        .collect::<Vec<_>>()
        .join("\n");
    (0, format!("{receipt}\n"), notes)
}

pub(crate) mod head_probe;
mod preview_receipt;
pub mod step_timer;

pub(crate) use preview_receipt::{
    parse_request, preview_receipt, preview_receipt_payload, read_payload, warm_walk,
};

/// The in-process review-activity read the merge gate makes: one shared
/// `pr_status::reviews::review_activity` answer serves the merge probe and
/// the command door (d-e11b2b3e: twins retire first). The gh read failure and
/// the unreadable-activity case both read Inconclusive - the exit-4 shape
/// the Python command carried, which blocks rather than guesses.
pub(crate) fn in_process_review_hold(cwd: &Path, pr_json: &Value) -> ProbeOutcome {
    let branch = pr_json
        .get("headRefName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let head = pr_json
        .get("headRefOid")
        .and_then(Value::as_str)
        .unwrap_or("");
    if branch.is_empty() || head.is_empty() {
        return ProbeOutcome::Inconclusive(
            "review-activity-unreadable (the PR read carried no head ref); \
refusing to assume no review is running"
                .to_string(),
        );
    }
    let activity = crate::pr_status::reviews::review_activity(cwd, branch, head);
    if activity
        .get("blocker")
        .and_then(Value::as_str)
        .is_some_and(|b| !b.is_empty())
    {
        let blocker = activity
            .get("blocker")
            .and_then(Value::as_str)
            .unwrap_or("");
        let detail = activity.get("detail").and_then(Value::as_str).unwrap_or("");
        ProbeOutcome::Refused(format!("{blocker}: {detail}"))
    } else {
        ProbeOutcome::Clear
    }
}

#[cfg(test)]
mod tests;
