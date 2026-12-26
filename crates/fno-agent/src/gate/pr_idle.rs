//! The idle-PR alarm: a PR that sits green, mergeable and review-covered with
//! nobody merging it. The owning worker merges by law; this arm is the
//! backstop for the worker that left and the lead that swept only its wave.
//! Each pass lists every open PR of every registry repo. It skips drafts,
//! PRs whose body names a merge hold, and PRs whose body names a code PR in
//! another repo that is still open (a docs PR merges after its code). When
//! that code PR merges or closes, the docs PR clocks from zero. It reads
//! each other PR through the status door, so a read rides the shared status cache and the account
//! poller instead of new GitHub calls. For each PR the status door would
//! clock, the pass also reads its issue-comment thread through the etag
//! door (a 304 still costs the request; the door saves the body) and
//! matches the same order words the body matcher carries: a live
//! do-not-merge order there records the documented `pr-hold` row, so the
//! merge door and the GitHub label hold the PR too, and the alarm carries
//! no clock while the order stands. The status `ready` verdict answers
//! one question only: does the merge decision list a blocker. An unread
//! review record and a missing `Docs:` line are warnings there, though the
//! merge door holds on the Docs line. The alarm reads those warnings itself
//! and stays quiet while one stands. `green`
//! keeps an unmeasured head out, because ready stays true while CI sits
//! queued (unmeasured CI warns, never blocks). The first clear sighting of a
//! head starts the clock under `pr-idle/<repo>-<pr>.json`. At 2 hours mail
//! goes to the live lead whose scope names the PR repo's project, else -
//! when no live scope covers the repo - to the one live session bound to
//! the PR's own node, else to nobody; the operator gets a phone notice
//! either way. At 6 hours both are raised again. A new head, a read that is
//! held, not ready or not green, a
//! closed PR or a PR its body holds resets it. A sighted order is held by
//! its recorded row, not by the comment text: the consumed order id keeps
//! its own file beside the clock, so the stale comment never re-records a
//! released hold and the PR alarms again once the row releases. The cursor
//! file only dies when the PR leaves the open set.
//! Contract: docs/architecture/pr-heal.md, "The idle-PR alarm".

use crate::graph_keeper::node_carries_pr;
use crate::graph_store::read_pr_rows;
use crate::org_board::scope::graph_json_path;
use crate::paths::AgentsHome;
use crate::state;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const RAISE_AFTER_MS: i64 = 2 * 3_600_000;
pub(crate) const RERAISE_AFTER_MS: i64 = 6 * 3_600_000;
const SENDER: &str = "fno/pr-idle";
/// A 2 hour threshold needs no finer beat, and a slower beat spends less of
/// the shared status cache.
pub(crate) const INTERVAL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    head: String,
    ready_since_ms: i64,
    /// The highest alarm level fully delivered: 0 none, 1 at 2h, 2 at 6h.
    raised: u8,
    /// The level `told` and `phoned` belong to. A delivery still pending when
    /// the next level comes due starts over for that level.
    pending: u8,
    /// The leads the pending level reached, so a retry mails only the rest.
    told: Vec<String>,
    phoned: bool,
}

/// One status-door answer for one open PR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Read {
    pub pr: u64,
    pub head: String,
    pub ready: bool,
    pub green: bool,
    /// The alarm stays quiet though `ready` reads true: the decision warns
    /// that nobody reviewed the head, or that the merge door holds on the
    /// `Docs:` line.
    pub held: bool,
}

fn dir(home: &AgentsHome) -> PathBuf {
    home.root().join("pr-idle")
}

/// A reversible file stem: `foo-bar/r` and `foo_bar/r` must never share a
/// clock, and the escape keeps `-` free as the slug-to-PR separator.
fn stem(slug: &str) -> String {
    slug.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_string()
            } else {
                format!("_{:02x}", c as u32)
            }
        })
        .collect()
}

fn file(home: &AgentsHome, slug: &str, pr: u64) -> PathBuf {
    dir(home).join(format!("{}-{pr}.json", stem(slug)))
}

fn level_at(age_ms: i64) -> u8 {
    if age_ms >= RERAISE_AFTER_MS {
        2
    } else if age_ms >= RAISE_AFTER_MS {
        1
    } else {
        0
    }
}

fn age_words(age_ms: i64) -> String {
    let minutes = age_ms / 60_000;
    format!("{}h{:02}m", minutes / 60, minutes % 60)
}

fn notice(slug: &str, pr: u64, age_ms: i64, level: u8) -> String {
    let again = if level >= 2 {
        " This is the second alarm."
    } else {
        ""
    };
    format!(
        "PR {pr} in {slug} has been green, mergeable and reviewed for {}, and nobody merged it.{again} Merge it from that repo: `fno do pr merge {pr}`.",
        age_words(age_ms)
    )
}

/// One PR's comment sight, gathered by the pass. `order_id: None` is a
/// fetched thread with no order (the clock runs); the map's absent key is a
/// failed comments read (no new clock starts). `row_live` matters only for
/// a sighted order: a live hold row makes the alarm quiet even in the
/// window where the status cache still answers ready.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sight {
    order_id: Option<i64>,
    row_live: bool,
}

/// The cursor file one PR's consumed order id lives at. It sits beside the
/// clock file on purpose: the not-ready and held branches remove the clock
/// but must keep the cursor, or a released hold would re-record from its
/// stale comment. Only the closed-PR sweep removes it.
fn order_file(home: &AgentsHome, slug: &str, pr: u64) -> PathBuf {
    dir(home).join(format!("{}-{pr}-order.json", stem(slug)))
}

#[derive(Serialize, Deserialize)]
struct OrderCursor {
    hold_comment_id: i64,
}

fn order_cursor(home: &AgentsHome, slug: &str, pr: u64) -> i64 {
    std::fs::read(order_file(home, slug, pr))
        .ok()
        .and_then(|b| serde_json::from_slice::<OrderCursor>(&b).ok())
        .map(|c| c.hold_comment_id)
        .unwrap_or(0)
}

/// The comment sight holds a PR the way a body hold does: no clock starts
/// and an existing one drops while the order stands. A consumed order over
/// a released row is a withdrawal, and that PR clocks again; the row is
/// the withdrawal signal, never the comment text a stale thread keeps
/// forever. A PR with no sight keeps what it has: no new clock starts, the
/// same arm an unreadable status answer takes. Returns true when the pass
/// must skip this PR: the sight holds it.
fn sight_step(
    home: &AgentsHome,
    slug: &str,
    read: &Read,
    sight: &Sight,
    path: &std::path::Path,
    runner: crate::burn_watch::Runner<'_>,
    first_error: &mut Option<String>,
) -> bool {
    let Some(order_id) = sight.order_id else {
        // Fetched clean: the clock runs.
        return false;
    };
    let mut cursor = order_cursor(home, slug, read.pr);
    let consumed = order_id <= cursor;
    if !consumed {
        if !sight.row_live {
            if let Some(e) = record_comment_hold(&mut *runner, slug, read.pr, order_id) {
                first_error.get_or_insert(e);
            }
        }
        cursor = order_id;
        if let Err(e) = state::write_json_atomic(
            &order_file(home, slug, read.pr),
            &OrderCursor {
                hold_comment_id: cursor,
            },
        )
        .map_err(|e| e.to_string())
        {
            first_error.get_or_insert(e);
        }
    }
    if !consumed || sight.row_live {
        std::fs::remove_file(path).ok();
        return true;
    }
    false
}

/// Fold one repo's reads into its clocks and deliver every alarm that is due.
/// `open` is the set of PRs the pass may read, or None when the listing was
/// unreadable: only a clean listing drops the clock of a PR that left the
/// set. `sights` carries the comment sight for each clock-worthy PR; a PR
/// with no entry had no readable sight this pass and starts no new clock.
/// `recipients_for` resolves the routed session list from
/// [`route_recipients`] for one PR, not every live lead; it is a closure,
/// not a flat list, because the owner fallback differs per PR.
pub(crate) fn run_repo(
    home: &AgentsHome,
    now: i64,
    slug: &str,
    open: Option<&HashSet<u64>>,
    reads: &[Read],
    sights: &HashMap<u64, Sight>,
    recipients_for: &dyn Fn(u64) -> Vec<String>,
    runner: crate::burn_watch::Runner<'_>,
    phone: &mut dyn FnMut(&str, &str, Option<&str>) -> bool,
) -> Result<(), String> {
    let dir = dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut first_error = None;
    for read in reads {
        let path = file(home, slug, read.pr);
        if !read.ready || !read.green || read.held {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let Some(sight) = sights.get(&read.pr) else {
            continue;
        };
        if sight_step(
            home,
            slug,
            read,
            sight,
            &path,
            &mut *runner,
            &mut first_error,
        ) {
            continue;
        }
        let mut seen: Seen = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if seen.head != read.head || seen.ready_since_ms <= 0 {
            seen = Seen {
                head: read.head.clone(),
                ready_since_ms: now,
                ..Seen::default()
            };
            state::write_json_atomic(&path, &seen).map_err(|e| e.to_string())?;
        }
        let age = now.saturating_sub(seen.ready_since_ms);
        let level = level_at(age);
        if level <= seen.raised {
            continue;
        }
        let text = notice(slug, read.pr, age, level);
        let before = seen.clone();
        if seen.pending != level {
            seen.pending = level;
            seen.told.clear();
            seen.phoned = false;
        }
        let recipients = recipients_for(read.pr);
        let pending: Vec<&String> = recipients
            .iter()
            .filter(|l| !seen.told.contains(*l))
            .collect();
        for lead in pending {
            match crate::first_check::send_notice(&mut *runner, SENDER, lead, &text) {
                Ok(()) => seen.told.push(lead.clone()),
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if !seen.phoned {
            let title = format!("PR {} green and unmerged {}", read.pr, age_words(age));
            let body = format!("{slug}: nobody merged it; run fno do pr merge {}", read.pr);
            let pointer = format!("fno do pr status {}", read.pr);
            seen.phoned = phone(&title, &body, Some(&pointer));
            if !seen.phoned {
                first_error.get_or_insert(format!("PR {}: the phone notice did not send", read.pr));
            }
        }
        if seen.phoned && recipients.iter().all(|l| seen.told.contains(l)) {
            seen.raised = level;
        }
        if seen != before {
            state::write_json_atomic(&path, &seen).map_err(|e| e.to_string())?;
        }
    }
    if let Some(open) = open {
        let prefix = format!("{}-", stem(slug));
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let rest = name.strip_prefix(&prefix);
            // The cursor and the saved read die with the PR: a closed PR loses
            // its consumed order, and a reopen starts fresh.
            let pr = rest.and_then(|rest| {
                ["-order.json", "-read.json", ".json"]
                    .iter()
                    .find_map(|suffix| rest.strip_suffix(suffix)?.parse::<u64>().ok())
            });
            if pr.is_some_and(|pr| !open.contains(&pr)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// The sessions that can act on one repo's idle PR: the live teams whose
/// scope names the repo's project (scope members are project names at rungs
/// 0/1), else - when no live scope covers the repo - the one live session
/// bound to the PR's own node, else nobody. A rung-2 epic scope names graph
/// nodes, never a repo, so it falls through to the owner check; a lead
/// whose scope excludes the repo never hears a PR it cannot act on. `owner`
/// is spent lazily, only when no team covers, so a project with a live lead
/// never pays for the graph read. An empty answer mails nobody; the
/// operator phone notice is the remaining backstop.
pub(crate) fn route_recipients(
    teams: &[crate::territory::Team],
    project: Option<&str>,
    owner: impl FnOnce() -> Option<String>,
) -> Vec<String> {
    // A free fn, not a closure: a closure holding `out` mutably would span
    // the `out.is_empty()` gate below and fail the borrow check (E0502).
    fn push_sid(out: &mut Vec<String>, sid: Option<&String>) {
        if let Some(sid) = sid.filter(|s| !s.is_empty()) {
            if !out.contains(sid) {
                out.push(sid.clone());
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    if let Some(project) = project.map(str::trim).filter(|p| !p.is_empty()) {
        for team in teams {
            if team.scope.split(',').any(|m| m.trim() == project) {
                push_sid(&mut out, team.holder_session.as_ref());
            }
        }
    }
    if out.is_empty() {
        push_sid(&mut out, owner().as_ref());
    }
    out
}

/// The one live session bound to the node that carries `pr` in `slug`, read
/// off the registry's own `node` field - the same stamp a spawn writes at
/// birth ([`crate::state::RegistryEntry::node`]). `None` when no node
/// carries the PR, more than one does (an ambiguous owner never routes, the
/// same fail-closed floor the durable merge grant already applies), or no
/// live row names it.
fn pr_owner_session(
    registry: &crate::state::Registry,
    graph_path: &Path,
    slug: &str,
    pr: u64,
) -> Option<String> {
    let entries = read_pr_rows(graph_path, Some(pr as i64)).ok()?;
    pr_owner_from_entries(&entries, registry, slug, pr)
}

/// The pure core of [`pr_owner_session`], over already-read graph entries:
/// testable with no graph database. `entries` is every node a raw PR-number
/// read named, which [`node_carries_pr`] then scopes to `slug`.
/// The one field this function reads off a node entry, as a typed
/// deserialize rather than an ad-hoc indexed read (rust-style R1).
#[derive(Deserialize, Default)]
#[serde(default)]
struct NodeId {
    id: String,
}

fn pr_owner_from_entries(
    entries: &[Value],
    registry: &crate::state::Registry,
    slug: &str,
    pr: u64,
) -> Option<String> {
    let owners: Vec<&Value> = entries
        .iter()
        .filter(|n| node_carries_pr(n, pr as i64, Some(slug)))
        .collect();
    let [node] = owners[..] else {
        return None;
    };
    let node_id = NodeId::deserialize(node).ok()?.id;
    registry.entries.iter().find_map(|row| {
        (row.node.as_deref() == Some(node_id.as_str())
            && crate::spawn_gate::status_is_liveish(&row.status)
            && row
                .harness_session_id
                .as_deref()
                .is_some_and(|s| !s.is_empty()))
        .then(|| row.harness_session_id.clone().unwrap_or_default())
    })
}

/// The decision warnings that hold the alarm though `ready` reads true: the
/// merge door holds the first, and nobody could read the review record behind
/// the second. A review that does not cover the head is a blocker, so it
/// already reads not ready.
fn warning_holds(code: &str) -> bool {
    matches!(code, "docs_line_missing" | "review_coverage_unknown")
}

/// The status door's verdict for one PR, or None when the door did not answer.
/// One door read, and whether its CI verdict had settled.
fn status_read(root: &Path, pr: u64) -> Option<(Read, bool)> {
    #[derive(Deserialize)]
    struct Settled {
        #[serde(default)]
        settled: bool,
    }
    let payload = json!({"cwd": root.display().to_string(), "pr": pr});
    let (code, stdout, _) = crate::gc_sweep::graph_snapshot::advisory(|| {
        crate::pr_status::cache::run_door("status-read", &payload)
    });
    if code > 3 {
        return None;
    }
    let settled = serde_json::from_str::<Settled>(stdout.trim()).is_ok_and(|s| s.settled);
    Some((read_answer(pr, &stdout)?, settled))
}

/// The longest a settled read is reused. A CI rerun or a review recorded only
/// in fno's own journal can change a verdict without moving the PR. This
/// bounds how late the alarm sees it, well inside its 2 hour threshold.
const MEMO_MAX_MS: i64 = 3_600_000;

/// The listing facts a saved read is keyed on, and the ones a hold binds by.
#[derive(Deserialize)]
struct Listed {
    number: u64,
    head: ListedHead,
    updated_at: String,
    html_url: String,
    body: Option<String>,
}

#[derive(Deserialize)]
struct ListedHead {
    sha: String,
    #[serde(rename = "ref")]
    name: String,
}

/// What fno itself holds a PR with. No such hold moves the PR on GitHub, so a
/// saved read of a green PR names the holds it was taken under.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Holds {
    /// The decision id of the live `pr-hold` row.
    row: Option<String>,
    /// The dispatch hold of the PR's node or an ancestor.
    node: Option<String>,
    /// The subject that lifts the merge freeze.
    freeze: Option<String>,
}

/// The holds on one listed PR now. `None` when a source does not answer: a
/// saved read is not reused on an unknown hold.
fn holds_on(home: &AgentsHome, root: &Path, slug: &str, listed: &Listed) -> Option<Holds> {
    use crate::authorized_merge::{PrFacts, ProbeOutcome};
    let row = hold_row(slug, listed.number)?;
    let facts = PrFacts {
        number: listed.number,
        head_sha: listed.head.sha.clone(),
        head_ref: listed.head.name.clone(),
        url: listed.html_url.clone(),
        body: Some(listed.body.clone().unwrap_or_default()),
        state: "OPEN".into(),
        ..PrFacts::default()
    };
    let probe = crate::gc_sweep::graph_snapshot::advisory(|| {
        crate::gate_probes::dispatch_hold_read(root, &facts)
    });
    let node = match probe {
        ProbeOutcome::Clear => None,
        ProbeOutcome::Refused(reason) => Some(reason),
        ProbeOutcome::Inconclusive(_) => return None,
    };
    let freeze = if crate::merge_freeze::lifted(home, listed.number, Some(slug)) {
        None
    } else {
        Some(crate::merge_freeze::lift_name(
            home,
            listed.number,
            Some(slug),
        )?)
    };
    Some(Holds { row, node, freeze })
}

/// The last settled read of one PR and the facts it was taken at. It lives on
/// disk beside the clock, so a daemon restart does not read every green PR in
/// full again.
#[derive(Serialize, Deserialize)]
struct Memo {
    head: String,
    updated_at: String,
    at_ms: i64,
    holds: Option<Holds>,
    read: Read,
}

impl Memo {
    /// Whether this read still answers for the listed PR. The holds are asked
    /// last, and only for a green PR: no hold can make another one alarm.
    fn answers(&self, listed: &Listed, now: i64, holds: impl Fn() -> Option<Holds>) -> bool {
        self.head == listed.head.sha
            && self.updated_at == listed.updated_at
            && (0..MEMO_MAX_MS).contains(&now.saturating_sub(self.at_ms))
            && (!self.read.green || holds().is_some_and(|held| self.holds.as_ref() == Some(&held)))
    }
}

fn memo_file(home: &AgentsHome, slug: &str, pr: u64) -> PathBuf {
    dir(home).join(format!("{}-{pr}-read.json", stem(slug)))
}

/// A PR that is not green cannot alarm: its read only drops the clock. So the
/// full read, which builds the whole merge preview, runs for a green PR alone.
fn read_past_ci(
    pr: u64,
    ci: crate::pr_status::cache::CiRead,
    full: impl FnOnce() -> Option<(Read, bool)>,
) -> Option<(Read, bool)> {
    if ci.verdict == "green" {
        return full();
    }
    let read = Read {
        pr,
        head: ci.head,
        ready: false,
        green: false,
        held: false,
    };
    Some((read, ci.settled))
}

/// The status read the alarm clocks, reused while the PR is unchanged. Each
/// door read walks the whole merge decision, and every pass re-read every open
/// PR whose cache row had long expired: most of the daemon's idle CPU. A push,
/// review, comment, label or body edit moves `updated_at` in the listing the
/// pass already holds, so only an unsettled or changed PR reads again.
fn memo_read(
    home: &AgentsHome,
    now: i64,
    slug: &str,
    root: &Path,
    pr: u64,
    listed: Option<&Listed>,
) -> Option<Read> {
    memo_read_with(
        &memo_file(home, slug, pr),
        now,
        listed.filter(|listed| !listed.updated_at.is_empty()),
        |listed| holds_on(home, root, slug, listed),
        || {
            let ci = crate::pr_status::cache::ci_read(root, slug, pr, None)?;
            read_past_ci(pr, ci, || status_read(root, pr))
        },
    )
}

/// [`memo_read`] over an injected hold read and door read. A file that does not
/// parse is no saved read.
fn memo_read_with(
    path: &Path,
    now: i64,
    listed: Option<&Listed>,
    holds: impl Fn(&Listed) -> Option<Holds>,
    fresh: impl FnOnce() -> Option<(Read, bool)>,
) -> Option<Read> {
    let saved = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Memo>(&bytes).ok());
    if let (Some(memo), Some(listed)) = (saved, listed) {
        if memo.answers(listed, now, || holds(listed)) {
            return Some(memo.read);
        }
    }
    // The holds are read before the door: a hold set between the two then
    // differs from the saved one, and the next pass reads again.
    let held = listed.and_then(&holds);
    let (read, settled) = fresh()?;
    let keep = listed.filter(|listed| {
        settled && read.head == listed.head.sha && (!read.green || held.is_some())
    });
    let stored = match keep {
        Some(listed) => state::write_json_atomic(
            path,
            &Memo {
                head: listed.head.sha.clone(),
                updated_at: listed.updated_at.clone(),
                at_ms: now,
                holds: held,
                read: read.clone(),
            },
        ),
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
    };
    if let Err(e) = stored {
        eprintln!(
            "pr-idle: PR {}: the saved read did not change: {e}",
            read.pr
        );
    }
    Some(read)
}

/// One door answer as the alarm reads it. `held` comes from the decision's
/// own warnings, which `ready` leaves alone.
fn read_answer(pr: u64, stdout: &str) -> Option<Read> {
    #[derive(Deserialize)]
    struct Answer {
        head: String,
        ready: bool,
        green: bool,
        merge_decision: Option<Decision>,
    }
    #[derive(Deserialize)]
    struct Decision {
        #[serde(default)]
        warnings: Vec<DecisionWarning>,
    }
    #[derive(Deserialize)]
    struct DecisionWarning {
        code: String,
    }
    // An answer that does not parse is no read, and the alarm stays quiet on
    // the PR.
    let answer: Answer = serde_json::from_str(stdout.trim()).ok()?;
    // A ready answer that carries no decision is no proof of review, so it
    // holds as well.
    let held = answer.ready
        && answer
            .merge_decision
            .is_none_or(|d| d.warnings.iter().any(|w| warning_holds(&w.code)));
    Some(Read {
        pr,
        head: answer.head,
        ready: answer.ready,
        green: answer.green,
        held,
    })
}

/// One row of the open-PR listing, read once where the listing meets the
/// alarm.
#[derive(Deserialize)]
struct ListedPull {
    number: u64,
    draft: Option<bool>,
    body: Option<String>,
}

/// The open PRs the alarm may read: not a draft, a body that names no merge
/// hold, and no code PR in another repo that the body names and that is
/// still open. Leaving one out drops its clock, so it starts fresh when the
/// PR returns. `pair_open(slug, pr)` answers whether a named code PR stands.
/// A body that names no PR but names a code repo's branch pairs through
/// `branch_open(slug, branch)`, asked once per unpaired docs PR.
fn open_prs(
    pulls: Vec<Value>,
    slug: &str,
    pair_open: &mut dyn FnMut(&str, u64) -> bool,
    branch_open: &mut dyn FnMut(&str, &str) -> bool,
) -> HashSet<u64> {
    pulls
        .into_iter()
        // A row that does not parse names no PR the alarm can read, so it
        // stays out and the alarm stays quiet on it.
        .filter_map(|p| serde_json::from_value::<ListedPull>(p).ok())
        .filter(|p| p.draft != Some(true) && !names_merge_hold(p.body.as_deref().unwrap_or("")))
        .filter(|p| {
            let body = p.body.as_deref().unwrap_or("");
            let refs = paired_code_refs(body, slug);
            if refs.is_empty() {
                return !paired_code_branches(body, slug)
                    .iter()
                    .any(|(code_slug, branch)| branch_open(code_slug, branch));
            }
            !refs.iter().any(|(code_slug, n)| pair_open(code_slug, *n))
        })
        .map(|p| p.number)
        .collect()
}

/// The PRs in other repos that a body names, as `(owner/repo, number)`: the
/// docs PR's pointer at the code it documents. Three spellings count: an
/// `owner/repo#n` token, a bare `repo#n` token (the owner is this repo's
/// owner), and a `/pull/n` URL. A lone `#n` is this repo. A `Docs:` line is
/// skipped: it is the code PR's pointer at its docs, so a code PR never
/// waits on the docs PR that waits on it.
fn paired_code_refs(body: &str, own_slug: &str) -> Vec<(String, u64)> {
    let own = own_slug.to_lowercase();
    let owner = own.split('/').next().unwrap_or_default();
    let mut out: Vec<(String, u64)> = Vec::new();
    for line in body.lines() {
        let head = line.trim_start_matches(['#', '*', '-', '>', ' ', '\t']);
        if head
            .get(..5)
            .is_some_and(|h| h.eq_ignore_ascii_case("docs:"))
        {
            continue;
        }
        for token in line.split_whitespace() {
            let t = token.trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '(' | ')' | '[' | ']' | ',' | ';' | ':' | '.' | '"' | '\''
                )
            });
            let found = if let Some(rest) = t.split("://").nth(1) {
                let parts: Vec<&str> = rest.split('/').collect();
                match parts.as_slice() {
                    [_, o, r, "pull", n, ..] => n
                        .parse::<u64>()
                        .ok()
                        .map(|n| (format!("{o}/{r}").to_lowercase(), n)),
                    _ => None,
                }
            } else if let Some((prefix, n)) = t.rsplit_once('#') {
                let slug = match prefix.matches('/').count() {
                    1 => Some(prefix.to_lowercase()),
                    0 if !prefix.is_empty() => Some(format!("{owner}/{}", prefix.to_lowercase())),
                    _ => None,
                };
                slug.zip(n.parse::<u64>().ok())
            } else {
                None
            };
            if let Some((slug, n)) = found {
                if slug != own && !out.contains(&(slug.clone(), n)) {
                    out.push((slug, n));
                }
            }
        }
    }
    out
}

/// The code branches a body names, as `(owner/repo, branch)`: a docs PR that
/// cites its code only by branch ("from fnodotdev/fno branch
/// feature/fleet-signal-week"). A `feature/` token counts only in the shape
/// `owner/repo branch feature/...`, because the head filter needs an owner
/// and a looser read would take a file path for one. A `Docs:` line is
/// skipped, as in `paired_code_refs`.
fn paired_code_branches(body: &str, own_slug: &str) -> Vec<(String, String)> {
    let own = own_slug.to_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/');
    let mut out: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        let head = line.trim_start_matches(['#', '*', '-', '>', ' ', '\t']);
        if head
            .get(..5)
            .is_some_and(|h| h.eq_ignore_ascii_case("docs:"))
        {
            continue;
        }
        let tokens: Vec<&str> = line
            .split_whitespace()
            .map(|token| {
                token.trim_matches(|c: char| {
                    matches!(
                        c,
                        '`' | '(' | ')' | '[' | ']' | ',' | ';' | ':' | '.' | '"' | '\''
                    )
                })
            })
            .collect();
        for w in tokens.windows(3) {
            let &[repo, kw, branch] = w else { continue };
            let repo_shaped = repo.matches('/').count() == 1 && repo.chars().all(word);
            let branch_shaped = branch.starts_with("feature/")
                && branch.len() > "feature/".len()
                && branch.chars().all(word);
            let slug = repo.to_lowercase();
            if kw.eq_ignore_ascii_case("branch") && repo_shaped && branch_shaped && slug != own {
                let pair = (slug, branch.to_string());
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
        }
    }
    out
}

/// Whether a named code branch has an open PR: one `pulls?head=` read, state
/// `all`, true when any row reads `open`. A branch with no PR yet, or only
/// merged or closed ones, frees the docs PR. A failed read counts as open,
/// the same quiet direction as [`pair_is_open`].
fn branch_is_open(root: &Path, slug: &str, branch: &str) -> bool {
    #[derive(Deserialize)]
    struct PullState {
        state: String,
    }
    let owner = slug.split('/').next().unwrap_or_default();
    let path = format!("repos/{slug}/pulls?state=all&head={owner}:{branch}");
    match crate::pr_push::gh_api_pages_conditional("gh", root, &path) {
        Ok(pages) => crate::heal_sweep::pull_rows(&pages)
            .into_iter()
            .filter_map(|row| serde_json::from_value::<PullState>(row).ok())
            .any(|p| p.state == "open"),
        Err(e) => !(e.contains("404") || e.contains("Not Found")),
    }
}

/// Whether a named code PR still stands: its state reads `open`. A merged or
/// closed PR frees the docs PR, and so does a 404 (an issue number, or a
/// deleted PR). Any other failed read counts as open, the quiet direction
/// this arm takes on a read it cannot make.
fn pair_is_open(root: &Path, slug: &str, pr: u64) -> bool {
    #[derive(Deserialize)]
    struct PullState {
        state: String,
    }
    let path = format!("repos/{slug}/pulls/{pr}");
    match crate::pr_push::gh_api_pages_conditional("gh", root, &path) {
        Ok(pages) => crate::heal_sweep::pull_rows(&pages)
            .into_iter()
            .next()
            .and_then(|row| serde_json::from_value::<PullState>(row).ok())
            .is_none_or(|p| p.state == "open"),
        // A 404 names an issue or a deleted PR: no code is coming.
        Err(e) => !(e.contains("404") || e.contains("Not Found")),
    }
}

/// Whether a PR body names a merge hold: a line that opens with the words
/// `Merge hold`, or the order "do not merge" anywhere. The body stays held
/// while it carries the words, and the author removes them when the hold
/// lifts. A comment is not read.
fn names_merge_hold(body: &str) -> bool {
    let text = body.to_lowercase().replace('\u{2019}', "'");
    text.lines().any(|line| {
        line.trim_start_matches(['#', '*', '-', '>', ' ', '\t'])
            .starts_with("merge hold")
    }) || ["do not merge", "do-not-merge", "don't merge"]
        .iter()
        .any(|order| text.contains(order))
}

/// One row of the issue-comment listing the sight reads.
#[derive(Deserialize)]
struct CommentRow {
    id: i64,
    body: Option<String>,
}

/// The newest order-bearing comment id in one fetched thread, or None when
/// the thread names no order. The words are the body matcher's, so a
/// comment and a body spell a hold the same way. The listing arrives as
/// slurped pages, so the rows flatten through the same helper the open-PR
/// listing uses.
fn newest_order_id(pages: Vec<Value>) -> Option<i64> {
    crate::heal_sweep::pull_rows(&pages)
        .into_iter()
        .filter_map(|p| serde_json::from_value::<CommentRow>(p).ok())
        .filter(|row| names_merge_hold(row.body.as_deref().unwrap_or("")))
        .map(|row| row.id)
        .max()
}

/// The decision id of the hold row that stands for this PR, and `None` when the
/// decision store does not answer. The read rides the decisions cache in
/// process.
fn hold_row(slug: &str, pr: u64) -> Option<Option<String>> {
    let args = crate::pr_admission::hold_read_args(slug, pr);
    match crate::backlog::decisions_cache::payload(&args) {
        Some(crate::backlog::decisions_cache::Answer::Bytes(bytes)) => {
            crate::pr_admission::held(Some(&bytes)).ok()
        }
        _ => None,
    }
}

/// Whether a live hold row already stands for this PR, so the sight consumes
/// a fresh order without recording a duplicate. An unreadable store reads as
/// live, the fail-closed direction a notification system owes its readers.
fn live_hold_row(slug: &str, pr: u64) -> bool {
    hold_row(slug, pr).is_none_or(|hold| hold.is_some())
}

/// Record the documented pr-hold row for one sighted order, through the
/// same runner seam the mail path uses. `--scope` and `--why` are
/// door-mandatory (measured: the door refuses without either). None is a
/// recorded hold; Some carries the failure (R6: the string-error result
/// type is shrink-only in this crate, so this helper answers an option).
fn record_comment_hold(
    runner: crate::burn_watch::Runner<'_>,
    slug: &str,
    pr: u64,
    order_id: i64,
) -> Option<String> {
    let argv: Vec<String> = [
        "fno",
        "inbox",
        "decide",
        &format!("pr-hold:{slug}#{pr}"),
        &format!(
            "do not merge this pull request: comment {order_id} orders it; recorded by the idle alarm"
        ),
        "--scope",
        "internal",
        "--why",
        "the idle alarm sighted a live do-not-merge order in the PR's comment thread",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (code, _out, err) = runner(&argv, "");
    if code == 0 {
        None
    } else {
        Some(format!(
            "PR {pr}: the hold record exited {code}: {}",
            err.trim()
        ))
    }
}

/// The comment sight, gathered only for the reads the alarm would clock:
/// the newest order-bearing comment id through the etag door (the path
/// must be literalized first, or the `{` in it never qualifies), and
/// whether a hold row already stands. A read with no sight starts no new
/// clock this pass.
fn gather_sights(
    slug: &str,
    root: &Path,
    reads: &[Read],
    first_error: &mut Option<String>,
) -> HashMap<u64, Sight> {
    let mut sights: HashMap<u64, Sight> = HashMap::new();
    for read in reads {
        if !read.ready || !read.green || read.held {
            continue;
        }
        let comments_path = crate::pr_push::literalize(
            root,
            &format!(
                "repos/{{owner}}/{{repo}}/issues/{}/comments?per_page=100",
                read.pr
            ),
        );
        match crate::pr_push::gh_api_pages_conditional("gh", root, &comments_path) {
            Ok(pages) => {
                let order_id = newest_order_id(pages);
                sights.insert(
                    read.pr,
                    Sight {
                        order_id,
                        row_live: if order_id.is_some() {
                            live_hold_row(slug, read.pr)
                        } else {
                            false
                        },
                    },
                );
            }
            Err(e) => {
                first_error
                    .get_or_insert(format!("{slug}: PR {} comments read failed: {e}", read.pr));
            }
        }
    }
    sights
}

pub(crate) fn run_pass(home: &AgentsHome, now: i64) -> Result<(), String> {
    let teams: Vec<crate::territory::Team> =
        match crate::territory::live_teams(&home.registry_json()) {
            Ok(teams) => teams,
            Err(e) => return Err(e.to_string()),
        };
    // The worker fallback reads the same registry file live_teams just
    // answered for, so a lost read race here degrades to no workers, never
    // to a wrong lead.
    let registry = crate::state::load_registry(&home.registry_json()).unwrap_or_default();
    let mut slugs = HashSet::new();
    let mut first_error = None;
    for root in crate::daemon::worktree_sweep::registry_repo_roots(home) {
        let root = Path::new(&root);
        // Two clones of one repo are one set of clocks.
        let slug = crate::pr_status::cache::git_slug(root).filter(|s| slugs.insert(s.clone()));
        let Some(slug) = slug else { continue };
        let listing = crate::pr_push::gh_api_pages_conditional(
            "gh",
            root,
            "repos/{owner}/{repo}/pulls?state=open&per_page=100",
        );
        let pulls: Vec<Value> = match &listing {
            Ok(pages) => crate::heal_sweep::pull_rows(pages),
            Err(e) => {
                first_error.get_or_insert(format!("{slug}: open PR listing failed: {e}"));
                continue;
            }
        };
        let listed: HashMap<u64, Listed> = pulls
            .iter()
            .filter_map(|row| Listed::deserialize(row).ok())
            .map(|listed| (listed.number, listed))
            .collect();
        // A draft is not open for merging, and neither is a PR whose body
        // names a merge hold: leaving either out of the set drops its clock,
        // so it starts a fresh one when the PR returns.
        let mut pair_cache: HashMap<(String, u64), bool> = HashMap::new();
        let mut branch_cache: HashMap<(String, String), bool> = HashMap::new();
        let open = open_prs(
            pulls,
            &slug,
            &mut |code_slug, n| {
                *pair_cache
                    .entry((code_slug.to_string(), n))
                    .or_insert_with(|| pair_is_open(root, code_slug, n))
            },
            &mut |code_slug, branch| {
                *branch_cache
                    .entry((code_slug.to_string(), branch.to_string()))
                    .or_insert_with(|| branch_is_open(root, code_slug, branch))
            },
        );
        let reads: Vec<Read> = open
            .iter()
            .filter_map(|pr| memo_read(home, now, &slug, root, *pr, listed.get(pr)))
            .collect();
        let sights = gather_sights(&slug, root, &reads, &mut first_error);
        let mut phone = crate::operator_notice::notify_operator_confirmed;
        let project = crate::backlog::create_cli::detect_project(root);
        let graph_path = graph_json_path(root);
        let recipients_for = |pr: u64| {
            route_recipients(&teams, project.as_deref(), || {
                pr_owner_session(&registry, &graph_path, &slug, pr)
            })
        };
        if let Err(e) = run_repo(
            home,
            now,
            &slug,
            Some(&open),
            &reads,
            &sights,
            &recipients_for,
            &mut crate::burn_watch::run_command,
            &mut phone,
        ) {
            first_error.get_or_insert(format!("{slug}: {e}"));
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        let busy = last.is_some_and(|t| t.elapsed() < INTERVAL);
        if busy || arm.in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "pr_idle", INTERVAL);
        if let Err(e) = run_pass(&home, crate::claims::now_ms()) {
            eprintln!("pr-idle: {e}");
        }
    });
}

#[cfg(test)]
#[path = "pr_idle_tests.rs"]
mod tests;
