//! What does the PR look like: its state, its CI conclusion, and the one read that fills them.

use super::*;

/// PR state vocabulary (fu-4faa3d). Parsed once at the read_pr_info boundary.
/// `as_str()` reproduces the exact legacy strings so the fingerprint (which
/// persists across fires in events.jsonl) stays byte-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PrState {
    Open,
    Merged,
    Closed,
    /// No PR, or an unrecognized gh state string (fail-closed, AC5-EDGE).
    #[default]
    None,
}

impl PrState {
    pub(super) fn from_gh_str(s: &str) -> Self {
        match s {
            "OPEN" => PrState::Open,
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Closed,
            _ => PrState::None,
        }
    }

    pub(super) fn as_str(&self) -> &'static str {
        match self {
            PrState::Open => "OPEN",
            PrState::Merged => "MERGED",
            PrState::Closed => "CLOSED",
            PrState::None => "none",
        }
    }

    pub(super) fn is_open_or_merged(&self) -> bool {
        matches!(self, PrState::Open | PrState::Merged)
    }
}

/// CI conclusion vocabulary (fu-4faa3d). `render()` reproduces the exact
/// legacy strings ("FAILURE:{name}" carries the failing check name).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum CiConclusion {
    Success,
    /// Failing check name when one was identified.
    Failure(Option<String>),
    Pending,
    /// CI read skipped via ci.declared_none.
    Skipped,
    /// No checks found (fail-closed unless declared_none).
    #[default]
    None,
}

impl CiConclusion {
    pub(super) fn render(&self) -> String {
        match self {
            CiConclusion::Success => "SUCCESS".to_string(),
            CiConclusion::Failure(Some(name)) => format!("FAILURE:{name}"),
            CiConclusion::Failure(None) => "FAILURE".to_string(),
            CiConclusion::Pending => "PENDING".to_string(),
            CiConclusion::Skipped => "skipped".to_string(),
            CiConclusion::None => "none".to_string(),
        }
    }

    pub(super) fn is_ok(&self) -> bool {
        matches!(self, CiConclusion::Success | CiConclusion::Skipped)
    }
}

/// The CI word a human reads: the conclusion, with the unmeasured reason
/// named beside it. PENDING alone on PR 82 hid why nothing had
/// run; the ruling names the state. The fingerprint keeps the plain render,
/// so the vocabulary stays stable. Takes the fields, not the struct, so a
/// closure capturing them stays a disjoint field capture.
pub(super) fn ci_named(conclusion: &CiConclusion, unmeasured: Option<&str>) -> String {
    match unmeasured {
        Some(reason) if !reason.is_empty() => {
            format!("{} ({reason})", conclusion.render())
        }
        _ => conclusion.render(),
    }
}

/// `(pending, failing)` checks at the head of PR `number`, for the graph-store
/// merged shortcut that skips the full PR read. Fail-open: an unreadable
/// answer is `None`, no evidence either way.
pub(super) fn merged_checks_counts(
    gh_bin: &std::ffi::OsStr,
    cwd: &Path,
    number: i64,
) -> Option<(usize, usize)> {
    let number = number.to_string();
    let args = [
        "pr",
        "checks",
        number.as_str(),
        "--json",
        "name,state,bucket,startedAt,workflow",
    ];
    bounded_read(gh_bin, &args, cwd, "merged_checks", stopgate_read_timeout())
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| serde_json::from_slice::<Value>(&out.stdout).ok())
        .map(|payload| super::ci_checks::unpassed_check_counts(&payload))
}

#[derive(Debug, Default)]
pub(super) struct PrInfo {
    pub(super) state: PrState,
    pub(super) number: i64,
    /// PR head commit OID; must match local HEAD for DonePRGreen (codex P1
    /// on #447: a green PR must not complete a session with unpushed work).
    pub(super) head_oid: String,
    pub(super) ci_conclusion: CiConclusion,
    /// Every failing check/job name on the PR head (bucket fail|cancel), at the
    /// same granularity as `gh pr checks .name`. Feeds the DoneAwaitingMerge
    /// subset rule against main's failing set, and tells a cancelled run (a
    /// `Pending` conclusion beside cancel-named rows) from a running one in
    /// the block render. Empty when CI is green, or pending with no
    /// cancelled row.
    pub(super) failing_checks: Vec<String>,
    /// Every FAILED check on the head names an outside hold
    /// (`outside_holds::CHECKS`): the red is external truth (an
    /// install-channel row freed only by an fno-web Worker deploy), so
    /// nothing on this head is debuggable and the hold frees by external
    /// action. False when a real failing check rides along, when CI is not
    /// red, or when the CI read was skipped. Cancel-named rows are not
    /// failures and never set this; `failing_checks` mixes the two buckets,
    /// which is why the read layer computes this beside the conclusion.
    pub(super) outside_hold_only: bool,
    /// True iff any check on the PR head is still pending (a non-terminal
    /// bucket). `ci_conclusion` reports `Failure` as soon as ONE check fails even
    /// while others run, so the DoneAwaitingMerge terminal must consult this to
    /// avoid firing while the session's own in-flight job could still turn red.
    pub(super) ci_has_pending: bool,
    /// The unmeasured reason when the checks read answered green
    /// but the head's Actions runs listing names no completed run: the fold
    /// flips the conclusion to Pending so DonePRGreen cannot fire on a head
    /// CI never measured. None = measured, skipped, or no evidence.
    pub(super) ci_unmeasured: Option<String>,
    /// `(pending, failing)` checks at the head of a MERGED PR. `Some` only on
    /// a merged read that could see the checks; `None` = open PR, no hosted
    /// CI, or an unreadable checks answer (no evidence either way).
    pub(super) merged_unpassed: Option<(usize, usize)>,
    /// GitHub mergeable state ("MERGEABLE" | "CONFLICTING" | "UNKNOWN"). The
    /// DoneAwaitingMerge terminal must not fire on a "CONFLICTING" PR: the human
    /// cannot merge past main-red until the branch is rebased, and the terminal
    /// would drop the node from retry circulation while it is un-mergeable.
    pub(super) mergeable: String,
    /// Live merge-slot holder for this PR's base ref when ANOTHER PR holds it.
    /// A fail-open read of the local claims store - no GitHub spend.
    /// None on no hold, a hand-built PrInfo, or an unreadable store.
    pub(super) merge_slot_holder: Option<u64>,
    /// The rendered merge-freeze hold line when a live freeze covers this PR,
    /// from the same local record the authorized-merge owner probes. None on
    /// no freeze, on an unreadable record or store (status quo: block, never
    /// idle on a freeze we cannot read), and on a hand-built PrInfo.
    pub(super) merge_hold: Option<String>,
    /// GitHub `mergeStateStatus` == BEHIND (REST `mergeable_state` == behind):
    /// the base moved past this PR's head, so a rebase is work to do now and a
    /// merge-slot hold must not idle: the refusal stays for a hold the
    /// session can act on. Absent on either payload reads as false.
    pub(super) base_behind: bool,
    /// Newest review/comment/inline-comment activity (ISO8601 or "none");
    /// folded into the fingerprint's 4th component on done() fires.
    pub(super) latest_review_ts: String,
    pub(super) reviewed: bool, // every required bot passed AND no unaddressed blocking finding
    /// Required bots with no completed review pass (names the gap in the
    /// block message, AC1-UI).
    pub(super) missing_bots: Vec<String>,
    /// Per-missing-bot nudge classification for this fire, same order
    /// as `missing_bots`. Empty when the review reads were skipped or there is no
    /// PR. `missing_bots` stays the gate; this only changes idling and messaging.
    /// An EMPTY list with a non-empty `missing_bots` means "not classified" and
    /// is treated exactly like today (every missing bot idlable, today's string).
    pub(super) bot_nudges: Vec<BotNudge>,
    /// Required bots whose best evidence READ AN OLDER COMMIT
    /// (`CoverageVerdict::Stale`): (login, reviewed sha). Same gate weight as
    /// `missing_bots` - a stale bot still fails `all_required_passed` - but a
    /// different remedy, so the block message names the sha it read and asks
    /// for a re-read instead of a first read. Nudge-classified
    /// alongside the missing bots so the re-read ask idles like one.
    pub(super) stale_bots: Vec<(String, String)>,
    /// Blocking inline findings (codex P1 / gemini critical|high) whose
    /// thread has no qualifying ack (AC2).
    pub(super) unaddressed_findings: Vec<Finding>,
    /// Reads 3+4 were skipped (per-session no_external OR the repo declared
    /// `required_bots: []`). Recorded in loop_check events so the skip is
    /// observable, not silently absent (AC3-UI).
    pub(super) review_skipped: bool,
    /// The person gate (review.human = always) is owed and no fresh
    /// non-author approval is at the head: the block reason names it, so a
    /// session blocked on the gate reads the person sentence instead of the
    /// generic config lecture. False on every default/early-return shape.
    pub(super) human_approval_owed: bool,
    /// Configured `config.review.reviewers` with no head-pinned attestation.
    /// The sole failing term whenever the login gate is vacuous, and the reason
    /// the block message can name real local work instead of an absent bot.
    pub(super) unattested_reviewers: Vec<UnattestedReviewer>,
    /// Unparseable events.jsonl lines that carry the literal
    /// `review_attestation`. Named in the reason so a corrupt attestation is
    /// not silently dropped. Not exhaustive by construction: a write torn
    /// before that token cannot be recognized at all.
    pub(super) malformed_attestations: usize,
    /// Review coverage: did anyone actually review, distinct from `reviewed`
    /// (did anyone object). Computed at read time from observed evidence
    /// across two producer axes (github_app review objects; local_attestation
    /// head-pinned passes). Terminal selection consumes this: a run that would
    /// report `DonePRGreen` at coverage 0/Unknown reports `DoneUnreviewed`
    /// instead. Never cached, never inferred from `reviewed`.
    pub(super) coverage: CoverageReport,
    /// The resolved review-posture verdict , computed alongside
    /// coverage when the caller supplied a resolved `review.posture`. None on
    /// the no-PR early return and on callers without settings context.
    pub(super) posture: Option<PostureVerdict>,
    /// The attestation-chain range tiling computed for this read, carried so
    /// the standalone command's stdout payload equals the row read_pr_info
    /// emitted, field for field (payload parity). Default on every early
    /// return and test fixture: no chain, no rescue.
    pub(super) range_tiling: RangeTiling,
}

/// The node's numbered PR rows: (number, merge_status, history-marked, url,
/// note). The one collection every store-side PR row rule reads, so the
/// live/terminal and reopen-age rules cannot drift between them.
fn numbered_pr_rows(
    node: &crate::backlog::model::Node,
) -> Vec<(i64, Option<&str>, bool, Option<&str>, Option<&str>)> {
    node.primary_pr
        .iter()
        .chain(node.additional_prs.iter().flatten())
        .filter_map(|pr| {
            pr.number.filter(|number| *number > 0).map(|n| {
                (
                    n,
                    pr.merge_status.as_deref(),
                    pr.extras.get("history").and_then(Value::as_bool) == Some(true),
                    pr.url.as_deref(),
                    pr.note.as_deref(),
                )
            })
        })
        .collect()
}

/// A merge_status stamp that settles the row's PR: merged or closed, in any
/// writer spelling (compare case-insensitively on purpose).
fn terminal_stamp(status: &Option<&str>) -> bool {
    status.is_some_and(|s| s.eq_ignore_ascii_case("merged") || s.eq_ignore_ascii_case("closed"))
}

/// The session manifest node's PR number, as a gh selector string.
///
/// The terminal read pins the PR the manifest's own node shipped instead of
/// asking gh to resolve the checkout branch: a merged, deleted or detached
/// head has no branch-to-PR answer, and the branch-resolved read then fails
/// (under load, as a signal-killed child with empty stderr), which the gate
/// renders as a causeless block on a PR that in fact merged. With the number
/// the same read answers MERGED and retires the fire. Read-only against the
/// graph store, the same door `node_is_done` uses, and fail-open: no node in
/// the manifest, an unreadable store, or a node with no PR keeps the
/// branch-resolved read, which is exactly the pre-existing behavior - and the
/// only correct one before the session's PR exists at all.
///
/// A node can carry several PRs (`pull_request_attach` files every PR after
/// the first under additional_prs, and the reconcile passes stamp the row
/// they settle as merged or closed). The selector prefers a row the store
/// does not stamp terminal - the live one - and among equals takes the
/// newest number, so a closed or earlier merged primary never pins the gate
/// to a dead PR.
///
/// The lift is age-gated: an unstamped row OLDER than every stamped row is
/// reopen history, never live work. Rows the reopen demotion writes carry
/// the explicit `history: true` mark and sink whatever their number; the
/// age rule remains for rows written before the mark existed.
///
/// The manifest node's live PR row: (number selector, the row url's
/// `owner/repo`). The slug is the repo the PR READS answer against: a node
/// whose PR lives in another repo (the 2026-11-11 cutover moved workers to
/// fnodotdev/fno while their worktrees still originated fno-workshop) must
/// never have the gate read the ambient origin's same-number PR instead.
/// A docs-note row (the twin `record_docs_pr` files from a PR body's
/// `Docs:` line) is never the target: the gate's head check compares
/// against this checkout's HEAD, which a docs repo's commit cannot share.
/// None on every fail-open shape the selector documents.
pub(super) fn manifest_node_pr_target(
    cwd: &Path,
    node_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let node_id = node_id?;
    let store = crate::backlog::api::Store::new(&crate::graph_get::graph_path_for(cwd));
    let node = match crate::backlog::api::node(&store, node_id) {
        Ok(Some(n)) => n,
        _ => return None,
    };
    let mut rows = numbered_pr_rows(&node);
    // The docs twin sinks first, whatever its number or stamp: the note
    // `record_docs_pr` stamps on the PR a `Docs:` line names marks an
    // ANCILLARY PR in the docs repo, whose head lives in another commit
    // graph and can never equal this checkout's HEAD. A twin that won the
    // selection rendered block_reason's push demand against a PR this
    // session does not owe - including the shape where the twin is the ONLY
    // numbered row (the code PR exists but is unrecorded), which then
    // fail-opens to the ambient origin's branch-resolved read: the session's
    // own repo. A first-class docs session's row carries no such note, so
    // its pin is untouched.
    rows.retain(|(_, _, _, _, note)| !crate::backlog::merge_evidence::note_is_docs(*note));
    // Newest first, then a stable pass that lifts non-terminal rows above
    // stamped ones. The stamps ride the writers' own spelling, which is
    // lowercase today but GitHub-adjacent prose elsewhere, so the compare is
    // case-insensitive on purpose. `merge_status` is None on every attached
    // row, so an untracked live PR beats a stamped dead one, and a node
    // whose only PR is merged still pins it. An unstamped row at or below
    // the newest stamp shares the stamped rows' key: it predates them, and
    // a row the reopen marked history sinks whatever its number.
    let terminal = terminal_stamp;
    let max_terminal = rows
        .iter()
        .filter(|(_, status, ..)| terminal(status))
        .map(|(number, ..)| *number)
        .max();
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    // Key 0 = live, 1 = settled (stamped, or age-gated history), 2 = an
    // explicitly marked history row. A marked row sinks below even the
    // stamped rows: state, not number order, decides for it.
    rows.sort_by_key(|(number, status, history, ..)| {
        if *history {
            2
        } else if terminal(status) || max_terminal.is_some_and(|bound| *number <= bound) {
            1
        } else {
            0
        }
    });
    rows.first().map(|(number, .., url, _)| {
        let slug = repo_slug_from_row_url(*url).filter(|s| !is_retired_repo(s));
        (number.to_string(), slug)
    })
}

/// The PR row url's `owner/repo`, the slug every PR read must pin. A bare
/// number or a non-GitHub url answers None and keeps the ambient origin.
fn repo_slug_from_row_url(url: Option<&str>) -> Option<String> {
    crate::backlog::pr_link::repo_slug_from_url(url)
}

/// The repo the session node's PR rows record for `pr`: the url slug of the
/// numbered row naming that number, one distinct slug only. A cross-repo
/// `additional_prs` row pins its own repo, so the split docs PR reads in
/// fno-web; a number no row names keeps the ambient origin, so the node's
/// recorded repo never answers for an unrelated same-number PR. The
/// node-level pin ([`session_node_pr_target`]) answers the node's newest
/// PR and is wrong for any other number: applied to
/// `fno do pr status 485` in the split-node worktree it asked
/// footnote-sh/fno-web for PR 485 (no such PR there, gh 404) because the
/// node's only numbered row is its fno-web docs PR.
pub(crate) fn session_node_pr_repo(cwd: &Path, pr: u64) -> Option<String> {
    let node_id = session_node_id(cwd)?;
    let graph = crate::graph_get::graph_path_for(cwd);
    if let Ok(Some(links)) = crate::backlog::node_pr_links(&graph, &node_id) {
        let rows: Vec<_> = links
            .iter()
            .map(|(number, url)| (*number, None, false, url.as_deref()))
            .collect();
        return pr_repo_from_rows(&rows, pr);
    }
    // A slug, or a node the typed table does not hold.
    let store = crate::backlog::api::Store::new(&graph);
    let node = match crate::backlog::api::node(&store, &node_id) {
        Ok(Some(n)) => n,
        _ => return None,
    };
    let rows: Vec<_> = numbered_pr_rows(&node)
        .into_iter()
        .map(|(number, status, history, url, _)| (number, status, history, url))
        .collect();
    pr_repo_from_rows(&rows, pr)
}

/// A repo that took its last PR before the cutover (the `bllshttng/` owner
/// and the archive its numbers moved to). Its numbers collide with live PRs,
/// so a row naming one never pins a read away from the ambient origin.
fn is_retired_repo(slug: &str) -> bool {
    let slug = slug.to_lowercase();
    slug.starts_with("bllshttng/") || slug == "fnodotdev/fno-workshop"
}

/// The pure half of [`session_node_pr_repo`]: the url slug of the numbered
/// row naming `pr`. One distinct located slug answers; none, or two rows
/// naming one number in two repos, keeps the ambient origin rather than
/// guess. A retired repo's row never counts.
pub(super) fn pr_repo_from_rows(
    rows: &[(i64, Option<&str>, bool, Option<&str>)],
    pr: u64,
) -> Option<String> {
    let mut slugs: Vec<String> = rows
        .iter()
        .filter(|(number, ..)| *number > 0 && *number as u64 == pr)
        .filter_map(|(.., url)| repo_slug_from_row_url(*url))
        .filter(|slug| !is_retired_repo(slug))
        .collect();
    slugs.sort();
    slugs.dedup();
    match slugs.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// The target-session manifest's node id for the checkout at `cwd`: the
/// space-dir manifest first, then the legacy in-worktree copy;
/// `graph_node_id` first, the claim key's bare node id second. The same
/// resolution `decide()` performs on its `--state` manifest, for callers that
/// hold only the cwd (`pr wait`, the standalone review-coverage command).
pub(crate) fn session_node_id(cwd: &Path) -> Option<String> {
    let mut texts: Vec<String> = Vec::new();
    if let Some(space) = crate::paths::worktree_space_dir_opt(cwd) {
        if let Ok(text) = std::fs::read_to_string(space.join("target-state.md")) {
            texts.push(text);
        }
    }
    if let Ok(text) = std::fs::read_to_string(cwd.join(".fno").join("target-state.md")) {
        texts.push(text);
    }
    for text in &texts {
        if let Some(node) = super::settings::scan_manifest_field(text, "graph_node_id") {
            return Some(node);
        }
        if let Some(key) = super::settings::scan_manifest_field(text, "target_claim_key") {
            if let Some(node) = key.strip_prefix("node:") {
                return Some(node.to_string());
            }
        }
    }
    None
}

/// The live PR target of the session node bound to `cwd`: (selector, repo
/// slug). The slug pins every PR read's repository - a node whose pr_url
/// names another repo must never fall back to the ambient origin's
/// same-number PR. Both halves None on every fail-open shape.
pub(crate) fn session_node_pr_target(cwd: &Path) -> (Option<String>, Option<String>) {
    session_node_id(cwd)
        .and_then(|node| manifest_node_pr_target(cwd, Some(&node)))
        .map(|(selector, repo)| (Some(selector), repo))
        .unwrap_or((None, None))
}

/// The manifest node's completion shape read from the graph store: a parked
/// node whose recorded PRs all read closed - deferred with an absent, null,
/// or other-session author stamp, or superseded - a done node with no PR
/// records, or one whose recorded PRs are settled with at least one merged
/// row. Returns None for an open node, an unreadable store, a self- or
/// junk-authored deferral, or any live PR row so the caller keeps the
/// normal gate.
///
/// This is the done-worker early allow: once the store records the merge, the
/// gate's REST read can only re-learn a fact it already knows, and under a
/// loaded machine that read is the one thing that can still fail - each
/// timeout re-blocking a finished session that never goes idle, so queued
/// mail never lands. A primary record or any additional PR row prevents the
/// no-PR classification, even without a number. Numbered history, closed, or
/// live rows keep the normal PR gate; the live-row rule matches the selector's
/// own reopen-history rule.
pub(super) enum DoneNodeTerminal {
    NoPr,
    Parked,
    Merged(i64),
}

/// Every recorded PR row on the node positively reads closed: a stamped
/// `closed` merge status, or a live REST read answering CLOSED with no open
/// replacement on a newer branch. History and missing numbers cannot hide an
/// open, merged, or unreadable PR, so any other answer is false.
fn all_rows_read_closed(
    node: &crate::backlog::model::Node,
    gh_bin: &str,
    cwd: &Path,
    repo_slug: &str,
    node_id: &str,
) -> bool {
    node.primary_pr
        .iter()
        .chain(node.additional_prs.iter().flatten())
        .all(|pr| {
            if let Some(status) = pr.merge_status.as_deref() {
                return status.eq_ignore_ascii_case("closed");
            }
            let Some(number) = pr.number.filter(|n| *n > 0) else {
                return false;
            };
            let selector = number.to_string();
            let repo = repo_slug_from_row_url(pr.url.as_deref());
            let repo = repo.as_deref().unwrap_or(repo_slug);
            #[derive(serde::Deserialize)]
            struct State {
                state: String,
            }
            let state = super::gh_read::read_pr_view_in(
                gh_bin,
                cwd,
                Some(&selector),
                Some(repo),
                stopgate_pr_meta_timeout(),
            )
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value::<State>(v).ok());
            state.is_some_and(|s| PrState::from_gh_str(&s.state) == PrState::Closed)
                && read_live_fixes_pr(gh_bin, cwd, repo, node_id, number)
                    .is_some_and(|replacement| replacement.is_none())
        })
}

pub(super) fn node_done_terminal(
    cwd: &Path,
    node_id: Option<&str>,
    session_id: Option<&str>,
    gh_bin: &str,
    repo_slug: &str,
) -> Option<DoneNodeTerminal> {
    use crate::backlog::model::Status;
    let node_id = node_id?;
    let store = crate::backlog::api::Store::new(&crate::graph_get::graph_path_for(cwd));
    let node = match crate::backlog::api::node(&store, node_id) {
        Ok(Some(n)) => n,
        _ => return None,
    };
    // A parked node ends the worker's turn without the no-PR block, under
    // the 27 Dec correction. A deferred node folds when its deferred_by
    // stamp is absent or null - an automatic deferral writes no author, and
    // the specimen wedged exactly there - or names another session. A stamp
    // reading self keeps the block: a worker never defers its own way past
    // the gate. Unknown, empty, blank, or a non-string stamp keeps the block
    // too: an author-shaped value that reads as nothing proves nothing.
    // Superseded needs no author read - a supersession is an operator act -
    // and folds only when every recorded PR row reads closed; every other
    // superseded shape keeps the tail below, where a merged row keeps its
    // early allow without a REST read. Every fold still requires the rows
    // to positively read closed: an open, unreadable, or missing PR state
    // keeps the block.
    if node.status == Status::Deferred {
        #[derive(serde::Deserialize)]
        struct DeferredAuthor {
            deferred_by: Option<String>,
        }
        // A non-string value fails the read and blocks; an absent key or a
        // JSON null deserializes to None and folds.
        let author =
            match serde_json::from_value::<DeferredAuthor>(Value::Object(node.extras.clone())) {
                Ok(parsed) => parsed.deferred_by,
                Err(_) => return None,
            };
        let stamp = author.as_deref().map(str::trim);
        let folds = match stamp {
            None => true,
            Some(v) if v.eq_ignore_ascii_case("null") => true,
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("unknown") => false,
            Some(v) => match session_id {
                Some(session) if !session.trim().is_empty() && session != "unknown" => v != session,
                _ => false,
            },
        };
        if !folds {
            return None;
        }
        return all_rows_read_closed(&node, gh_bin, cwd, repo_slug, node_id)
            .then_some(DoneNodeTerminal::Parked);
    }
    if node.status == Status::Superseded
        && all_rows_read_closed(&node, gh_bin, cwd, repo_slug, node_id)
    {
        return Some(DoneNodeTerminal::Parked);
    }
    if !matches!(node.status, Status::Done | Status::Superseded) {
        return None;
    }
    let rows = numbered_pr_rows(&node);
    if rows.is_empty() {
        let has_pr_record = node.primary_pr.is_some()
            || node
                .additional_prs
                .as_ref()
                .is_some_and(|rows| !rows.is_empty());
        return if has_pr_record {
            None
        } else {
            Some(DoneNodeTerminal::NoPr)
        };
    }
    let terminal = terminal_stamp;
    let max_terminal = rows
        .iter()
        .filter(|(_, status, ..)| terminal(status))
        .map(|(number, ..)| *number)
        .max();
    let has_live = rows.iter().any(|(number, status, history, ..)| {
        !history && !terminal(status) && !max_terminal.is_some_and(|bound| *number <= bound)
    });
    if has_live {
        return None;
    }
    rows.iter()
        .filter(|(_, status, ..)| status.is_some_and(|s| s.eq_ignore_ascii_case("merged")))
        .map(|(number, ..)| *number)
        .max()
        .map(DoneNodeTerminal::Merged)
}

/// The node's live replacement PR when the bound one reads CLOSED: the
/// manifest is write-once and a replacement on another branch never reaches
/// the node row, so the gate asks GitHub for the newest open or merged PR
/// whose closure line names the node. REST search keeps the read off the
/// shared GraphQL quota. Any failed read answers None and the gate keeps the
/// closed PR's verdict.
pub(super) fn live_fixes_pr(
    gh_bin: &str,
    cwd: &Path,
    repo_slug: &str,
    node_id: &str,
    closed: i64,
) -> Option<String> {
    read_live_fixes_pr(gh_bin, cwd, repo_slug, node_id, closed).flatten()
}

fn read_live_fixes_pr(
    gh_bin: &str,
    cwd: &Path,
    repo_slug: &str,
    node_id: &str,
    closed: i64,
) -> Option<Option<String>> {
    if repo_slug.is_empty() || node_id.is_empty() {
        return None;
    }
    // Quoted: search splits a bare hyphenated id into separate terms.
    let query = format!("q=\"{node_id}\" in:body type:pr repo:{repo_slug}");
    let out = bounded_read(
        gh_bin.as_ref(),
        &["api", "-X", "GET", "search/issues", "-f", &query],
        cwd,
        "pr_fixes_search",
        stopgate_read_timeout(),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let found: Value = serde_json::from_slice(&out.stdout).ok()?;
    found.pointer("/items")?.as_array()?;
    Some(pick_live_fixes_pr(&found, node_id, closed).map(|n| n.to_string()))
}

/// The person-gate satisfier over the in-hand coverage verdicts
/// (review.human = always): a fresh non-author human approval. Mirrors the
/// classify contract it reads: `verdict == Reviewed` already encodes
/// freshness at the head, and the author's own approval (or an unreadable PR
/// author, which asserts the same) never satisfies.
fn human_approval_at_head(coverage: &CoverageReport, human_required: bool) -> bool {
    !human_required
        || coverage.verdicts.iter().any(|v| {
            v.human_approval && !v.author_approval && v.verdict == CoverageVerdict::Reviewed
        })
}

/// The newest open or merged search hit, other than the closed PR, whose
/// `Fixes` line names the node. A merely mentioned node never binds.
pub(super) fn pick_live_fixes_pr(found: &Value, node_id: &str, closed: i64) -> Option<i64> {
    found
        .get("items")?
        .as_array()?
        .iter()
        .filter(|item| {
            let merged = item
                .get("pull_request")
                .and_then(|pr| pr.get("merged_at"))
                .is_some_and(|at| !at.is_null());
            item.get("state").and_then(Value::as_str) == Some("open") || merged
        })
        .filter(|item| {
            let body = item.get("body").and_then(Value::as_str).unwrap_or("");
            crate::org_board::pr_closure::parse(body)
                .iter()
                .any(|id| id == node_id)
        })
        .filter_map(|item| item.get("number").and_then(Value::as_i64))
        .filter(|number| *number != closed)
        .max()
}

/// Run done() reads. Returns Ok(PrInfo) or Err((read_name, stderr_tail)) on gh failure.
#[allow(clippy::too_many_arguments)]
pub(super) fn read_pr_info(
    gh_bin: &str,
    git_bin: &str,
    cwd: &Path,
    ci_declared_none: bool,
    no_external: bool,
    required_bots: &[String],
    optional_bots: &[String],
    optional_lane_configured: bool,
    external_reviewers: &[String],
    reviewers: &[String],
    nudge_configs: &[NudgeConfig],
    head_sha: &str,
    events_path: &Path,
    global_events_path: &Path,
    repo_slug: &str,
    author_session: Option<&str>,
    pr_selector: Option<&str>,
    prefetched_pr_json: Option<Value>,
    github_approval_satisfies: bool,
    // config.review.human = always: a person's GitHub approval is owed at the
    // head. Keeps the external review read on (the human axis populates only
    // from review objects, so a skipped read would hold the gate forever with
    // no named cause) and ANDs the satisfier into the loop's reviewed
    // conjunct, so DonePRGreen cannot fire while pr status reads not ready.
    human_required: bool,
    max_rounds: i64,
    // The resolved `review.carry_interdiff_lines` (law d-608344c1): how many
    // interdiff lines a rebase or fix may add and still carry an attestation.
    // `0` disables the arm. Resolved by the caller from settings, default 100.
    carry_interdiff_lines: usize,
    // The resolved `review.posture` , computed by the caller from the
    // parsed settings. None on callers that have no settings context.
    posture: Option<&PostureConfig>,
    // The local reviewer names allowed to satisfy the peer posture component
    // (the cross-model-resolved set; the same-model sentinel never matches).
    peer_reviewers: &[String],
    // The node's live PR row url's `owner/repo` (`manifest_node_pr_target`):
    // every PR read below pins the repository to it, so a node whose PR lives
    // in another repo never reads the ambient origin's same-number PR.
    node_pr_repo: Option<&str>,
) -> Result<PrInfo, GhReadError> {
    let rest_adapter = internal_gh_adapter(gh_bin);
    let checks_read = if rest_adapter {
        "pr_status_rest"
    } else {
        "pr_checks"
    };
    let checks_parse = if rest_adapter {
        "pr_status_rest_parse"
    } else {
        "pr_checks_parse"
    };
    // The node PR's repo pins every PR read below; a node row without a url
    // keeps the ambient origin, the pre-existing behavior and the only
    // correct one before the PR's url is stored at all.
    let repo_pin: Option<(&str, [&str; 2])> = node_pr_repo
        .filter(|s| !s.is_empty())
        .map(|slug| (slug, ["--repo", slug]));
    // Read 1: PR state + number + head OID + mergeability. Reuse the caller's
    // read when it already resolved this exact selector (e.g. review-coverage
    // pinning --pr N via read_pr_head_oid) instead of asking gh again. The
    // number feeds the selector for every later read (below).
    let Some(pr_json) = (match prefetched_pr_json {
        Some(json) => Some(json),
        // The terminal read: its MERGED answer short-circuits every later
        // read and retires the fire, so it keeps the floored bound (an
        // ordinary bound on a spent fire budget refuses or kills it, and a
        // merged session then never terminates).
        None => read_pr_view_fields(
            gh_bin,
            cwd,
            pr_selector,
            super::gh_read::PR_VIEW_FIELDS_GRAPHQL,
            node_pr_repo,
            stopgate_pr_meta_timeout(),
        )?,
    }) else {
        // No PR yet: world-state, not an error. done() is simply false, and
        // the backstop can resolve a stuck no-PR session as NoProgress. Every
        // omitted field is PrInfo's no-information default.
        return Ok(PrInfo {
            mergeable: "UNKNOWN".to_string(),
            ..PrInfo::default()
        });
    };

    let state = PrState::from_gh_str(
        pr_json
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("none"),
    );
    let number = pr_json.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
    // Read 1 just resolved THIS branch's PR: carry its number into every
    // later read's selector, so the REST adapter never re-resolves branch to
    // PR (one pulls-list call per re-resolution) and never re-reads pulls/N
    // for head/base on the same fire. An explicit pr_selector keeps winning;
    // a fire whose read 1 carried no number keeps the branch-resolved form.
    let number_sel: Option<String> = (number > 0).then(|| number.to_string());
    let sel: Vec<&str> = number_sel.as_deref().or(pr_selector).into_iter().collect();
    let head_oid = pr_head_oid(&pr_json).unwrap_or_default();
    // The PR's head branch, same `gh pr view` round trip as headRefOid. The
    // scope predicate needs it: attestations are keyed to the branch they
    // reviewed, and an empty read must pass "" so the predicate fails closed
    // onto exact head equality.
    let head_branch = pr_json
        .get("headRefName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // The PR author's login, for the human-approval counting rule: an
    // approval counts only when its login provably is not this one. An
    // absent/unreadable author is None, which the rule reads fail-closed
    // (exclude the approval from the count, never include it on a guess).
    let pr_author = pr_json
        .pointer("/author/login")
        .and_then(|v| v.as_str())
        .filter(|a| !a.is_empty())
        .map(str::to_string);
    // GitHub's mergeable state: "MERGEABLE" | "CONFLICTING" | "UNKNOWN" (still
    // computing). Only "CONFLICTING" is a definitive no; UNKNOWN must not hold
    // the terminal (it clears on its own). Missing field -> "UNKNOWN".
    let mergeable = pr_json
        .get("mergeable")
        .and_then(|v| v.as_str())
        .unwrap_or("UNKNOWN")
        .to_string();
    // BEHIND on either payload spelling (GraphQL `mergeStateStatus`, REST
    // `mergeable_state`): the base moved past this head, so a rebase is work
    // to do now. Absent on both reads as false (fail-open to idlable).
    let base_behind = ["mergeStateStatus", "mergeable_state"].iter().any(|k| {
        pr_json
            .get(*k)
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case("behind"))
            .unwrap_or(false)
    });

    // One freshness resolver for every reviewer on this PR.
    // Both producers and both presence scans read it, so there is one rule
    // rather than the two divergent ones this replaces. Memoized per reviewed
    // sha, and the HEAD identity is computed lazily, so a PR whose reviewers
    // are all at HEAD (the common case) pays no git at all.
    let base_ref = pr_json
        .get("baseRefName")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let resolver = FreshnessResolver::new(git_bin, cwd, base_ref, head_sha, carry_interdiff_lines);
    // Fetch a head the store cannot read before anything judges it: a
    // server-side rebase publishes the new head on GitHub before the next
    // local fetch, and an absent head reads `None`, then stale, then a stored
    // uncovered row that never recomputes. Memoized, so at most one fetch.
    resolver.ensure_local(head_sha);
    let freshness = |sha: &str| resolver.freshness(sha);

    // The range-tiling answer for this PR's attestation chain, computed ONCE
    // and shared by every consumer below (the classify_coverage local axis,
    // the emitted review_coverage row). The local attestation axis reads the
    // project rotations plus the global journal's slug-scoped mirrors; any
    // git failure answers not-tiled and today's rule stands alone.
    let pinned_identity =
        node_pr_repo.map(|slug| format!("github.com/{}", slug.trim_start_matches("github.com/")));
    let repo_slug = pinned_identity.as_deref().unwrap_or(repo_slug);
    let events_text = review_journal_text(events_path, global_events_path, repo_slug);
    let mut tiling = compute_range_tiling(
        git_bin,
        cwd,
        base_ref,
        &events_text,
        &head_branch,
        head_sha,
        max_rounds,
        // The same resolver the per-verdict axis built above, same base_ref
        // and head_sha: the carry costs no git call the per-verdict axis was
        // not already making.
        Some(&resolver),
    );

    // (E): a MERGED PR is terminal. A PR merged out-of-band (GitHub
    // web/mobile, or `gh pr merge`) is done regardless of whether the required
    // bot ever reviewed it or whether CI is still green post-merge - the merge
    // IS the authority. Short-circuit the now-irrelevant CI + review polls
    // (which also avoids a transient gh blip on those reads re-blocking a
    // finished session). The single merge signal is `state` from the same
    // `gh pr view` call that `reconcile`/`fno do pr verify` read - one signal, not
    // two independently-polled sources. done()'s `head_shipped` guard still
    // applies downstream: an unpushed commit on top of a merged PR stays
    // unshipped work.
    if state == PrState::Merged {
        // The merge is still the terminal authority, but a merge over checks
        // that had not passed must say so: one bounded read of the head's
        // checks, fail-open (an unreadable answer is no evidence either way).
        let merged_unpassed =
            if crate::verify_evidence::hosted_ci_not_configured(ci_declared_none, cwd, head_sha) {
                None
            } else {
                let mut checks_args = vec!["pr", "checks"];
                checks_args.extend(sel.iter().copied());
                if let Some((_, flag)) = repo_pin {
                    checks_args.extend(flag);
                }
                checks_args.extend(["--json", "name,state,bucket,startedAt,workflow"]);
                bounded_read(
                    gh_bin.as_ref(),
                    &checks_args,
                    cwd,
                    checks_read,
                    stopgate_read_timeout(),
                )
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| serde_json::from_slice::<Value>(&out.stdout).ok())
                .map(|payload| super::ci_checks::unpassed_check_counts(&payload))
            };
        return Ok(PrInfo {
            state,
            number,
            head_oid,
            ci_conclusion: CiConclusion::Skipped,
            mergeable,
            reviewed: true,
            review_skipped: true,
            merged_unpassed,
            ..PrInfo::default()
        });
    }

    // Read 2: CI checks. Compute the conclusion, the full failing-check-name set,
    // AND whether any check is still pending from the same payload (the set feeds
    // the DoneAwaitingMerge subset rule; the pending flag gates that terminal so
    // it never fires on partial CI).
    let no_hosted_ci =
        crate::verify_evidence::hosted_ci_not_configured(ci_declared_none, cwd, head_sha);
    let (mut ci_conclusion, failing_checks, mut ci_has_pending, outside_hold_only) = if no_hosted_ci
    {
        (CiConclusion::Skipped, Vec::new(), false, false)
    } else {
        let mut checks_args = vec!["pr", "checks"];
        checks_args.extend(sel.iter().copied());
        if let Some((_, flag)) = repo_pin {
            checks_args.extend(flag);
        }
        checks_args.extend(["--json", "name,state,bucket,startedAt,workflow"]);
        let checks_out = bounded_read(
            gh_bin.as_ref(),
            &checks_args,
            cwd,
            checks_read,
            stopgate_read_timeout(),
        )?;

        if !checks_out.status.success() {
            return Err(GhReadError::failed(
                checks_read,
                failed_read_tail(&checks_out),
            ));
        }

        let checks: Value = serde_json::from_slice(&checks_out.stdout)
            .map_err(|_| GhReadError::parse_failed(checks_parse))?;
        // One truth table for the payload (classify_checks_payload): the
        // conclusion, the failing-name set, and the pending flag can never
        // answer off different rollups. The outside-hold read dedups the
        // same payload the same way, so it cannot either.
        let (ci_conclusion, failing_checks, ci_has_pending) =
            classify_checks_payload(&checks).map_err(|e| GhReadError::parse_failed(&e))?;
        let outside_hold_only = outside_hold_only(&checks);
        (
            ci_conclusion,
            failing_checks,
            ci_has_pending,
            outside_hold_only,
        )
    };

    // The unmeasured fold: a green read over a head whose Actions
    // runs listing names no completed run is unmeasured, never green - PR 82
    // merged ready with all 7 head runs queued and the loop still said
    // DonePRGreen for a head CI never measured. Only a green read spends the
    // extra listing read: red and pending already hold. no_hosted_ci has
    // nothing to measure with, and a failed or malformed read has no
    // evidence either way, so it keeps today's answer. The listing read
    // rides the same gh door as the checks read; the etag layer serves an
    // unchanged head without spending core quota.
    let mut ci_unmeasured: Option<String> = None;
    if ci_conclusion == CiConclusion::Success && !no_hosted_ci && !head_oid.is_empty() {
        let runs_slug = node_pr_repo.filter(|s| !s.is_empty()).unwrap_or(repo_slug);
        if !runs_slug.is_empty() {
            let path = format!("repos/{runs_slug}/actions/runs?head_sha={head_oid}&per_page=100");
            let runs_args = vec!["api", &path];
            let read = bounded_read(
                gh_bin.as_ref(),
                &runs_args,
                cwd,
                "runs_unmeasured",
                stopgate_read_timeout(),
            );
            if let Ok(out) = read {
                if out.status.success() {
                    let parsed: Result<Value, _> = serde_json::from_slice(&out.stdout);
                    if let Ok(v) = parsed {
                        if let Some(rows) = v.pointer("/workflow_runs").and_then(Value::as_array) {
                            // cwd's workflow files describe the PR's repo only when the PR is
                            // not pinned to another repo.
                            let local_repo = node_pr_repo.is_none_or(str::is_empty);
                            ci_unmeasured = unmeasured_for_repo(rows, &head_oid, cwd, local_repo);
                        }
                    }
                }
            }
        }
    }
    if ci_unmeasured.is_some() && ci_conclusion == CiConclusion::Success {
        ci_conclusion = CiConclusion::Pending;
        ci_has_pending = true;
    }

    // Reads 3+4: reviews + inline findings. Skipped when the session declares
    // no_external OR the repo declares `required_bots: []` (the no-review-gate
    // path, US3 - mirrors ci.declared_none; PR + CI carry the gate). The two
    // skips are orthogonal: one is per-session, the other repo config.
    // Skip the review reads only when there is NOTHING to honor: no required
    // login AND no optional login. An optional-only gate still reads (to catch
    // an optional blocking finding), but its presence is never required.
    //: the gate is a strict conjunction over the union of GitHub-login
    // evidence (github_apps/peers via optional_bots+required_bots) AND the
    // local-attestation `reviewers`. Each satisfied by its own evidence source,
    // so the two skips are INDEPENDENT: `no_external` (and an empty login set)
    // skips only the EXTERNAL GitHub-login reads - it is scoped to external
    // review (control-plane-loop.md step 2), NOT the local attestation gate. A
    // repo that pins `reviewers: [sigma]` still requires that local pass even
    // when a session runs `--no-external` to skip usage-wedged App bots
    // (fixes a fail-open the sigma review caught). `reviewers` is empty for
    // every pre- config, so `reviewers_all_attested` is vacuously true
    // there and this changes nothing for them.
    let login_gate_active = !required_bots.is_empty() || optional_lane_configured || human_required;
    let login_skipped = no_external || !login_gate_active;
    // One scan feeds both the gate and its explanation, so the two cannot
    // disagree the way the decision and the message did on PR #618.
    let (unattested, malformed_attestations) = unattested_reviewers_scan_text(
        &events_text,
        reviewers,
        &freshness,
        &head_branch,
        head_sha,
        tiling.rounds_exhausted,
    );
    let reviewers_ok = unattested.is_empty();
    // Coverage reads the same merged journal text as the attestation scan
    // (its local axis) plus the GitHub review arrays (its github_app axis).
    // Authorship carry-forward: when this process resolved no manifest
    // session, the previous coverage row's recorded author FOR THIS PR (the
    // scan filters on the number; the events file is project-wide) stands
    // in, so a re-read from a manifest-less cwd classifies against the
    // historical author instead of landing every local verdict Unmeasured.
    let carried_author = author_session.map(str::to_string).or_else(|| {
        carry_author_session_forward(
            &events_text,
            number,
            repo_slug,
            &crate::backlog::pr_link::repo_alias_map(Some(cwd)),
        )
    });
    let author_session = carried_author.as_deref();
    let (
        latest_review_ts,
        reviewed,
        missing_bots,
        bot_nudges,
        stale_bots,
        unaddressed_findings,
        coverage,
        hard_finding_present,
    ) = if login_skipped {
        // No GitHub logins to poll (nothing configured, or no_external): skip
        // the gh review reads entirely (fewer calls + no spurious gh-error
        // block). The local attestation gate still applies - reviewers_ok is
        // true when unconfigured, so a login-only or no-gate config is
        // unaffected. Coverage's github axis is empty here (no logins read),
        // so coverage is the local axis alone - which is exactly how a
        // worker-run /code-review counts even on a no-required-bots config.
        // The GitHub axis was intentionally not queried. That is a known
        // zero ONLY when nothing was configured to read: the skip is the
        // inactive gate, with or without no_external. A `no_external` session
        // on a repo with an ACTIVE login gate suppressed reads the config
        // demanded, so the honest answer for that axis is Unknown with its
        // retry remedy - reporting a healthy read of zero bots fabricated
        // "uncovered" and an instrument-health receipt for reviews that were
        // never queried. A fresh local pass still rescues it inside
        // classify_coverage (positive evidence).
        // One classification pass over a tiling, as (coverage, blockers): the
        // round-budget refresh below re-runs it so every conjunct downstream
        // reads the SAME budget, never a mix.
        let classify_with = |tiling: &RangeTiling| {
            let mut coverage = classify_coverage_tiled(
                &[],
                &[],
                &events_text,
                &[],
                !(no_external && login_gate_active),
                author_session,
                &freshness,
                &head_branch,
                head_sha,
                Some(tiling),
                pr_author.as_deref(),
                github_approval_satisfies,
            );
            demote_unmeasured_coverage(&mut coverage.coverage, &resolver);
            // stamp the reviewer-count floor right after
            // classification so the report, its event, and the merge gate
            // read one verdict - on the initial classify AND the
            // budget-refresh re-classify below.
            super::review_count::apply_min_reviewers_floor(&mut coverage, cwd, Some(tiling));
            // Locked Decision 1: the pass condition is disposition-complete.
            // Non-terminal blocking findings withhold `reviewed` here exactly as
            // the Python merge gate refuses on them - below the cap only.
            let blockers = disposition_blockers(&events_text, &head_branch, head_sha);
            (coverage, blockers)
        };
        let (mut coverage, mut blockers) = classify_with(&tiling);
        // The reviewer scan above read the pre-refresh budget too; a local
        // mut so the arm's tuple below answers from whatever budget this arm
        // ends on.
        let mut reviewers_ok = reviewers_ok;
        //: the round budget counts the GitHub reviews axis on THIS arm
        // too. A stock install (no required bots, no optional lane) never
        // reached the external arm's refresh, so rounds the connector posted
        // read 0 here and the cap could not fire on exactly the lane that
        // spun (PR #1225: five real rounds, counter 0/2). The read mirrors
        // the merge gate's own review read:
        // pay it only where it can change the answer - the row is uncovered,
        // or findings are in play - never on a healthy covered PR. A
        // no_external session reads nothing, whatever the gate says. A
        // failed read keeps the events-only answer rather than guessing: a
        // cap that fires on a broken read spends a budget that may be
        // unspent.
        if !no_external && (!coverage.coverage.is_covered() || !blockers.is_empty()) {
            // Same transport as Read 3: the coverage adapter answers the
            // reviews read from the REST pages. The field set carries
            // comments so the adapter's coverage matcher serves it; the
            // parser below reads .reviews only.
            let reviews_bin = coverage_adapter(gh_bin);
            let mut reviews_args = vec!["pr", "view"];
            reviews_args.extend(sel.iter().copied());
            if let Some((_, flag)) = repo_pin {
                reviews_args.extend(flag);
            }
            reviews_args.extend(["--json", "reviews,comments"]);
            match bounded_read(
                reviews_bin.as_ref(),
                &reviews_args,
                cwd,
                "pr_reviews",
                stopgate_read_timeout(),
            ) {
                Ok(out) if out.status.success() => {
                    let parsed = serde_json::from_slice::<Value>(&out.stdout)
                        .map_err(|_| GhReadError::parse_failed("pr_reviews_parse"));
                    match parsed {
                        Ok(reviews_json) => {
                            let reviews_arr =
                                reviews_json.get("reviews").and_then(|v| v.as_array());
                            if let Some(reviews_arr) = reviews_arr {
                                tiling.rounds_used = rounds_since_last_pass(
                                    &events_text,
                                    &head_branch,
                                    head_sha,
                                    Some(reviews_arr),
                                );
                                tiling.rounds_exhausted = tiling.rounds_used >= max_rounds.max(1);
                                tiling.rounds_max = max_rounds;
                                // The classification and the reviewer scan
                                // above judged the pre-refresh budget; re-run
                                // both so the in-classify spent-budget
                                // discharge, the withhold conjunct, and the
                                // unattested reviewer's cap-yield all read the
                                // refreshed one.
                                let (re_coverage, re_blockers) = classify_with(&tiling);
                                coverage = re_coverage;
                                blockers = re_blockers;
                                let (re_unattested, _re_malformed) = unattested_reviewers_scan_text(
                                    &events_text,
                                    reviewers,
                                    &freshness,
                                    &head_branch,
                                    head_sha,
                                    tiling.rounds_exhausted,
                                );
                                reviewers_ok = re_unattested.is_empty();
                            }
                        }
                        Err(e) => log_bounded_read_error("round-budget reviews read", &e),
                    }
                }
                Ok(out) => log_bounded_read_error(
                    "round-budget reviews read",
                    &GhReadError::failed("pr_reviews", failed_read_tail(&out)),
                ),
                Err(e) => log_bounded_read_error("round-budget reviews read", &e),
            }
        }
        (
            "none".to_string(),
            reviewers_ok
                && human_approval_at_head(&coverage, human_required)
                && !blockers_withhold(&blockers, tiling.rounds_exhausted),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            coverage,
            blockers.iter().any(|b| b.hard),
        )
    } else {
        // Read 3: top-level reviews + issue comments. The read rides the
        // coverage adapter on EVERY intent, not only promise fires: under
        // fno-gh-coverage this exact field set answers from the REST pages
        // (the adapter's coverage_reviews), so a drained GraphQL bucket can
        // no longer park the fire until its reset. The merge decision reads
        // the same payload on both intents; the transport should not differ.
        let reviews_bin = coverage_adapter(gh_bin);
        let mut reviews_args = vec!["pr", "view"];
        reviews_args.extend(sel.iter().copied());
        if let Some((_, flag)) = repo_pin {
            reviews_args.extend(flag);
        }
        reviews_args.extend(["--json", "reviews,comments"]);
        let reviews_out = bounded_read(
            reviews_bin.as_ref(),
            &reviews_args,
            cwd,
            "pr_reviews",
            stopgate_read_timeout(),
        )?;

        if !reviews_out.status.success() {
            return Err(GhReadError::failed(
                "pr_reviews",
                failed_read_tail(&reviews_out),
            ));
        }

        let reviews_json: Value = serde_json::from_slice(&reviews_out.stdout)
            .map_err(|_| GhReadError::parse_failed("pr_reviews_parse"))?;

        // PRESENCE is required-only: an optional login's absence must never
        // create a missing_bot (never wait for it), and its STALENESS must
        // never reach stale_bots either - an optional bot reading an older
        // commit is not a property any reviewer owes, so it may neither block
        // nor disqualify local-review recovery. FINDINGS honor the union: an
        // optional login's blocking P1 still holds the gate ("honor if
        // present"). A dedup keeps a login that is in both lists counted once.
        let info = compute_review_info(&reviews_json, required_bots, &freshness);
        // Per-outstanding-bot nudge classification, computed AFTER the
        // usage-limit retain (which happened inside compute_review_info) so
        // the two give-up paths never compose (AC6): a usage_limited bot is
        // already out of missing_bots and is never classified here. A STALE
        // bot is classified alongside a missing one: its remedy is
        // the same trigger comment, and without classification the session
        // could neither tell whether it had already asked nor idle while
        // waiting for the re-read. Derived from the same issue-comment list,
        // fresh every fire.
        let now = Utc::now();
        let review_comments = reviews_json
            .get("comments")
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let classify = |bot: &String| {
            classify_bot_nudge(
                bot,
                review_comments,
                nudge_config_for(nudge_configs, bot),
                now,
            )
        };
        let bot_nudges: Vec<BotNudge> = info
            .missing_bots
            .iter()
            .chain(info.stale_bots.iter().map(|(bot, _)| bot))
            .map(classify)
            .collect();
        // The "empty bot_nudges = not classified = status quo" contract that
        // async_wait_class and build_block_reason rely on holds only because
        // this is an all-or-nothing map: bot_nudges is either empty or 1:1
        // with missing_bots + stale_bots. A future partial classification
        // would silently mis-idle, so pin the invariant here rather than let
        // it drift.
        debug_assert_eq!(
            bot_nudges.len(),
            info.missing_bots.len() + info.stale_bots.len()
        );
        let mut findings_bots: Vec<String> = required_bots.to_vec();
        for b in optional_bots {
            if !findings_bots.iter().any(|x| x == b) {
                findings_bots.push(b.clone());
            }
        }
        // The lane identities whose review output always gates:
        // a peer or bot-mirror login configured under review.* posts its
        // findings on real PR threads, so its root comments collect with a
        // `comment` severity when no badge parses.
        let lane_identities: Vec<String> = ["peer_identity", "bot_identity"]
            .iter()
            .filter_map(|key| {
                crate::agents_config::config_value_deep(cwd, &["review", key])
                    .and_then(|v| v.as_str().map(str::to_string))
            })
            .filter(|s| !s.is_empty())
            .collect();

        // Read 4: inline review comments (NEW in step 2). Codex's P1s land on
        // the /pulls/N/comments REST endpoint, which `gh pr view --json
        // comments` does NOT return (verified on PR #447). --paginate may
        // emit CONCATENATED JSON arrays (one per page), so parse as a stream.
        // The node repo pins the path when known: the `{owner}/{repo}`
        // template is gh's own ambient-repo substitution, exactly the
        // wrong-repo read this fix removes.
        let pulls_target = match repo_pin {
            Some((slug, _)) => format!("repos/{slug}/pulls/{number}/comments"),
            None => format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments"),
        };
        let comments_out = bounded_read(
            gh_bin.as_ref(),
            &["api", &pulls_target, "--paginate"],
            cwd,
            "pulls_comments",
            stopgate_read_timeout(),
        )?;

        if !comments_out.status.success() {
            return Err(GhReadError::failed(
                "pulls_comments",
                failed_read_tail(&comments_out),
            ));
        }

        let mut inline_comments: Vec<Value> = Vec::new();
        for page in serde_json::Deserializer::from_slice(&comments_out.stdout).into_iter::<Value>()
        {
            let page = page.map_err(|_| GhReadError::parse_failed("pulls_comments_parse"))?;
            match page.as_array() {
                Some(arr) => inline_comments.extend(arr.iter().cloned()),
                None => return Err(GhReadError::parse_failed("pulls_comments_parse")),
            }
        }

        // Commit timestamps feed the commit-after arm of "addressed". Only
        // fetched when a finding candidate could exist (cheap pre-scan) -
        // a badge finding from the bot union, a lane identity, or a human
        // reviewer (widening; the bots-only blocking scan could miss
        // a human finding's commit arm entirely).
        let has_finding_candidate = inline_comments.iter().any(|c| {
            if c.get("in_reply_to_id").and_then(|v| v.as_i64()).is_some() {
                return false;
            }
            let login = c
                .pointer("/user/login")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let body = c.get("body").and_then(|v| v.as_str()).unwrap_or("");
            finding_severity(body).is_some()
                || is_lane_identity(login, &lane_identities)
                || is_human_reviewer(
                    login,
                    &findings_bots,
                    pr_author.as_deref(),
                    &lane_identities,
                )
        });
        let commit_dates: Vec<String> = if has_finding_candidate {
            // Commit timestamps ride the REST commits endpoint, Read 4's
            // shape, not `pr view --json commits`: the gh shape is a
            // GraphQL read, and a drained GraphQL bucket must not park a
            // fire whose only remaining question is a commit date.
            // --paginate may emit CONCATENATED JSON arrays, so parse as a
            // stream; committedDate lives at commit.committer.date here.
            let commits_target = match repo_pin {
                Some((slug, _)) => format!("repos/{slug}/pulls/{number}/commits"),
                None => format!("repos/{{owner}}/{{repo}}/pulls/{number}/commits"),
            };
            let commits_out = bounded_read(
                gh_bin.as_ref(),
                &["api", &commits_target, "--paginate"],
                cwd,
                "pr_commits",
                stopgate_read_timeout(),
            )?;
            if !commits_out.status.success() {
                return Err(GhReadError::failed(
                    "pr_commits",
                    failed_read_tail(&commits_out),
                ));
            }
            let mut commit_dates: Vec<String> = Vec::new();
            for page in
                serde_json::Deserializer::from_slice(&commits_out.stdout).into_iter::<Value>()
            {
                let page = page.map_err(|_| GhReadError::parse_failed("pr_commits_parse"))?;
                match page.as_array() {
                    Some(arr) => commit_dates.extend(
                        arr.iter()
                            .filter_map(|c| {
                                c.pointer("/commit/committer/date")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                            .collect::<Vec<_>>(),
                    ),
                    None => return Err(GhReadError::parse_failed("pr_commits_parse")),
                }
            }
            commit_dates
        } else {
            Vec::new()
        };

        let (inline_ts, unaddressed) = compute_unaddressed_findings(
            &inline_comments,
            &commit_dates,
            &findings_bots,
            external_reviewers,
            pr_author.as_deref(),
            &lane_identities,
        );

        // Read 4's newest comment timestamp joins the activity timestamp so
        // inline-only review traffic advances the fingerprint (closes the
        // false-NoProgress hole).
        let activity_ts = max_ts(&info.latest_ts, &inline_ts);
        //: the login gate AND the local-attestation reviewers gate must
        // both clear. reviewers is usually empty (vacuously true) so this is a
        // no-op for login-only configs.
        // (a) Record the rate-limit drop so a post-hoc audit sees why the gate
        // proceeded without a required bot (AC1-UI). append_loop_event, not
        // Branch-B emit: these are target-stream events (see the doc comment on
        // append_loop_event), deliberately unregistered in KNOWN_EVENT_KINDS.
        let usage_limited: Vec<String> = info
            .reviewer_refused
            .iter()
            .filter(|bot| {
                review_comments
                    .iter()
                    .any(|comment| usage_limit_comment_by(bot, comment))
            })
            .cloned()
            .collect();
        if !usage_limited.is_empty() {
            append_loop_event(
                events_path,
                "review_gate_bot_usage_limited",
                serde_json::json!({"pr": number, "bots": usage_limited}),
            );
        }
        // Coverage's github_app axis: configured required + optional logins
        // (external_reviewers are local-attestation peers, not github
        // posters). Dedup so a login in both lists is one verdict.
        let reviews_arr: &[Value] = reviews_json
            .get("reviews")
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        // The reviews are in hand, so the round budget now counts BOTH
        // evidence axes: the attestations above and the review objects
        // here. A GitHub-App reviewer's rounds leave no attestation row
        // anywhere, so without this refresh a connector-driven loop reads
        // zero rounds and the cap cannot fire. The refreshed values feed
        // every consumer below in this arm (the coverage classify, the
        // withhold/impossible conjuncts, the emitted row). The no-external
        // arm above pays for the same axis only where it can change the
        // answer (uncovered row, findings in play) - never on a healthy
        // covered PR.
        tiling.rounds_used =
            rounds_since_last_pass(&events_text, &head_branch, head_sha, Some(reviews_arr));
        tiling.rounds_exhausted = tiling.rounds_used >= max_rounds.max(1);
        tiling.rounds_max = max_rounds;
        let comments_arr: &[Value] = reviews_json
            .get("comments")
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let mut gh_logins: Vec<String> = required_bots.to_vec();
        for b in optional_bots {
            if !gh_logins.iter().any(|x| x == b) {
                gh_logins.push(b.clone());
            }
        }
        // github_read_ok is true here: a failed gh read returned Err above.
        let mut coverage = classify_coverage_tiled(
            reviews_arr,
            comments_arr,
            &events_text,
            &gh_logins,
            true,
            author_session,
            &freshness,
            &head_branch,
            head_sha,
            Some(&tiling),
            pr_author.as_deref(),
            github_approval_satisfies,
        );
        demote_unmeasured_coverage(&mut coverage.coverage, &resolver);
        mark_owed_verdicts(&mut coverage, required_bots);
        super::review_count::apply_min_reviewers_floor(&mut coverage, cwd, Some(&tiling));
        let local_recovery = local_recovery_from_refusal(
            &info.reviewer_refused,
            &info.missing_bots,
            &info.stale_bots,
            &coverage,
        );
        // Locked Decision 1, same conjunct as the skip arm's shared satisfier
        // (`human_approval_at_head`): the pass condition is
        // disposition-complete, withheld below the cap only.
        let blockers = disposition_blockers(&events_text, &head_branch, head_sha);
        let reviewed = (info.all_required_passed() || local_recovery || tiling.rounds_exhausted)
            && unaddressed.is_empty()
            && reviewers_ok
            && human_approval_at_head(&coverage, human_required)
            && !blockers_withhold(&blockers, tiling.rounds_exhausted);
        (
            activity_ts,
            reviewed,
            info.missing_bots,
            bot_nudges,
            info.stale_bots,
            unaddressed,
            coverage,
            blockers.iter().any(|b| b.hard),
        )
    };
    // The hard axis rides the row: the standing operator-law waiver's
    // condition is hard findings alone, independent of the budget, and it
    // only ever consults this below the cap - at the cap the configured
    // rounds discharge every open finding.
    let mut tiling = tiling;
    tiling.hard_blocker = hard_finding_present;

    // Emit coverage every gate eval so the Python readers (the merge primitive
    // and the polling command) and audit see one coherent, fresh number rather
    // than recomputing it (the Ownership rule: loopcheck computes, Python
    // reads). Skipped for the no-PR early returns above.
    //
    // BOTH logs, like every other loop-check event. This one used to write only
    // the project log, and since the stop hook runs wherever the session runs,
    // that put the attestation in `<worktree>/.fno/events.jsonl` while a merge
    // run from canonical read `<canonical>/.fno/events.jsonl` - a satisfied
    // gate reading as an unsatisfiable one, silently, with a refusal that
    // named a count and not a location. The global log is the one file both
    // stand in; `repo` in the payload keeps it scoped.
    // The posture verdict rides the same emit: coverage computed the verdicts,
    // so satisfaction against the resolved rung is one predicate here rather
    // than a reclassification on the Python side (AC6-HP).
    let posture_v = posture.map(|pc| posture_verdict(pc, &coverage, peer_reviewers));
    if number > 0 {
        emit_to_both(
            events_path,
            global_events_path,
            "review_coverage",
            coverage_event_data_full(
                number,
                &coverage,
                head_sha,
                repo_slug,
                author_session,
                Some(&tiling),
                posture_v.as_ref(),
            ),
        );
    }

    // The merge-slot hold: a local claims read keyed to this PR's
    // base ref, so idling on a slot held by another PR costs no GitHub spend.
    // A slot this PR holds itself is not a hold on THIS session. The read is
    // gated on the classifier's cheap preconditions (green CI, review gate
    // satisfied): every consumer of this field sits behind both, so a red or
    // unreviewed PR pays no `git worktree list` subprocess for a value it
    // never reads.
    let merge_slot_holder = if ci_conclusion.is_ok() && reviewed {
        crate::authorized_merge::merge_slot_holder(cwd, base_ref)
            .filter(|m| *m != number.unsigned_abs())
    } else {
        None
    };
    // The merge-freeze hold (the authorized-merge hold-set): a local record
    // read, same fail-open store shape as the slot read above, gated on the
    // cheap preconditions the classifier reads it behind - an open,
    // non-conflicting PR with no unaddressed findings. Everything a frozen
    // PR must still DO (rebase, push, reply) refuses the idle before this
    // field is consulted, and an unreadable record reads None: status quo
    // block, never an idle granted on a freeze we cannot read.
    let merge_hold = if state == PrState::Open
        && mergeable != "CONFLICTING"
        && unaddressed_findings.is_empty()
    {
        crate::paths::AgentsHome::from_env_opt().and_then(|home| {
            crate::merge_freeze::holds_pr_line(
                &home,
                number.unsigned_abs(),
                node_pr_repo.or(Some(repo_slug)).filter(|s| !s.is_empty()),
            )
        })
    } else {
        None
    };
    let human_approval_owed = !human_approval_at_head(&coverage, human_required);
    Ok(PrInfo {
        range_tiling: tiling,
        state,
        number,
        head_oid,
        ci_conclusion,
        failing_checks,
        outside_hold_only,
        ci_has_pending,
        ci_unmeasured,
        merged_unpassed: None,
        mergeable,
        merge_slot_holder,
        merge_hold,
        base_behind,
        latest_review_ts,
        reviewed,
        missing_bots,
        bot_nudges,
        stale_bots,
        unaddressed_findings,
        // Telemetry only (no decision reads this): "no review gate of any kind
        // applied" = the login reads were skipped AND no local reviewers gate.
        // A reviewers-only config did gate, so it is NOT review_skipped.
        review_skipped: login_skipped && reviewers.is_empty(),
        unattested_reviewers: unattested,
        malformed_attestations,
        posture: posture_v,
        coverage,
        human_approval_owed,
    })
}

/// The unmeasured reason for a runs listing, except that an empty listing in a
/// repo with no workflow files is settled: no run can ever exist, so waiting
/// for one re-invokes the worker on every stop forever.
pub(super) fn unmeasured_for_repo(
    rows: &[Value],
    head: &str,
    cwd: &Path,
    local_repo: bool,
) -> Option<String> {
    if rows.is_empty()
        && local_repo
        && crate::verify_evidence::hosted_workflow_state(cwd)
            == crate::verify_evidence::WorkflowState::Absent
    {
        return None;
    }
    crate::pr_status_facts::ci_unmeasured_reason(&Value::Array(rows.to_vec()), head)
}
