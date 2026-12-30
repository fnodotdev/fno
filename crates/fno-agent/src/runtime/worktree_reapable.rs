//! Is removing this worktree safe? The single answer, for every caller.
//!
//! A worktree blocks removal only when it holds content that removal would
//! DESTROY. A tracked file missing from disk is not that: HEAD holds its
//! content, so `git worktree remove` loses nothing and `git restore` brings
//! it back.
//!
//! Ported from the deleted `cli/src/fno/worktree_reapable.py` (this port): the
//! Python leg had become the only remaining new-code surface asking this
//! question, and `daemon.rs` already carried a hand copy of its
//! `branch_merged`. This module is now the one implementation; the Python
//! typer leaf and `scripts/lib/worktree-reapable.sh` exec the binary, and
//! `daemon.rs` calls the module in-process.
//!
//! Receipt grammar, unchanged and load-bearing: callers parse the one line
//! `reapable=<yes|no> reason=<r> recoverable_deletions=<n> discounted=<n>`
//! with an optional trailing ` detail=<d>` that is LAST because a path may
//! contain spaces. The `--done-node` arm (only when the flag is passed)
//! appends ` evidence=<e> untracked=<n> detached=<yes|no>` before `detail`,
//! still leaving `detail` the remainder of the line.

use crate::backlog::row_facts::RowFacts;
use fno_proto::git::Tree;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::bounded_cmd::output_with_timeout;

/// A tree git created minutes ago is not a finished tree. Measured
/// 2026-09-12: a worktree on a new branch off origin/main reads
/// `reapable=yes reason=clean` before its first commit, because a
/// zero-commit branch is a literal ancestor of main. 29 removals in one
/// night were that read, three of them live.
pub(crate) const SETUP_WINDOW_SECS: u64 = 1800;

/// A finished node's tree is removable within 30 minutes of its merge.
pub(crate) const DONE_GRACE_SECS: u64 = 30 * 60;

/// Per-subprocess budget, matching the Python gate's remove bound.
const GIT_TIMEOUT_SECS: u64 = 30;

/// Unmerged (conflict) codes, per `git status` docs. These matter because two
/// of them carry only `D` and `A` letters: reading `DD` ("both deleted") as
/// two recoverable deletions throws away a merge the user has not resolved
/// yet.
const UNMERGED: [&str; 7] = ["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

/// What `setup-worktree.sh` links, canonical-relative: these five roots, and
/// anything one level under `.claude/`. A shape, not a list: the script's
/// grows.
const SETUP_LINK_ROOTS: [&str; 5] = ["internal", ".agents", ".codex", ".codex-plugin", ".gemini"];

/// One worktree's answer, plus the evidence a caller may want to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Verdict {
    pub(crate) reapable: bool,
    pub(crate) reason: String,
    pub(crate) detail: String,
    pub(crate) recoverable_deletions: u32,
    pub(crate) discounted: Vec<String>,
    /// done-node arm only: `node:<ids>` or `merged`.
    pub(crate) evidence: Option<String>,
    /// done-node arm only: non-discounted `??` paths, the salvage set's size.
    pub(crate) untracked: u32,
    /// done-node arm only: no branch name, so a salvage pass must pin HEAD.
    pub(crate) detached: bool,
}

impl Verdict {
    fn block(reason: &str, detail: impl Into<String>) -> Self {
        Self {
            reapable: false,
            reason: reason.to_string(),
            detail: detail.into(),
            recoverable_deletions: 0,
            discounted: Vec::new(),
            evidence: None,
            untracked: 0,
            detached: false,
        }
    }

    /// The one-line receipt the bash and Rust callers parse. `detail` is last
    /// because a path may contain spaces; a caller reading fields left to
    /// right gets every fixed field intact and may take the remainder as the
    /// detail.
    pub(crate) fn line(&self) -> String {
        let mut head = format!(
            "reapable={} reason={} recoverable_deletions={} discounted={}",
            if self.reapable { "yes" } else { "no" },
            self.reason,
            self.recoverable_deletions,
            self.discounted.len()
        );
        if self.reason == "done-node" {
            head += &format!(
                " evidence={} untracked={} detached={}",
                self.evidence.as_deref().unwrap_or(""),
                self.untracked,
                if self.detached { "yes" } else { "no" }
            );
        }
        if !self.detail.is_empty() {
            head += &format!(" detail={}", self.detail);
        }
        head
    }
}

/// The path from a porcelain line, minus the two status chars and a space.
fn path_of(entry: &str) -> &str {
    if entry.len() > 3 {
        entry[3..].trim()
    } else {
        entry.trim()
    }
}

fn git_out(tree: &Tree, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = tree.git();
    cmd.args(args);
    output_with_timeout(cmd, GIT_TIMEOUT_SECS)
}

/// The main checkout this worktree links back to, or None if unresolvable.
fn canonical_root(worktree: &Tree) -> Option<PathBuf> {
    if let Some(project) = worktree.project() {
        return Some(project.to_path_buf());
    }
    let out = git_out(worktree, &["rev-parse", "--git-common-dir"])?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut common = PathBuf::from(text);
    if !common.is_absolute() {
        common = worktree.dir().join(common);
    }
    common.parent().map(Path::to_path_buf)
}

/// Does a link at `here` sitting over target `rel` read as setup's?
///
/// Setup writes each link at the same relative path as its target, one
/// directory deeper at most, so the two must agree. Without that, a
/// hand-made `vault -> $CANONICAL/internal` reaps under a receipt claiming
/// setup wrote it. The boundary is a whole segment: `x.agents` is not
/// `.agents`.
fn accepts(here: &str, rel: &str) -> bool {
    let (parent, name) = match rel.rsplit_once('/') {
        Some((p, n)) => (p, n),
        None => ("", rel),
    };
    if name.is_empty() || !(SETUP_LINK_ROOTS.contains(&rel) || parent == ".claude") {
        return false;
    }
    here == rel || here.ends_with(&format!("/{rel}"))
}

/// Did setup-worktree.sh write this symlink?
///
/// Read the link ONE hop first: setup writes an absolute `$CANONICAL/$rel`,
/// so the raw target IS the attribution, and resolving follows `internal`
/// (itself a symlink) out of the checkout. The realpath pairs are the
/// fallback for a canonical reached by a different spelling (`/tmp` vs
/// `/private`).
fn is_setup_link(link: &Path, worktree: &Path, canonical: &Path) -> bool {
    let Ok(target) = std::fs::read_link(link) else {
        return false;
    };
    let Ok(relative) = link.strip_prefix(worktree) else {
        return false;
    };
    let here = relative.to_string_lossy().replace('\\', "/");
    if !target.is_absolute() {
        return false;
    }
    let real_canonical =
        std::fs::canonicalize(canonical).unwrap_or_else(|_| canonical.to_path_buf());
    let real_target = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    for base in [canonical, &real_canonical] {
        for candidate in [&target, &real_target] {
            let Ok(rel) = candidate.strip_prefix(base) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !rel.starts_with("..") && accepts(&here, &rel) {
                return true;
            }
        }
    }
    false
}

/// A linked worktree's `.git` is a FILE pointing at its admin dir.
///
/// A main checkout's `.git` is a directory and a plain directory has none,
/// so both read false: only a linked leaf owns something `git worktree
/// remove` could take.
pub(crate) fn is_linked_worktree(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    Path::new(path).join(".git").is_file()
}

/// Was this worktree's `.git` file written within the setup window?
///
/// Git writes the `.git` file once at `worktree add` and does not rewrite it
/// in normal use, so its mtime is the tree's creation time. A stat that
/// fails reads as inside the window: an unanswerable probe never shortens
/// the keep.
fn inside_setup_window(path: &Path) -> bool {
    git_file_age_secs(path).map_or(true, |age| age < SETUP_WINDOW_SECS)
}

/// Seconds since the worktree's `.git` file was written; None on any stat
/// failure (the caller fails closed).
fn git_file_age_secs(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path.join(".git")).ok()?;
    let modified = meta.modified().ok()?;
    SystemTime::now()
        .duration_since(modified)
        .ok()
        .map(|d| d.as_secs())
}

/// Has this worktree's branch never moved since `git worktree add` made it?
///
/// The reflog is the discriminator the merge status cannot supply: creation
/// writes one entry, any commit, reset or rebase writes more. Read alone it
/// would also hold a landed branch whose reflog has expired, so the caller
/// pairs it with the tree's age. A detached HEAD answers false: content, not
/// a branch name, judges those. Any git read that fails answers true - a
/// probe that cannot answer must not authorize a removal.
fn branch_unborn(tree: &Tree) -> bool {
    let Some(branch) = git_out(tree, &["branch", "--show-current"]) else {
        return true;
    };
    if !branch.status.success() {
        return true;
    }
    let name = String::from_utf8_lossy(&branch.stdout).trim().to_string();
    if name.is_empty() {
        return false;
    }
    let Some(log) = git_out(tree, &["reflog", "show", &name, "--format=%gs"]) else {
        return true;
    };
    if !log.status.success() {
        return true;
    }
    let text = String::from_utf8_lossy(&log.stdout);
    text.lines().filter(|l| !l.trim().is_empty()).count() <= 1
}

/// The worktree's current branch name, or None when detached (or unreadable,
/// which every caller treats as detached: content judges those).
fn branch_show_current(tree: &Tree) -> Option<String> {
    let out = git_out(tree, &["branch", "--show-current"])?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some(name)
}

/// Is the worktree's branch merged into the repo's main line?
///
/// The worktree contract's third bucket: content-clean is not enough for an
/// automatic prune, because a clean-and-unmerged branch is exactly where
/// abandoned-but-real work lives, and a human judges that (the `--merged`
/// sweep merge-filters BEFORE asking the gate; a caller without that
/// pre-filter must ask here). `None`: nothing names the work or the main
/// line - detached HEAD, no main ref, git error - and the caller keeps the
/// tree. Moved here from `daemon.rs`, where it was a hand copy of the
/// Python gate's same question.
pub(crate) fn branch_merged(cwd: &str) -> Option<bool> {
    tree_merged(&Tree::at(cwd))
}

/// [`branch_merged`] for a caller that has looked the tree up already.
fn tree_merged(tree: &Tree) -> Option<bool> {
    let mut bases = vec!["origin/main".to_string(), "main".to_string()];
    if let Some(out) = git_out(
        tree,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !head.is_empty() {
            bases.insert(0, head);
        }
    }
    let mut base: Option<String> = None;
    for candidate in &bases {
        let known = git_out(tree, &["rev-parse", "--verify", "--quiet", candidate]);
        if known.is_some_and(|out| out.status.success()) {
            base = Some(candidate.clone());
            break;
        }
    }
    let base = base?;
    let branch = branch_show_current(tree)?;
    let merged = git_out(tree, &["merge-base", "--is-ancestor", &branch, &base])?;
    match merged.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// Classify `git status --porcelain` output. Pure: no clock, no disk.
///
/// Blocking, in precedence order: an unmerged conflict, untracked content,
/// then any staged or unstaged modification of tracked content. Everything
/// else is a deletion of a tracked file, which is recoverable from HEAD.
///
/// `discount` names untracked paths carrying no human work. It is asked
/// about `??` lines only, so tracked and unmerged dirt block as before;
/// omit it and this answers exactly what it always answered.
pub(crate) fn classify(porcelain: &str, discount: Option<&dyn Fn(&str) -> bool>) -> Verdict {
    let mut deletions: u32 = 0;
    let mut discounted: Vec<String> = Vec::new();
    // Read first over the whole list: git prints by path, so an edited file
    // can come before the conflict, and a conflicted index cannot be saved.
    if let Some(raw) = porcelain
        .lines()
        .find(|l| l.get(..2).is_some_and(|code| UNMERGED.contains(&code)))
    {
        return Verdict::block("unmerged", path_of(raw));
    }
    for raw in porcelain.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        if raw.len() < 2 {
            continue;
        }
        let code = &raw[..2];
        if code == "??" {
            let path = path_of(raw).to_string();
            if discount.is_some_and(|d| d(&path)) {
                discounted.push(path);
                continue;
            }
            return Verdict::block("untracked", path);
        }
        let letters: String = code.chars().filter(|c| *c != ' ').collect();
        if !letters.is_empty() && letters.chars().all(|c| c == 'D') {
            deletions += 1;
            continue;
        }
        return Verdict::block("modified-tracked", path_of(raw));
    }
    if !discounted.is_empty() {
        let detail = discounted.join(", ");
        return Verdict {
            reapable: true,
            reason: "setup-links".to_string(),
            detail,
            recoverable_deletions: deletions,
            discounted,
            evidence: None,
            untracked: 0,
            detached: false,
        };
    }
    Verdict {
        reapable: true,
        reason: "clean".to_string(),
        detail: String::new(),
        recoverable_deletions: deletions,
        discounted,
        evidence: None,
        untracked: 0,
        detached: false,
    }
}

/// External truth the done-node arm reads, injected so unit tests can feed
/// fixtures instead of building a graph store and claims files.
pub(crate) struct DoneNodeReaders<'a> {
    /// Working graph plus archive rows, or None when the store cannot be
    /// read (every node then reads unknown -> fail closed).
    pub(crate) read_rows: &'a dyn Fn() -> Option<std::sync::Arc<Vec<serde_json::Value>>>,
    /// Is `node:<id>` claimed? A claim that cannot be read counts as held.
    pub(crate) claim_live: &'a dyn Fn(&str) -> bool,
    /// Is the tree's own session live per its registry row
    /// (`row_verdict::fno_verdict`)? The claim lapsed for the
    /// specimen (a pidless claude bg holder cannot refresh it), so the
    /// claim read alone freed a tree whose worker was alive.
    pub(crate) session_live: &'a dyn Fn(&str) -> bool,
}

/// Production readers: the graph store the sweep already reads (working
/// graph first, archive appended advisory) and the global claims root.
pub(crate) fn production_readers() -> DoneNodeReaders<'static> {
    DoneNodeReaders {
        read_rows: &|| {
            let home = crate::paths::AgentsHome::from_env_opt()?;
            crate::gc_sweep::read_graph_rows(&home)
        },
        claim_live: &|id: &str| {
            !matches!(
                crate::claims::status(&format!("node:{id}"), None).0,
                crate::claims::ClaimState::Free | crate::claims::ClaimState::Stale
            )
        },
        session_live: &|session: &str| {
            // One registry read per gate process: a tree whose manifest
            // carries both session ids must not pay two loads. The gate
            // runs as its own short-lived invocation, so a thread-local
            // memo cannot go stale across trees.
            thread_local! {
                static REGISTRY: std::cell::RefCell<
                    Option<Option<crate::state::Registry>>,
                > = std::cell::RefCell::new(None);
            }
            REGISTRY.with(|cell| {
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    *slot =
                        Some(crate::paths::AgentsHome::from_env_opt().and_then(|home| {
                            crate::state::load_registry(&home.registry_json()).ok()
                        }));
                }
                let Some(registry) = slot.as_ref().and_then(|loaded| loaded.as_ref()) else {
                    return false;
                };
                let sid = session.trim();
                registry
                    .entries
                    .iter()
                    .find(|e| {
                        e.harness_session_id.as_deref() == Some(sid)
                            || (!sid.is_empty()
                                && e.harness_session_id
                                    .as_deref()
                                    .is_some_and(|s| s.starts_with(sid)))
                    })
                    .is_some_and(|entry| {
                        matches!(
                            crate::row_verdict::fno_verdict(entry),
                            crate::row_verdict::RowVerdict::Live(_)
                        )
                    })
            })
        },
    }
}

/// Does a claim hold any node this tree names? An unreadable claim holds.
pub(crate) fn claim_holds(tree: &Path) -> bool {
    let claim_live = production_readers().claim_live;
    let mut ids = resolve_node_ids(tree, None);
    if ids.is_empty() {
        ids = resolve_node_ids(tree, branch_show_current(&Tree::at(tree)).as_deref());
    }
    ids.iter().any(|id| claim_live(id))
}

/// The done-node arm: with the flag, a tree whose node reads done or
/// superseded (or, node-less, whose branch is merged) may be removed with
/// its branch kept, untracked files salvaged by the caller first. Only
/// `--done-node` reaches here, so every other receipt is unchanged.
fn done_node_arm(
    tree: &Tree,
    porcelain: &str,
    base: Verdict,
    discount: &dyn Fn(&str) -> bool,
    readers: &DoneNodeReaders,
) -> Verdict {
    let target = tree.dir();
    // Content removal would destroy stays blocking, unchanged: conflicts, a
    // worker mid-setup, and an unanswerable probe.
    if matches!(base.reason.as_str(), "unmerged" | "unborn" | "probe-failed") {
        return base;
    }
    // A modified tracked file keeps the tree under `balanced` (the default):
    // the diff is uncommitted work nobody named. Under `aggressive`
    // (`worktree.prune_done`) the caller's salvage pass writes it to a
    // salvage ref first, so it no longer blocks; everything below (claims,
    // grace window) still gates it.
    if base.reason == "modified-tracked"
        && crate::agents_config::worktree_prune_done(target)
            != crate::agents_config::WorktreePruneDone::Aggressive
    {
        return base;
    }
    let untracked = porcelain
        .lines()
        .filter(|l| l.len() >= 2 && &l[..2] == "??")
        .filter(|l| !discount(path_of(l)))
        .count() as u32;
    // One subprocess feeds both the receipt's detached flag and node-token
    // resolution.
    let branch = branch_show_current(tree);
    let detached = branch.is_none();

    // d-79e0186b: the tree's own session holds it. The claim read above
    // answers from the claims root, which the incident freed when the
    // pidless holder could not refresh its TTL; the registry row's verdict
    // (`row_verdict::fno_verdict`) still had the worker live. Both manifest
    // session ids are asked, so either identity resolves the row.
    for session in resolve_manifest_sessions(target) {
        if (readers.session_live)(session.trim()) {
            return Verdict::block(
                "session-live",
                format!("session {session} is live per its registry row"),
            );
        }
    }

    // Resolve the tree's nodes: manifest first (target-minted, exact), then
    // node-id tokens in the branch name, then in the directory basename.
    let ids = resolve_node_ids(target, branch.as_deref());
    let evidence;
    if !ids.is_empty() {
        // Before the status read: a parked worker's tree can be clean and hold
        // no commit yet, whatever its node reads.
        for id in &ids {
            if (readers.claim_live)(id) {
                return Verdict::block("claim-live", format!("node:{id} holds a live claim"));
            }
        }
        let rows = (readers.read_rows)().unwrap_or_default();
        let mut open = false;
        for id in &ids {
            // Working-graph rows come before archive rows; the first match
            // wins so the live store outranks its own archive.
            let row = rows
                .iter()
                .find(|row| RowFacts::id_of(row) == Some(id.as_str()));
            match row.map(|row| row.get("status").and_then(serde_json::Value::as_str)) {
                None => {
                    return Verdict::block("node-unknown", format!("no store knows {id}"));
                }
                Some(Some("done" | "superseded")) => {}
                Some(Some(status @ ("in_progress" | "in_review"))) => {
                    return Verdict::block("node-open", format!("{id} is {status}"));
                }
                // open or blocked still owns its tree (blocked treated as open)
                Some(_) => open = true,
            }
        }
        if open {
            // The caller judges a branch against main. A detached tree has no
            // branch to judge, so nothing shows its commits are on main.
            if detached && base.reapable {
                return Verdict::block("node-open", "detached HEAD of an open node");
            }
            return base;
        }
        // The grace window on the NODE path: a tree younger than 30 minutes
        // stays whatever its node reads. An unreadable mtime reads as young.
        match git_file_age_secs(target) {
            Some(age) if age >= DONE_GRACE_SECS => {}
            _ => return Verdict::block("done-grace", "tree is younger than the 30m grace"),
        }
        evidence = format!("node:{}", ids.join(","));
    } else if tree_merged(tree) == Some(true) {
        if base.reapable {
            // A CLEAN tree whose branch is merged was ALREADY removable: the
            // sweep's step-2 merged filter archives it today, arm or no arm.
            // Returning the base verdict keeps that authority untouched
            // (never shrink an existing grant); the arm's grace window does
            // not apply here because it grants nothing new.
            return base;
        }
        // New authority: untracked content beside a merged branch, salvaged
        // by the caller first. The grace window protects the fresh ones.
        match git_file_age_secs(target) {
            Some(age) if age >= DONE_GRACE_SECS => {}
            _ => return Verdict::block("done-grace", "tree is younger than the 30m grace"),
        }
        evidence = "merged".to_string();
    } else {
        return base;
    }

    Verdict {
        reapable: true,
        reason: "done-node".to_string(),
        detail: base.detail,
        recoverable_deletions: base.recoverable_deletions,
        discounted: base.discounted,
        evidence: Some(evidence),
        untracked,
        detached,
    }
}

/// A checkout that a machine job makes or keeps for itself.
fn machine_checkout(target: &Path) -> bool {
    crate::paths::same_place(target, &crate::paths::last_green_dir())
        || crate::paths_cli::is_job_worktree(target)
}

/// The target manifest of a tree: in the repo's space, or inside a tree older
/// than that move.
fn manifest_text(target: &Path) -> Option<String> {
    crate::paths::worktree_space_dir_opt(target)
        .and_then(|space| std::fs::read_to_string(space.join("target-state.md")).ok())
        .or_else(|| std::fs::read_to_string(target.join(".fno").join("target-state.md")).ok())
}

/// The tree's node ids: `graph_node_id` from the target manifest, else every
/// node-id token in the branch name, else in the directory basename.
fn resolve_node_ids(target: &Path, branch: Option<&str>) -> Vec<String> {
    if let Some(content) = manifest_text(target) {
        let fields = crate::finalize::parse_manifest_fields(&content);
        if let Some(id) = fields.graph_node_id {
            let id = id.trim().trim_matches('"').to_string();
            if !id.is_empty() {
                return vec![id];
            }
        }
    }
    if let Some(b) = branch {
        if !b.is_empty() {
            let v = crate::node_branch::node_ids(b);
            if !v.is_empty() {
                return v;
            }
        }
    }
    target
        .file_name()
        .map(|n| crate::node_branch::node_ids(&n.to_string_lossy()))
        .unwrap_or_default()
}

/// The tree's own session identity, from the target manifest: the target-minted
/// session id plus the harness transcript uuid init captured. Either can
/// resolve the registry row whose verdict holds the tree (the claim
/// lapsed but the worker lived).
fn resolve_manifest_sessions(target: &Path) -> Vec<String> {
    let Some(content) = manifest_text(target) else {
        return Vec::new();
    };
    let fields = crate::finalize::parse_manifest_fields(&content);
    [fields.session_id, fields.harness_session_id]
        .into_iter()
        .flatten()
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Classify a worktree on disk. Fails CLOSED on any probe it cannot trust.
///
/// A probe that cannot answer must not read as "safe to remove": an absence
/// of reported dirt has two explanations, and only one of them is a clean
/// tree.
///
/// `allow_unborn` lifts the setup-window refusal for one tree a human NAMED
/// - the orphan-recovery path. `done_node` turns on the done-node arm;
/// every receipt a caller did not ask for is byte-identical to the base
/// gate.
pub(crate) fn reapable_opts(path: &str, allow_unborn: bool, done_node: bool) -> Verdict {
    reapable_opts_with(path, allow_unborn, done_node, &production_readers())
}

/// The base gate, what every caller before the port asked.
pub(crate) fn reapable(path: &str) -> Verdict {
    reapable_opts(path, false, false)
}

pub(crate) fn reapable_opts_with(
    path: &str,
    allow_unborn: bool,
    done_node: bool,
    readers: &DoneNodeReaders,
) -> Verdict {
    let target = Path::new(path);
    if !target.is_dir() {
        return Verdict::block("probe-failed", "path is not a directory");
    }
    if machine_checkout(target) {
        return Verdict::block("machine-owned", "a machine job keeps this checkout");
    }
    // `-uall`, so every untracked entry is a FILE. The default collapses a
    // directory to one line, and judging that from disk asks about children
    // git does not track.
    let tree = Tree::at(target);
    let Some(out) = git_out(&tree, &["status", "--porcelain", "--untracked-files=all"]) else {
        return Verdict::block("probe-failed", "git-error: status did not run");
    };
    if !out.status.success() {
        return Verdict::block("probe-failed", "git status exited non-zero");
    }
    let porcelain = String::from_utf8_lossy(&out.stdout).to_string();

    // Resolved once, on demand: a tree with work in it costs one `git status`
    // and nothing else. The discount is shared with the arm's untracked
    // count so the receipt and the salvage pass cannot disagree.
    let canonical = std::cell::OnceCell::new();
    let discount = |rel: &str| -> bool {
        let root = canonical.get_or_init(|| canonical_root(&tree));
        match root {
            Some(r) => is_setup_link(&target.join(rel), target, r),
            None => false,
        }
    };

    let verdict = classify(&porcelain, Some(&discount));
    if verdict.reapable || done_node {
        // `git status` does not say whether a nested repository holds work.
        let Some(nested) = tree.nested_repos(None) else {
            return Verdict::block("probe-failed", "git-error: the index was not read");
        };
        if let Some(repo) = nested.first() {
            let detail = format!("a repository is checked out at {}", repo.display());
            return Verdict::block("nested-repo", detail);
        }
    }
    // Cheapest reads first: an aged tree pays one stat and no git subprocess.
    if !allow_unborn
        && verdict.reapable
        && (tree.project().is_some() || is_linked_worktree(path))
        && inside_setup_window(target)
        && branch_unborn(&tree)
    {
        return Verdict::block(
            "unborn",
            "branch has no commit of its own and the tree is inside the setup window",
        );
    }
    if done_node {
        return done_node_arm(&tree, &porcelain, verdict, &discount, readers);
    }
    verdict
}

/// The receipt line a caller parses. An aggressive done-node receipt names
/// the policy, the one channel the bash salvage pass reads, so the caller
/// knows a tracked diff must be salvaged to a ref before removal. Balanced
/// is the default and says nothing.
fn receipt_line(path: &str, verdict: &Verdict) -> String {
    let mut line = verdict.line();
    if verdict.reason == "done-node"
        && crate::agents_config::worktree_prune_done(Path::new(path))
            == crate::agents_config::WorktreePruneDone::Aggressive
    {
        line.push_str(" prune_done=aggressive");
    }
    line
}

/// One `<path>\t<receipt>` per path, in order, with one backlog read for the
/// whole list. The answers age while the list runs, so they are advice: a
/// caller that removes a tree asks about that tree again first. `emit`
/// returns false when nobody reads any more.
fn judge_all(
    paths: impl Iterator<Item = String>,
    allow_unborn: bool,
    done_node: bool,
    readers: &DoneNodeReaders,
    emit: &mut dyn FnMut(String) -> bool,
) {
    let rows = std::cell::OnceCell::new();
    let read_rows = || rows.get_or_init(|| (readers.read_rows)()).clone();
    let once = DoneNodeReaders {
        read_rows: &read_rows,
        claim_live: readers.claim_live,
        session_live: readers.session_live,
    };
    for path in paths {
        let verdict = reapable_opts_with(&path, allow_unborn, done_node, &once);
        if !emit(format!("{path}\t{}", receipt_line(&path, &verdict))) {
            return;
        }
    }
}

/// The direct client command: `fno-agent worktree-reapable <path>
/// [--allow-unborn] [--done-node]`. Prints the receipt line; exit 0 yes,
/// 1 no. With `--batch` the paths come on stdin, one a line, and the exit is
/// 0. Beside `reclaim` in `bin/client.rs`, the same daemon-free direct
/// dispatch.
pub fn run_client(args: &[String]) -> i32 {
    let mut path: Option<&String> = None;
    let mut allow_unborn = false;
    let mut done_node = false;
    let mut batch = false;
    for a in args {
        match a.as_str() {
            "--allow-unborn" => allow_unborn = true,
            "--done-node" => done_node = true,
            "--batch" => batch = true,
            other => {
                if other.starts_with('-') {
                    eprintln!("fno-agent worktree-reapable: unknown flag {other}");
                    return 2;
                }
                if path.is_some() {
                    eprintln!("fno-agent worktree-reapable: one path only");
                    return 2;
                }
                path = Some(a);
            }
        }
    }
    if batch && path.is_none() {
        use std::io::{BufRead, Write};
        let paths = std::io::stdin().lock().lines().map_while(Result::ok);
        let mut out = std::io::stdout();
        judge_all(
            paths,
            allow_unborn,
            done_node,
            &production_readers(),
            &mut |line| writeln!(out, "{line}").is_ok(),
        );
        return 0;
    }
    let (Some(path), false) = (path, batch) else {
        eprintln!(
            "usage: fno-agent worktree-reapable (<path> | --batch) [--allow-unborn] [--done-node]"
        );
        return 2;
    };
    let verdict = reapable_opts(path, allow_unborn, done_node);
    println!("{}", receipt_line(path, &verdict));
    if verdict.reapable {
        0
    } else {
        1
    }
}

#[cfg(test)]
#[path = "worktree_reapable_tests.rs"]
mod tests;
