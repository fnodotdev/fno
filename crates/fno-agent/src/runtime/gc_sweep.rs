//! The retirement sweep : one pass, stop then drop.
//!
//! The pure row policy is `gc::gc_decide`; the pure tree policy is
//! `gc::tree_action`; this module owns their I/O.
//!
//! The settle (`settle_stale_do_rows`) writes the graph before the row pass:
//! an open do row on a done node with no open additional PR has nothing left
//! to re-open - the node read merged, or it never recorded a PR at all (a
//! measurement or report node ships no PR, so there is no merge to wait
//! for) - so the sweep fills `ended_at` and KEEPS the row - the session
//! provenance (phase, harness, session id, started_at) survives, stamped
//! `ended_by: "reap-sweep"` because the sweep infers the end instant rather
//! than observing it. A row the settle cannot fill on a node still in
//! flight keeps under `open do row`. That stranded population
//! (an open do row is what holds its node out of this settle's own gate) has
//! its own lane: `fno backlog maintain` detects it in Python, where the
//! transcript resolver lives, and reaps a row only after the prover proves
//! the session gone. Widen THIS gate past a done node never; extend that
//! lane instead.
//!
//! Retirement removes the session from its harness's ACTIVE surface only
//! (the agent list, the session index); the native history is never deleted,
//! and neither is a branch. The node's `sessions[]` row and the transcript
//! survive the retirement, so `fno agent session resume` still opens the session
//! afterwards.

use crate::backlog::row_facts::{RowFacts, SessionFacts};
use crate::harness::Harness;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

pub(crate) use crate::additional_prs::{PrStamp, PrState};
use crate::events::EventEmitter;
#[path = "graph_snapshot.rs"]
pub(crate) mod graph_snapshot;
use crate::gc::{
    gc_decide, retire_rule, row_handle, row_label, tree_action, GcAction, GcRow, KeepReason,
    TreeAction,
};
use crate::graph_store::{self, WorkState};
use crate::node_route;
use crate::paths::AgentsHome;
use crate::planning_lane::plan_file_exists;

use crate::receipt::{
    build_reap_receipt, expire_receipt_details, write_reap_receipt, EffectRecord, ReapReceipt,
};
use crate::state;

pub(crate) use crate::gc_inventory::HarnessStoreIndex;

/// Outcome of one retirement pass, for the `fno agent registry reap` report and
/// tests. Every row the pass judged lands in exactly one bucket, zero
/// counts included - a pass that names nothing is indistinguishable from a
/// pass that never ran.
#[derive(Debug, Default, PartialEq)]
pub struct GcSummary {
    /// `(row id, basis)` for every row retired: "every named node done: N1".
    pub retired: Vec<(String, String)>,
    /// `(row id, worktree path)` for every tree pruned (clean and merged;
    /// the branch survives).
    pub pruned: Vec<(String, String)>,
    /// `(row id, reason)`: the sweep asked `prune_tree` to remove a
    /// clean-and-merged tree and the attempt did not confirm removal - the
    /// gate refused, the probe could not answer, or `git worktree remove`
    /// itself failed. A row here never also appears in `pruned` - the
    /// callback's own answer decides the bucket, not the order that asked.
    pub prune_failed: Vec<(String, String)>,
    /// `(row id, holder)`: a retiring row's cwd is still occupied by
    /// `holder`, a live registry row not retiring this pass - the tree
    /// survives and the prune never runs.
    pub kept_shared_tree: Vec<(String, String)>,
    /// `(row id, descendant)`: a live CHILD registry row names this row's
    /// session in its own `spawned_by_session` - the parent is held,
    /// unretired, until that child is gone. A CHILD is a join worker
    /// (`jn-t-`, legacy `j-`) or a row a teamed session spawned; a handoff
    /// (a blueprint's target, an advance dispatch) never holds its spawner.
    /// A parent whose own harness reports a terminal state is not held: the
    /// lineage guard exists to keep a running parent's surface alive for
    /// its children, and a terminal parent has none.
    pub kept_live_descendants: Vec<(String, String)>,
    pub kept_teamed: Vec<String>,
    /// `(id, age_s)`: the transcript was written inside the grace window.
    pub kept_active: Vec<(String, i64)>,
    /// `(id, detail)`: a typed user turn inside the attended window - the
    /// user is talking to this session right now, so the idle clock that
    /// decides retirement cannot have run out.
    pub kept_attended: Vec<(String, String)>,
    /// `(id, reason)`: the catch-all keep line. No judged row may render
    /// nowhere: a row whose reason reaches the bucket match's fallback
    /// lands here under its reason string, so the report's rows always
    /// account for the total.
    pub kept_other: Vec<(String, String)>,
    /// `(id, detail)`: the user set a keep mark on this session (`fno
    /// agent registry reap --keep`); one command lifts it.
    pub kept_marked: Vec<(String, String)>,
    /// `(id, detail)`: the fresh truth probe answered nothing within its
    /// bound and the in-process quiet witness could not lift the row either.
    /// An unread instrument is never reported as `active`, never an invented age.
    pub kept_probe_unread: Vec<(String, String)>,
    /// The graph could not be read this pass. Never a retirement on a failed
    /// read.
    pub kept_graph_unreadable: Vec<String>,
    /// `(id, node)`: all named nodes done, but one carries an OPEN do row
    /// for this session (Locked Decision 1).
    pub kept_open_do_row: Vec<(String, String)>,
    /// `(id, node)`: the row keeps because its session drives an open PR on
    /// the node. Counted in `kept_total`; projected into `holds` so the
    /// hold has a clock like every other keep.
    pub kept_open_pr: Vec<(String, String)>,
    /// `(id, claim detail)`: a live or suspect work-claim names the row's
    /// session as its holder; the holder process answered the pid probe.
    pub kept_live_claim: Vec<(String, String)>,
    /// `(id, node)` for the rows the open-PR keep named, and the nudge
    /// ladder's DRY-RUN plan: `would nudge <id> (<action>)`, no effect and
    /// no state. Empty on a real run: the ladder fires on the daemon arm
    /// only, never from a manual command.
    pub open_pr_nudge: Vec<(String, String)>,
    /// `(node, harness, session_id)` for every stale open do row this pass
    /// FILLED. The row stays; only `ended_at` and `ended_by` are added.
    pub settled_do_rows: Vec<(String, String, String)>,
    /// `(node, reason)`: the settle write refused. Named, never silent.
    pub settle_refused: Vec<(String, String)>,
    /// `(id, worktree path)`: the row retired, its tree is dirty and stays.
    pub kept_dirty: Vec<(String, String)>,
    /// `(id, worktree path)`: the row retired, the branch never merged and
    /// the tree stays for a human.
    pub kept_unmerged: Vec<(String, String)>,
    /// `(id, worktree path)`: the cleanliness probe could not answer.
    pub kept_unprobed: Vec<(String, String)>,
    /// `(id, reason)`: the confirmed stop of the held process refused; the
    /// row stays in the registry and is retried next tick.
    pub stop_refused: Vec<(String, String)>,
    /// `(id, reason)`: DRY RUN only. The row would retire on its policy
    /// verdict, but no positive death evidence (terminal roster state, dead
    /// pid) backs it, so whether a real run can confirm its stop is unknowable
    /// without side effects. A dry run that counted these as retirable would
    /// promise rows a real run then refuses (2026-09-08: dry promised nine,
    /// real retired zero).
    pub needs_live_stop: Vec<(String, String)>,
    /// `(id, gate)`: DRY RUN only. The row cleared every read-only
    /// gate, but a remaining retirement gate (the active-surface removal)
    /// can only be answered by applying it, so the rehearsal names the gate
    /// instead of implying it passed. Never counted as retired; kept
    /// outside `holds` - an effect a dry run deliberately skips is not an
    /// aged operator-release request.
    pub dry_run_unverified: Vec<(String, String)>,
    /// `(id, reason)`: a retirement held because no resumable receipt could
    /// be staged. Unknown never removes - a removal the operator cannot undo
    /// needs at least the record of how to come back.
    pub kept_no_receipt: Vec<(String, String)>,
    /// Receipt filenames expired by the retention window this sweep.
    pub expired_receipts: Vec<String>,
    /// `(receipt filename, reason)` for every receipt the retention sweep
    /// HELD: a failed read is not evidence of age.
    pub kept_receipts: Vec<(String, String)>,
    /// The registry file could not be read this pass. Never a retirement on
    /// a failed read; the tick names this instead of a quiet no_rows.
    pub registry_unreadable: bool,
    /// Set when the on-disk registry is AHEAD of this binary: reads drop
    /// unknown fields and every write is refused, so no row can retire this
    /// pass whatever the policy decided. `None` when the versions agree.
    /// `(on-disk version, understood version)`.
    pub schema_skew: Option<(u32, u32)>,
    /// One per held row: its clock. The text buckets above stay
    /// exactly as they were; `holds` is the read-side projection that gives
    /// a keep an age, a basis, and an escalation flag. It is a projection
    /// OVER the kept_* buckets, never a bucket itself: kept_total must not
    /// count it.
    pub holds: Vec<Hold>,
    /// The escalation threshold `mark_escalated` stamped with, so the
    /// renderer prints the same number the command enforced. `None` until
    /// stamped; an unstamped summary renders no escalation.
    pub hold_escalate_after_s: Option<u64>,
    /// Rulings the sweep could not apply: a release named a row
    /// whose current hold no longer matched the one it captured. The row
    /// keeps under its real hold; the reason rides here and in the JSON.
    pub release_refused: Vec<String>,
    /// One entry per kept open-PR row (Locked Decision 7): the nudge
    /// ladder's input. A projection the `kept_total` does not count.
    pub open_pr_rows: Vec<OpenPrRow>,
    /// The dead-team sweep's report when it ran beside this pass; `None`
    /// when it did not run. The daemon arm reports teams through its detail
    /// line, the manual command fills this field.
    pub teams: Option<crate::team_reap::TeamReap>,
    /// The person-park read (`park_sweep::sweep_keeps`) could not answer
    /// this pass. Removal stays the default: nothing is kept on it, and the
    /// read error rides here and in the tick detail, never silent.
    pub parks_unreadable: Option<String>,
}

/// One open-PR row the nudge ladder reads (Locked Decision 7): the row, the
/// session it fronts, the node and PR it drives, and whether the session is
/// reachable as mail or only by a resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenPrRow {
    /// The row handle.
    pub id: String,
    /// The row's FULL harness session id (the mail/resume address).
    pub session_id: String,
    pub harness: String,
    pub node: String,
    /// The PR the session drives, `None` for a dead-worker row (no PR
    /// exists yet - the node itself is the open work).
    pub pr: Option<u64>,
    pub cwd: String,
    /// Transcript-quiet seconds when the age seam answered.
    pub transcript_age_s: Option<i64>,
    /// Claude: a roster row exists with a non-terminal state. Other
    /// harnesses: the pid is not gone and the registry status is not
    /// `exited`.
    pub live: bool,
    /// Claude: the roster row reads `working`, so the session is mid-turn.
    /// False for every other harness.
    pub busy: bool,
}

/// The ruling a `reap --release <row>` carries into the sweep: the
/// row's classified hold, captured when the command classified it. The sweep
/// lifts one gate on the matching row only, and only while the row's
/// current hold still equals the captured one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Release {
    /// The row handle the release names (the `id` every bucket carries).
    pub handle: String,
    /// The hold reason the classifier answered for the row.
    pub reason: String,
    /// The hold detail at classification time.
    pub detail: String,
}

impl Release {
    /// The stop family: `needs live stop` is the dry-run spelling
    /// and `stop refused` the real-run spelling of the same missing-death-
    /// evidence fact, so the two reasons answer for each other. Their
    /// details are mode-dependent wording and are not compared.
    fn is_stop_family(&self) -> bool {
        self.reason == "needs live stop" || self.reason == "stop refused"
    }
}

/// One held row with its clock: a correct hold with no age is
/// indistinguishable from a reader that never ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hold {
    /// The row handle (`row_handle`).
    pub id: String,
    /// `KeepReason::as_str`, or "needs live stop" / "stop refused" for the
    /// two buckets KeepReason has no variant for.
    pub reason: &'static str,
    /// The bucket's own detail; an open do row adds its settle blocker.
    pub detail: String,
    /// Transcript-quiet seconds when the age seam answered, else seconds
    /// since the row's `created_at`, else `None`.
    pub age_s: Option<i64>,
    /// "transcript quiet" | "row created" | "unmeasured"
    pub age_basis: &'static str,
    /// Set by `mark_escalated`: age_s past the configured threshold. An
    /// unmeasured hold never escalates.
    pub escalated: bool,
}

impl GcSummary {
    /// Every `kept_*` bucket summed: the rows the pass judged but did not
    /// retire. Zero alongside an empty `retired` means the pass classified
    /// no row at all (the retire tick's `no_rows` skip reason).
    pub fn kept_total(&self) -> usize {
        self.kept_shared_tree.len()
            + self.kept_live_descendants.len()
            + self.kept_teamed.len()
            + self.kept_active.len()
            + self.kept_attended.len()
            + self.kept_other.len()
            + self.kept_marked.len()
            + self.kept_probe_unread.len()
            + self.kept_graph_unreadable.len()
            + self.kept_open_do_row.len()
            + self.kept_open_pr.len()
            + self.kept_live_claim.len()
            + self.kept_dirty.len()
            + self.kept_unmerged.len()
            + self.kept_unprobed.len()
            + self.kept_no_receipt.len()
            + self.kept_receipts.len()
            + self.dry_run_unverified.len()
    }

    /// Stamp every hold's escalation flag against the configured threshold
    ///. Called once per command run, after the sweep filled the
    /// buckets; the sweep itself stays clock-free so a dry run and a real
    /// run carry the same hold rows.
    pub fn mark_escalated(&mut self, after: Duration) {
        self.hold_escalate_after_s = Some(after.as_secs());
        let after = after.as_secs() as i64;
        for h in &mut self.holds {
            h.escalated = h.age_s.is_some_and(|a| a >= after);
        }
    }
}

/// One state file selected for deletion by the shared age policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateReapEntry {
    pub path: String,
    pub bytes: u64,
    pub age_s: u64,
}

/// One state file retained because its safety proof was incomplete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateReapKept {
    pub path: String,
    pub reason: String,
}

/// Structured outcome for one independently retained state-file family.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StateReapFamilySummary {
    pub scanned: usize,
    pub deleted: usize,
    pub would_delete: usize,
    pub bytes: u64,
    pub oldest_age_s: Option<u64>,
    pub kept: Vec<StateReapKept>,
    pub deleted_entries: Vec<StateReapEntry>,
    pub would_delete_entries: Vec<StateReapEntry>,
}

/// Totals are derived only from the eight named families.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StateReapTotals {
    pub scanned: usize,
    pub deleted: usize,
    pub would_delete: usize,
    pub bytes: u64,
    pub oldest_age_s: Option<u64>,
    pub kept: usize,
}

/// State-file-only sweep outcome. This type cannot represent row retirement,
/// so operator and scheduled callers share the file policy without gaining a
/// path to mutate the live agent registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateFilesReapSummary {
    pub expired_claims: StateReapFamilySummary,
    pub plan_locks: StateReapFamilySummary,
    pub agent_locks: StateReapFamilySummary,
    pub announce_cursor_locks: StateReapFamilySummary,
    pub rules_seen_locks: StateReapFamilySummary,
    pub eval_projects: StateReapFamilySummary,
    pub pr_status_cache: StateReapFamilySummary,
    pub claim_tmp: StateReapFamilySummary,
    pub worker_temps: StateReapFamilySummary,
    pub totals: StateReapTotals,
    pub applied: bool,
    pub dry_run: bool,
    pub skip_reason: Option<String>,
}

impl Default for StateFilesReapSummary {
    fn default() -> Self {
        Self {
            expired_claims: StateReapFamilySummary::default(),
            plan_locks: StateReapFamilySummary::default(),
            agent_locks: StateReapFamilySummary::default(),
            announce_cursor_locks: StateReapFamilySummary::default(),
            rules_seen_locks: StateReapFamilySummary::default(),
            eval_projects: StateReapFamilySummary::default(),
            pr_status_cache: StateReapFamilySummary::default(),
            claim_tmp: StateReapFamilySummary::default(),
            worker_temps: StateReapFamilySummary::default(),
            totals: StateReapTotals::default(),
            applied: false,
            dry_run: true,
            skip_reason: None,
        }
    }
}

/// The graph read that feeds a sweep: the entries (working graph plus
/// archive), the reverse-join index over them, and the open-do map (`session
/// -> nodes carrying an OPEN do row for it`).
#[derive(Debug, Default, Clone)]
pub struct GraphRead {
    pub index: HashMap<String, Vec<(String, String)>>,
    /// The ship-row-excluded join: the WORK question reads this,
    /// attribution reads [`GraphRead::index`].
    pub work_index: HashMap<String, Vec<(String, String)>>,
    pub open_do: HashMap<String, Vec<String>>,
    /// Normalized session id -> the phases its sessions[] rows carry. The
    /// planning lane reads this to recognize a planner row (blueprint/think)
    /// that a node's reverse join alone cannot.
    pub phases: HashMap<String, Vec<String>>,
    /// Node id -> stored `status`. The cascade's confirm reads it;
    /// its key set is the id set the name and transcript routes resolve
    /// against, so no second id read exists.
    pub statuses: HashMap<String, String>,
    /// Node id -> `parent`. A name route that answers the parent epic of a
    /// node the session's own rows name agrees with them.
    pub parents: HashMap<String, String>,
    /// Node id -> `project`, for the project-pause rule in
    /// [`crate::gc::paused_reason`].
    pub projects: HashMap<String, String>,
    /// Node id -> (merge_status, additional_prs total, additional_prs still
    /// open under the three settle rules in [`crate::additional_prs`]). The
    /// confirm step reads positive PR-state evidence from it; a missing
    /// merge_status is recorded as unrecorded, never asserted unmerged, and
    /// an additional PR no rule settles still counts as open.
    pub pr_state: HashMap<String, (Option<String>, usize, usize)>,
    /// Node id -> recorded `pr_number` (Locked Decision 1). `None` when the
    /// node carries no PR; absent when the node itself is unknown.
    pub pr_number: HashMap<String, Option<u64>>,
    /// Lowercased session id -> the node ids where the session has an
    /// execute or ship row, ENDED OR NOT (Locked Decision 3): a session that
    /// ever did or shipped the work on a node is the session whose PR it is -
    /// unless another session's row on the node started after all of its own
    /// ended.
    /// That later wave owns the node's open PRs.
    pub do_nodes: HashMap<String, std::collections::HashSet<String>>,
    /// Lowercased session id -> the node ids where THIS session's own
    /// `blueprint` or `think` sessions[] row carries a non-empty `ended_at`
    /// (task 2). The positive marker the planner's own close
    /// writes; its absence means this assignment never finished.
    pub closed_planning: HashMap<String, std::collections::HashSet<String>>,
    /// Lowercased session id -> the node ids where THIS session wrote the
    /// node's plan (marker 2, d-81c6da7e): the node's `plan_path` names an
    /// existing file and no other session's planning row on it started
    /// earlier. Row order is the authorship fact, never plan mtime.
    pub plan_written: HashMap<String, std::collections::HashSet<String>>,
    /// Staged per-pass answers for the Locked Decision 2 GitHub read:
    /// `(cwd, pr) -> Some(true) open | Some(false) merged/closed | None
    /// unreadable`. Production leaves it empty and resolves misses through
    /// [`gh_pr_is_open`]; tests stage answers here so no test touches the
    /// network.
    pub pr_reads: HashMap<(String, u64), Option<bool>>,
    /// Staged per-pass answers for the branch read: `cwd -> Some(Some(pr))`
    /// an open PR on the branch checked out there, `Some(None)` none open,
    /// `None` unreadable. Production leaves it empty and resolves misses
    /// through [`crate::gc_open_pr_guard::branch_open_pr`].
    pub branch_prs: HashMap<String, Option<Option<u64>>>,
    /// Node id -> every `additional_prs` entry not recorded merged or
    /// closed ([`crate::additional_prs::additional_pr_unmerged`]), as
    /// `(number, url)`, another node's open primary included. The open-PR
    /// keep reads each by its url: a merged primary never settles them.
    pub open_extras: HashMap<String, Vec<(u64, String)>>,
    /// Staged per-pass answers for an additional PR, keyed by its url as
    /// recorded: the same three answers as [`GraphRead::pr_reads`].
    /// Production leaves it empty; tests stage answers here.
    pub extra_reads: HashMap<String, Option<bool>>,
    /// Staged live rulings for the pause and park rules. Production leaves
    /// it `None` and reads the machine's decision store once per pass.
    pub staged_rulings: Option<Vec<Value>>,
    /// Node id -> the node's declared `plan_path`, verbatim from the graph
    /// row. The merged-lag release reads delivery through it: the last
    /// merge is one ship, the plan's promise is the whole delivery.
    pub plan_paths: HashMap<String, String>,
    /// Node id -> deduplicated MERGED ref count: the primary when its
    /// merge_status reads merged, plus every additional_prs entry recorded
    /// merged, with a duplicate recording of the primary never counted
    /// twice. The local confirmed-merged evidence the delivery predicate
    /// reads - no network, and an unrecorded extra never inflates it.
    pub delivery_merged_refs: HashMap<String, usize>,
}

/// One row the pass decided to retire, with everything the write tail needs.
pub(crate) struct RetireOrder {
    pub(crate) id: String,
    pub(crate) basis: String,
    pub(crate) created_at: String,
    pub(crate) tree: TreeAction,
    pub(crate) worktree: Option<String>,
    /// The session-shaped release that let an OPEN-work row retire:
    /// terminal state, live peer, parked node, or recorded merge. The
    /// released session's own open do row is the stale record of work that
    /// moved on, not a live assignment.
    pub(crate) released: bool,
    /// The row is past the origin ruling's idle hour: an open do row on a
    /// done node is the stale record of finished work and no longer holds
    /// it. An open do row on a node still open does.
    pub(crate) idle_hour_past: bool,
    /// A `reap --release` ruling applied to this row: the event
    /// names the release as the remover.
    pub(crate) via_release: bool,
    /// The decision's live PR read answered settled for this row's open-PR
    /// keep candidate: the PR is provably closed upstream even though the
    /// graph's recorded merge_status lags. The commit's open-PR reap guard
    /// yields to it - a retirement the live read proved finished is not
    /// held again by the recorded state.
    pub(crate) pr_settled_live: bool,
}

/// Why a row's session effects refused. The caller names its own bucket: the
/// sweep files them under `stop_refused` / `kept_no_receipt` /
/// `kept_open_do_row`, the merge trigger under its `kept` list.
pub(crate) enum RetireRefusal {
    /// The harness stop did not confirm.
    StopRefused(String),
    /// The native active-surface removal did not confirm.
    NativeRemoval(String),
    /// No resumable receipt could be staged.
    NoReceipt(String),
    /// An open do row names this session on a node: an obligation that
    /// opened between the decision and the effects. Checked BEFORE any
    /// effect fires, because a held session whose process was already
    /// stopped is not held at all - it is dead (the codex P1 on PR 1637).
    GraphObligation(String),
    /// The graph obligation re-read could not answer. Never a retirement on
    /// a failed read; the sweep files the row under `kept_graph_unreadable`.
    GraphUnreadable,
    /// DRY RUN only: no positive stop evidence backs the row, so the
    /// rehearsal cannot evaluate the stop gate at all. The sweep files it
    /// under `needs_live_stop`.
    StopUnproven(String),
}

/// Which run [`stage_session_retirement`] answers for. Apply fires
/// the effect seams and demands each confirmation; DryRun runs no effect and
/// names every gate it could not evaluate instead of implying it passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetireMode {
    /// The real run: effects fire, refusals hold the row for retry.
    Apply,
    /// The rehearsal: read-only gates only, effects never invoked.
    DryRun,
}

/// The stop gate as the caller read it before staging:
/// `run_with_release` folds its read-only evidence - harness death state, a
/// gone pid, a stop-family release - into one answer, so the rehearsal can
/// satisfy the gate without mutating anything. Apply never reads this: its
/// stop answers for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopObservation {
    /// Positive read-only evidence: the real run's stop will confirm.
    Proven,
    /// No read-only evidence. Apply learns by running the stop; a dry run
    /// refuses with [`RetireRefusal::StopUnproven`].
    Unproven,
}

/// What staging decided for one would-retire row. Apply answers
/// `Retired` only after every gate confirmed; the rehearsal answers
/// `Unverified` naming the gate it could not evaluate - the row must never
/// read as retired on that answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StagedRetirement {
    /// Every gate confirmed; the receipt is persisted and the row may drop.
    Retired,
    /// The receipt is staged, no effect ran, and the named gate stays
    /// unevaluated. Dry run only; apply never produces it.
    Unverified(String),
}

/// What one commit actually wrote. `retired_names` is the removal truth: a
/// name absent from it kept its row (a replacement session owns the name, or
/// the write failed).
#[derive(Default)]
pub(crate) struct CommitReport {
    pub(crate) retired: Vec<(String, String)>,
    pub(crate) pruned: Vec<(String, String)>,
    pub(crate) prune_failed: Vec<(String, String)>,
    pub(crate) kept_no_receipt: Vec<(String, String)>,
    /// `(row id, holder)`: a shared-cwd occupant not present in `run`'s
    /// snapshot, but live in the registry under the commit lock. Merged
    /// into `GcSummary::kept_shared_tree`.
    pub(crate) kept_shared_tree: Vec<(String, String)>,
    pub(crate) retired_names: std::collections::BTreeSet<String>,
}

/// The state root's store path: the one `read_graph_rows` reads through the
/// store API (plus the advisory archive file beside it).
pub(crate) fn graph_path(home: &AgentsHome) -> PathBuf {
    let state_root = home.root().parent().unwrap_or(home.root());
    crate::state_layout::graph_anchor(state_root)
}

/// Read the working graph plus the archive. The working graph asks the store
/// (`backlog::api::rows`), never the file; the archive is a DIFFERENT file
/// than the store (reading it is not opening graph.json) and stays advisory:
/// a read failure contributes nothing. The working store failing to read is
/// `None` and every consumer keeps its rows. A missing store is an empty
/// graph, matching the Python read seam. The archive read is the shared
/// reader (`graph_store::archive_rows`), so an archived node's status reads
/// from the SQLite archive the import actually maintains, not from a legacy
/// JSON file that no longer exists.
pub(crate) fn read_graph_rows(home: &AgentsHome) -> Option<std::sync::Arc<Vec<Value>>> {
    let (graph, extra) = snapshot_inputs(home);
    graph_snapshot::shared_rows(&graph, &extra, || read_graph_rows_uncached(home))
}

/// The working graph path plus the archive spellings `archive_rows` folds
/// in: the inputs of the change token every daemon arm shares.
fn snapshot_inputs(home: &AgentsHome) -> (PathBuf, Vec<PathBuf>) {
    let state_root = home.root().parent().unwrap_or(home.root());
    let mut extra = Vec::new();
    for name in ["graph-archive.db", "graph-archive.json"] {
        extra.push(crate::graph_store::archive_file_path(state_root, name));
        extra.push(state_root.join(name));
    }
    (graph_path(home), extra)
}

fn snapshot_token(home: &AgentsHome) -> Option<graph_snapshot::SnapshotToken> {
    let (graph, extra) = snapshot_inputs(home);
    let rows = graph_snapshot::working_rows(&graph).ok()?;
    graph_snapshot::token(&graph, &extra).map(|token| token.with_source(rows))
}

/// With no archive rows the answer is the working rows' own Arc, so the
/// daemon holds one copy of the graph, not two.
fn read_graph_rows_uncached(home: &AgentsHome) -> Result<std::sync::Arc<Vec<Value>>, ()> {
    let state_root = home.root().parent().unwrap_or(home.root());
    let working = graph_snapshot::working_rows(&graph_path(home)).map_err(|_| ())?;
    let archive = crate::graph_store::archive_rows(state_root);
    if archive.is_empty() {
        return Ok(working);
    }
    let mut entries = working.as_ref().clone();
    entries.extend(archive);
    Ok(std::sync::Arc::new(entries))
}

/// Read the working graph plus the archive and build the reverse-join index
/// and the open-do map.
pub fn read_graph_entries(home: &AgentsHome) -> Option<GraphRead> {
    static READ: graph_snapshot::Snapshot<std::sync::Arc<GraphRead>> =
        graph_snapshot::Snapshot::new();
    READ.get_or_read(snapshot_token(home), || {
        read_graph_entries_uncached(home)
            .map(std::sync::Arc::new)
            .ok_or(())
    })
    .ok()
    .map(|read| (*read).clone())
}

fn read_graph_entries_uncached(home: &AgentsHome) -> Option<GraphRead> {
    let entries = read_graph_rows(home)?;
    let index = graph_store::sessions_index(&entries);
    let work_index = graph_store::work_index(&entries);
    let mut open_do: HashMap<String, Vec<String>> = HashMap::new();
    let mut phases: HashMap<String, Vec<String>> = HashMap::new();
    let mut closed_planning: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut plan_written: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut statuses: HashMap<String, String> = HashMap::new();
    let mut projects: HashMap<String, String> = HashMap::new();
    let mut parents: HashMap<String, String> = HashMap::new();
    let mut plan_paths: HashMap<String, String> = HashMap::new();
    let mut merged_ref_counts: HashMap<String, usize> = HashMap::new();
    let mut do_nodes: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let (pr_number, pr_state, open_extras) = pr_facts(&entries);
    for entry in entries.iter() {
        let Some(node_id) = RowFacts::id_of(entry) else {
            continue;
        };
        statuses.insert(
            node_id.to_string(),
            entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        );
        if let Some(plan) = entry.get("plan_path").and_then(Value::as_str) {
            if !plan.is_empty() {
                plan_paths.insert(node_id.to_string(), plan.to_string());
            }
        }
        if let Some(project) = entry.get("project").and_then(Value::as_str) {
            projects.insert(node_id.to_string(), project.to_string());
        }
        if let Some(parent) = crate::backlog::row_facts::str_field(entry, "parent") {
            parents.insert(node_id.to_string(), parent.to_string());
        }
        merged_ref_counts.insert(
            node_id.to_string(),
            crate::backlog::promise::delivery_merged_refs(entry),
        );
        let Some(rows) = entry.get("sessions").and_then(Value::as_array) else {
            continue;
        };
        // Marker 2's inputs: every blueprint/think row on the node, as
        // (session, parseable started_at). Collected first, so authorship
        // is judged over the node's whole planner set, never one row
        // alone.
        let mut planning_rows: Vec<(String, Option<u64>)> = Vec::new();
        // Every execute or ship row as (session, started, ended, execute):
        // `ended` is `None` for an open row and `Some(None)` for an
        // unparseable stamp. A ship row attributes, since a follow-up node
        // filed mid-work carries only one, but never hands on: a lead that
        // links a finished worker's PR stamps one.
        type WaveRow = (String, Option<u64>, Option<Option<u64>>, bool);
        let mut execute_rows: Vec<WaveRow> = Vec::new();
        for row in rows {
            let sid = row.get("session_id").and_then(Value::as_str).map(str::trim);
            let Some(sid) = sid.filter(|s| !s.is_empty()) else {
                continue;
            };
            if graph_store::is_open_do_row(row) {
                open_do
                    .entry(sid.to_ascii_lowercase())
                    .or_default()
                    .push(node_id.to_string());
            }
            if let Some(facts) = SessionFacts::of(row)
                .filter(|f| matches!(f.phase.as_str(), Some("execute" | "ship")))
            {
                let started = facts
                    .started_at
                    .as_str()
                    .and_then(crate::tick_ledger::parse_rfc3339_unix);
                let ended = facts
                    .ended_at
                    .as_str()
                    .filter(|at| !at.trim().is_empty())
                    .map(crate::tick_ledger::parse_rfc3339_unix);
                let execute = facts.phase.as_str() == Some("execute");
                execute_rows.push((sid.to_ascii_lowercase(), started, ended, execute));
            }
            let phase = row
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !phase.is_empty() {
                phases
                    .entry(sid.to_ascii_lowercase())
                    .or_default()
                    .push(phase.clone());
            }
            // The planner's own close receipt (task 1.2): a
            // blueprint/think row carrying a non-empty `ended_at` is a
            // finished assignment. `fno backlog session close` stamps it,
            // and Blueprint's finish gate refuses to complete without
            // reading it back - presence binds the completion to THIS
            // session's own work, never to an earlier assignment on the
            // same node.
            if (phase == "blueprint" || phase == "think")
                && row
                    .get("ended_at")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            {
                closed_planning
                    .entry(sid.to_ascii_lowercase())
                    .or_default()
                    .insert(node_id.to_string());
            }
            if phase == "blueprint" || phase == "think" {
                let started = row
                    .get("started_at")
                    .and_then(Value::as_str)
                    .and_then(crate::tick_ledger::parse_rfc3339_unix);
                planning_rows.push((sid.to_ascii_lowercase(), started));
            }
        }
        // Locked Decision 3: a session that did the work on a node is the
        // session whose PR it is, its ended rows included. One exception: a
        // later wave. When another session's execute row started after
        // every execute or ship row of this one ended, the node's open PRs are that
        // later worker's, and a finished earlier wave is not held for them.
        // An open row, an unparseable stamp or an overlap keeps attribution.
        for (sid_l, _, _, _) in &execute_rows {
            let own = execute_rows
                .iter()
                .filter(|(other, _, _, _)| other == sid_l);
            let last_end = own
                .map(|(_, _, ended, _)| match ended {
                    Some(Some(at)) => Some(*at),
                    _ => None,
                })
                .try_fold(0u64, |acc, at| at.map(|at| acc.max(at)));
            let handed_on = last_end.is_some_and(|end| {
                execute_rows.iter().any(|(other, started, _, execute)| {
                    *execute && other != sid_l && started.is_some_and(|started| started > end)
                })
            });
            if !handed_on {
                do_nodes
                    .entry(sid_l.clone())
                    .or_default()
                    .insert(node_id.to_string());
            }
        }
        // Marker 2 (d-81c6da7e): attribute the plan to its author. The
        // stat runs only on a node with a planner and a plan_path, so a
        // node with neither costs nothing. A session qualifies when its
        // own row carries a parseable `started_at` and no OTHER session's
        // row is missing one, unparseable, or strictly earlier - unknown
        // order never proves this session came first. Same-second rows
        // both qualify.
        if !planning_rows.is_empty() {
            let plan_path = entry
                .get("plan_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let cwd = entry.get("cwd").and_then(Value::as_str);
            if let Some(plan_path) = plan_path {
                if plan_file_exists(plan_path, cwd) {
                    for (sid_l, mine) in &planning_rows {
                        let Some(mine) = mine else {
                            continue;
                        };
                        let no_earlier_other = planning_rows.iter().all(|(other, theirs)| {
                            other == sid_l || matches!(theirs, Some(t) if t >= mine)
                        });
                        if no_earlier_other {
                            plan_written
                                .entry(sid_l.clone())
                                .or_default()
                                .insert(node_id.to_string());
                        }
                    }
                }
            }
        }
    }
    Some(GraphRead {
        index,
        work_index,
        open_do,
        phases,
        closed_planning,
        plan_written,
        statuses,
        parents,
        projects,
        pr_state,
        pr_number,
        plan_paths,
        delivery_merged_refs: merged_ref_counts,
        do_nodes,
        pr_reads: HashMap::new(),
        branch_prs: HashMap::new(),
        open_extras,
        extra_reads: HashMap::new(),
        staged_rulings: None,
    })
}

/// Lowercased session ids a stop request stood down inside the evidence
/// window, with no newer activity row from the session since: every
/// `agent_stopped` row comes from the stop RPC, a deliberate stop by a lead
/// or a person, and a later `loop_check` means someone resumed it. An
/// unreadable journal stops nothing.
pub(crate) fn lead_stopped_sessions(home: &AgentsHome) -> std::collections::HashSet<String> {
    let evidence = crate::watch_expiry::read_evidence(home, crate::watch_expiry::millis_now())
        .unwrap_or_default();
    let mut newest: HashMap<String, ((i64, i64), bool)> = HashMap::new();
    for e in evidence {
        let Some(sid) = e.session_id else {
            continue;
        };
        let key = (e.ts_ms, e.seq);
        let slot = newest
            .entry(sid.to_ascii_lowercase())
            .or_insert((key, false));
        if key >= slot.0 {
            *slot = (key, e.kind == "agent_stopped");
        }
    }
    newest
        .into_iter()
        .filter(|(_, (_, stopped))| *stopped)
        .map(|(sid, _)| sid)
        .collect()
}

/// The open-PR guard's narrow read: the session-to-node join plus the
/// per-node PR facts, and nothing else. The reconcile sweep asks exactly one
/// question of the graph (`row_has_open_pr`); the full read built a dozen
/// indexes over every row and round-tripped the store through the model to
/// answer it, so a large store paid its whole materialization per startup on
/// a boolean. The narrow read skips the model round-trip and the indexes the
/// sweep never reads.
pub struct PrGuardRead {
    /// Same shape as [`GraphRead::index`]: the ship-row-included reverse join.
    pub index: HashMap<String, Vec<(String, String)>>,
    pub pr_number: HashMap<String, Option<u64>>,
    pub pr_state: HashMap<String, (Option<String>, usize, usize)>,
}

/// One `additional_prs` entry as the open-PR keep reads it.
#[derive(serde::Deserialize)]
struct ExtraPrRef {
    #[serde(default)]
    number: Option<u64>,
    #[serde(default)]
    url: Option<String>,
}

/// The per-node PR facts both graph reads build: the recorded PR number,
/// the (merge_status, additional total, additional open) triple, and each
/// node's additional PRs no settle rule closes, as `(number, url)`. A
/// url-less entry rides with an empty url, which no read answers, so it
/// keeps. One builder, two readers, no second fork.
#[allow(clippy::type_complexity)]
fn pr_facts(
    entries: &[Value],
) -> (
    HashMap<String, Option<u64>>,
    HashMap<String, (Option<String>, usize, usize)>,
    HashMap<String, Vec<(u64, String)>>,
) {
    let primaries = crate::additional_prs::primary_index(entries);
    let mut pr_number = HashMap::new();
    let mut pr_state = HashMap::new();
    let mut open_extras: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    for entry in entries {
        let Some(node_id) = RowFacts::id_of(entry) else {
            continue;
        };
        pr_number.insert(
            node_id.to_string(),
            entry.get("pr_number").and_then(Value::as_u64),
        );
        let additional = entry
            .get("additional_prs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let additional_open = additional
            .iter()
            .filter(|extra| crate::additional_prs::additional_pr_open(extra, node_id, &primaries))
            .count();
        // The keep's list skips rule 3: another node's primary still holds here.
        let unmerged = additional
            .iter()
            .filter(|extra| crate::additional_prs::additional_pr_unmerged(extra, &primaries));
        for extra in unmerged {
            // An entry that does not parse keeps, as the url-less one does.
            let extra = serde_json::from_value::<ExtraPrRef>(extra.clone()).unwrap_or(ExtraPrRef {
                number: None,
                url: None,
            });
            let url = extra.url.unwrap_or_default().trim().to_string();
            let number = extra
                .number
                .or_else(|| {
                    crate::backlog::pr_link::pr_number_from_url(Some(&url))
                        .and_then(|n| u64::try_from(n).ok())
                })
                .unwrap_or_default();
            open_extras
                .entry(node_id.to_string())
                .or_default()
                .push((number, url));
        }
        pr_state.insert(
            node_id.to_string(),
            (
                entry
                    .get("merge_status")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                additional.len(),
                additional_open,
            ),
        );
    }
    (pr_number, pr_state, open_extras)
}

/// The PR-busy hold: whether a node a row is named on still carries an open
/// PR; a hold keeps the settle arms from flipping the row. The graph read is
/// lazy, once per sweep, and only a row about to settle asks, so a sweep of
/// healthy rows parses nothing.
pub struct LazyPrGuard<'a> {
    home: &'a AgentsHome,
    read: std::cell::OnceCell<Option<PrGuardRead>>,
}

impl<'a> LazyPrGuard<'a> {
    pub fn new(home: &'a AgentsHome) -> Self {
        Self {
            home,
            read: std::cell::OnceCell::new(),
        }
    }

    pub fn holds(&self, entry: &crate::state::RegistryEntry) -> bool {
        self.read
            .get_or_init(|| read_pr_guard(self.home))
            .as_ref()
            .is_some_and(|g| crate::gc_open_pr_guard::row_has_open_pr(g, entry))
    }
}

pub fn read_pr_guard(home: &AgentsHome) -> Option<PrGuardRead> {
    let store = crate::backlog::api::Store::new(&graph_path(home));
    let candidates = pr_guard_candidates(&store.graph)?;
    // The sweep predicate can only hold on a candidate, so an empty
    // candidate set is already the whole answer: no row read at all. A
    // store with every PR merged or closed lands here each sweep.
    let entries = if candidates.is_empty() {
        Vec::new()
    } else {
        // The guard reads the node id, status, session rows and PR facts
        // only, and only for the candidates. Projecting them skips the
        // comment, cost, dispatch and provenance tables a full read joins
        // in for every one of the graph's thousands of rows.
        let query = crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(candidates),
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "status",
                    "sessions",
                    "pr_number",
                    "pr_url",
                    "merge_status",
                    "additional_prs",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            ..Default::default()
        };
        crate::graph_store::read_rows_where(&store.graph, &query).ok()?
    };
    let index = graph_store::sessions_index(&entries);
    // pr_facts' additional-PR counts read the candidate set only; the
    // sweep predicate (`row_has_open_pr`) never consults them, so the
    // narrowing cannot flip a verdict.
    let (pr_number, pr_state, _) = pr_facts(&entries);
    Some(PrGuardRead {
        index,
        pr_number,
        pr_state,
    })
}

/// The nodes the open-PR sweep predicate can hold on: a node whose primary
/// pull_requests row - the first row by `seq`, the row `pr_number` and
/// `merge_status` are served from - carries a number with a non-terminal
/// merge. Raw-carried rows keep their PR facts in the body, so the same
/// predicate runs against `nodes_raw` beside the table read. A node
/// outside this set reads pr-less or terminally merged, which is exactly
/// the verdict the whole-graph materialization this read replaces gave
/// every one of those rows. Measured on a 7,787-node store: 39 candidates,
/// where the full read cost the sweep ~8 s of CPU per pass (sample,
/// 2026-11-18). `None` on a store read failure, the caller's existing
/// not-held degrade.
fn pr_guard_candidates(graph: &std::path::Path) -> Option<Vec<String>> {
    let connection = crate::backlog::read_connection(graph).ok()?;
    let mut statement = connection
        .prepare(
            "SELECT DISTINCT node_id FROM pull_requests \
             WHERE seq = (SELECT MIN(p2.seq) FROM pull_requests p2 \
                          WHERE p2.node_id = pull_requests.node_id) \
               AND number IS NOT NULL \
               AND (merge_status IS NULL \
                    OR (merge_status <> 'merged' AND merge_status <> 'closed')) \
             UNION \
             SELECT id FROM nodes_raw \
             WHERE CASE WHEN json_valid(body) \
                        THEN json_extract(body, '$.pr_number') END IS NOT NULL \
               AND (CASE WHEN json_valid(body) \
                         THEN json_extract(body, '$.merge_status') END IS NULL \
                     OR (json_extract(body, '$.merge_status') NOT IN ('merged', 'closed')))",
        )
        .ok()?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(rows)
}

/// One open do row the sweep may settle: its node is done, GitHub-confirmed
/// merged or shipped with no PR, and carries no additional PR whose outcome
/// nothing recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleDoRow {
    pub node: String,
    pub harness: String,
    pub session_id: String,
}

/// Locked Decision 2's one REST read: `gh api repos/{owner}/{repo}/pulls/<n>`
/// in the row's cwd. `Some(true)` open, `Some(false)` merged or closed,
/// `None` unreadable - and an unreadable answer keeps the row. Bounded 30s;
/// the caller caches per PR per pass, so steady state pays nothing.
pub(crate) fn gh_pr_is_open(pr: u64, cwd: &str) -> Option<bool> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{pr}");
    crate::additional_prs::gh_pr_state(&path, cwd).map(|state| state == PrState::Open)
}

/// Workers that read distinct PRs at once. Each read is a `gh api` call
/// bounded at 30s, so a serial pass over a dozen held rows ran for minutes.
const PR_PREFETCH_WORKERS: usize = 16;

/// The repo identity for a cwd, with no subprocess: every worktree of one
/// clone shares the same `.git` common dir, so grouping PR-state keys by
/// this - not the raw cwd, which almost every worktree already differs on
/// (measured: 158 rows, 122 distinct cwds, one node progress note) - is
/// what lets many worktrees of one repo share one batched read. A main
/// checkout's `.git` is a directory; a linked worktree's is a file naming
/// its own `gitdir`, under which a `commondir` file names the shared one,
/// relative to it.
fn repo_identity(cwd: &str) -> Option<PathBuf> {
    let git_path = Path::new(cwd).join(".git");
    let meta = std::fs::symlink_metadata(&git_path).ok()?;
    let common = if meta.is_dir() {
        git_path
    } else {
        let contents = std::fs::read_to_string(&git_path).ok()?;
        let gitdir_line = contents.lines().find_map(|l| l.strip_prefix("gitdir:"))?;
        let gitdir = Path::new(gitdir_line.trim());
        let gitdir = if gitdir.is_absolute() {
            gitdir.to_path_buf()
        } else {
            git_path.parent()?.join(gitdir)
        };
        match std::fs::read_to_string(gitdir.join("commondir")) {
            Ok(rel) => gitdir.join(rel.trim()),
            Err(_) => gitdir,
        }
    };
    std::fs::canonicalize(&common).ok()
}

#[derive(serde::Deserialize)]
struct OpenPullNumberRow {
    number: u64,
    #[serde(default)]
    html_url: Option<String>,
}

/// Every currently open PR number in one repo, through the ETag door
/// `gh_etag` documents for exactly this shape (an open-pulls listing,
/// almost always one page) - never `gh pr list`, which spends a
/// different, pricier GraphQL quota. The caller only trusts a positive
/// hit here (the PR is open). A number absent from this set is NOT
/// evidence the PR is closed: `owner/repo` is read off the cwd's own
/// remote, and a PR filed against a different repo (a fork, a renamed
/// remote) never appears here even while open. Reading absence as
/// closed would retire a row whose session is still live. `None` on any
/// read failure, so the caller falls back to the per-PR read for every
/// key in that repo.
fn open_pr_numbers_for_cwd(
    cwd: &str,
) -> Option<(
    std::collections::HashSet<u64>,
    std::collections::HashSet<String>,
)> {
    let pages = crate::pr_push::gh_api_pages_conditional(
        "gh",
        Path::new(cwd),
        "repos/{owner}/{repo}/pulls?state=open&per_page=100",
    )
    .ok()?;
    // Reuses the same page-to-rows flatten `pr-heal`'s own open-pulls read
    // already relies on, so this never drifts from that tested shape.
    let rows = crate::heal_sweep::pull_rows(&pages);
    let mut numbers = std::collections::HashSet::with_capacity(rows.len());
    let mut urls = std::collections::HashSet::with_capacity(rows.len());
    for row in rows {
        if let Ok(parsed) = serde_json::from_value::<OpenPullNumberRow>(row) {
            numbers.insert(parsed.number);
            if let Some(url) = parsed.html_url {
                urls.insert(crate::additional_prs::normalize_url(&url));
            }
        }
    }
    Some((numbers, urls))
}

/// The `(cwd, pr)` pairs the open-PR keep can ask about: the PR of every
/// unmerged node a row's session drives, minus keys the graph read staged.
fn prefetch_keys(graph: &GraphRead, rows: &[&state::RegistryEntry]) -> Vec<(String, u64)> {
    let mut keys: std::collections::BTreeSet<(String, u64)> = std::collections::BTreeSet::new();
    for e in rows {
        let sid = e
            .harness_session_id
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let Some(nodes) = graph.do_nodes.get(&sid) else {
            continue;
        };
        for node in nodes {
            let Some(pr) = graph.pr_number.get(node).copied().flatten() else {
                continue;
            };
            let merged = graph
                .pr_state
                .get(node)
                .and_then(|(merge_status, _, _)| merge_status.as_deref())
                == Some("merged");
            let key = (e.cwd.clone(), pr);
            if !merged && !graph.pr_reads.contains_key(&key) {
                keys.insert(key);
            }
        }
    }
    keys.into_iter().collect()
}

/// The `(cwd, url)` pairs for every additional PR still open on a node a
/// row's session executed, one per url, minus urls the graph read staged.
fn prefetch_extra_keys(graph: &GraphRead, rows: &[&state::RegistryEntry]) -> Vec<(String, String)> {
    let mut keys: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for e in rows {
        let sid = e
            .harness_session_id
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let Some(nodes) = graph.do_nodes.get(&sid) else {
            continue;
        };
        for node in nodes {
            for (_, url) in graph.open_extras.get(node).into_iter().flatten() {
                if !url.is_empty() && !graph.extra_reads.contains_key(url) {
                    keys.entry(url.clone()).or_insert_with(|| e.cwd.clone());
                }
            }
        }
    }
    keys.into_iter().map(|(url, cwd)| (cwd, url)).collect()
}

/// An additional PR's state, read by its url's own repo: `Some(true)` open,
/// `Some(false)` merged or closed, `None` unreadable or a url that names
/// no GitHub PR - the keep holds on that.
pub(crate) fn extra_pr_is_open(url: &str, cwd: &str) -> Option<bool> {
    let slug = crate::backlog::pr_link::repo_slug_from_url(Some(url))?;
    let number = crate::backlog::pr_link::pr_number_from_url(Some(url))?;
    let path = format!("repos/{slug}/pulls/{number}");
    crate::additional_prs::gh_pr_state(&path, cwd).map(|state| state == PrState::Open)
}

/// One repo-identity group's batch answer, split: a PR the open-pulls
/// listing names is open; a PR it does NOT name still owes its own
/// per-PR read (the second element) - the batch answers "open" only, so
/// an absence is silence, never evidence the PR is closed. Pure: no I/O,
/// so the partition itself is unit-testable without `gh`.
fn partition_batch_answer(
    group: Vec<(String, u64)>,
    open: &std::collections::HashSet<u64>,
) -> (Vec<((String, u64), Option<bool>)>, Vec<(String, u64)>) {
    let mut answered = Vec::new();
    let mut remaining = Vec::new();
    for (cwd, pr) in group {
        if open.contains(&pr) {
            answered.push(((cwd, pr), Some(true)));
        } else {
            remaining.push((cwd, pr));
        }
    }
    (answered, remaining)
}

/// Read every PR the open-PR keep will ask about before pass 1, in
/// parallel, and seed the pass caches with the answers: the primary of
/// every unmerged node a staged row's session executed, keyed `(cwd, pr)`,
/// and every additional PR still open on those nodes, keyed by url. A row
/// that never reaches the keep pays no read. A key the graph read already
/// staged is skipped. A miss later in the pass still resolves lazily.
fn prefetch_open_pr_reads(
    graph: &GraphRead,
    rows: &[&state::RegistryEntry],
    cache: &std::cell::RefCell<HashMap<(String, u64), Option<bool>>>,
    extra_cache: &std::cell::RefCell<HashMap<String, Option<bool>>>,
) {
    let keys = prefetch_keys(graph, rows);
    let extra_keys = prefetch_extra_keys(graph, rows);
    if keys.len() + extra_keys.len() < 2 {
        return;
    }
    // Batch first, by repo IDENTITY (the shared git common dir), not the
    // raw cwd: almost every row in this fleet holds its own worktree, so
    // a batch keyed by cwd groups almost nothing. A repo with two or more
    // keys across any of its worktrees gets one open-pulls REST read
    // instead of one `gh api` launch per PR. An additional PR rides the
    // listing by its url; one filed in another repo is simply absent and
    // takes its own read. A repo whose identity could not be read, or
    // whose batched read failed, falls through to the per-PR path below.
    type Group = (Vec<(String, u64)>, Vec<(String, String)>);
    let mut by_repo: std::collections::BTreeMap<PathBuf, Group> = std::collections::BTreeMap::new();
    let mut remaining: Vec<(String, u64)> = Vec::new();
    let mut remaining_extra: Vec<(String, String)> = Vec::new();
    for (cwd, pr) in keys {
        match repo_identity(&cwd) {
            Some(identity) => by_repo.entry(identity).or_default().0.push((cwd, pr)),
            None => remaining.push((cwd, pr)),
        }
    }
    for (cwd, url) in extra_keys {
        match repo_identity(&cwd) {
            Some(identity) => by_repo.entry(identity).or_default().1.push((cwd, url)),
            None => remaining_extra.push((cwd, url)),
        }
    }
    let mut answers_all: Vec<((String, u64), Option<bool>)> = Vec::new();
    let mut extra_answers_all: Vec<(String, Option<bool>)> = Vec::new();
    for (_, (group, extras)) in by_repo {
        let representative = group
            .first()
            .map(|(cwd, _)| cwd.clone())
            .or_else(|| extras.first().map(|(cwd, _)| cwd.clone()));
        let listing = match representative {
            Some(cwd) if group.len() + extras.len() >= 2 => open_pr_numbers_for_cwd(&cwd),
            _ => None,
        };
        match listing {
            Some((open, open_urls)) => {
                let (answered, left) = partition_batch_answer(group, &open);
                answers_all.extend(answered);
                remaining.extend(left);
                for (cwd, url) in extras {
                    if open_urls.contains(&crate::additional_prs::normalize_url(&url)) {
                        extra_answers_all.push((url, Some(true)));
                    } else {
                        remaining_extra.push((cwd, url));
                    }
                }
            }
            None => {
                remaining.extend(group);
                remaining_extra.extend(extras);
            }
        }
    }
    let (answers, extra_answers) = read_each_pr(remaining, remaining_extra);
    answers_all.extend(answers);
    extra_answers_all.extend(extra_answers);
    cache.borrow_mut().extend(answers_all);
    extra_cache.borrow_mut().extend(extra_answers_all);
}

/// The per-PR reads the batch left, primaries and additional PRs in one
/// bounded worker pool: `(cwd, pr)` answers and url answers.
#[allow(clippy::type_complexity)]
fn read_each_pr(
    primaries: Vec<(String, u64)>,
    extras: Vec<(String, String)>,
) -> (
    Vec<((String, u64), Option<bool>)>,
    Vec<(String, Option<bool>)>,
) {
    enum Read {
        Primary(String, u64),
        Extra(String, String),
    }
    let reads: Vec<Read> = primaries
        .into_iter()
        .map(|(cwd, pr)| Read::Primary(cwd, pr))
        .chain(extras.into_iter().map(|(cwd, url)| Read::Extra(cwd, url)))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let answers: std::sync::Mutex<Vec<((String, u64), Option<bool>)>> =
        std::sync::Mutex::new(Vec::new());
    let extra_answers: std::sync::Mutex<Vec<(String, Option<bool>)>> =
        std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..PR_PREFETCH_WORKERS.min(reads.len()) {
            scope.spawn(crate::runtime::arm_pass::inherit_work(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                match reads.get(i) {
                    None => break,
                    Some(Read::Primary(cwd, pr)) => {
                        let answer = gh_pr_is_open(*pr, cwd);
                        if let Ok(mut out) = answers.lock() {
                            out.push(((cwd.clone(), *pr), answer));
                        }
                    }
                    Some(Read::Extra(cwd, url)) => {
                        let answer = extra_pr_is_open(url, cwd);
                        if let Ok(mut out) = extra_answers.lock() {
                            out.push((url.clone(), answer));
                        }
                    }
                }
            }));
        }
    });
    (
        answers.into_inner().unwrap_or_default(),
        extra_answers.into_inner().unwrap_or_default(),
    )
}

/// Every open do row sitting on a settled node. Every clause is a positive
/// marker: `status == "done"`; the merge question settled one of two ways -
/// `merge_status == "merged"`, a field written only when a caller resolved
/// MERGED from `gh`, or no PR ever recorded (`pr_number` null and `pr_url`
/// blank beside a null `merge_status`: a measurement or report node ships
/// no PR, so there is no merge to wait for); a recorded PR - by number or
/// by a parseable url alone, the shape [`crate::additional_prs`] reads -
/// with an unrecorded outcome still holds, and the stamp pass resolves it
/// or the hold stands. And no `additional_prs` entry still open under the
/// three settle rules ([`crate::additional_prs`]) - presence alone never
/// holds the row, and an entry no rule settles does.
pub(crate) fn stale_open_do_rows(entries: &[Value]) -> Vec<StaleDoRow> {
    let mut stale = Vec::new();
    let primaries = crate::additional_prs::primary_index(entries);
    for entry in entries {
        let Some(node_id) = RowFacts::id_of(entry) else {
            continue;
        };
        if entry.get("status").and_then(Value::as_str) != Some("done") {
            continue;
        }
        let merge = entry.get("merge_status").and_then(Value::as_str);
        let pr_url_present = entry
            .get("pr_url")
            .and_then(Value::as_str)
            .is_some_and(|u| !u.trim().is_empty());
        let pr_recorded = entry.get("pr_number").is_some_and(|v| !v.is_null()) || pr_url_present;
        if merge != Some("merged") && (merge.is_some() || pr_recorded) {
            continue;
        }
        let holds_pr = entry
            .get("additional_prs")
            .and_then(Value::as_array)
            .is_some_and(|a| {
                a.iter().any(|extra| {
                    crate::additional_prs::additional_pr_open(extra, node_id, &primaries)
                })
            });
        if holds_pr {
            continue;
        }
        for row in entry
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if graph_store::is_open_do_row(row) {
                stale.push(StaleDoRow {
                    node: node_id.to_string(),
                    harness: row
                        .get("harness")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    session_id: row
                        .get("session_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
        }
    }
    stale
}

/// The dry-run settle plan: every stale open do row a real pass would fill.
/// Reads the store; writes nothing.
#[cfg(test)]
pub(crate) fn plan_stale_do_rows(home: &AgentsHome) -> Vec<StaleDoRow> {
    let store = crate::backlog::api::Store::new(&graph_path(home));
    match crate::backlog::api::rows(&store) {
        Ok(entries) => stale_open_do_rows(&entries),
        Err(_) => Vec::new(),
    }
}

/// Fill `ended_at` on every stale open do row and KEEP the row: on a done,
/// merged node with no open additional PR there is nothing left to re-open,
/// and the session provenance (phase, harness, session id, started_at)
/// survives the retirement question. Returns `(settled, refusals)`; a settle
/// that cannot write names the refusal, never silent, and the sweep retries
/// on its next pass. The stamp records `ended_by: "reap-sweep"` because the
/// sweep INFERS the end instant rather than observing it.
///
/// The read-apply-publish cycle retries a bounded few times: `locked_mutate`
/// refuses over any foreign write between this read and this write, and the
/// fill runs fill-if-absent over a fresh read each attempt.
pub(crate) fn settle_stale_do_rows(home: &AgentsHome) -> (Vec<StaleDoRow>, Vec<(String, String)>) {
    let mut read = crate::additional_prs::gh_pr_state_reader();
    settle_stale_do_rows_with(home, &mut read)
}

/// [`settle_stale_do_rows`] over a caller-supplied reader: tests stage
/// their answers here, so no test touches the network.
pub(crate) fn settle_stale_do_rows_with(
    home: &AgentsHome,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> (Vec<StaleDoRow>, Vec<(String, String)>) {
    let (mut refusals, mut unchanged) = crate::additional_prs::stamp_pass(home, read);
    let path = graph_path(home);
    for attempt in 0..TX_ATTEMPTS {
        // The first attempt reuses the stamp pass's rows when it wrote
        // nothing; a retry follows a lost race, so it reads fresh.
        match settle_attempt(&path, unchanged.take()) {
            Ok(settled) => return (settled, refusals),
            Err(SettleRefusal::Retry(err)) if attempt + 1 < TX_ATTEMPTS => {
                let _ = err;
                std::thread::sleep(std::time::Duration::from_millis(tx_backoff_ms(attempt)));
            }
            Err(SettleRefusal::Retry(err)) => {
                let reason = format!("settle write refused: {err} (after {TX_ATTEMPTS} attempts)");
                refusals.push((String::new(), reason));
                return (Vec::new(), refusals);
            }
            Err(SettleRefusal::Fatal(reason)) => {
                refusals.push((String::new(), reason));
                return (Vec::new(), refusals);
            }
        }
    }
    unreachable!("every loop arm returns")
}

/// The whole-graph tx retry policy, one contract with the Python tx loop
/// (the store client's transaction loop):
/// sweepers are correlated by construction, so a flat delay re-lines every
/// loser up at the same instant. Full-jitter exponential delay before retry
/// attempt `attempt + 1`, uniform in [0, min(cap, base << attempt)]. A test
/// pins these values to the Python constants.
const TX_ATTEMPTS: usize = 5;
const TX_BACKOFF_BASE_MS: u64 = 50;
const TX_BACKOFF_CAP_MS: u64 = 2_000;

fn tx_backoff_ms(attempt: usize) -> u64 {
    let bound = TX_BACKOFF_CAP_MS.min(TX_BACKOFF_BASE_MS << attempt);
    let mut buf = [0u8; 8];
    // A failed entropy draw sleeps 0: the immediate retry this replaces,
    // never a panic in a sweep thread.
    if getrandom::fill(&mut buf).is_err() {
        return 0;
    }
    u64::from_le_bytes(buf) % (bound + 1)
}

/// Only the fields `stale_open_do_rows` reads: the whole-row read and model
/// round trip ran every sweep pass and was most of its cost.
pub(crate) fn settle_rows(path: &std::path::Path) -> Result<Vec<Value>, SettleRefusal> {
    crate::graph_store::read_rows_where(
        path,
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "id",
                    "status",
                    "merge_status",
                    "pr_number",
                    "pr_url",
                    "additional_prs",
                    "sessions",
                ]
                .map(str::to_string)
                .to_vec(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|err| SettleRefusal::Fatal(format!("graph unreadable: {err}")))
}

/// One fresh read of the planned row: still done, and the planned do row
/// still open. An unreadable row reads not stale, so nothing is written.
fn still_stale(path: &std::path::Path, row: &StaleDoRow) -> bool {
    let query = crate::backlog::RowQuery {
        filter: crate::backlog::api::NodeFilter {
            id_in: Some(vec![row.node.clone()]),
            ..Default::default()
        },
        fields: Some(["id", "status", "sessions"].map(str::to_string).to_vec()),
        ..Default::default()
    };
    let Ok(rows) = crate::graph_store::read_rows_where(path, &query) else {
        return false;
    };
    // With no merge or PR fields loaded, the stale rule reduces to: done,
    // with this do row still open.
    stale_open_do_rows(&rows).contains(row)
}

/// One read-apply-publish pass. The fill runs through `api::session_end`,
/// one call per stale row, so the daemon never writes the store outside the
/// store's own mutation path: every write holds the same lock and the same
/// optimistic stamp the keeper's writes hold, and a concurrent keeper write
/// surfaces as a retried conflict instead of a lost fill. `Err(Retry(_))`
/// is a lost race a fresh pass may win; `Err(Fatal(_))` is not. `Ok(_)`
/// from `session_end` with `success: false` is a row that closed under
/// another writer first - nothing this pass can fill, and not a refusal.
pub(crate) fn settle_attempt(
    path: &std::path::Path,
    preread: Option<Vec<Value>>,
) -> Result<Vec<StaleDoRow>, SettleRefusal> {
    let store = crate::backlog::api::Store::new(path);
    let entries = match preread {
        Some(entries) => entries,
        None => settle_rows(path)?,
    };
    let stale = stale_open_do_rows(&entries);
    if stale.is_empty() {
        return Ok(Vec::new()); // nothing stale: never touch the store
    }
    let mut settled = Vec::new();
    for row in &stale {
        // The plan may come from rows read before this pass's writes landed
        // elsewhere: act only on a node that still reads done with the
        // same do row open.
        if !still_stale(path, row) {
            continue;
        }
        // The instant comes from the transcript tail, not from now(): a sweep
        // running hours late must not record a finish at the wrong time.
        // None falls through to now() inside session_end, and ended_by still
        // declares the stamp as inferred.
        match crate::backlog::api::session_end(
            &store,
            &row.node,
            &row.session_id,
            "reap-sweep",
            Some("execute"),
            Some(&row.harness),
            crate::claude_adopt::transcript_stamp(&row.session_id).as_deref(),
        ) {
            Ok(payload) if payload.success => settled.push(row.clone()),
            Ok(_) => {}
            Err(err) => return Err(SettleRefusal::Retry(err.0)),
        }
    }
    Ok(settled)
}

/// Why one settle attempt did not land. A retry is a lost race; a fatal is
/// a named refusal.
pub(crate) enum SettleRefusal {
    Retry(String),
    Fatal(String),
}

/// The retire-basis prefix a release rides: `released <reason>
/// held <age>: <detail>; `. The age uses the same human clock the hold
/// lines render.
fn release_basis_prefix(reason: &str, age_s: Option<i64>, detail: &str) -> String {
    let age = age_s
        .map(crate::reap_render::human_duration)
        .unwrap_or_else(|| "unmeasured".to_string());
    format!("released {reason} held {age}: {detail}; ")
}

/// Drop each planned settle from the dry-run graph read, so the rehearsal
/// reports the outcome the real pass would produce: a planned row no longer
/// counts open.
pub(crate) fn without_settled(
    mut graph: GraphRead,
    planned: &[StaleDoRow],
    stamps: &[PrStamp],
) -> GraphRead {
    for row in planned {
        let key = row.session_id.to_ascii_lowercase();
        if let Some(nodes) = graph.open_do.get_mut(&key) {
            nodes.retain(|n| n != &row.node);
            if nodes.is_empty() {
                graph.open_do.remove(&key);
            }
        }
    }
    for stamp in stamps {
        if stamp.primary {
            // The rehearsal reads the primary's outcome as recorded, so the
            // hold line it names is the hold line the real pass answers;
            // the open-extras count is untouched.
            if let Some((merge, _, _)) = graph.pr_state.get_mut(&stamp.node) {
                *merge = Some(stamp.merge_status.to_string());
            }
            continue;
        }
        if let Some((_, _, open)) = graph.pr_state.get_mut(&stamp.node) {
            *open = open.saturating_sub(1);
        }
    }
    graph
}

/// Node id -> `(status, merge_status)` over the same read. The merge reaper's
/// doneness re-read: a node must read done AND merged before its worker's
/// rows or tree go.
/// The node states the merge reaper and the release command read: status,
/// recorded merge_status, and the count of additional_prs entries still
/// open by recorded state. The count rides so a done+merged node with an
/// open additional PR holds its cleanup request instead of retiring rows
/// behind an unmerged PR.
pub(crate) fn read_graph_node_states(
    home: &AgentsHome,
) -> Option<HashMap<String, (String, Option<String>, usize)>> {
    let entries = read_graph_rows(home)?;
    let primaries = crate::additional_prs::primary_index(&entries);
    let mut states = HashMap::new();
    for entry in entries.iter() {
        let Some(id) = RowFacts::id_of(entry) else {
            continue;
        };
        let additional = entry
            .get("additional_prs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let additional_open = additional
            .iter()
            .filter(|extra| crate::additional_prs::additional_pr_open(extra, id, &primaries))
            .count();
        states.insert(
            id.to_string(),
            (
                entry
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                entry
                    .get("merge_status")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                additional_open,
            ),
        );
    }
    Some(states)
}

/// Stop a retiring row's held process from a sync caller. The stop is async,
/// so it runs on a dedicated thread with a one-shot current-thread runtime:
/// `Handle::block_on` on the caller's own thread panics inside an ambient
/// runtime (the CLI command runs under `main`'s `block_on`, the daemon's tick
/// under `spawn_blocking`), and a fresh thread is legal in both. A runtime
/// that cannot be built fails closed: the row keeps under `stop_refused`.
pub(crate) fn stop_row_process(home: &AgentsHome, e: &state::RegistryEntry) -> bool {
    stop_row_process_with(home, e, &crate::gc_native::retire_attached_session)
}

/// The injectable body shares rm's identity-bound mux retirement.
pub(crate) fn stop_row_process_with(
    home: &AgentsHome,
    e: &state::RegistryEntry,
    retire: &dyn Fn(&str, &state::RegistryEntry) -> Result<bool, String>,
) -> bool {
    if crate::pane_stop::requires_pane_stop(e) {
        return crate::pane_stop::stop_pane_process_confirmed(e).confirmed;
    }
    // Law d-81c6da7e: only a claude background thread stops before its
    // removal (and only `rm` composes that stop now). A claude pane or
    // headless row ends like any other row. A claude row owns no worker
    // socket, so without the claude arm the socket probe below reads "down"
    // instantly and the registry row would drop while the claude daemon
    // still holds the session - the adopt-then-rm recovery the operator ran
    // 50 times.
    if crate::gc_native::stop_precedes_removal(e) {
        return crate::gc_claude_stop::stop_claude_confirmed(e);
    }
    if e.mux.is_some() {
        return mux_session_retire_stop(e, retire).confirmed;
    }
    let home = home.clone();
    let entry = e.clone();
    std::thread::spawn(crate::runtime::arm_pass::inherit_work(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|rt| rt.block_on(crate::daemon::stop_worker_confirmed_for_home(&home, &entry)))
            .unwrap_or(false)
    }))
    .join()
    .unwrap_or(false)
}

/// Record the exact session retirement, including a refusal's own reason.
fn mux_session_retire_stop(
    e: &state::RegistryEntry,
    retire: &dyn Fn(&str, &state::RegistryEntry) -> Result<bool, String>,
) -> crate::pane_stop::PaneStop {
    let server = &e.mux.as_ref().expect("mux row carries its server").session;
    let session = e.harness_session_id.as_deref().unwrap_or_default();
    match retire(server, e) {
        Ok(true) => crate::pane_stop::PaneStop {
            confirmed: true,
            detail: format!("mux session {session} panes retired on {server}"),
        },
        Ok(false) => crate::pane_stop::PaneStop {
            confirmed: true,
            detail: format!("mux session {session} panes already absent on {server}"),
        },
        Err(reason) => crate::pane_stop::PaneStop {
            confirmed: false,
            detail: format!("mux session {session} retirement failed on {server}: {reason}"),
        },
    }
}

// Positive death evidence for a claude row, read off the `claude agents
// --json --all` snapshot. The decision itself moved to
// `daemon::roster_death::row_death_reason` so rm, the merge reaper, the
// pane-stop fallback, and the sweep share one fno-first verdict; the
// sweep's own wiring (verdict plus drift event) lives in its row pass.
//
// `blocked` is NOT terminal: the session is waiting for input, so it holds.

/// The three witnesses that say a worker finished. Any one suffices: a transcript older
/// than the grace window (never at the cargo build door, which writes none), a held pid
/// that answers ESRCH, or a terminal state on the harness roster. Liveness alone never vetoes:
/// a terminal state outranks a fresh transcript. The merge reaper passes the roster's death
/// evidence as `terminal`; the sweep passes `None` and keeps its own classify-to-apply gap
/// clause on top, because only the sweep holds a classification age to compare against.
pub(crate) fn worker_finished(
    e: &state::RegistryEntry,
    age_s: Option<i64>,
    grace_secs: i64,
    terminal: Option<&str>,
) -> bool {
    let parked =
        || e.pid.is_some() && crate::test_run::build_wait_since_ms(Path::new(&e.cwd)).is_some();
    if matches!(age_s, Some(a) if a > grace_secs) && !parked() {
        return true;
    }
    if e.pid.is_some_and(crate::daemon::pid_is_gone) {
        return true;
    }
    terminal.is_some()
}

/// The stop detail for the arms whose injected seam answers a bare bool
/// (change 1): which arm ran, the session, and the registered pid.
/// The pane arm carries its own measurement; this fills the gap so a
/// confirmed-removed effect names the pid the outcome is about, and the
/// checked-in probe (`scripts/probes/reap-receipt-stop-probe.py`) reads only
/// a `pid ` token from the worker-arm text, so the claude arm's honest text
/// (change 1c) costs the probe nothing.
fn stop_row_detail(e: &state::RegistryEntry) -> Option<String> {
    if crate::gc_native::stop_precedes_removal(e) {
        let sid = e.harness_session_id.as_deref()?;
        Some(format!("claude session ended; session {sid}"))
    } else if let Some(mux) = e.mux.as_ref() {
        Some(format!("mux pane {}:{} killed", mux.session, mux.pane_id))
    } else {
        let pid = e.pid.map(|p| format!("; pid {p}")).unwrap_or_default();
        Some(format!("worker socket stop ran{pid}"))
    }
}

/// The production tree probes for a retiring row: cleanliness first, the
/// merge check only when clean, asked separately because the shared
/// `worktree_gate` door folds the two answers into one verdict.
pub(crate) fn production_tree_probe(e: &state::RegistryEntry) -> (Option<bool>, Option<bool>) {
    if !crate::daemon::is_linked_worktree(&e.cwd) {
        return (None, None);
    }
    let clean = crate::daemon::worktree_clean_probe(&e.cwd);
    if clean != Some(true) {
        return (clean, None);
    }
    (clean, crate::daemon::branch_merged(&e.cwd))
}

/// The one provenance verdict: the reverse join stays first and
/// unchanged; only a NoProvenance verdict reaches the cascade,
/// which tries the registry field, the row name, and the transcript,
/// records which source answered, and holds the row when two witnesses
/// disagree. The confirm step reads positive PR-state evidence on every
/// retire-eligible row whichever source answered: an open additional PR
/// holds, a RECORDED merge_status that is not `merged` holds, an ABSENT
/// merge_status does not hold - its absence rides the basis as unrecorded,
/// visible for audit. The registry sweep and the roster-side sweep share
/// this spelling; a second implementation would let the two sweeps
/// disagree about which rows are dead.
pub struct ProvenanceVerdict {
    pub work: WorkState,
    pub route: node_route::NodeRoute,
    pub hold: Option<ProvenanceHold>,
    pub merge_note: Vec<String>,
    /// The Open node whose RECORDED `merge_status` reads `merged`
    /// (change 6): the status field can lag the merge by minutes
    /// when reconcile is slow, and the merge evidence is already in the
    /// same graph read. `Some(node)` releases the open-work shield the way
    /// a terminal session state does; absence keeps the row, because a
    /// conservative hold is the right failure and a wrong reap is not.
    pub merged_but_open: Option<String>,
}

pub use crate::gc_open_pr_guard::{open_pr_verdict, session_open_pr, OpenPrVerdict, PrStateRead};

/// A provenance fact that contests the work verdict. The roster reaper and
/// the spawn gate hold on it; the row sweep reads only its open PR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceHold {
    /// Two sources resolved DIFFERENT nodes.
    NodeConflict { a: String, b: String },
    /// A done node whose PR state contradicts it.
    PrStateContradicts { node: String, detail: String },
    /// A done node this session drove still has an open PR on GitHub.
    OpenPr { node: String, pr: u64 },
}

impl ProvenanceHold {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProvenanceHold::NodeConflict { .. } => "sources disagree",
            ProvenanceHold::PrStateContradicts { .. } => "pr state contradicts",
            ProvenanceHold::OpenPr { .. } => "open pr",
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn provenance_verdict(
    e: &state::RegistryEntry,
    sid: &str,
    graph: &GraphRead,
    transcripts: Option<&[std::path::PathBuf]>,
    mut pr_read: Option<PrStateRead>,
) -> ProvenanceVerdict {
    let mut work = graph_store::work_state(&graph.work_index, sid);
    // The full cascade runs EVEN WHEN the reverse join answers: the later
    // sources are witnesses, not substitutes, so a source naming a
    // DIFFERENT node holds the row instead of the answer riding on the
    // first witness alone. When the join answers, the work verdict stays
    // the join's own multi-row read (every node the session names must be
    // done); only a NoProvenance route re-derives work from the resolved
    // node's stored status.
    let route = node_route::resolve(e, sid, graph, transcripts);
    if route.conflict.is_some() {
        work = WorkState::NoProvenance;
    } else if !matches!(route.source, Some(node_route::NodeSource::Sessions)) {
        work = route.work_state(&graph.statuses);
    }
    let mut hold = route
        .conflict
        .clone()
        .map(|(src, node)| ProvenanceHold::NodeConflict {
            // Both witnesses ride the hold: "sources disagree" naming
            // only the dissenting node made a reader re-derive the first half.
            a: format!(
                "{} {}",
                route.source.map(|s| s.as_str()).unwrap_or("sessions"),
                route.node.clone().unwrap_or_default()
            ),
            b: format!("{} {}", src.as_str(), node),
        });
    let mut merge_note: Vec<String> = Vec::new();
    let mut merged_but_open: Option<String> = None;
    match &work {
        WorkState::AllDone { nodes } => {
            for node in nodes {
                let (merge_status, total, open) =
                    graph.pr_state.get(node).cloned().unwrap_or((None, 0, 0));
                if open > 0 {
                    hold = Some(ProvenanceHold::PrStateContradicts {
                        node: node.clone(),
                        detail: format!("additional_prs: {open} of {total} not recorded merged"),
                    });
                    break;
                }
                // Locked Decision 2: a done node with a recorded PR and no
                // recorded merge outcome reads GitHub once. This session's
                // own `do` row on the node is the attribution gate - a
                // session that never did the work pays no network read.
                if merge_status.is_none() {
                    let drives = graph
                        .do_nodes
                        .get(&sid.to_ascii_lowercase())
                        .is_some_and(|set| set.contains(node));
                    let pr = graph.pr_number.get(node).copied().flatten();
                    if drives {
                        let read = pr_read.as_mut().map(|f| &mut **f);
                        if let (Some(pr), Some(read)) = (pr, read) {
                            match read(pr, &e.cwd) {
                                Some(true) => {
                                    hold = Some(ProvenanceHold::OpenPr {
                                        node: node.clone(),
                                        pr,
                                    });
                                    break;
                                }
                                Some(false) => {
                                    merge_note.push(format!("{node}:gh"));
                                    continue;
                                }
                                // A failed read is not evidence: the
                                // transcript-only gates decide, and the
                                // recorded backstop still guards the commit.
                                None => {
                                    merge_note.push(format!("{node}:unread"));
                                    continue;
                                }
                            }
                        }
                    }
                }
                match &merge_status {
                    Some(m) if m != "merged" => {
                        hold = Some(ProvenanceHold::PrStateContradicts {
                            node: node.clone(),
                            detail: format!("merge_status: {m}"),
                        });
                        break;
                    }
                    Some(m) => merge_note.push(format!("{node}:{m}")),
                    None => merge_note.push(format!("{node}:unrecorded")),
                }
            }
        }
        // The merge-lag window (change 6): the pr_state read used to
        // be fenced inside the AllDone arm, so the merge evidence already
        // loaded for every node was discarded on the one branch that needs
        // it. Recorded merged is positive evidence the work shipped; only
        // Some("merged") counts, everything else keeps the row. A recorded
        // merge is the LAST ship, never the whole delivery: the plan
        // completion stamp must also settle, or a nine-ship node reads
        // exactly like a finished one-ship node. An in-review node keeps
        // its worker even then: review is live delivery, not merge lag.
        WorkState::Open { node, .. } => {
            let (merge_status, _total, _open) =
                graph.pr_state.get(node).cloned().unwrap_or((None, 0, 0));
            if merge_status.as_deref() == Some("merged")
                && graph.statuses.get(node).map(String::as_str) != Some("in_review")
                && crate::backlog::promise::merged_delivery_settled(
                    graph.delivery_merged_refs.get(node).copied().unwrap_or(0),
                    graph.plan_paths.get(node).map(String::as_str),
                    Some(e.cwd.as_str()),
                )
            {
                merged_but_open = Some(node.clone());
            }
        }
        WorkState::NoProvenance => {}
    }
    ProvenanceVerdict {
        work,
        route,
        hold,
        merge_note,
        merged_but_open,
    }
}

/// What [`obligation`] reads, for one session, straight from the store at
/// this moment: `open_do` and `statuses`, every other field empty. `None`
/// when the store cannot be read.
fn read_session_obligations(home: &AgentsHome, sid: &str) -> Option<GraphRead> {
    let path = graph_path(home);
    let ids = graph_store::read_session_node_ids(&path, sid).ok()?;
    let mut entries = if ids.is_empty() {
        Vec::new()
    } else {
        let query = crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            with_blockers: true,
            ..Default::default()
        };
        graph_store::read_rows_where(&path, &query).ok()?
    };
    entries.extend(graph_store::archive_rows(
        home.root().parent().unwrap_or(home.root()),
    ));
    let mut graph = GraphRead::default();
    let mut nodes = Vec::new();
    for facts in entries.iter().filter_map(RowFacts::of) {
        let Some(node_id) = facts.id().as_str() else {
            continue;
        };
        let open = facts
            .sessions()
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| {
                graph_store::is_open_do_row(row)
                    && SessionFacts::of(row)
                        .and_then(|session| session.session_id.as_str())
                        .is_some_and(|named| named.trim().eq_ignore_ascii_case(sid))
            });
        if open {
            let status = facts.status().as_str().unwrap_or_default();
            graph
                .statuses
                .insert(node_id.to_string(), status.to_string());
            nodes.push(node_id.to_string());
        }
    }
    graph.open_do.insert(sid.to_string(), nodes);
    Some(graph)
}

/// Does this session hold an open execute row on a node that is not done?
pub(crate) fn executing_unfinished(graph: &GraphRead, sid_key: &str) -> bool {
    graph.open_do.get(sid_key).is_some_and(|nodes| {
        nodes
            .iter()
            .any(|node| graph.statuses.get(node).map(String::as_str) != Some("done"))
    })
}

/// The open do row that still obliges a session to stay. Past the idle
/// hour a do row on a done node is the stale record of finished work; a do
/// row on a node still open is fresh work, and it holds.
fn obligation(graph: &GraphRead, sid: &str, idle_hour_past: bool) -> Option<String> {
    graph
        .open_do
        .get(sid)?
        .iter()
        .find(|node| {
            !(idle_hour_past
                && graph
                    .statuses
                    .get(node.as_str())
                    .is_some_and(|s| s == "done"))
        })
        .cloned()
}

/// The report clock an unresolved transcript ages on: seconds since the
/// row's last session report, else since the row was created.
fn report_age(e: &state::RegistryEntry, now: i64) -> Option<i64> {
    e.last_report_at
        .as_deref()
        .and_then(crate::tick_ledger::parse_rfc3339_unix)
        .or_else(|| crate::tick_ledger::parse_rfc3339_unix(&e.created_at))
        .map(|at| (now - at as i64).max(0))
}

/// The hold clock: the staged transcript age when the seam
/// answered, else seconds since the row's `created_at`, else unmeasured -
/// and an unmeasured hold never escalates, because a wrong number is not a
/// clock.
fn hold_clock(age: Option<i64>, e: &state::RegistryEntry, now: i64) -> (Option<i64>, &'static str) {
    let since =
        |at: &str| crate::tick_ledger::parse_rfc3339_unix(at).map(|t| (now - t as i64).max(0));
    // A hand-started row can carry an empty created_at; its exit stamp is
    // the next stable anchor (last_reconciled_at moves on every probe).
    match age {
        Some(a) => (Some(a), "transcript quiet"),
        None => match since(&e.created_at) {
            Some(s) => (Some(s), "row created"),
            None => match e.exited_at.as_deref().and_then(since) {
                Some(s) => (Some(s), "row exited"),
                None => (None, "unmeasured"),
            },
        },
    }
}

/// Seconds since the row's recorded transcript file was last modified, or
/// `None` when no path is recorded or the file is gone. A stat reads fresher
/// than the newest timestamped entry, so it errs toward keeping.
fn transcript_file_age(e: &state::RegistryEntry, now: i64) -> Option<i64> {
    let path = e.transcript_path.as_deref().filter(|p| !p.is_empty())?;
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let secs = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    // Awake time only: a transcript last written before this boot idles from
    // the boot, never through the powered-off stretch.
    Some(crate::awake_idle_secs(secs, now))
}

/// The settle blocker an open-do-row hold names: the same pr_state
/// read the confirm step makes, so the hold line carries the why the settle
/// refused, not only the node.
fn settle_blocker_detail(graph: &GraphRead, node: &str) -> String {
    let (merge_status, total, open) = graph.pr_state.get(node).cloned().unwrap_or((None, 0, 0));
    if open > 0 {
        format!("additional_prs: {open} of {total} not recorded merged")
    } else if let Some(status) = merge_status.filter(|m| m != "merged") {
        format!("merge_status: {status}")
    } else {
        "merge_status: unrecorded".to_string()
    }
}

/// The one retirement pass without a release ruling; [`run_with_release`]
/// carries the full contract over the same injected seams.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    home: &AgentsHome,
    emitter: &EventEmitter,
    grace_secs: i64,
    dry_run: bool,
    retain_days: u64,
    read_graph: &dyn Fn(&AgentsHome) -> Option<GraphRead>,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<PathBuf>>,
    age_many: &dyn Fn(&[&state::RegistryEntry]) -> HashMap<String, Option<i64>>,
    stop_confirmed: &dyn Fn(&state::RegistryEntry) -> bool,
    surface_removal: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    mux_member: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    agents_read: &dyn Fn() -> crate::claude_roster::ClaudeAgentsSnapshot,
    tree_probe: &dyn Fn(&state::RegistryEntry) -> (Option<bool>, Option<bool>),
    prune_tree: &dyn Fn(&state::RegistryEntry) -> Option<crate::daemon::PruneOutcome>,
) -> GcSummary {
    run_with_release(
        home,
        emitter,
        grace_secs,
        dry_run,
        retain_days,
        read_graph,
        store_matches,
        age_many,
        stop_confirmed,
        surface_removal,
        mux_member,
        agents_read,
        tree_probe,
        prune_tree,
        false,
        None,
        None,
    )
}

/// [`run`] scoped to done-node rows and terminal eval rows: the bulk
/// all-clear pass (`fno agent registry reap --done`). The seams are
/// identical; the scope rides [`run_with_release`]'s `only_done`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_done_only(
    home: &AgentsHome,
    emitter: &EventEmitter,
    grace_secs: i64,
    dry_run: bool,
    retain_days: u64,
    read_graph: &dyn Fn(&AgentsHome) -> Option<GraphRead>,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<PathBuf>>,
    age_many: &dyn Fn(&[&state::RegistryEntry]) -> HashMap<String, Option<i64>>,
    stop_confirmed: &dyn Fn(&state::RegistryEntry) -> bool,
    surface_removal: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    mux_member: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    agents_read: &dyn Fn() -> crate::claude_roster::ClaudeAgentsSnapshot,
    tree_probe: &dyn Fn(&state::RegistryEntry) -> (Option<bool>, Option<bool>),
    prune_tree: &dyn Fn(&state::RegistryEntry) -> Option<crate::daemon::PruneOutcome>,
) -> GcSummary {
    run_with_release(
        home,
        emitter,
        grace_secs,
        dry_run,
        retain_days,
        read_graph,
        store_matches,
        age_many,
        stop_confirmed,
        surface_removal,
        mux_member,
        agents_read,
        tree_probe,
        prune_tree,
        true,
        None,
        None,
    )
}

/// [`run`] with a release ruling: the sweep lifts exactly one gate
/// on the matching row, and only while its current hold still equals the
/// one the release captured. Every other gate stays. Every I/O seam
/// (`read_graph`, `store_matches`, `age_many`, `stop_confirmed`,
/// `tree_probe`, `prune_tree`) is injected so a test stages the world;
/// production wiring is [`crate::gc::gc_sweep`] / [`crate::gc::gc_sweep_dry_run`].
/// `agents_read` is read at most once per sweep, lazily, only when a row
/// reaches the stop gate - steady state keeps zero subprocesses on the hot
/// path. `age_many` answers every candidate row's age in SECONDS, keyed by
/// [`row_handle`]; a row the seam does not answer reads `None`, never quiet.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_release(
    home: &AgentsHome,
    emitter: &EventEmitter,
    grace_secs: i64,
    dry_run: bool,
    retain_days: u64,
    read_graph: &dyn Fn(&AgentsHome) -> Option<GraphRead>,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<PathBuf>>,
    age_many: &dyn Fn(&[&state::RegistryEntry]) -> HashMap<String, Option<i64>>,
    stop_confirmed: &dyn Fn(&state::RegistryEntry) -> bool,
    surface_removal: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    mux_member: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    agents_read: &dyn Fn() -> crate::claude_roster::ClaudeAgentsSnapshot,
    tree_probe: &dyn Fn(&state::RegistryEntry) -> (Option<bool>, Option<bool>),
    prune_tree: &dyn Fn(&state::RegistryEntry) -> Option<crate::daemon::PruneOutcome>,
    only_done: bool,
    release: Option<&Release>,
    surface_preview: Option<&dyn Fn(&state::RegistryEntry) -> bool>,
) -> GcSummary {
    let mut summary = GcSummary::default();
    // The retention pass runs on EVERY sweep, before the empty-registry early
    // return: receipts age out on their own clock. Any receipt this pass goes
    // on to write carries `reaped_at` of now, so it can never be this
    // expiry's victim.
    if !dry_run {
        expire_reap_receipts(home, retain_days, &mut summary);
    }
    let (registry, registry_read) = match state::load_registry(&home.registry_json()) {
        Ok(r) => (r, true),
        Err(_) => (Default::default(), false),
    };
    if !registry_read {
        // A read that failed is not a census of zero: the tick must render a
        // failed sweep, not a quiet no_rows.
        summary.registry_unreadable = true;
    }
    // A forward registry reads as the subset this binary understands and
    // refuses every write, so a receipt that says `retired 0` would read as
    // "nothing was reapable" when the truth is "nothing could be written".
    // The skew rides the summary either way; `registry_unreadable` already
    // names the read-failed case, and `Default::default()` carries the
    // binary's own version, so a failed read never invents a skew here.
    summary.schema_skew = (registry.schema_version > state::REGISTRY_SCHEMA_VERSION)
        .then(|| (registry.schema_version, state::REGISTRY_SCHEMA_VERSION));
    if registry.entries.is_empty() {
        return summary; // empty registry -> nothing to sweep
    }
    let graph = read_graph(home);
    let bus = std::cell::OnceCell::new();
    let now = crate::daemon::now_epoch_secs();
    let global_claims = crate::claims_root::global_claims_dir();
    let mut claims_dirs: Vec<PathBuf> = global_claims.iter().cloned().collect();
    claims_dirs.extend(registry.entries.iter().filter_map(|row| {
        let cwd = Path::new(&row.cwd);
        if !cwd.is_absolute() {
            return None;
        }
        let local = crate::claims_root::claims_dir("reaper", Some(cwd))
            .expect("an explicit claims root always resolves");
        let base = local.parent().expect("the claims directory has a parent");
        match std::fs::metadata(base) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some(local),
        }
    }));
    claims_dirs.sort();
    claims_dirs.dedup();
    let mut claim_records = Vec::new();
    let mut unread_claims = HashMap::new();
    let mut global_claims_error = global_claims
        .is_none()
        .then(|| "global claims root is unavailable".to_string());
    // One unread local scope must not erase another scope's answered claims.
    for dir in claims_dirs {
        match crate::claims::list_in(std::slice::from_ref(&dir), None, false) {
            Ok(records) => claim_records.extend(records),
            Err(error) => {
                let detail = format!("{}: {error}", dir.display());
                if global_claims.as_ref() == Some(&dir) {
                    global_claims_error = Some(detail.clone());
                }
                unread_claims.insert(dir, detail);
            }
        }
    }
    let claim_on_done_node = |key: &str| {
        key.strip_prefix("node:").is_some_and(|node| {
            graph
                .as_ref()
                .and_then(|g| g.statuses.get(node))
                .is_some_and(|status| status == "done")
        })
    };
    let mut claims_by_session = HashMap::new();
    for rec in claim_records
        .iter()
        .filter(|rec| !claim_on_done_node(&rec.key))
    {
        let detail = format!("{} (holder {})", rec.key, rec.holder);
        if let Some(sid) = rec
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|sid| !sid.is_empty())
        {
            claims_by_session.insert(sid.to_ascii_lowercase(), detail);
            continue;
        }
        let Some(node) = rec.key.strip_prefix("node:") else {
            continue;
        };
        if let Some(graph) = &graph {
            // Legacy claims carry no session stamp; only an actual open execution supplies it.
            for (sid, nodes) in &graph.open_do {
                if nodes.iter().any(|named| named == node) {
                    claims_by_session
                        .entry(sid.clone())
                        .or_insert_with(|| detail.clone());
                }
            }
        }
    }
    // One run-row read per sweep: every receipt's enrichment reads these rows.
    let ledger = sweep_run_rows();
    let mut receipts: std::collections::BTreeMap<String, ReapReceipt> =
        std::collections::BTreeMap::new();
    // Keyed by row name -> the `created_at` we evaluated. Applied under the
    // lock ONLY when the row's current `created_at` still matches, so a
    // same-name session recreated between this snapshot and the write is
    // never clobbered by a stale name-only decision (TOCTOU).
    let mut to_retire: std::collections::BTreeMap<String, RetireOrder> =
        std::collections::BTreeMap::new();
    // The agents snapshot is read at most once per sweep, on the first row
    // that reaches the stop gate - never on the empty/kept hot path. The
    // terminal-state read (change 1) shares the memo: an Open claude
    // row triggers the same one-snapshot read, so a fleet still pays at
    // most one `claude agents` per sweep.
    let agents_memo: std::cell::RefCell<Option<crate::claude_roster::ClaudeAgentsSnapshot>> =
        std::cell::RefCell::new(None);

    // Pass 1 (change 3): prove provenance and transcript age ONCE per row,
    // so the supersession map and the row pass read the same verdict. Every
    // row but a lead is staged: removal is the default, so every row needs
    // its facts. One batched age read answers every candidate, keyed by row
    // handle; a row the seam does not answer reads None.
    let age_entries: Vec<&state::RegistryEntry> = registry
        .entries
        .iter()
        .filter(|e| e.role_level.is_none() && graph.is_some())
        .collect();
    let ages = age_many(&age_entries);
    // The PR-state reader both askers share (the AllDone confirm arm in this
    // pass and the open-PR keep in pass 2): a staged answer in the graph read
    // wins; a miss resolves through gh. The cache lives for the whole sweep,
    // keyed by cwd and PR, so two rows driving one PR pay one read.
    let pr_cache: std::cell::RefCell<HashMap<(String, u64), Option<bool>>> = Default::default();
    let extra_cache: std::cell::RefCell<HashMap<String, Option<bool>>> = Default::default();
    if let Some(graph) = graph.as_ref() {
        let quiet: Vec<&state::RegistryEntry> = age_entries
            .iter()
            .copied()
            .filter(|e| matches!(ages.get(&row_handle(e)).copied().flatten(), Some(a) if a > grace_secs))
            .collect();
        prefetch_open_pr_reads(graph, &quiet, &pr_cache, &extra_cache);
    }
    let mut pr_read_adapter = |pr: u64, cwd: &str| -> Option<bool> {
        let key = (cwd.to_string(), pr);
        if let Some(graph) = graph.as_ref() {
            if let Some(staged) = graph.pr_reads.get(&key) {
                return *staged;
            }
        }
        let hit = pr_cache.borrow().get(&key).copied();
        if let Some(cached) = hit {
            return cached;
        }
        let fresh = gh_pr_is_open(pr, cwd);
        pr_cache.borrow_mut().insert(key, fresh);
        fresh
    };
    // The additional-PR reader, keyed by url: a staged answer wins, then the
    // pass cache, then one read of the url's own repo.
    let mut extra_read_adapter = |url: &str, cwd: &str| -> Option<bool> {
        if let Some(staged) = graph.as_ref().and_then(|g| g.extra_reads.get(url)) {
            return *staged;
        }
        let hit = extra_cache.borrow().get(url).copied();
        if let Some(cached) = hit {
            return cached;
        }
        let fresh = extra_pr_is_open(url, cwd);
        extra_cache.borrow_mut().insert(url.to_string(), fresh);
        fresh
    };
    let branch_cache: std::cell::RefCell<HashMap<String, Option<Option<u64>>>> =
        std::cell::RefCell::new(HashMap::new());
    let branch_read = |cwd: &str| -> Option<Option<u64>> {
        if let Some(staged) = graph.as_ref().and_then(|g| g.branch_prs.get(cwd)) {
            return *staged;
        }
        *branch_cache
            .borrow_mut()
            .entry(cwd.to_string())
            .or_insert_with(|| crate::gc_open_pr_guard::branch_open_pr(cwd))
    };
    let mut staged: Vec<Option<(ProvenanceVerdict, Option<i64>)>> =
        Vec::with_capacity(registry.entries.len());
    // One evals-history read per pass: the terminal set joins the roster once,
    // so N eval rows cost one file read, not N.
    let finished_evals = crate::eval_reap::finished_eval_workers();
    // One read each per pass: the live rulings the pause rule reads, and the
    // sessions a lead stopped on purpose. An unreadable store pauses nothing.
    let rulings = match graph.as_ref().and_then(|g| g.staged_rulings.clone()) {
        Some(staged) => staged,
        None => crate::decision_index::default_store_live()
            .map(|index| index.rows)
            .unwrap_or_default(),
    };
    let stopped = lead_stopped_sessions(home);
    // One read per pass: the person parks that hold their registry rows.
    // An unreadable store keeps nothing: removal is the default (gc.rs),
    // so the row retires as before, and the read error is named, never
    // silent.
    let parks = match crate::park_sweep::sweep_keeps(home, now * 1000) {
        Ok(parks) => parks,
        Err(error) => {
            summary.parks_unreadable = Some(error.to_string());
            Vec::new()
        }
    };
    for e in &registry.entries {
        if e.role_level.is_some() {
            staged.push(None);
            continue;
        }
        let Some(graph) = &graph else {
            staged.push(None);
            continue;
        };
        let sid = e.harness_session_id.as_deref().unwrap_or("").trim();
        let hits = store_matches(e);
        let verdict =
            provenance_verdict(e, sid, graph, hits.as_deref(), Some(&mut pr_read_adapter));
        let age = ages.get(&row_handle(e)).copied().flatten();
        staged.push(Some((verdict, age)));
    }

    // The live-peer map (change 3): node -> (name, created_at, session
    // id) of the NEWEST spawn row on that node whose transcript is inside the
    // grace window. Both halves are positive markers - a newer spawn exists
    // and it is demonstrably live - so a lone worker is never superseded and
    // two quiet peers never sweep each other. Ties resolve by created_at then
    // name so the map never depends on registry order. The session id rides
    // so the open-PR keep can ask whether the PEER drives the PR.
    let mut live_peer: HashMap<String, (String, String, String)> = HashMap::new();
    for (e, staged_row) in registry.entries.iter().zip(staged.iter()) {
        // A corpse is never a live successor: only a spawned row's own
        // liveness can supersede a peer on the same node.
        if e.origin.as_deref() != Some("spawn") {
            continue;
        }
        let Some((verdict, age)) = staged_row else {
            continue;
        };
        let fresh = matches!(age, Some(a) if *a <= grace_secs);
        if !fresh {
            continue;
        }
        if let WorkState::Open { node, .. } = &verdict.work {
            let take = match live_peer.get(node) {
                None => true,
                Some((_, created, _)) if created.as_str() < e.created_at.as_str() => true,
                Some((name, created, _)) => {
                    created.as_str() == e.created_at.as_str() && name.as_str() < e.name.as_str()
                }
            };
            if take {
                live_peer.insert(
                    node.clone(),
                    (
                        e.name.clone(),
                        e.created_at.clone(),
                        e.harness_session_id.as_deref().unwrap_or("").to_string(),
                    ),
                );
            }
        }
    }

    let mut manifest_teams = crate::lead_state::ManifestRoleCache::new();
    for (e, staged_row) in registry.entries.iter().zip(staged.iter()) {
        let id = row_label(e);
        // The --done scope: a row whose work is neither done nor a terminal
        // eval attempt is out of scope BEFORE any gate runs, so the scoped
        // receipt renders only rows the pass actually judged.
        if only_done {
            let done_work = matches!(
                staged_row,
                Some((verdict, _)) if matches!(verdict.work, WorkState::AllDone { .. })
            );
            let finished_eval = crate::eval_reap::is_finished_eval_row(
                &e.name,
                e.harness_session_id.as_deref(),
                finished_evals.as_ref(),
            );
            if !done_work && !finished_eval {
                continue;
            }
        }
        // K4: a lead role, a team, or the user's keep mark.
        if e.role_level.is_some() || manifest_teams.holds(e) {
            summary.kept_teamed.push(id);
            continue;
        }
        if let Some(why) = crate::keep_mark::for_row(home, e) {
            summary.kept_marked.push((id, why));
            continue;
        }
        let Some(graph) = &graph else {
            summary.kept_graph_unreadable.push(id);
            continue;
        };
        let Some((verdict, age)) = staged_row else {
            // A row pass 1 did not stage: the graph read failed there too.
            summary.kept_graph_unreadable.push(id);
            continue;
        };
        let sid = e.harness_session_id.as_deref().unwrap_or("").trim();
        let hits = store_matches(e);
        let (hold_age_s, hold_age_basis) = hold_clock(*age, e, now);
        let local_claims = crate::claims_root::claims_dir("reaper", Some(Path::new(&e.cwd)))
            .expect("an explicit claims root always resolves");
        if let Some(detail) = global_claims_error
            .as_ref()
            .or_else(|| unread_claims.get(&local_claims))
        {
            summary
                .kept_other
                .push((id.clone(), "claims unreadable".into()));
            summary.holds.push(Hold {
                id,
                reason: "claims unreadable",
                detail: detail.clone(),
                age_s: hold_age_s,
                age_basis: hold_age_basis,
                escalated: false,
            });
            continue;
        }
        // K5: a typed user turn inside the attended window. The user is
        // talking to this session.
        if let Some(hold) = crate::attended::sweep_hold(
            &id,
            home,
            &bus,
            hits.clone(),
            sid,
            matches!(age, Some(a) if *a <= grace_secs),
            now,
            hold_age_s,
            hold_age_basis,
            e.spawn_payload.as_deref(),
            e.origin.as_deref(),
        ) {
            summary
                .kept_attended
                .push((hold.id.clone(), hold.detail.clone()));
            summary.holds.push(hold);
            continue;
        }
        // A stop-family release satisfies the stop gate below; the stop is
        // still issued. No other hold is left for a release to lift.
        let release_for_row = release.filter(|r| r.handle == id);
        let release_stop = release_for_row.is_some_and(Release::is_stop_family);
        let release_note = release_stop
            .then(|| {
                release_for_row.map(|r| release_basis_prefix(&r.reason, hold_age_s, &r.detail))
            })
            .flatten();
        let merge_note = verdict.merge_note.clone();
        let age = *age;
        let owns_worktree = !e.is_one_shot_ask() && crate::daemon::is_linked_worktree(&e.cwd);
        // The claude roster row, read once per sweep: the descendant guard
        // and the stop gate read its terminal state, the open-PR ladder row
        // reads its live process.
        let (roster_row, roster_carries) = if e.harness_kind() == Harness::Claude {
            let mut memo = agents_memo.borrow_mut();
            let snapshot = memo.get_or_insert_with(&agents_read);
            let carries = snapshot.carries_pids();
            let row = crate::daemon::claude_row_id(e).and_then(|rid| snapshot.find(&rid).cloned());
            (row, carries)
        } else {
            (None, false)
        };
        let roster_state = roster_row.as_ref().and_then(|row| row.state.clone());
        // `stopped` is terminal only when fno never stopped the row.
        let session_terminal = roster_state.clone().filter(|s| {
            !(s == "stopped" && e.stop.is_some())
                && crate::claude_roster::is_terminal_roster_state(s)
        });
        // Locked Decision 4: a live newer peer releases this row's open-PR
        // keep only when the PEER drives the PR (it holds a `do` row there).
        let peer_drives_pr = match &verdict.work {
            WorkState::Open { node, .. } => live_peer
                .get(node)
                .filter(|(peer_name, peer_created, _)| {
                    peer_name != &e.name && peer_created.as_str() > e.created_at.as_str()
                })
                .is_some_and(|(_, _, peer_sid)| {
                    graph
                        .do_nodes
                        .get(peer_sid.to_ascii_lowercase().as_str())
                        .is_some_and(|set| set.contains(node))
                }),
            _ => false,
        };
        let paused = match &verdict.work {
            WorkState::Open { node, status } => crate::gc::paused_reason(
                node,
                status,
                graph.projects.get(node).map(String::as_str),
                &rulings,
            ),
            _ => None,
        };
        // A lead's node park holds the seat for an answer: it never lifts
        // the open-PR keep (law D1528); the nudge ladder reads the park on
        // its own. A deferred node, a paused project and a lead stop still
        // lift the keep.
        let parked = match (&verdict.work, &paused) {
            (WorkState::Open { node, status }, Some(_))
                if !matches!(status.as_str(), "deferred" | "superseded") =>
            {
                crate::gc::node_park_with(node, &rulings, &|token| {
                    crate::numbers::resolve_node(token)
                })
            }
            _ => None,
        };
        let paused = paused.filter(|_| parked.is_none()).or_else(|| {
            stopped
                .contains(&sid.to_ascii_lowercase())
                .then(|| "stopped by its lead".to_string())
        });
        // K3 asks the PR, not the record: once the row is quiet past the
        // grace GitHub settles whether the PR still needs its driver. Only a
        // merged or closed answer releases; an unread PR state keeps, because
        // the recorded PR is the positive fact. Paused work has no driver to
        // keep, so it asks nothing.
        // Past the grace the question spans every node the session executed,
        // ended execute rows included: an open additional PR beside a merged
        // primary, or an open PR on an earlier node beside a later done one,
        // still needs its driver (law D1528). Inside the grace only the
        // current node asks, and it asks nothing of GitHub.
        // A worker with an open execute row on a node that records no PR can
        // still drive one: the PR on its branch answers, and an unread
        // answer keeps the row.
        let sid_key = sid.to_ascii_lowercase();
        let mut open_pr_unread: Option<String> = None;
        let quiet_past_grace = matches!(age, Some(a) if a > grace_secs);
        let work_node = match &verdict.work {
            WorkState::Open { node, .. } => Some(node.as_str()),
            _ => None,
        };
        let scan = match (paused.is_some(), quiet_past_grace, work_node) {
            (true, _, _) => OpenPrVerdict::None,
            (false, true, _) => session_open_pr(
                graph,
                sid,
                work_node,
                &e.cwd,
                &mut pr_read_adapter,
                &mut extra_read_adapter,
            ),
            (false, false, Some(node)) => open_pr_verdict(graph, sid, node, &e.cwd, false, None),
            (false, false, None) => OpenPrVerdict::None,
        };
        let (open_pr, pr_settled) = match scan {
            _ if paused.is_some() => (None, false),
            OpenPrVerdict::Holds { node, pr } | OpenPrVerdict::Unread { node, pr } => {
                (Some((node, pr)), false)
            }
            OpenPrVerdict::Settled { node, .. } if work_node == Some(node.as_str()) => (None, true),
            _ => match &verdict.work {
                WorkState::Open { node, .. } => {
                    let unrecorded = graph.pr_number.get(node).copied().flatten().is_none();
                    let executing = graph
                        .open_do
                        .get(&sid_key)
                        .is_some_and(|nodes| nodes.contains(node));
                    match (unrecorded && executing && quiet_past_grace).then(|| branch_read(&e.cwd))
                    {
                        Some(Some(Some(pr))) => (Some((node.clone(), pr)), false),
                        Some(None) => {
                            open_pr_unread = Some(node.clone());
                            (None, false)
                        }
                        _ => (None, false),
                    }
                }
                // A done node this session drove whose PR GitHub still reads open.
                _ => match &verdict.hold {
                    Some(ProvenanceHold::OpenPr { node, pr }) => (Some((node.clone(), *pr)), false),
                    _ => (None, false),
                },
            },
        };
        // A keep on an additional PR holds the row but rides no nudge ladder:
        // the ladder reads `fno do pr status <n>` in the row's own repo, and
        // an additional PR can live in another one.
        let held_extra = open_pr.as_ref().is_some_and(|(node, pr)| {
            graph.pr_number.get(node).copied().flatten() != Some(*pr)
                && graph
                    .open_extras
                    .get(node)
                    .is_some_and(|extras| extras.iter().any(|(n, _)| n == pr))
        });
        // A live peer releases only the keep on the node it drives.
        let peer_releases_keep = peer_drives_pr
            && open_pr
                .as_ref()
                .is_none_or(|(node, _)| work_node == Some(node.as_str()));
        // A parked row whose PRs all settled takes the paused window.
        let row_paused = paused.clone().or_else(|| {
            parked
                .clone()
                .filter(|_| open_pr.is_none() && open_pr_unread.is_none())
        });
        let pid_gone = e.pid.is_some_and(crate::daemon::pid_is_gone);
        // A transcript written inside the grace keeps the row whatever its
        // ends say, so only a quiet row pays the head and tail reads.
        let quiet = !matches!(age, Some(a) if a <= grace_secs);
        let reported_done = quiet && crate::reap_evidence::reported_done(e, now.max(0) as u64);
        // One parse of the tail serves both questions below; calling
        // `tail_done`/`waiting_on_user` separately here would read and parse
        // the same transcript tail twice.
        let tail = quiet
            .then(|| crate::reap_evidence::tail_finding(hits.as_deref(), e.harness_name()))
            .flatten();
        let row = GcRow {
            origin: e.origin.clone(),
            teamed: false,
            work: verdict.work.clone(),
            transcript_age_s: age,
            report_age_s: report_age(e, now),
            owns_worktree,
            worktree_clean: None,
            branch_merged: None,
            // An open execute row on an unfinished node is a worker's, and a
            // worker never takes the planner's window.
            planner: crate::planning_lane::signals(graph, sid, &e.name).is_some()
                && !executing_unfinished(graph, &sid_key),
            fno_skill: quiet
                .then(|| crate::reap_evidence::fno_skill(hits.as_deref()))
                .flatten(),
            tail_done: reported_done || tail.as_ref().is_some_and(|t| t.word == "done"),
            // Read from the transcript only, never OR'd with `reported_done`:
            // the whole point is to catch a self-report that disagrees with
            // the row's own tail.
            waiting_on_user: tail
                .as_ref()
                .is_some_and(crate::reap_evidence::finding_waits_on_user),
            live_claim: claims_by_session
                .get(sid.to_ascii_lowercase().as_str())
                .cloned(),
            open_pr,
            open_pr_unread,
            peer_drives_pr: peer_releases_keep,
            paused: row_paused,
            eval_finished: crate::eval_reap::is_finished_eval_row(
                &e.name,
                Some(sid),
                finished_evals.as_ref(),
            ),
            exited_age_s: e
                .exited_at
                .as_deref()
                .and_then(crate::tick_ledger::parse_rfc3339_unix)
                .map(|at| (now - at as i64).max(0)),
            person_park: parks
                .iter()
                .find(|park| park.is(sid))
                .map(|park| park.on.clone()),
        };
        let (action, reason) = gc_decide(&row, grace_secs);
        if action == GcAction::Keep {
            if let Some(r) = release_for_row {
                if release_note.is_none() {
                    summary.release_refused.push(format!(
                        "{id}: release refused: hold changed from {} ({}) to {}",
                        r.reason,
                        r.detail,
                        reason.as_ref().map_or("no hold", KeepReason::as_str)
                    ));
                }
            }
            match reason {
                Some(KeepReason::Teamed) => summary.kept_teamed.push(id),
                Some(KeepReason::Active { age_s }) => summary.kept_active.push((id, age_s)),
                Some(KeepReason::LiveClaim { detail }) => {
                    summary.kept_live_claim.push((id.clone(), detail.clone()));
                    summary.holds.push(Hold {
                        id,
                        reason: KeepReason::LiveClaim {
                            detail: detail.clone(),
                        }
                        .as_str(),
                        detail,
                        age_s: hold_age_s,
                        age_basis: hold_age_basis,
                        escalated: false,
                    });
                }
                Some(KeepReason::OpenPr { node, pr }) => {
                    let live = if e.harness_kind() == Harness::Claude {
                        // Liveness is the process: a non-terminal state with
                        // no pid behind it is a stale pre-death row.
                        roster_row
                            .as_ref()
                            .is_some_and(|r| r.has_live_process(roster_carries))
                    } else {
                        !pid_gone && !matches!(e.status, crate::AgentStatus::Exited)
                    };
                    let busy = e.harness_kind() == Harness::Claude
                        && roster_state.as_deref() == Some("working");
                    summary.kept_open_pr.push((id.clone(), node.clone()));
                    summary.holds.push(Hold {
                        id: id.clone(),
                        reason: KeepReason::OpenPr {
                            node: node.clone(),
                            pr,
                        }
                        .as_str(),
                        detail: format!("{node} #{pr}"),
                        age_s: hold_age_s,
                        age_basis: hold_age_basis,
                        escalated: false,
                    });
                    if !held_extra {
                        summary.open_pr_rows.push(OpenPrRow {
                            id,
                            session_id: e.harness_session_id.clone().unwrap_or_default(),
                            harness: e.harness_name().to_string(),
                            node,
                            pr: Some(pr),
                            cwd: e.cwd.clone(),
                            transcript_age_s: hold_age_s,
                            live,
                            busy,
                        });
                    }
                }
                Some(KeepReason::PersonPark { on }) => {
                    let detail = format!("parked on {on}");
                    summary.kept_other.push((
                        id.clone(),
                        KeepReason::PersonPark { on: on.clone() }
                            .as_str()
                            .to_string(),
                    ));
                    summary.holds.push(Hold {
                        id,
                        reason: KeepReason::PersonPark { on }.as_str(),
                        detail,
                        age_s: hold_age_s,
                        age_basis: hold_age_basis,
                        escalated: false,
                    });
                }
                // Brainstorm and NoClock render under their reason string.
                other => {
                    summary.kept_other.push((
                        id.clone(),
                        other.map(|r| r.as_str().to_string()).unwrap_or_default(),
                    ));
                }
            }
            continue;
        }
        // A parent whose live CHILD descendant exists is never retired: a
        // CHILD edge means the spawner orchestrates and waits (a lead over
        // its org, a lead over its join workers), so the parent's surface
        // must outlive the child's. A PEER edge is a handoff (a blueprint's
        // target, an advance dispatch); the spawner is done and waits on
        // nothing, so it never holds. A parent whose own harness reports a
        // terminal state is not held either: the guard's harm (a parent's
        // native surface archived while children still run) needs a RUNNING
        // parent; the shared-worktree guard below still protects a live
        // child's tree.
        if !sid.is_empty() && session_terminal.is_none() {
            if let Some(child) = crate::spawn_edge::live_child_of(e, &registry.entries) {
                summary.kept_live_descendants.push((id, row_label(child)));
                continue;
            }
        }
        // A retiring row first confirms its process is stopped: a refusal
        // keeps the row this tick and names the refusal. DRY-RUN never stops
        // anything - a rehearsal that killed the worker it rehearsed
        // retiring would be the destructive run wearing a dry flag.
        // Per-candidate freshness re-check (the fold of the reap-guard
        // finding): between classifying and applying, re-read THIS row's
        // transcript activity. Activity arrived in the window -> keep, and a
        // re-read that cannot resolve (a moved or deleted transcript) keeps
        // too: absence on re-read is not quiet. One stat, on rows already
        // classified would-retire, so the hot path pays nothing. The re-read
        // only reads, so a dry run makes it too: a rehearsal that skipped it
        // predicted retirements the live run then kept as probe-unread.
        {
            // The re-read rides the same age seam: a fresh answer for
            // THIS row, so activity inside the classify-to-apply gap keeps.
            let fresh_age = age_many(&[e]).get(&row_handle(e)).copied().flatten();
            // change 8: activity without a living writer is not
            // activity. A pid that answered ESRCH at the re-check keeps its
            // retirement even if the transcript mtime moved - the write came
            // from something else. The age and pid witnesses live in
            // `worker_finished`; the roster witness stays here as the
            // gap clause, because only this sweep compares the fresh
            // read against its classification age.
            // for a terminal row the re-check asks one question -
            // did the session write since classification. A smaller fresh
            // age IS a new write (the session came back, perhaps through a
            // mail inject); an equal-or-older one is not. An unresolved
            // re-read keeps: absence is not quiet.
            // ponytail: a write inside the same whole second as a
            // classification that already read age 0 is not seen.
            // Change 1d: the quiet witness the subprocess probe cannot
            // starve. The daemon writes inside_leg in process on every claude
            // turn hook and every codex thread turn phase, so a seq that has
            // not moved since classification says no turn report arrived -
            // quiet - where the timed-out probe answer would read active.
            // The load rides the witness's precondition: an ANSWERED probe
            // leaves both uses below unreachable, so no row pays the read.
            let fresh_seq = if fresh_age.is_none() {
                state::load_registry(&home.registry_json())
                    .ok()
                    .and_then(|fresh| {
                        fresh
                            .entries
                            .iter()
                            .find(|row| row.name == e.name)
                            .and_then(|row| row.inside_leg.as_ref().map(|leg| leg.seq))
                    })
            } else {
                None
            };
            // A live `working` report is a turn plausibly in flight: the seq
            // witness alone would read its silence as quiet and retire a
            // session whose last word was mid-Edit (2026-09-14 specimen: the
            // stop landed 146 s after a transcript that ends mid-Edit, the
            // row's badge still `working`). `is_live_at` ages the badge out,
            // so a hung turn holds only while its ttl says the report is
            // authoritative.
            let live_working = e.inside_leg.as_ref().is_some_and(|leg| {
                leg.state == crate::state::InsideLegState::Working
                    && leg.is_live_at(now.max(0) as u64)
            });
            let quiet_witness = fresh_age.is_none()
                && age.is_some()
                && e.inside_leg.is_some()
                && !live_working
                && fresh_seq == e.inside_leg.as_ref().map(|leg| leg.seq);
            // An unread probe is an unknown, never a keep: with no pid, pane
            // or report to lift it, the transcript on disk decides. A file
            // written inside the grace holds; a quiet one retires; a missing
            // one retires only when the classify pass read none either.
            let disk_age = fresh_age
                .is_none()
                .then(|| transcript_file_age(e, now))
                .flatten();
            let transcript_witness = fresh_age.is_none()
                && e.pid.is_none()
                && e.mux.is_none()
                && !live_working
                && fresh_seq == e.inside_leg.as_ref().map(|leg| leg.seq)
                && match disk_age {
                    Some(a) => a > grace_secs,
                    None => age.is_none(),
                };
            let still_quiet = worker_finished(e, fresh_age, grace_secs, None)
                || quiet_witness
                || transcript_witness
                || (session_terminal.is_some()
                    && matches!((fresh_age, age), (Some(now_a), Some(then_a)) if now_a >= then_a));
            if !still_quiet {
                match fresh_age {
                    Some(age_now) => summary.kept_active.push((id, age_now)),
                    None => {
                        // the silent keep dies here. An unanswered
                        // probe with no lifting witness is a NAMED hold -
                        // never kept_active, never an invented age 0.
                        let detail = match (e.inside_leg.as_ref(), fresh_seq) {
                            _ if live_working => {
                                "truth probe answered nothing within its bound; a live working report is on the row"
                                    .to_string()
                            }
                            _ if disk_age.is_some() => format!(
                                "truth probe answered nothing within its bound; the transcript on disk was written {}s ago",
                                disk_age.unwrap_or_default()
                            ),
                            (None, _) => {
                                "truth probe answered nothing within its bound; no inside-leg report on the row"
                                    .to_string()
                            }
                            (Some(leg), Some(new_seq)) => format!(
                                "truth probe answered nothing within its bound; inside-leg seq moved {} -> {new_seq}",
                                leg.seq
                            ),
                            (Some(leg), None) => format!(
                                "truth probe answered nothing within its bound; inside-leg seq moved {} -> absent",
                                leg.seq
                            ),
                        };
                        summary.kept_probe_unread.push((id.clone(), detail.clone()));
                        summary.holds.push(Hold {
                            id,
                            reason: "probe unread",
                            detail,
                            age_s: hold_age_s,
                            age_basis: hold_age_basis,
                            escalated: false,
                        });
                    }
                }
                continue;
            }
        }
        //
        // Positive death evidence decides BEFORE any stop is attempted, off
        // one lazy snapshot read per sweep (claude rows only: the evidence
        // instrument is claude's roster). A finished claude agent never
        // leaves the roster, so for it the stop's own absence-confirmation
        // can never arrive; the evidence is the proof instead.
        let death = if e.harness_kind() == Harness::Claude {
            let mut memo = agents_memo.borrow_mut();
            let snapshot = memo.get_or_insert_with(&agents_read);
            let (death, drift) = crate::daemon::roster_death::row_death_and_drift(e, snapshot);
            if death.is_none() {
                if let Some(detail) = drift {
                    // fno holds the row live the vendor would retire: the
                    // disagreement is one operator event, never an override.
                    let _ = emitter.emit(
                        "row_liveness_drift",
                        &json!({"row": row_handle(e), "detail": detail}),
                    );
                }
            }
            death
        } else {
            None
        };
        // A claude thread the roster no longer lists: the real stop confirms
        // on that same read without acting, so the rehearsal may promise it.
        let claude_stop_proven = dry_run
            && death.is_none()
            && crate::gc_native::stop_precedes_removal(e)
            && crate::gc_claude_stop::already_gone(e);
        // The 2026-09-08 shape (dry promised nine, real retired zero): a dry
        // run never promises a claude stop it holds no evidence for.
        if dry_run
            && death.is_none()
            && e.harness_kind() == Harness::Claude
            && !release_stop
            && !claude_stop_proven
        {
            let detail = "no terminal roster state and no dead pid; a dry run does not \
                 promise a stop it cannot prove"
                .to_string();
            if let Some(r) = release_for_row {
                if release_note.is_none() {
                    summary.release_refused.push(format!(
                        "{id}: release refused: hold changed from {} ({}) to needs live stop ({detail})",
                        r.reason, r.detail
                    ));
                }
            }
            summary.needs_live_stop.push((id.clone(), detail.clone()));
            summary.holds.push(Hold {
                id,
                reason: "needs live stop",
                detail,
                age_s: hold_age_s,
                age_basis: hold_age_basis,
                escalated: false,
            });
            continue;
        }
        // the same honesty for pane rows. The precheck answers what
        // the real run's stop will answer - already-stopped retires, a live
        // pid is a kill no dry run may promise, an unprovable pid is a
        // refusal both runs share. No release lift here: a release
        // satisfies only the stop_on_death seam, and the pane stop never
        // consults that seam, so the real pane stop refuses under one and
        // the dry run must predict that.
        let mut pane_stop_proven = false;
        if dry_run && e.substrate.as_deref() == Some("pane") {
            match crate::pane_stop::precheck_pane_stop(e) {
                // Already stopped is positive read-only stop evidence: the
                // observation carries it, so staging advances the row to
                // the next gate instead of holding it as unproven.
                crate::pane_stop::PanePrecheck::AlreadyStopped(_) => {
                    pane_stop_proven = true;
                }
                crate::pane_stop::PanePrecheck::NeedsKill => {
                    let detail = "pane pid is running; a dry run does not promise a kill \
                                  it cannot prove"
                        .to_string();
                    if let Some(r) = release_for_row {
                        if release_note.is_none() {
                            summary.release_refused.push(format!(
                                "{id}: release refused: hold changed from {} ({}) to needs live stop ({detail})",
                                r.reason, r.detail
                            ));
                        }
                    }
                    summary.needs_live_stop.push((id.clone(), detail.clone()));
                    summary.holds.push(Hold {
                        id,
                        reason: "needs live stop",
                        detail,
                        age_s: hold_age_s,
                        age_basis: hold_age_basis,
                        escalated: false,
                    });
                    continue;
                }
                crate::pane_stop::PanePrecheck::Unprovable(detail) => {
                    if let Some(r) = release_for_row {
                        if release_note.is_none() {
                            summary.release_refused.push(format!(
                                "{id}: release refused: hold changed from {} ({}) to stop refused ({detail})",
                                r.reason, r.detail
                            ));
                        }
                    }
                    summary.stop_refused.push((id.clone(), detail.clone()));
                    summary.holds.push(Hold {
                        id,
                        reason: "stop refused",
                        detail,
                        age_s: hold_age_s,
                        age_basis: hold_age_basis,
                        escalated: false,
                    });
                    continue;
                }
            }
        }
        // The stop-family release still ISSUES the stop: the seam
        // runs, the receipt records the outcome, and the release satisfies
        // the gate whether or not absence confirms. `None` when death
        // evidence already answered or no release rides.
        let release_stop_outcome: Option<bool> = if release_stop && death.is_none() {
            Some(stop_confirmed(e))
        } else {
            None
        };
        // Death evidence satisfies the stop. It wraps the callee's seam here,
        // in the caller that owns the snapshot, so the shared signature is
        // untouched.
        let stop_on_death =
            |entry: &state::RegistryEntry| death.is_some() || release_stop || stop_confirmed(entry);
        // An open do row the decision already saw is stale and no longer
        // holds a row past its window, so the re-checks yield to it. A row
        // the decision saw none on stays checked: a do row that opens before
        // the stop is fresh work, and it holds.
        let released = graph.open_do.contains_key(&sid.to_ascii_lowercase());
        let idle_hour_past = true;
        // The stop gate's read-only answer, folded here where the evidence
        // lives: harness death state, a stop-family release, or the pane
        // precheck's already-stopped. Staging decides with it, and the
        // rehearsal never has to fire the stop to learn what this already
        // knows.
        let stop_observation =
            if death.is_some() || release_stop || pane_stop_proven || claude_stop_proven {
                StopObservation::Proven
            } else {
                StopObservation::Unproven
            };
        let dry_surface_clear = dry_run && surface_preview.is_some_and(|preview| preview(e));
        let staged = match stage_session_retirement(
            home,
            e,
            ledger.as_deref(),
            if dry_run {
                RetireMode::DryRun
            } else {
                RetireMode::Apply
            },
            stop_observation,
            dry_surface_clear,
            released,
            idle_hour_past,
            &stop_on_death,
            &crate::gc_native::retire_attached_session,
            surface_removal,
            mux_member,
            &mut receipts,
            store_matches,
            Some(retire_rule(&row, grace_secs)),
        ) {
            Ok(staged) => staged,
            Err(refusal) => {
                match refusal {
                    RetireRefusal::StopRefused(reason) => {
                        // A claude row with no death evidence names the missing
                        // evidence, not just the unconfirmed stop: the refusal
                        // says what would have satisfied it.
                        let reason = if death.is_none() && e.harness_kind() == Harness::Claude {
                            "no death evidence (no terminal roster state, no dead pid) and the \
                         stop did not confirm; row kept for retry"
                                .into()
                        } else {
                            reason
                        };
                        summary.stop_refused.push((id.clone(), reason.clone()));
                        summary.holds.push(Hold {
                            id,
                            reason: "stop refused",
                            detail: reason,
                            age_s: hold_age_s,
                            age_basis: hold_age_basis,
                            escalated: false,
                        });
                    }
                    RetireRefusal::NativeRemoval(reason) => {
                        summary.stop_refused.push((id.clone(), reason.clone()));
                        summary.holds.push(Hold {
                            id,
                            reason: "stop refused",
                            detail: reason,
                            age_s: hold_age_s,
                            age_basis: hold_age_basis,
                            escalated: false,
                        });
                    }
                    RetireRefusal::NoReceipt(reason) => summary.kept_no_receipt.push((id, reason)),
                    RetireRefusal::GraphObligation(node) => {
                        summary.kept_open_do_row.push((id.clone(), node.clone()));
                        let detail = match graph.statuses.get(&node).map(String::as_str) {
                            Some("done") | None => settle_blocker_detail(graph, &node),
                            Some(status) => format!(
                                "node status {status}: a session on unmerged work never retires"
                            ),
                        };
                        summary.holds.push(Hold {
                            id,
                            reason: "open do row",
                            detail,
                            age_s: hold_age_s,
                            age_basis: hold_age_basis,
                            escalated: false,
                        });
                    }
                    // the rehearsal's unevaluatable stop lands where the
                    // prechecks land - held, named, never promised.
                    RetireRefusal::StopUnproven(reason) => {
                        summary.needs_live_stop.push((id.clone(), reason.clone()));
                        summary.holds.push(Hold {
                            id,
                            reason: "needs live stop",
                            detail: reason,
                            age_s: hold_age_s,
                            age_basis: hold_age_basis,
                            escalated: false,
                        });
                    }
                    RetireRefusal::GraphUnreadable => summary.kept_graph_unreadable.push(id),
                }
                continue;
            }
        };
        // a dry-run row whose remaining gate needs a mutation is
        // named where it stands - never planted in to_retire, so neither
        // retired nor pruned can count it.
        if let StagedRetirement::Unverified(gate) = staged {
            summary.dry_run_unverified.push((id, gate));
            continue;
        }
        // The tree probes run only now, on a row already retiring: steady
        // state has no such rows, so no subprocess runs on the hot path.
        let mut probed = row;
        if owns_worktree {
            let (clean, merged) = tree_probe(e);
            probed.worktree_clean = clean;
            probed.branch_merged = merged;
        }
        let tree = tree_action(&probed);
        // The retire basis names the route: a retirement nobody can
        // audit is the failure this string prevents. Every AllDone row gets
        // the audit line - the sessions route included - so one policy has
        // one spelling.
        let via = verdict
            .route
            .source
            .unwrap_or(node_route::NodeSource::Sessions);
        // Why the policy retired it: the transcript tail, a finished eval,
        // or the idle window it sat past.
        let window = crate::gc::idle_window(&probed, grace_secs);
        let why = if reported_done {
            "session report says done".to_string()
        } else if probed.tail_done {
            "transcript ends in a promise".to_string()
        } else if probed.eval_finished {
            "eval attempt finished".to_string()
        } else {
            let idle = probed
                .transcript_age_s
                .or(probed.report_age_s)
                .unwrap_or_default();
            format!("idle {idle}s, past the {window}s window")
        };
        let mut basis = match &probed.work {
            WorkState::AllDone { nodes } => {
                let named = format!("every named node done: {}", nodes.join(", "));
                let mut note = format!("via {}", via.as_str());
                if !verdict.route.agreeing.is_empty() {
                    let names: Vec<&str> = verdict
                        .route
                        .agreeing
                        .iter()
                        .map(node_route::NodeSource::as_str)
                        .collect();
                    note.push_str(&format!(", agreeing: {}", names.join(", ")));
                }
                note.push_str(&format!("; merge_status: {}", merge_note.join(", ")));
                format!("{named} ({note})")
            }
            WorkState::Open { node, status } => format!("node {node} {status}; {why}"),
            _ => why,
        };
        // The release rides the audit line: what was ruled, how old
        // the hold was, an unconfirmed stop named as such, and an unread
        // PR read marked where a reader audits the retirement.
        if let Some(note) = &release_note {
            basis = format!("{note}{basis}");
        }
        if release_stop_outcome == Some(false) {
            basis.push_str("; stop issued, unconfirmed");
        }
        let worktree = if probed.owns_worktree {
            Some(e.cwd.clone())
        } else {
            None
        };
        match tree {
            TreeAction::KeepDirty => summary.kept_dirty.push((id.clone(), e.cwd.clone())),
            TreeAction::KeepUnmerged => summary.kept_unmerged.push((id.clone(), e.cwd.clone())),
            TreeAction::KeepUnprobed => summary.kept_unprobed.push((id.clone(), e.cwd.clone())),
            _ => {}
        }
        to_retire.insert(
            e.name.clone(),
            RetireOrder {
                id,
                basis,
                created_at: e.created_at.clone(),
                tree,
                worktree,
                released,
                idle_hour_past,
                via_release: release_note.is_some(),
                // A driving peer owns the PR, and paused work has no driver
                // to wait on, so the guard yields as it does to a settled PR.
                pr_settled_live: pr_settled || peer_drives_pr || paused.is_some(),
            },
        );
    }

    // A cwd another live row still occupies is never pruned out from under
    // it, and two rows retiring on the SAME cwd this pass still prune it
    // exactly once - `owns_worktree` above answers only "does THIS row's
    // own cwd look like a linked worktree", nothing about who else sits
    // there.
    let mut prune_by_cwd: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (name, order) in to_retire.iter() {
        if order.tree == TreeAction::Prune {
            if let Some(cwd) = &order.worktree {
                prune_by_cwd
                    .entry(cwd.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
    }
    for (cwd, names) in prune_by_cwd {
        // `min_by_key` over `registry.entries` (unordered) rather than
        // `find`: with two or more live occupants, the reported holder name
        // must be deterministic across runs, not whichever the vec order
        // happens to surface first.
        let occupant = registry
            .entries
            .iter()
            .filter(|e| e.cwd == cwd && !to_retire.contains_key(&e.name))
            .min_by_key(|e| &e.name);
        if let Some(occupant) = occupant {
            let holder = row_label(occupant);
            for name in names {
                if let Some(order) = to_retire.get_mut(&name) {
                    order.tree = TreeAction::None;
                    summary
                        .kept_shared_tree
                        .push((order.id.clone(), holder.clone()));
                }
            }
        } else if names.len() > 1 {
            // Both rows retire together: the tree goes with the first, the
            // rest own nothing left to prune.
            for name in names.iter().skip(1) {
                if let Some(order) = to_retire.get_mut(name) {
                    order.tree = TreeAction::None;
                }
            }
        }
    }

    if to_retire.is_empty() {
        return summary;
    }
    if dry_run {
        for order in to_retire.values() {
            summary
                .retired
                .push((order.id.clone(), order.basis.clone()));
            if order.tree == TreeAction::Prune {
                if let Some(path) = &order.worktree {
                    summary.pruned.push((order.id.clone(), path.clone()));
                }
            }
        }
        return summary;
    }

    let report = commit_retirements(
        home,
        emitter,
        "gc_sweep",
        &registry.entries,
        &mut to_retire,
        &receipts,
        prune_tree,
    );
    summary.retired = report.retired;
    summary.pruned = report.pruned;
    summary.prune_failed = report.prune_failed;
    summary.kept_no_receipt.extend(report.kept_no_receipt);
    summary.kept_shared_tree.extend(report.kept_shared_tree);
    summary
}

/// The obligation re-check used by [`stage_session_retirement`]: an open do
/// row naming this session that opened since the decision means fresh work
/// was assigned, and stopping the session would kill it while the commit
/// gate "holds" a corpse. The re-read runs in BOTH modes - a rehearsal that
/// skips it promises retirements the real run refuses on the very row the
/// obligation names. An unreadable read is its own refusal, never a silent
/// no-obligation. A session-shaped release (terminal harness state, a live
/// newer peer, a parked node, a recorded merge) has finished its own story
/// on this node, so it skips the re-check: holding the row here would
/// re-hold every released row one gate later, on the very obligation the
/// release just resolved.
fn check_no_fresh_obligation(
    home: &AgentsHome,
    e: &state::RegistryEntry,
    session_released: bool,
    idle_hour_past: bool,
) -> Result<(), RetireRefusal> {
    if session_released {
        return Ok(());
    }
    let sid = e
        .harness_session_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let graph = read_session_obligations(home, &sid).ok_or(RetireRefusal::GraphUnreadable)?;
    if let Some(node) = obligation(&graph, &sid, idle_hour_past) {
        return Err(RetireRefusal::GraphObligation(node));
    }
    Ok(())
}

/// The SESSION half of one retirement, shared by the scheduled sweep and the
/// merge trigger so exactly one sequence exists: build and PERSIST the
/// resumable receipt first, then confirm the stop, then apply the native
/// ACTIVE-SURFACE removal, appending each typed effect as it lands
/// (task 1.1). Preserve-before-effects: a crash after an effect has
/// run leaves a receipt on disk naming it, instead of a removal nothing
/// recorded.
///
/// The stop refusal keeps the row for retry, and so does a `failed` or `kept`
/// (unverified) native outcome: a retirement applies only when every
/// applicable effect positively confirmed (or measured not-applicable). A
/// refusal path still rewrites the receipt it staged, so the on-disk record
/// carries the effect that refused.
/// DRY-RUN stops nothing and applies nothing - a rehearsal that killed the
/// worker it rehearsed retiring would be the destructive run wearing a dry
/// flag - and it evaluates the read-only gates with the real run:
/// the graph obligation is re-read in both modes, and every gate a mutation
/// would answer is named - [`StagedRetirement::Unverified`] or
/// [`RetireRefusal::StopUnproven`] - instead of implied passed. Silence
/// about a skipped gate reads identical to a gate that passed.
pub(crate) fn stage_session_retirement(
    home: &AgentsHome,
    e: &state::RegistryEntry,
    ledger_rows: Option<&[Value]>,
    mode: RetireMode,
    stop_observation: StopObservation,
    dry_surface_clear: bool,
    session_released: bool,
    idle_hour_past: bool,
    stop_confirmed: &dyn Fn(&state::RegistryEntry) -> bool,
    mux_retire: &dyn Fn(&str, &state::RegistryEntry) -> Result<bool, String>,
    surface_removal: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    mux_member: &dyn Fn(&state::RegistryEntry) -> crate::daemon::CascadeOutcome,
    receipts: &mut std::collections::BTreeMap<String, ReapReceipt>,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<std::path::PathBuf>>,
    // Which `gc::retire_rule` named this row, when the caller already holds
    // a `gc_decide` verdict for it (the idle sweep). `None` for a door that
    // retires on a different basis entirely (merge-reap, a test seam).
    retire_rule: Option<String>,
) -> Result<StagedRetirement, RetireRefusal> {
    let ledger = ledger_rows
        .and_then(|rows| ledger_entry_in(rows, e.harness_session_id.as_deref().unwrap_or("")));
    // Each staged row reads the store for its own session only, never a
    // snapshot. The commit-level re-check remains as the second belt for
    // the effects-to-registry-drop span, where holding is harmless.
    check_no_fresh_obligation(home, e, session_released, idle_hour_past)?;
    // The record precedes the effects: a receipt that cannot be built or
    // persisted refuses BEFORE the harness is touched, so no effect ever
    // fires without its recovery record already on disk (AC3-EDGE).
    let mut receipt =
        match build_reap_receipt(e, ledger, crate::receipt::Writer::GcSweep, store_matches) {
            Ok(receipt) => receipt,
            Err(reason) => return Err(RetireRefusal::NoReceipt(reason)),
        };
    receipt.retire_rule = retire_rule;
    if mode == RetireMode::DryRun {
        // the rehearsal never fires an effect, and it does not
        // report a row as retiring while a mutation-only gate stands
        // unevaluated between it and a real retirement. The stop gate the
        // caller already read answers here. The active-surface removal is
        // known only when the caller's read-only preview proved both native
        // effects are no-ops; any other row lands in the sweep's
        // dry_run_unverified bucket - named, never in retired.
        return match stop_observation {
            StopObservation::Unproven => Err(RetireRefusal::StopUnproven(
                "no positive stop evidence; a dry run does not promise a stop \
                 it cannot prove"
                    .into(),
            )),
            StopObservation::Proven => {
                receipts.insert(e.name.clone(), receipt);
                Ok(if dry_surface_clear {
                    StagedRetirement::Retired
                } else {
                    StagedRetirement::Unverified("active-surface removal was not evaluated".into())
                })
            }
        };
    }
    if let Err(err) = write_reap_receipt(home, &receipt) {
        return Err(RetireRefusal::NoReceipt(format!(
            "receipt did not persist: {err}"
        )));
    }
    // Physical workers need pid proof; thread views retire by exact session.
    let pane_stop = if crate::pane_stop::requires_pane_stop(e) {
        Some(crate::pane_stop::stop_pane_process_confirmed(e))
    } else if e.mux.is_some() {
        Some(mux_session_retire_stop(e, mux_retire))
    } else {
        None
    };
    let stopped = pane_stop
        .as_ref()
        .map(|s| s.confirmed)
        .unwrap_or_else(|| stop_confirmed(e));
    // change 1: a confirmed stop names what it stopped. The pane arm
    // carries what actually ran; the other arms go through the
    // injected bool seam, so the detail names the arm and the row's
    // registered pid - the process the outcome is about - and the checked-in
    // probe verifies that pid reads gone.
    let stop_detail = pane_stop.as_ref().map(|s| s.detail.clone()).or_else(|| {
        if stopped {
            stop_row_detail(e)
        } else {
            None
        }
    });
    receipt
        .effects
        .push(crate::gc_native::stop_outcome_effect(stopped, stop_detail));
    if !stopped {
        let _ = write_reap_receipt(home, &receipt);
        return Err(RetireRefusal::StopRefused(
            pane_stop
                .map(|s| s.detail)
                .unwrap_or_else(|| "the stop did not confirm; row kept for retry".into()),
        ));
    }
    // Effect 2: the ACTIVE-SURFACE removal (task 3): claude's agent
    // list, codex's session index, cursor-agent's worker servers - through
    // the same cascade `rm` walks, typed outcome recorded.
    let outcome = surface_removal(e);
    let applied = outcome.satisfies_applied();
    receipt
        .effects
        .push(outcome.effect_record("active-surface"));
    if !applied {
        let _ = write_reap_receipt(home, &receipt);
        return Err(RetireRefusal::NativeRemoval(
            "the native active-surface removal did not confirm".into(),
        ));
    }
    // Effect 3: the MUX-MEMBER retirement through the shared mux
    // squad store. A `failed` or `kept` outcome holds the row for retry,
    // the same shape as the active-surface hold above.
    let mux_outcome = mux_member(e);
    let mux_applied = mux_outcome.satisfies_applied();
    receipt
        .effects
        .push(mux_outcome.effect_record("mux-member"));
    if !mux_applied {
        let _ = write_reap_receipt(home, &receipt);
        return Err(RetireRefusal::NativeRemoval(format!(
            "the mux member retirement did not confirm: {}",
            mux_outcome.detail().unwrap_or_default()
        )));
    }
    // Effect 4: the resumability evidence, measured off the receipt itself.
    receipt.effects.push(resume_evidence_effect(&receipt));
    let _ = write_reap_receipt(home, &receipt);
    receipts.insert(e.name.clone(), receipt);
    Ok(StagedRetirement::Retired)
}

/// The evidence verdict when no receipt could be built at all: not
/// resumable, and the basis names the absence instead of borrowing one.
pub(crate) fn resume_evidence_effect_unbuilt() -> EffectRecord {
    EffectRecord {
        op: "resume-evidence".into(),
        outcome: "failed".into(),
        detail: Some("no-receipt".to_string()),
        at: crate::daemon::now_rfc3339_like(),
    }
}

/// The resume-evidence op, measured off the staged receipt: the resume
/// tokens are present AND at least one located transcript exists on disk.
/// A declared terminal receipt records recovery as not applicable.
/// The `detail` carries the measured basis, so the event's `resumable`
/// answer is auditable rather than a bare yes: `transcript-present`,
/// `no-transcript`, or `no-resume-form`. A `failed` outcome does not hold
/// the row (the session is already stopped); it marks the receipt
/// unverifiable so the gate refuses it rather than certifying a retirement
/// nothing can recover (AC6-EDGE).
pub(crate) fn resume_evidence_effect(receipt: &ReapReceipt) -> EffectRecord {
    if let Some(reason) = receipt.resume_unavailable_reason() {
        return EffectRecord {
            op: "resume-evidence".into(),
            outcome: "not-applicable".into(),
            detail: Some(format!("not resumable: {reason}")),
            at: crate::daemon::now_rfc3339_like(),
        };
    }
    let transcript_exists = receipt.native_locator.as_ref().is_some_and(|loc| {
        loc.get("transcripts")
            .and_then(Value::as_array)
            .is_some_and(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|p| std::path::Path::new(p).exists())
            })
    });
    let has_resume_form = !receipt.resume_argv.is_empty();
    let (confirmed, basis) = match (has_resume_form, transcript_exists) {
        (true, true) => (true, "transcript-present"),
        (true, false) => (false, "no-transcript"),
        (false, _) => (false, "no-resume-form"),
    };
    EffectRecord {
        op: "resume-evidence".into(),
        outcome: if confirmed {
            "confirmed-removed".into()
        } else {
            "failed".into()
        },
        detail: Some(basis.to_string()),
        at: crate::daemon::now_rfc3339_like(),
    }
}

/// The WRITE half of a retirement set, shared by the scheduled sweep and the
/// merge trigger: re-check the graph obligation under the commit, persist
/// every receipt, drop the rows under one registry write guarded by
/// `created_at`, then account and emit only for the names the write really
/// removed.
///
/// `caller` names the emitter's error op so a failed write says which door it
/// came through. `to_retire` is drained of every order whose receipt refused
/// to persist: the receipt is the recovery path, so no receipt means no
/// removal.
pub(crate) fn commit_retirements(
    home: &AgentsHome,
    emitter: &EventEmitter,
    caller: &str,
    entries: &[state::RegistryEntry],
    to_retire: &mut std::collections::BTreeMap<String, RetireOrder>,
    receipts: &std::collections::BTreeMap<String, ReapReceipt>,
    prune_tree: &dyn Fn(&state::RegistryEntry) -> Option<crate::daemon::PruneOutcome>,
) -> CommitReport {
    let mut report = CommitReport::default();
    // The obligation re-check (task 1.3): between the decision and
    // this write, a node can gain an OPEN do row naming one of these
    // sessions - the decision's evidence is stale by exactly the age of the
    // graph read. One extra read per commit, and a commit only happens when
    // rows are actually retiring, so steady state pays nothing. A failed
    // re-read keeps every row: a read that cannot answer is not evidence
    // the obligation is gone.
    match read_graph_entries(home) {
        None => {
            for order in to_retire.values() {
                report.kept_no_receipt.push((
                    order.id.clone(),
                    "graph unreadable at commit; every row kept".to_string(),
                ));
            }
            to_retire.clear();
            return report;
        }
        Some(graph) => {
            let held: Vec<(String, String)> = to_retire
                .iter()
                // a session-shaped release outranks the row's own
                // stale do row here too, the same yield the stage-time
                // re-check makes.
                .filter(|(_, order)| !order.released)
                .filter_map(|(name, order)| {
                    let entry = entries.iter().find(|e| &e.name == name)?;
                    let sid = entry
                        .harness_session_id
                        .as_deref()?
                        .trim()
                        .to_ascii_lowercase();
                    obligation(&graph, &sid, order.idle_hour_past).map(|node| (name.clone(), node))
                })
                .collect();
            for (name, node) in held {
                if let Some(order) = to_retire.remove(&name) {
                    report.kept_no_receipt.push((
                        order.id,
                        format!("graph obligation opened after the decision: {node}"),
                    ));
                }
            }
            // The open-PR reap guard: a driver row whose node still
            // carries an open PR without a recorded termination is kept
            // and resumed, never reaped (see gc_open_pr_guard).
            report
                .kept_no_receipt
                .extend(crate::gc_open_pr_guard::hold_open_pr_reaps(
                    home, emitter, caller, entries, to_retire, &graph,
                ));
        }
    }
    // Persist every receipt BEFORE the write drops its row: the ordering IS
    // the losslessness. A receipt that will not write holds its row for the
    // next sweep instead.
    to_retire.retain(|name, _| {
        let Some(receipt) = receipts.get(name) else {
            report
                .kept_no_receipt
                .push((name.clone(), "no staged receipt".to_string()));
            return false;
        };
        match write_reap_receipt(home, receipt) {
            Ok(()) => true,
            Err(err) => {
                let id = if receipt.short_id.is_empty() {
                    receipt.row_name.clone()
                } else {
                    receipt.short_id.clone()
                };
                report
                    .kept_no_receipt
                    .push((id, format!("receipt did not persist: {err}")));
                false
            }
        }
    });
    if to_retire.is_empty() {
        return report;
    }
    // Names actually removed under the lock (identity still matched), so the
    // emit + summary report only what really happened.
    let retiring: std::collections::BTreeSet<String> = to_retire.keys().cloned().collect();
    let write = state::update_registry_retiring(&home.registry_json(), &retiring, |r| {
        // `run`'s snapshot is stop-confirmation, receipt-write, and probe
        // seconds old by the time a prune fires, so revalidate shared-cwd
        // occupancy under the lock; ties among rows retiring this pass were
        // settled in `run`, so only a row NOT in `to_retire` is a fresh occupant.
        for order in to_retire.values_mut() {
            if order.tree != TreeAction::Prune {
                continue;
            }
            let Some(cwd) = &order.worktree else {
                continue;
            };
            let occupant = r
                .entries
                .iter()
                .filter(|other| &other.cwd == cwd && !retiring.contains(&other.name))
                .min_by_key(|other| &other.name);
            if let Some(occupant) = occupant {
                order.tree = TreeAction::None;
                report
                    .kept_shared_tree
                    .push((order.id.clone(), row_label(occupant)));
            }
        }
        r.entries.retain(|e| {
            let Some(order) = to_retire.get(&e.name) else {
                return true;
            };
            if order.created_at != e.created_at {
                return true; // a replacement session owns this name now
            }
            report.retired_names.insert(e.name.clone());
            false
        });
    });
    match write {
        Ok(()) => {
            // The receipt's node join: the dispatch grammar answers
            // first and unchanged; everything it misses resolves through the
            // one cascade the sweep already trusts (node_route: the sessions
            // witness, the registry field, then the name route) instead of a
            // second name parser. The source that answered rides the event as
            // node_resolution, so a null receipt names its reason: a graph
            // that cannot be read answers "none", the same null as before.
            let graph_join = read_graph_entries(home);
            for e in entries {
                let Some(order) = to_retire.get(&e.name) else {
                    continue;
                };
                if !report.retired_names.contains(&e.name) {
                    continue;
                }
                // Dispatch accounting, unchanged from the exit-stamp era: a
                // removed row that drove a dispatch loop without a recorded
                // termination emits `node_failed` so the failure-streak
                // ledger stays honest; a failed write restores the row.
                let node_id = crate::daemon::dispatch_node_id(&e.name);
                let mut target_session_id = None;
                let mut termination_event = false;
                let mut accounted = true;
                if let Some(node_id) = node_id.as_deref() {
                    match crate::daemon::dispatch_termination(home, e, node_id) {
                        crate::daemon::DispatchTermination::Found(session_id) => {
                            target_session_id = Some(session_id);
                            termination_event = true;
                        }
                        crate::daemon::DispatchTermination::Absent(session_id) => {
                            target_session_id = session_id;
                            if let Err(err) = crate::daemon::record_dead_dispatch(
                                home,
                                e,
                                node_id,
                                target_session_id.as_deref(),
                            ) {
                                accounted = false;
                                let _ = emitter.emit(
                                    "daemon_recovery_error",
                                    &json!({
                                        "op": "record_dead_dispatch",
                                        "short_id": e.short_id,
                                        "error": err,
                                        "restore_error":
                                            crate::daemon::restore_unaccounted_row(home, e).err(),
                                    }),
                                );
                            }
                        }
                        crate::daemon::DispatchTermination::Unknown(err) => {
                            accounted = false;
                            let _ = emitter.emit(
                                "daemon_recovery_error",
                                &json!({
                                    "op": "observe_dead_dispatch_termination",
                                    "short_id": e.short_id,
                                    "error": err,
                                    "restore_error":
                                        crate::daemon::restore_unaccounted_row(home, e).err(),
                                }),
                            );
                        }
                    }
                }
                if !accounted {
                    report.retired_names.remove(&e.name);
                    continue;
                }
                let (receipt_node, node_resolution) = match node_id.as_deref() {
                    Some(node) => (Some(node.to_string()), "name"),
                    None => graph_join
                        .as_ref()
                        .map(|g| {
                            let sid = e.harness_session_id.as_deref().unwrap_or("").trim();
                            node_route::resolve(e, sid, g, None)
                        })
                        .and_then(|route| {
                            route.node.map(|node| {
                                let source = route.source.map(|s| s.as_str()).unwrap_or("none");
                                (Some(node), source)
                            })
                        })
                        .unwrap_or((None, "none")),
                };
                let _ = emitter.emit("agent_row_reaped", &{
                    // `resumable` is the receipt's measured resume-evidence
                    // verdict, never a constant: a retirement whose transcript
                    // is gone reports `no-transcript` instead of promising a
                    // resume nothing can deliver.
                    let (resumable, resumable_basis) = receipts
                        .get(&e.name)
                        .and_then(|receipt| {
                            receipt
                                .effects
                                .iter()
                                .find(|eff| eff.op == "resume-evidence")
                        })
                        .map(|eff| {
                            (
                                eff.outcome == "confirmed-removed",
                                eff.detail
                                    .clone()
                                    .unwrap_or_else(|| "unmeasured".to_string()),
                            )
                        })
                        .unwrap_or((false, "no-receipt".to_string()));
                    let mut event = json!({
                        "short_id": e.short_id,
                        "name": e.name,
                        "node_id": receipt_node,
                        "node_resolution": node_resolution,
                        "session_id": target_session_id,
                        "termination_event": termination_event,
                        "harness": e.harness_name(),
                        "harness_session_id": e.harness_session_id,
                        "basis": order.basis,
                        "resumable": resumable,
                        "resumable_basis": resumable_basis,
                    });
                    // The release names itself as the remover: a
                    // retirement an operator ruling applied is auditable
                    // as one.
                    if order.via_release {
                        event["remover"] = json!("reap --release");
                    }
                    event
                });
                report.retired.push((order.id.clone(), order.basis.clone()));
                crate::gc_open_pr_guard::alert_open_pr_reap(
                    home,
                    receipt_node.as_deref(),
                    graph_join.as_ref(),
                    e,
                );
                if order.tree == TreeAction::Prune {
                    // The same door a human removal walks (production: gate +
                    // merge check + `git worktree remove`; the branch
                    // survives). The callback's own answer decides the
                    // bucket - the order that asked for a prune is not proof
                    // one happened.
                    match prune_tree(e) {
                        Some(crate::daemon::PruneOutcome::Removed(path)) => {
                            report.pruned.push((order.id.clone(), path))
                        }
                        Some(crate::daemon::PruneOutcome::Kept(reason)) => {
                            report.prune_failed.push((order.id.clone(), reason))
                        }
                        None => report
                            .prune_failed
                            .push((order.id.clone(), "the row owns no linked worktree".into())),
                    }
                }
            }
            let retired = entries
                .iter()
                .filter(|e| report.retired_names.contains(&e.name));
            for (node, error) in crate::phase_close::close_retired_rows(home, retired) {
                let _ = emitter.emit(
                    "daemon_recovery_error",
                    &json!({"op": "close_retired_rows", "node": node, "error": error}),
                );
            }
        }
        Err(err) => {
            let _ = emitter.emit(
                "daemon_recovery_error",
                &json!({"op": caller, "error": err.to_string()}),
            );
            // Nothing was removed; report no retirements (no event/disk
            // divergence), and name every staged row so the real sweep
            // reports what it held where the dry run reported it.
            report.retired.clear();
            report.pruned.clear();
            report.prune_failed.clear();
            report.retired_names.clear();
            for order in to_retire.values() {
                report
                    .kept_no_receipt
                    .push((order.id.clone(), format!("registry write refused: {err}")));
            }
        }
    }
    report
}

/// Expire receipts older than `retain_days` in the sweep that also writes
/// them: one pass both records and prunes. A receipt whose `reaped_at` is
/// missing or unparseable is KEPT and named: a failed read is not evidence of
/// age, and deleting on one destroys the handle this store exists to
/// preserve.
fn expire_reap_receipts(home: &AgentsHome, retain_days: u64, summary: &mut GcSummary) {
    let dir = home.root().join("reap-receipts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return; // nothing was ever written: no store, no expiry
    };
    let now = row_timestamp(Some(&Value::String(crate::daemon::now_rfc3339_like())));
    let Some(now) = now else {
        return; // the clock itself unreadable: prune nothing
    };
    let window_secs = retain_days.saturating_mul(86_400);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let read = std::fs::read(&path)
            .map_err(|e| format!("receipt unreadable: {e}"))
            .and_then(|raw| {
                serde_json::from_slice::<ReapReceipt>(&raw)
                    .map_err(|e| format!("receipt malformed: {e}"))
            });
        let mut receipt = match read {
            Ok(receipt) => receipt,
            Err(reason) => {
                summary.kept_receipts.push((name, reason));
                continue;
            }
        };
        let reaped = match row_timestamp(Some(&Value::String(receipt.reaped_at.clone()))) {
            Some(ts) => ts,
            None => {
                summary.kept_receipts.push((
                    name,
                    "reaped_at missing or unparseable; a failed read is not evidence of age"
                        .to_string(),
                ));
                continue;
            }
        };
        let age_secs = (now - reaped).num_seconds().max(0) as u64;
        if age_secs > window_secs {
            // Past the window: strip the expendable detail, keep the identity
            // core. The mapping this store exists to preserve outlives the
            // operation log (AC2-HP); deleting the file would destroy the
            // only recovery record for a session that may still be resumable.
            if expire_receipt_details(&mut receipt) {
                // Rewrite IN PLACE: the expiry's job is to age THIS file's
                // expendable detail, not to mint a second receipt at the
                // canonical key while the original keeps its stale copy.
                let body = match serde_json::to_vec_pretty(&receipt) {
                    Ok(body) => body,
                    Err(err) => {
                        summary
                            .kept_receipts
                            .push((name, format!("expiry rewrite failed: {err}")));
                        continue;
                    }
                };
                match std::fs::write(&path, body) {
                    Ok(()) => summary.expired_receipts.push(name),
                    Err(err) => summary
                        .kept_receipts
                        .push((name, format!("expiry rewrite failed: {err}"))),
                }
            }
            // Nothing expendable left: the receipt is already the identity
            // core only; leave it byte-identical and name it as kept.
            else {
                summary
                    .kept_receipts
                    .push((name, "past retention window; identity core kept".into()));
            }
        }
    }
}

fn lock_name(shared_root: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(shared_root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

#[cfg(unix)]
fn opened_path_matches(file: &std::fs::File, path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let opened = file.metadata()?;
    let current = std::fs::symlink_metadata(path)?;
    Ok((opened.dev(), opened.ino()) == (current.dev(), current.ino()))
}

#[cfg(not(unix))]
fn opened_path_matches(_file: &std::fs::File, _path: &std::path::Path) -> std::io::Result<bool> {
    Ok(true)
}

fn state_path(shared_root: &std::path::Path, path: &std::path::Path) -> String {
    lock_name(shared_root, path)
}

fn keep_state_file(summary: &mut StateReapFamilySummary, path: String, reason: impl Into<String>) {
    summary.kept.push(StateReapKept {
        path,
        reason: reason.into(),
    });
}

fn observe_age(summary: &mut StateReapFamilySummary, age_s: u64) {
    summary.oldest_age_s = Some(summary.oldest_age_s.unwrap_or(0).max(age_s));
}

fn record_state_file_action(
    path: &std::path::Path,
    display_path: String,
    bytes: u64,
    age_s: u64,
    apply: bool,
    summary: &mut StateReapFamilySummary,
    remove: &dyn Fn(&std::path::Path) -> std::io::Result<()>,
) {
    let entry = StateReapEntry {
        path: display_path.clone(),
        bytes,
        age_s,
    };
    if !apply {
        summary.would_delete += 1;
        summary.bytes = summary.bytes.saturating_add(bytes);
        summary.would_delete_entries.push(entry);
        return;
    }
    match remove(path) {
        Ok(()) => {
            summary.deleted += 1;
            summary.bytes = summary.bytes.saturating_add(bytes);
            summary.deleted_entries.push(entry);
        }
        Err(err) => keep_state_file(summary, display_path, format!("delete failed: {err}")),
    }
}

fn read_state_dir(
    shared_root: &std::path::Path,
    dir: &std::path::Path,
    summary: &mut StateReapFamilySummary,
) -> Option<std::fs::ReadDir> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            keep_state_file(
                summary,
                state_path(shared_root, dir),
                format!("read directory failed: {err}"),
            );
            None
        }
    }
}

fn reap_mtime_family(
    shared_root: &std::path::Path,
    dir: &std::path::Path,
    retain_days: u64,
    accept: Option<&dyn Fn(&str) -> bool>,
    apply: bool,
    summary: &mut StateReapFamilySummary,
) {
    let Some(entries) = read_state_dir(shared_root, dir, summary) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let window_secs = retain_days.saturating_mul(86_400);
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                keep_state_file(
                    summary,
                    state_path(shared_root, dir),
                    format!("read entry failed: {err}"),
                );
                continue;
            }
        };
        let path = entry.path();
        if let Some(keep) = accept {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !keep(name) {
                continue;
            }
        }
        summary.scanned += 1;
        let display_path = state_path(shared_root, &path);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => {
                keep_state_file(summary, display_path, format!("metadata failed: {err}"));
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(err) => {
                keep_state_file(summary, display_path, format!("metadata failed: {err}"));
                continue;
            }
        };
        let age_s = now.duration_since(modified).unwrap_or_default().as_secs();
        observe_age(summary, age_s);
        if age_s <= window_secs {
            keep_state_file(summary, display_path, "within retention window");
            continue;
        }
        record_state_file_action(
            &path,
            display_path,
            metadata.len(),
            age_s,
            apply,
            summary,
            &|p: &std::path::Path| std::fs::remove_file(p),
        );
    }
}

/// The eval claude-config `projects/` roots hold one dir per trial cwd that
/// a pinned claude eval worker wrote. An aged dir is a transcript of a run
/// that ended; a bare file at the root is not a transcript dir, so the
/// family never touches one. Same window as the locks (`locks_retain_days`).
/// The temp folders of bounded codex workers are whole dirs too, and each turn
/// that fno starts renews the one of its worker.
fn reap_dirs_family(
    shared_root: &std::path::Path,
    dir: &std::path::Path,
    retain_days: u64,
    apply: bool,
    summary: &mut StateReapFamilySummary,
) {
    let Some(entries) = read_state_dir(shared_root, dir, summary) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let window_secs = retain_days.saturating_mul(86_400);
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                keep_state_file(
                    summary,
                    state_path(shared_root, dir),
                    format!("read entry failed: {err}"),
                );
                continue;
            }
        };
        let path = entry.path();
        // Whole dirs only, and the removal is `remove_dir_all`: the entries
        // are transcript dirs, not files the file remover should touch.
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        summary.scanned += 1;
        let display_path = state_path(shared_root, &path);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => {
                keep_state_file(summary, display_path, format!("metadata failed: {err}"));
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(err) => {
                keep_state_file(summary, display_path, format!("metadata failed: {err}"));
                continue;
            }
        };
        let age_s = now.duration_since(modified).unwrap_or_default().as_secs();
        observe_age(summary, age_s);
        if age_s <= window_secs {
            keep_state_file(summary, display_path, "within retention window");
            continue;
        }
        record_state_file_action(
            &path,
            display_path,
            crate::reclaim::tree_bytes(&path),
            age_s,
            apply,
            summary,
            &|p: &std::path::Path| std::fs::remove_dir_all(p),
        );
    }
}

/// A claim temp file lives microseconds in the happy path: created,
/// hardlinked onto the .lock, unlinked. One that outlives a day is residue
/// from a holder killed in that gap. Deliberately not a config leaf - the
/// margin is five orders of magnitude and a knob would need six mirrors.
const CLAIM_TMP_RETAIN_DAYS: u64 = 1;

/// Both temp shapes the claim writers mint: `.claim-tmp-*` from the exclusive
/// create (claims.rs create_via_link, io.py atomic_create_exclusive) and
/// `<key>.lock.tmp.<pid>.<seq>` from claims.rs atomic_replace. Neither is ever
/// a live lock, so neither belongs to any other family.
fn is_claim_tmp(name: &str) -> bool {
    name.starts_with(".claim-tmp-") || name.contains(".lock.tmp.")
}

fn reap_pr_status_rows(
    shared_root: &Path,
    dir: &Path,
    retain_days: u64,
    apply: bool,
    summary: &mut StateReapFamilySummary,
) {
    let Some(entries) = read_state_dir(shared_root, dir, summary) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let window_secs = retain_days.saturating_mul(86_400);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        summary.scanned += 1;
        let name = state_path(shared_root, &path);
        let row = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) => {
                keep_state_file(summary, name, format!("open failed: {error}"));
                continue;
            }
        };
        let metadata = match row.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                keep_state_file(summary, name, format!("metadata failed: {error}"));
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(error) => {
                keep_state_file(summary, name, format!("metadata failed: {error}"));
                continue;
            }
        };
        let age_s = now.duration_since(modified).unwrap_or_default().as_secs();
        observe_age(summary, age_s);
        if age_s <= window_secs {
            keep_state_file(summary, name, "within retention window");
            continue;
        }
        let lock_path = path.with_extension("lock");
        // A writer creates the sidecar before it touches the row, so no sidecar
        // means no writer to serialize against. Requiring one here would strand
        // every row whose lock aged out first: locks_retain_days is shorter than
        // pr_status_cache_retain_days, and the lock family sweeps after this one.
        if !lock_path.exists() {
            match opened_path_matches(&row, &path) {
                Ok(true) => record_state_file_action(
                    &path,
                    name,
                    metadata.len(),
                    age_s,
                    apply,
                    summary,
                    &|p: &std::path::Path| std::fs::remove_file(p),
                ),
                Ok(false) => keep_state_file(summary, name, "path replaced"),
                Err(error) => {
                    keep_state_file(summary, name, format!("path revalidation failed: {error}"))
                }
            }
            continue;
        }
        let lock = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(false)
            .truncate(false)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(error) => {
                keep_state_file(summary, name, format!("row lock unavailable: {error}"));
                continue;
            }
        };
        if let Err(error) = lock.try_lock() {
            keep_state_file(summary, name, format!("row lock held: {error}"));
            continue;
        }
        match opened_path_matches(&row, &path) {
            Ok(true) => record_state_file_action(
                &path,
                name,
                metadata.len(),
                age_s,
                apply,
                summary,
                &|p: &std::path::Path| std::fs::remove_file(p),
            ),
            Ok(false) => keep_state_file(summary, name, "path replaced"),
            Err(error) => {
                keep_state_file(summary, name, format!("path revalidation failed: {error}"))
            }
        }
        let _ = lock.unlock();
    }
}

/// `<x>.lock`: the per-file lock shape every pre-existing lock family
/// holds.
fn is_lock_extension(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        == Some("lock")
}

/// The cursor dirs add the bare `.lock` the one-per-dir writer lock uses: a
/// hidden file carries no extension in `Path` terms, so the extension-only
/// shape would skip it and a stale dir lock would outlive every window.
fn is_cursor_lock_name(name: &str) -> bool {
    name == ".lock" || is_lock_extension(name)
}

fn reap_lock_family(
    shared_root: &std::path::Path,
    dir: &std::path::Path,
    retain_days: u64,
    accept: &dyn Fn(&str) -> bool,
    apply: bool,
    summary: &mut StateReapFamilySummary,
    before_revalidate: &dyn Fn(&std::path::Path),
) {
    let Some(entries) = read_state_dir(shared_root, dir, summary) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let window_secs = retain_days.saturating_mul(86_400);
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                keep_state_file(
                    summary,
                    state_path(shared_root, dir),
                    format!("read entry failed: {err}"),
                );
                continue;
            }
        };
        let path = entry.path();
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !accept(file_name) {
            continue;
        }
        summary.scanned += 1;
        let name = state_path(shared_root, &path);
        let direct = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata.file_type().is_file(),
            Err(err) => {
                keep_state_file(summary, name, format!("metadata failed: {err}"));
                continue;
            }
        };
        if !direct {
            keep_state_file(summary, name, "not a direct file");
            continue;
        }
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(err) => {
                keep_state_file(summary, name, format!("open failed: {err}"));
                continue;
            }
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(err) => {
                keep_state_file(summary, name, format!("metadata failed: {err}"));
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(err) => {
                keep_state_file(summary, name, format!("metadata failed: {err}"));
                continue;
            }
        };
        let age_s = now.duration_since(modified).unwrap_or_default().as_secs();
        observe_age(summary, age_s);
        if age_s <= window_secs {
            keep_state_file(summary, name, "within retention window");
            continue;
        }
        if metadata.len() != 0 {
            keep_state_file(summary, name, "nonzero lock file");
            continue;
        }
        if let Err(err) = file.try_lock() {
            let reason = match err {
                std::fs::TryLockError::WouldBlock => "held".to_string(),
                std::fs::TryLockError::Error(err) => format!("flock failed: {err}"),
            };
            keep_state_file(summary, name, reason);
            continue;
        }
        before_revalidate(&path);
        match opened_path_matches(&file, &path) {
            Ok(true) => record_state_file_action(
                &path,
                name,
                metadata.len(),
                age_s,
                apply,
                summary,
                &|p: &std::path::Path| std::fs::remove_file(p),
            ),
            Ok(false) => keep_state_file(summary, name, "path replaced"),
            Err(err) => keep_state_file(summary, name, format!("path revalidation failed: {err}")),
        }
        let _ = file.unlock();
    }
}

/// The one roster of state-reap families: name plus summary, in struct
/// field order. Totals, the failure predicate, the `state_reap` event
/// payload and both reap renderers read this, so a new family folds into
/// all of them through one place. The exhaustive destructuring is the
/// guard: a ninth family field fails to compile here instead of silently
/// missing every consumer.
pub fn state_reap_families(
    summary: &StateFilesReapSummary,
) -> [(&'static str, &StateReapFamilySummary); 9] {
    let StateFilesReapSummary {
        expired_claims,
        plan_locks,
        agent_locks,
        announce_cursor_locks,
        rules_seen_locks,
        eval_projects,
        pr_status_cache,
        claim_tmp,
        worker_temps,
        totals: _,
        applied: _,
        dry_run: _,
        skip_reason: _,
    } = summary;
    [
        ("expired_claims", expired_claims),
        ("plan_locks", plan_locks),
        ("agent_locks", agent_locks),
        ("announce_cursor_locks", announce_cursor_locks),
        ("rules_seen_locks", rules_seen_locks),
        ("eval_projects", eval_projects),
        ("pr_status_cache", pr_status_cache),
        ("claim_tmp", claim_tmp),
        ("worker_temps", worker_temps),
    ]
}

fn state_reap_totals(summary: &StateFilesReapSummary) -> StateReapTotals {
    let families = state_reap_families(summary);
    StateReapTotals {
        scanned: families.iter().map(|(_, family)| family.scanned).sum(),
        deleted: families.iter().map(|(_, family)| family.deleted).sum(),
        would_delete: families.iter().map(|(_, family)| family.would_delete).sum(),
        bytes: families.iter().map(|(_, family)| family.bytes).sum(),
        oldest_age_s: families
            .iter()
            .filter_map(|(_, family)| family.oldest_age_s)
            .max(),
        kept: families.iter().map(|(_, family)| family.kept.len()).sum(),
    }
}

struct StateReapRoots {
    claims_root: PathBuf,
    claims_dir: PathBuf,
    locks_dir: PathBuf,
    agents_root: PathBuf,
    agents_dir: PathBuf,
    state_root: PathBuf,
    pr_status_dir: PathBuf,
    announce_cursors_dir: PathBuf,
    rules_seen_dir: PathBuf,
    eval_projects_dirs: Vec<PathBuf>,
}

/// The cursor dir the announce writers resolve through the layout table:
/// the family names the resolver's answer, never a parent join.
fn cursor_state_dir(state_root: &std::path::Path, name: &str) -> PathBuf {
    crate::state_layout::place_dir(state_root, name).unwrap_or_else(|| state_root.join(name))
}

/// The eval claude-config `projects/` dirs the sweep targets: the legacy
/// `<state>/evals/claude-config/projects` while it exists, plus the layout
/// table's `evals` row. The pin's own resolver (the legacy-first ladder in
/// `evals_claude_config_dir`) answers one of these, so a residue root is
/// swept even after its run's reads move to the layout answer.
fn eval_projects_dirs(state_root: &std::path::Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let legacy = state_root
        .join("evals")
        .join("claude-config")
        .join("projects");
    if legacy.is_dir() {
        dirs.push(legacy);
    }
    if let Some(evals) = crate::state_layout::place_dir(state_root, "evals") {
        dirs.push(evals.join("claude-config").join("projects"));
    }
    dirs
}

/// The rows of the PR status cache, each kind's own folder, and their locks.
fn reap_pr_status_family(
    roots: &StateReapRoots,
    config: &crate::agents_config::StateReapConfig,
    apply: bool,
    family: &mut StateReapFamilySummary,
) {
    reap_pr_status_rows(
        &roots.state_root,
        &roots.pr_status_dir,
        config.pr_status_cache_retain_days,
        apply,
        family,
    );
    for kind in crate::pr_status::memo::KINDS {
        reap_pr_status_rows(
            &roots.state_root,
            &roots.pr_status_dir.join(kind),
            config.pr_status_cache_retain_days,
            apply,
            family,
        );
    }
    reap_lock_family(
        &roots.state_root,
        &roots.pr_status_dir,
        config.locks_retain_days,
        &is_lock_extension,
        apply,
        family,
        &|_| {},
    );
}

fn reap_state_files_with_roots(
    roots: StateReapRoots,
    config: crate::agents_config::StateReapConfig,
    apply: bool,
) -> StateFilesReapSummary {
    let mut summary = StateFilesReapSummary {
        applied: apply && config.enabled,
        dry_run: !apply,
        ..Default::default()
    };
    if !config.enabled {
        summary.skip_reason = Some("disabled".to_string());
        return summary;
    }
    reap_mtime_family(
        &roots.claims_root,
        &roots.claims_dir.join(".expired"),
        config.expired_claims_retain_days,
        None,
        apply,
        &mut summary.expired_claims,
    );
    reap_mtime_family(
        &roots.claims_root,
        &roots.claims_dir,
        CLAIM_TMP_RETAIN_DAYS,
        Some(&is_claim_tmp),
        apply,
        &mut summary.claim_tmp,
    );
    // The machine locks folder is the resolver's answer itself, never a
    // parent join: after the state-root retarget the join would name the
    // legacy spelling and the sweep would silently stop reaching the locks.
    reap_lock_family(
        roots
            .locks_dir
            .parent()
            .unwrap_or(roots.locks_dir.as_path()),
        &roots.locks_dir,
        config.locks_retain_days,
        &is_lock_extension,
        apply,
        &mut summary.plan_locks,
        &|_| {},
    );
    reap_lock_family(
        &roots.agents_root,
        &roots.agents_dir.join("locks"),
        config.locks_retain_days,
        &is_lock_extension,
        apply,
        &mut summary.agent_locks,
        &|_| {},
    );
    // The cursor dirs hold the one dir lock each writer takes, plus every
    // per-file `<session>.json.lock` older builds minted and nothing
    // removed. Same retention as the machine locks; the try_lock guard is
    // what keeps a live writer's held dir lock.
    reap_lock_family(
        &roots.state_root,
        &roots.announce_cursors_dir,
        config.locks_retain_days,
        &is_cursor_lock_name,
        apply,
        &mut summary.announce_cursor_locks,
        &|_| {},
    );
    reap_lock_family(
        &roots.state_root,
        &roots.rules_seen_dir,
        config.locks_retain_days,
        &is_cursor_lock_name,
        apply,
        &mut summary.rules_seen_locks,
        &|_| {},
    );
    // Eval claude-config projects: one family over the legacy dir while it
    // exists plus the layout answer, whole dirs past locks_retain_days.
    for dir in &roots.eval_projects_dirs {
        reap_dirs_family(
            &roots.state_root,
            dir,
            config.locks_retain_days,
            apply,
            &mut summary.eval_projects,
        );
    }
    reap_dirs_family(
        &roots.agents_root,
        &crate::state_layout_home::worker_temps_dir(&roots.agents_root),
        config.locks_retain_days,
        apply,
        &mut summary.worker_temps,
    );
    reap_pr_status_family(&roots, &config, apply, &mut summary.pr_status_cache);
    summary.totals = state_reap_totals(&summary);
    summary
}

/// Test/injected-home entry point. Production callers use
/// [`reap_state_files_for_cwd`] so each family follows its canonical resolver.
pub fn reap_state_files(
    home: &AgentsHome,
    config: crate::agents_config::StateReapConfig,
    apply: bool,
) -> StateFilesReapSummary {
    let Some(root) = home.root().parent() else {
        let mut summary = StateFilesReapSummary::default();
        summary.skip_reason = Some("state root unavailable".into());
        return summary;
    };
    reap_state_files_with_roots(
        StateReapRoots {
            claims_root: root.to_path_buf(),
            claims_dir: root.join("claims"),
            locks_dir: crate::state_layout::place(root, "locks"),
            agents_root: root.to_path_buf(),
            agents_dir: root.join("agents"),
            state_root: root.to_path_buf(),
            pr_status_dir: crate::state_layout::home_of(root, "cache/pr-status"),
            announce_cursors_dir: cursor_state_dir(root, "announce-cursors"),
            rules_seen_dir: cursor_state_dir(root, "rules-seen"),
            eval_projects_dirs: eval_projects_dirs(root),
        },
        config,
        apply,
    )
}

/// Production entry point: claims, machine locks, agent locks, and PR cache
/// remain independent roots instead of inheriting `FNO_AGENT_HOME`'s parent.
pub fn reap_state_files_for_cwd(
    home: &AgentsHome,
    cwd: &std::path::Path,
    config: crate::agents_config::StateReapConfig,
    apply: bool,
) -> StateFilesReapSummary {
    let Some(claims_root) = crate::claims::global_claims_root() else {
        return unavailable_state_reap("claims root unavailable");
    };
    let Some(claims_dir) = crate::claims::claims_dir_for(None) else {
        return unavailable_state_reap("claims root unavailable");
    };
    let Some(locks_dir) = crate::agents_config::machine_locks_dir() else {
        return unavailable_state_reap("machine locks root unavailable");
    };
    let Some(state_root) = crate::agents_config::state_dir(cwd) else {
        return unavailable_state_reap("state root unavailable");
    };
    let Some(pr_status_dir) = crate::agents_config::pr_status_cache_dir(cwd) else {
        return unavailable_state_reap("PR-status cache root unavailable");
    };
    reap_state_files_with_roots(
        StateReapRoots {
            claims_root,
            claims_dir,
            locks_dir,
            agents_root: home.root().parent().unwrap_or(home.root()).to_path_buf(),
            agents_dir: home.root().to_path_buf(),
            announce_cursors_dir: cursor_state_dir(&state_root, "announce-cursors"),
            rules_seen_dir: cursor_state_dir(&state_root, "rules-seen"),
            eval_projects_dirs: eval_projects_dirs(&state_root),
            state_root,
            pr_status_dir,
        },
        config,
        apply,
    )
}

fn unavailable_state_reap(reason: &str) -> StateFilesReapSummary {
    StateFilesReapSummary {
        skip_reason: Some(reason.into()),
        ..Default::default()
    }
}

pub fn state_reap_has_failures(summary: &StateFilesReapSummary) -> bool {
    summary.skip_reason.is_some()
        || state_reap_families(summary)
            .iter()
            .flat_map(|(_, family)| family.kept.iter())
            .any(|kept| {
                kept.reason.contains("failed")
                    || kept.reason.contains("unavailable")
                    || kept.reason.contains("revalidation")
            })
}

fn row_timestamp(value: Option<&Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    let raw = value?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

/// The machine journal's run rows, read ONCE per sweep. Best-effort: no
/// store or an unreadable one answers None and every receipt stands on its
/// row's own fields. Tests inject their own rows when building receipts.
pub(crate) fn sweep_run_rows() -> Option<Vec<Value>> {
    let journal = crate::decision_index::default_state_path("").join("events.jsonl");
    crate::event_store::runs::query_runs(&journal, &Default::default()).ok()
}

/// The run row naming `session_id` in its `sessions`, if any.
pub(crate) fn ledger_entry_in<'a>(rows: &'a [Value], session_id: &str) -> Option<&'a Value> {
    rows.iter().find(|r| {
        r.get("sessions")
            .and_then(Value::as_array)
            .is_some_and(|sessions| sessions.iter().any(|s| s.as_str() == Some(session_id)))
    })
}

#[cfg(test)]
#[path = "gc_sweep_tests.rs"]
mod tests;
