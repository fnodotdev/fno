//! The notice router: daemon arm that routes lead-scope warnings to the
//! session that owns them, plus the sent-fingerprint store the owner
//! ladder's load read counts.
//!
//! Two jobs live here: routing reconcile warnings (promise gate,
//! canonical sync, orphan plans) to the owning lead as one deduped mail,
//! and folding repeated failure events and repeated banners into one
//! owned node. Sent notices live in the signal store as the `notice-route`
//! condition (`crate::signal`): fingerprint -> scope and send time, open for
//! the row's receipt window.

use crate::backlog::row_facts::RowFacts;
use crate::lead_mail::Urgency;
use serde_json::Value;
use sha2::Digest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A sent notice is "open" for the load read for this long.
pub(crate) const NOTICE_OPEN_SECS: i64 = 86_400;

/// One reconcile period: the SessionStart writer's own throttle
/// (`RECONCILE_THROTTLE_SECONDS`, scripts/lib/reconcile-throttle.sh). A
/// result file older than this is superseded - a still-true condition
/// gets a fresh file within one more period - so the pass consumes it
/// instead of holding it open forever behind one undelivered group.
pub(crate) const RECONCILE_PERIOD_S: i64 = 900;

/// `~/.fno/state/notice-route/`, folded under `state/` like `attention/`.
pub(crate) fn notice_route_dir() -> Result<PathBuf, String> {
    state_root().map(|p| crate::state_layout::place(&p, "notice-route"))
}

/// The agents home's parent, `~/.fno` in the default layout. The plugin-root
/// stamp anchors here, never on the moved notice-route dir: after the fold
/// its parent is `~/.fno/state`.
fn state_root() -> Result<PathBuf, String> {
    crate::paths::AgentsHome::from_env()
        .root()
        .parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "notice_route: no agents home parent".to_string())
}

/// The notice-route row of the signal table. Its config overlay reads from
/// the state root, the daemon's own config scope.
fn notice_condition() -> crate::signal::Condition {
    let root = state_root().unwrap_or_default();
    crate::signal::condition(crate::signal::NOTICE_ROUTE, &root)
}

/// The signal store this router speaks through. The first call after the
/// move imports the router's old `sent.json` with each entry's send time,
/// then deletes it, so an upgrade never re-mails a notice still open.
fn sent_store() -> Option<crate::signal::Store> {
    let store = crate::signal::Store::from_env()?;
    let legacy = notice_route_dir().map(|dir| dir.join("sent.json"));
    if let Some(raw) = legacy
        .as_ref()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
    {
        let cond = notice_condition();
        let rows: BTreeMap<String, Value> = serde_json::from_str(&raw).unwrap_or_default();
        for (fingerprint, v) in rows {
            let scope = v.get("scope").and_then(Value::as_str).unwrap_or("");
            let ts = v.get("ts").and_then(Value::as_i64).unwrap_or(0);
            store.record(&cond, &[fingerprint], "", scope, ts);
        }
        if let Ok(path) = legacy {
            std::fs::remove_file(path).ok();
        }
    }
    Some(store)
}

/// One read of the sent notices. No store reads empty: every notice sends.
fn read_sent() -> crate::signal::Snapshot {
    sent_store().map(|s| s.read()).unwrap_or_default()
}

/// Record one sent notice: the fingerprint and the owner scope it went to.
pub(crate) fn record_sent(fingerprint: &str, scope: &str, now: i64) {
    record_sent_many(&[fingerprint.to_string()], scope, now);
}

/// Record a batch of sent notices in one write: one key per warning, so a
/// delivered group's members dedupe independently from here on no matter
/// how a later pass re-partitions them.
pub(crate) fn record_sent_many(fingerprints: &[String], scope: &str, now: i64) {
    if let Some(store) = sent_store() {
        store.record(&notice_condition(), fingerprints, "", scope, now);
    }
}

/// Open notices per scope, from ONE read of the store: the second load term
/// the owner ladder's least-loaded rung reads. A repeat within the open
/// window counts again on purpose: a scope piling identical warnings IS the
/// loaded one.
pub(crate) fn open_notice_counts() -> BTreeMap<String, u32> {
    read_sent().open_counts(crate::signal::NOTICE_ROUTE, now_epoch())
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The arm's beat, matching its KNOWN_ARMS row.
pub const NOTICE_ROUTE_INTERVAL_S: u64 = 300;

/// The fold leg's own cadence: hourly, inside the same arm.
pub(crate) const FOLD_INTERVAL_S: u64 = 3_600;

/// The arm as the daemon holds it: cadence stamps plus one-in-flight
/// gate. The config cwd rides at construction, so the territory resolve
/// reads the same root the daemon declared.
pub struct Arm {
    config_cwd: std::path::PathBuf,
    last_tick: std::sync::Mutex<Option<std::time::Instant>>,
    last_fold: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    in_flight: Arc<std::sync::atomic::AtomicBool>,
}

impl Arm {
    pub fn new(config_cwd: std::path::PathBuf) -> Self {
        Self {
            config_cwd,
            last_tick: std::sync::Mutex::new(None),
            last_fold: Arc::new(std::sync::Mutex::new(None)),
            in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

/// The due-check and one-in-flight gate, the lead_wake shape; the body
/// runs off-loop. The routing pass beats every 300s, the fold hourly.
pub fn maybe_tick(arm: &Arm, home: crate::paths::AgentsHome) {
    let interval = std::time::Duration::from_secs(NOTICE_ROUTE_INTERVAL_S);
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < interval)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let last_fold_gate = Arc::clone(&arm.last_fold);
    let cwd = arm.config_cwd.clone();
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "notice_route", interval);
        let outcome = match run_pass(&home, &cwd) {
            Ok(o) => o,
            Err(e) => crate::lead_wake::Outcome {
                acted: 0,
                skip_reason: Some("unreadable".to_string()),
                detail: e.chars().take(160).collect(),
            },
        };
        let (fold_acted, fold_skip) = maybe_fold(&last_fold_gate, &home, &cwd);
        let acted = outcome.acted + fold_acted;
        let detail = match &fold_skip {
            Some(s) => format!("{}; fold: {}", outcome.detail, s),
            None => outcome.detail,
        };
        let skip = if acted > 0 {
            None
        } else {
            outcome.skip_reason.or(fold_skip)
        };
        emit_tick_row(&home, acted, skip.as_deref(), &detail);
    });
}

/// The hourly gate: past the fold cadence, read the world and run the
/// fold. A world read fault skips the leg without stamping.
fn maybe_fold(
    last_fold: &Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
) -> (u64, Option<String>) {
    {
        let mut last = last_fold.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(FOLD_INTERVAL_S)) {
            return (0, None);
        }
        *last = Some(std::time::Instant::now());
    }
    let w = match crate::owner_ladder::world(home, config_cwd) {
        Ok(w) => w,
        Err(_) => return (0, Some("world_unreadable".to_string())),
    };
    fold_tick(&w)
}

fn emit_tick_row(
    home: &crate::paths::AgentsHome,
    acted: u64,
    skip_reason: Option<&str>,
    detail: &str,
) {
    let journal = crate::loop_runtime::Journal::new_raw(
        home.events_jsonl(),
        crate::daemon::global_events_path(home),
    );
    crate::tick_ledger::emit_tick(
        &journal,
        "notice_route",
        crate::tick_ledger::SCHED_DAEMON,
        acted,
        skip_reason,
        Some(detail),
        NOTICE_ROUTE_INTERVAL_S,
    );
}

/// One lead-scope warning lifted from a reconcile result file: the kind
/// (the bucket the hook used to render), the node it names when it has
/// one, and the cause text the hook printed, word for word.
#[derive(Clone)]
pub(crate) struct Warning {
    pub(crate) kind: &'static str,
    pub(crate) node: Option<String>,
    pub(crate) cause: String,
}

impl Warning {
    /// Only a warning whose sole move is to wait, or that reports work
    /// already done, is `Inform`; any kind not named here is `Act`.
    fn urgency(&self) -> Urgency {
        match self.kind {
            "promise_unknown" | "orphan_bound" => Urgency::Inform,
            "promise_unmet" if self.cause.contains("still unmerged:") => Urgency::Inform,
            _ => Urgency::Act,
        }
    }
}

/// Read `.fno/.reconcile-result.json` into warnings. The same buckets the
/// deleted hook render block surfaced, so the cause text the lead's mail
/// carries is the text the hook printed. A held-node row that carries the
/// reconcile refusal line keeps it verbatim as the cause: the lead reads
/// node, reason, and remedy instead of a pointer to a command.
pub(crate) fn read_reconcile(raw: &str) -> Vec<Warning> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let held_rows = |key: &str| -> Vec<(String, String)> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| {
                        let node = r
                            .get("node_id")
                            .and_then(Value::as_str)
                            .map(str::to_string)?;
                        let reason = r.get("reason").and_then(Value::as_str).unwrap_or("");
                        Some((node, reason.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for (node, reason) in held_rows("promise_unmet") {
        let cause = if reason.trim().is_empty() {
            format!(
                "last sweep held 1 node open on the promise gate ({node}). Run `fno backlog reconcile` for the per-node cause (unharvested carve-out / failed close_probe / short ship count); resolve, or close with --force --reason."
            )
        } else {
            format!("last sweep held {node} open on the promise gate: {reason}")
        };
        out.push(Warning {
            kind: "promise_unmet",
            node: Some(node),
            cause,
        });
    }
    for (node, reason) in held_rows("promise_unknown") {
        let cause = if reason.trim().is_empty() {
            format!(
                "last sweep could not read the ship count for 1 node ({node}); they stay open. The read failed retryably, so a later sweep clears them by itself. Do not force these closed - the count is unconfirmed, not short."
            )
        } else {
            format!("last sweep could not read the ship count for 1 node ({node}): {reason}")
        };
        out.push(Warning {
            kind: "promise_unknown",
            node: Some(node),
            cause,
        });
    }
    let sync = v.get("sync_catchup");
    let outcome = sync
        .and_then(|s| s.get("outcome"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let detail = sync
        .and_then(|s| s.get("detail"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let stale = sync
        .and_then(|s| s.get("stale"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let needs_wording = outcome.contains("failed")
        || outcome.contains("unknown")
        || outcome.contains("error")
        || outcome.contains("marked")
        || outcome.contains("skipped")
        || (stale && outcome != "synced");
    if needs_wording {
        let tail = if detail.is_empty() {
            String::new()
        } else {
            format!(" ({detail})")
        };
        out.push(Warning {
            kind: "sync_catchup",
            node: None,
            cause: format!(
                "canonical-sync catch-up {outcome}{tail}. The canonical checkout may be behind; run `fno doctor` for the outcome-keyed report."
            ),
        });
    }
    out
}

/// Read `.fno/.orphan-plans-result.json` into warnings: the bound and held
/// verdicts, plus the plans_dir the held line names.
pub(crate) fn read_orphan(raw: &str) -> (Vec<Warning>, Option<String>) {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return (Vec::new(), None);
    };
    let rows = v.get("rows").and_then(Value::as_array);
    let plans_dir = v
        .get("plans_dir")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut out: Vec<Warning> = Vec::new();
    let Some(rows) = rows else {
        return (out, plans_dir);
    };
    for row in rows {
        let Some(id) = row.get("node_id").and_then(Value::as_str) else {
            continue;
        };
        let verdict = row.get("verdict").and_then(Value::as_str).unwrap_or("");
        match verdict {
            "bound_now" => out.push(Warning {
                kind: "orphan_bound",
                node: Some(id.to_string()),
                cause: format!("bound 1 orphan plan(s) to their nodes ({id})."),
            }),
            "unfinalized" | "ambiguous" | "id_reuse" | "bind_failed" => out.push(Warning {
                kind: "orphan_held",
                node: Some(id.to_string()),
                cause: format!(
                    "1 plan(s) claim a node that is still unbound ({id}: {verdict}). Run fno-agent backlog-orphan-plans --plans-dir {} for the per-plan reason.",
                    plans_dir.as_deref().unwrap_or("?")
                ),
            }),
            _ => {}
        }
    }
    (out, plans_dir)
}

/// One owner's grouped warnings, routed as one mail or one question page.
struct OwnerGroup {
    owner: crate::owner_ladder::Owner,
    warnings: Vec<Warning>,
}

/// Route the warnings: group by owner, one deduped mail per live lead
/// (the cause text rides word for word), one question page when the rung
/// is the user. Only the warnings whose per-warning key sits outside its
/// open window mail this pass, so a re-partition of already-delivered
/// rows under a changed owner resolution cannot re-mail them. Returns the
/// acted count plus the group keys whose outcome is terminal: nothing
/// unsent left, delivered now, or already delivered inside the dedupe
/// window. Only terminal groups may consume their source files.
fn route_groups(
    groups: BTreeMap<String, OwnerGroup>,
    now: i64,
    detail: &mut Vec<String>,
    sent: &crate::signal::Snapshot,
    runner: crate::burn_watch::Runner,
) -> (u64, std::collections::BTreeSet<String>) {
    let mut acted = 0u64;
    let mut terminal = std::collections::BTreeSet::new();
    for (key, group) in groups {
        let unsent = unsent_of(&group, sent, now);
        if unsent.is_empty() {
            terminal.insert(key);
            continue;
        }
        let delivered = match group.owner.session.as_deref() {
            Some(sid) if !sid.trim().is_empty() => mail_owner(sid, &group, &unsent, now, runner),
            _ => notify_user_rung(&group, &unsent, now),
        };
        if delivered {
            acted += 1;
            terminal.insert(key);
            // A least-loaded pick is a ruling: record it once per
            // delivered group, naming the scope and the load (AC3).
            if group.owner.rung == crate::owner_ladder::Rung::LeastLoaded {
                let node = group.warnings.iter().find_map(|w| w.node.clone());
                crate::owner_ladder::record_authority_pick(
                    node.as_deref(),
                    &group.owner,
                    &format!(
                        "notice router routed {} warning(s); scope load {}",
                        group.warnings.len(),
                        group.owner.scope.as_deref().unwrap_or("?")
                    ),
                );
            }
        } else {
            detail.push(format!(
                "undelivered: {} warning(s) for {}",
                unsent.len(),
                group.owner.scope.as_deref().unwrap_or("?")
            ));
        }
    }
    (acted, terminal)
}

/// The warnings of one group whose per-warning key is not inside its open
/// window in this pass's sent map: the slice a delivery actually carries.
fn unsent_of(group: &OwnerGroup, sent: &crate::signal::Snapshot, now: i64) -> Vec<Warning> {
    group
        .warnings
        .iter()
        .filter(|w| !sent_recently_in(sent, &warning_fingerprint(w), now))
        .cloned()
        .collect()
}

/// The dedupe key: sha256 over the sorted kind:node:cause triples. The
/// cause rides so a changed refusal reason (a merged count moved) is a
/// new notice, never a swallowed repeat; an identical repeat inside the
/// open window is not resent (AC11).
fn fingerprint_of(warnings: &[Warning]) -> String {
    let mut pairs: Vec<String> = warnings
        .iter()
        .map(|w| format!("{}:{}:{}", w.kind, w.node.as_deref().unwrap_or(""), w.cause))
        .collect();
    pairs.sort();
    let joined = pairs.join("|");
    let digest = sha2::Sha256::digest(joined.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex
}

/// The same window check against a map the caller already read, so one
/// pass costs one sent-store read no matter how many warnings it weighs.
fn sent_recently_in(sent: &crate::signal::Snapshot, fingerprint: &str, now: i64) -> bool {
    sent.quiet(fingerprint, "", now)
}

/// The per-warning dedupe key: the same sha over its one kind:node:cause
/// triple. A changed cause mints a new key; an unchanged one stays
/// deduped inside the open window no matter how the owner ladder
/// re-partitions the group it rode in on.
fn warning_fingerprint(warning: &Warning) -> String {
    fingerprint_of(std::slice::from_ref(warning))
}

/// Up to two mails per owner: the warnings that need action go live, and the
/// rest are stored for the next prompt. Lines carry only the unsent warnings;
/// each of their keys is recorded on a delivered mail. A durable queue counts
/// as delivered: the bytes land at the worker's next turn, so recording them
/// here is what holds an unchanged set to one notice while the lead stays busy.
fn mail_owner(
    sid: &str,
    group: &OwnerGroup,
    unsent: &[Warning],
    now: i64,
    runner: crate::burn_watch::Runner,
) -> bool {
    let mut all_reached = true;
    for urgency in [Urgency::Act, Urgency::Inform] {
        let part: Vec<&Warning> = unsent.iter().filter(|w| w.urgency() == urgency).collect();
        if part.is_empty() {
            continue;
        }
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!(
            "Automatic notice routing from the fno daemon: {} reconcile warning(s) for your territory.",
            part.len()
        ));
        for w in &part {
            lines.push(format!("- [{}] {}", w.kind, w.cause));
        }
        let (sent, lane) = crate::lead_mail::notify_session(
            urgency,
            sid,
            crate::system_sender::system_name("notice-router").as_str(),
            &lines.join("\n"),
            &mut *runner,
        );
        if crate::burn_watch::wake_reached(sent, lane) {
            let scope = group.owner.scope.as_deref().unwrap_or("");
            let keys: Vec<String> = part.iter().map(|w| warning_fingerprint(w)).collect();
            record_sent_many(&keys, scope, now);
        } else {
            all_reached = false;
        }
    }
    all_reached
}

/// The user-rung leg: no live lead owns the group, so the warnings reach
/// the operator as one notice. A warning is a status, not a decision: it
/// carries no node card, so it never files on the question board. The
/// delivered keys dedupe the repeat passes, as the owner mail's do.
fn notify_user_rung(group: &OwnerGroup, unsent: &[Warning], now: i64) -> bool {
    let mut body = format!(
        "{} reconcile warning(s) with no live lead to route them to:",
        unsent.len()
    );
    for w in unsent {
        body.push_str(&format!("\n- [{}] {}", w.kind, w.cause));
    }
    let sent = crate::operator_notice::notify_operator_confirmed(
        "reconcile warnings",
        &body,
        Some("fno backlog reconcile"),
    );
    if sent {
        let keys: Vec<String> = unsent.iter().map(warning_fingerprint).collect();
        record_sent_many(&keys, group.owner.scope.as_deref().unwrap_or(""), now);
    }
    sent
}

/// The pass: read the world once, walk the workspace project roots'
/// `.fno/.reconcile-result.json` and `.fno/.orphan-plans-result.json`,
/// group, route, dedupe, and rename each consumed file to `.shown` (the
/// rename the hook did before). A file older than one reconcile period is
/// consumed too: its undelivered warnings get this pass's delivery attempt
/// first, and a still-true condition gets a fresh file from the next sweep
/// within one more period. A world read fault skips the pass.
pub(crate) fn run_pass(
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
) -> Result<crate::lead_wake::Outcome, String> {
    let w = crate::owner_ladder::world(home, config_cwd)?;
    let now = w.now;
    // One sent-store read per pass: every dedupe decision below weighs
    // this map instead of re-reading the file per group.
    let sent = read_sent();
    let mut groups: BTreeMap<String, OwnerGroup> = BTreeMap::new();
    let mut detail: Vec<String> = Vec::new();
    let mut consumed: Vec<(std::path::PathBuf, Vec<String>, Option<FileIdentity>)> = Vec::new();
    let paths = crate::territory::workspace_paths(config_cwd);
    // Every workspace project root, plus the config root itself: a repo
    // outside the workspace map still sweeps, and its result must reach an
    // owner instead of sitting unconsumed.
    let mut roots: Vec<std::path::PathBuf> = paths.values().map(|p| PathBuf::from(p)).collect();
    roots.push(config_cwd.to_path_buf());
    let roots = with_worktrees(roots, |root| {
        crate::runtime::worktree::status::list_worktrees(root)
            .into_iter()
            .map(|row| PathBuf::from(row.worktree_path))
            .collect()
    });
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    for root in roots {
        let fno_dir = Path::new(&root).join(".fno");
        if !seen.insert(fno_dir.clone()) {
            continue;
        }
        if let Some((path, fed, dropped, identity)) = consume_file(
            &fno_dir.join(".reconcile-result.json"),
            &w,
            &mut groups,
            ReconcileReader,
        ) {
            if dropped > 0 {
                detail.push(format!("suppressed {} settled-node warning(s)", dropped));
            }
            consumed.push((path, fed, identity));
        }
        if let Some((path, fed, dropped, identity)) = consume_file(
            &fno_dir.join(".orphan-plans-result.json"),
            &w,
            &mut groups,
            OrphanReader,
        ) {
            if dropped > 0 {
                detail.push(format!("suppressed {} settled-node warning(s)", dropped));
            }
            consumed.push((path, fed, identity));
        }
    }
    let (acted, terminal) = route_groups(
        groups,
        now,
        &mut detail,
        &sent,
        &mut crate::burn_watch::run_command,
    );
    // A result file is consumed when every owner group it fed is terminal
    // (nothing unsent left, delivered now, or inside the dedupe window),
    // or when the file is older than one reconcile period: one
    // undelivered group must not hold a stale file open forever, and its
    // warnings got this pass's delivery attempt just above.
    for (path, fed, identity) in consumed {
        let all_terminal = fed.iter().all(|k| terminal.contains(k));
        if !consume_decision(all_terminal, file_age_secs(&path, now)) {
            continue;
        }
        // Rename only the instance that was read: the writer publishes by
        // replacing the path, so a swap between the read and this rename
        // must leave the fresh file for the next pass, never consume it
        // uninspected.
        if path_identity(&path) != identity {
            continue;
        }
        if !all_terminal {
            detail.push(format!(
                "consumed a result file older than {}s with undelivered warning(s)",
                RECONCILE_PERIOD_S
            ));
        }
        let shown = path.with_extension("json.shown");
        let _ = std::fs::rename(&path, shown);
    }
    if acted == 0 && detail.is_empty() {
        return Ok(crate::lead_wake::Outcome {
            acted: 0,
            skip_reason: Some("nothing_to_route".to_string()),
            detail: "no unread reconcile results".to_string(),
        });
    }
    Ok(crate::lead_wake::Outcome {
        acted,
        skip_reason: None,
        detail: detail.join("; ").chars().take(160).collect(),
    })
}

/// Each root followed by its linked worktrees that carry a reconcile or
/// orphan result file. A sweep that runs inside a worktree writes its
/// result there, so a pass that walks only project roots never reads it.
fn with_worktrees(
    roots: Vec<PathBuf>,
    worktrees_of: impl Fn(&Path) -> Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots {
        let trees = worktrees_of(&root);
        out.push(root);
        out.extend(trees.into_iter().filter(|tree| {
            let fno_dir = tree.join(".fno");
            fno_dir.join(".reconcile-result.json").exists()
                || fno_dir.join(".orphan-plans-result.json").exists()
        }));
    }
    out
}

/// The per-file reader seam, so the two result shapes share one consume
/// loop and tests drive both without disk.
struct ReconcileReader;
struct OrphanReader;

trait ResultReader {
    fn read(&self, raw: &str) -> Vec<Warning>;
}

impl ResultReader for ReconcileReader {
    fn read(&self, raw: &str) -> Vec<Warning> {
        read_reconcile(raw)
    }
}

impl ResultReader for OrphanReader {
    fn read(&self, raw: &str) -> Vec<Warning> {
        read_orphan(raw).0
    }
}

/// Read one result file, drop the warnings whose node the world read says
/// is settled (done or superseded), group the rest under their owners one
/// row per distinct warning, and return the path, the group keys it fed,
/// and the dropped count. The caller renames the file once every fed
/// group is terminal, or once the file ages past one reconcile period. A
/// file that does not exist contributes nothing.
fn consume_file(
    path: &Path,
    w: &crate::owner_ladder::World,
    groups: &mut BTreeMap<String, OwnerGroup>,
    reader: impl ResultReader,
) -> Option<(std::path::PathBuf, Vec<String>, usize, Option<FileIdentity>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let identity = file_identity(&file);
    let mut raw = String::new();
    {
        use std::io::Read;
        file.read_to_string(&mut raw).ok()?;
    }
    let warnings = reader.read(&raw);
    let mut dropped = 0usize;
    let warnings: Vec<Warning> = warnings
        .into_iter()
        .filter(|warning| {
            let settled = warning_settled(warning, w);
            dropped += settled as usize;
            !settled
        })
        .collect();
    if warnings.is_empty() {
        if dropped == 0 {
            // Nothing routable and nothing settled (malformed or empty
            // payload): keep the file on disk, as before - a future
            // reader may understand a shape this reader does not.
            return None;
        }
        // Every row settled: report the path so the caller consumes it.
        return Some((path.to_path_buf(), Vec::new(), dropped, identity));
    }
    let mut fed: Vec<String> = Vec::new();
    for warning in warnings {
        let owner = crate::owner_ladder::resolve(
            &crate::owner_ladder::Ask {
                node: warning.node.as_deref(),
                from_session: None,
                start: if warning.node.is_none() {
                    crate::owner_ladder::Rung::LeastLoaded
                } else {
                    crate::owner_ladder::Rung::NodeLead
                },
            },
            w,
        );
        let key = owner.scope.clone().unwrap_or_else(|| "user".to_string());
        if !fed.contains(&key) {
            fed.push(key.clone());
        }
        let group = groups.entry(key).or_insert(OwnerGroup {
            owner,
            warnings: Vec::new(),
        });
        // One row per distinct warning in a group: the same
        // kind:node:cause twice (two buckets, two roots) mails once.
        let duplicate = group.warnings.iter().any(|existing| {
            existing.kind == warning.kind
                && existing.node == warning.node
                && existing.cause == warning.cause
        });
        if !duplicate {
            group.warnings.push(warning);
        }
    }
    Some((path.to_path_buf(), fed, dropped, identity))
}

/// The file instance a consume decision names: the fields that change when
/// the writer replaces the path between the read and the rename. Read off
/// the open handle, so it describes what was parsed, never whatever sits
/// at the path later.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct FileIdentity {
    dev: u64,
    ino: u64,
    mtime: i64,
    len: u64,
}

/// Identity of what an open handle holds: immune to a later path swap.
fn file_identity(file: &std::fs::File) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().ok()?;
    Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        mtime: meta.mtime(),
        len: meta.len(),
    })
}

/// Identity of whatever sits at the path right now.
fn path_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        mtime: meta.mtime(),
        len: meta.len(),
    })
}

/// True when the world read says the warning's node is settled: status
/// done or superseded. A node absent from the entries is never settled
/// here - absence of evidence is not done.
fn warning_settled(warning: &Warning, w: &crate::owner_ladder::World) -> bool {
    let Some(node) = warning.node.as_deref() else {
        return false;
    };
    w.entries.iter().any(|entry| {
        entry.get("id").and_then(Value::as_str) == Some(node)
            && matches!(
                entry.get("status").and_then(Value::as_str),
                Some("done") | Some("superseded")
            )
    })
}

/// Seconds since the file was last written, or None when unreadable (an
/// unreadable mtime counts as fresh).
fn file_age_secs(path: &Path, now: i64) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let mtime = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(now - mtime)
}

/// Consume a result file when every group it fed is terminal, or when the
/// file is older than one reconcile period: a still-true condition gets a
/// fresh file from the next sweep, so holding a stale file open behind an
/// undelivered group only re-feeds old rows.
fn consume_decision(all_terminal: bool, age_secs: Option<i64>) -> bool {
    all_terminal || age_secs.is_some_and(|age| age >= RECONCILE_PERIOD_S)
}

// --- repeat-failure and banner fold (change 4) -----------------------------

/// One journal row the fold reads, normalized for the key. `node` is the
/// row's own `data.node` when the failure carried one.
pub(crate) struct FoldRow {
    pub(crate) ts: i64,
    pub(crate) etype: String,
    pub(crate) error: String,
    pub(crate) node: Option<String>,
}

/// The fold's memory: one entry per failure key, persisted at
/// `~/.fno/state/notice-route/fold.json`. It answers "is there already a node
/// for this key" without a graph search; the node still carries the
/// `failure-key-<sha8>` tag a human can grep.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct FoldState {
    pub(crate) keys: BTreeMap<String, KeyState>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct KeyState {
    pub(crate) node: Option<String>,
    pub(crate) created_at: Option<i64>,
    pub(crate) completed_at: Option<i64>,
    pub(crate) last_encounter_ts: i64,
    pub(crate) last_question_ts: i64,
    /// Set when refresh reached the node through `superseded_by`: the key
    /// inherited its node, so it acts only at the floor. The default keeps
    /// a stored ledger written before the field loadable.
    #[serde(default)]
    pub(crate) retargeted: bool,
}

impl FoldState {
    /// The key has a node from here on, so later passes add to that node.
    fn filed(&mut self, key: &str, node: &str, now: i64) {
        let entry = self.keys.entry(key.to_string()).or_default();
        entry.node = Some(node.to_string());
        entry.created_at = Some(now);
        entry.completed_at = None;
        entry.retargeted = false;
    }
}

/// The node that already carries `tag`. The graph is asked before a filing,
/// because the fold's own ledger can miss one: a filing that ran past its
/// bound, or a ledger file that is gone.
fn node_tagged(rows: &[Value], tag: &str) -> Option<String> {
    rows.iter()
        .find(|row| crate::backlog::tags::row_tags(row).contains(&tag))
        .and_then(RowFacts::id_of)
        .map(str::to_string)
}

/// What the fold decided for one key this pass. The shell layer executes
/// these; the pure core decides them, and the tests read them.
#[derive(Debug, PartialEq)]
pub(crate) enum FoldAction {
    FileNode {
        key: String,
        first_ts: i64,
        last_ts: i64,
        count: u64,
        hint: Option<String>,
    },
    Encounter {
        key: String,
        node: String,
        count: u64,
    },
    Reopen {
        key: String,
        node: String,
        count: u64,
    },
    Question {
        key: String,
        node: String,
    },
}

/// The fold's key: event type plus the normalized error (digits, hex runs,
/// uuids and absolute paths replaced by one token, first 160 chars). A
/// banner row keys as `banner_repeated:<producer id>` (AC17).
pub(crate) fn fold_key(etype: &str, error: &str) -> String {
    if etype == "banner" {
        return format!("banner_repeated:{}", error.trim());
    }
    format!("{}:{}", etype, normalize_error(error))
}

pub(crate) fn normalize_error(error: &str) -> String {
    let trimmed = error.trim();
    let mut out = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            // Swallow the digit run, then a following hex run: an id like
            // 2727709ed7 or 0x9f3a collapses to one token either way.
            while chars.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                chars.next();
            }
            out.push('#');
            continue;
        }
        out.push(c);
    }
    out.chars().take(160).collect()
}

/// True when the type is allowlisted: `*_failed` or `*_dropped`. Banner
/// keys (`banner_repeated:<id>`) count as failures too (AC17), and the
/// steady-noise types enter here so their own 3x-average gate can run.
pub(crate) fn foldable(etype: &str) -> bool {
    etype == "banner"
        || steady_noise(etype)
        || etype.ends_with("_failed")
        || etype.ends_with("_dropped")
}

/// The steady-noise types: they file only when the 24h count exceeds three
/// times the 7-day daily average.
pub(crate) fn steady_noise(etype: &str) -> bool {
    etype == "transition_rejected" || etype == "graph_status_drift"
}

/// The doubling question fires only at or above this many rows in the
/// trailing 24h. Measured over 40 days of stored history across the
/// space stores: noise tails double at 3 to 15 rows and the observed
/// false questions rode counts of 5 to 8, while every real ramp doubled
/// at 23 rows or more. The doubling question needs the floor for every
/// key; a key that reached its node through supersession needs it
/// before it acts at all, so a finished successor stays closed under a
/// small tail.
pub(crate) const QUESTION_MIN_ROWS: u64 = 20;

/// The pure fold core over the trailing 7 days of rows. One decision per
/// key with enough rows to act on; the shell layer executes the actions
/// (create, encounter, reopen, mail, question) and the tests read them.
pub(crate) fn fold_pass(rows: &[FoldRow], state: &mut FoldState, now: i64) -> Vec<FoldAction> {
    let mut actions: Vec<FoldAction> = Vec::new();
    let mut by_key: BTreeMap<String, Vec<&FoldRow>> = BTreeMap::new();
    for row in rows {
        if !foldable(&row.etype) {
            continue;
        }
        by_key
            .entry(fold_key(&row.etype, &row.error))
            .or_default()
            .push(row);
    }
    for (key, key_rows) in &by_key {
        let etype = key.split(':').next().unwrap_or("");
        let c24: Vec<&&FoldRow> = key_rows
            .iter()
            .filter(|r| NOTICE_OPEN_SECS > now - r.ts && now >= r.ts)
            .collect();
        let prior: Vec<&&FoldRow> = key_rows
            .iter()
            .filter(|r| {
                let age = now - r.ts;
                NOTICE_OPEN_SECS <= age && 2 * NOTICE_OPEN_SECS > age
            })
            .collect();
        let week = key_rows.len() as u64;
        let n24 = c24.len() as u64;
        if n24 == 0 {
            continue;
        }
        if steady_noise(etype) && n24 <= 3 * (week / 7) {
            continue;
        }
        let first_ts = c24.iter().map(|r| r.ts).min().unwrap_or(now);
        let last_ts = c24.iter().map(|r| r.ts).max().unwrap_or(now);
        let entry = state.keys.get(key).cloned();
        // A key that reached its node through supersession acts only at
        // the floor: a finished successor stays closed under a small
        // tail, and a small tail raises no alert of any kind. A tail that
        // outlives the successor's first week is a regression: the floor
        // lifts, and the Reopen that follows tells it once.
        if entry.as_ref().is_some_and(|ks| ks.retargeted) && n24 < QUESTION_MIN_ROWS {
            let aged_done = entry.as_ref().and_then(|ks| ks.completed_at);
            if !aged_done.is_some_and(|done_at| now - done_at >= 7 * NOTICE_OPEN_SECS) {
                continue;
            }
        }
        // The row's own node hint: a failure naming its node routes to
        // that node's owner even before the fold's own node exists.
        let hint = c24.iter().find_map(|r| r.node.clone());
        match entry {
            None => {
                if n24 >= 3 {
                    actions.push(FoldAction::FileNode {
                        key: key.clone(),
                        first_ts,
                        last_ts,
                        count: n24,
                        hint,
                    });
                }
            }
            Some(ks) => match (&ks.node, ks.completed_at) {
                (Some(node), Some(done_at)) => {
                    if last_ts > done_at {
                        actions.push(FoldAction::Reopen {
                            key: key.clone(),
                            node: node.clone(),
                            count: n24,
                        });
                    }
                }
                (Some(node), None) => {
                    if n24 >= 2 {
                        actions.push(FoldAction::Encounter {
                            key: key.clone(),
                            node: node.clone(),
                            count: n24,
                        });
                    }
                }
                (None, _) => {
                    if n24 >= 3 {
                        actions.push(FoldAction::FileNode {
                            key: key.clone(),
                            first_ts,
                            last_ts,
                            count: n24,
                            hint,
                        });
                    }
                }
            },
        }
        // The question leg: the 24h count doubling over the prior 24h at
        // QUESTION_MIN_ROWS or more (or a 3-day-old node still growing),
        // once per day per key. The node named is the filed one; an
        // unfilled key questions nothing, and a done node escalates
        // through Reopen instead of aging unclaimed.
        let prior_n = prior.len() as u64;
        let doubling = prior_n > 0 && n24 >= 2 * prior_n && n24 >= QUESTION_MIN_ROWS;
        let aged_unclaimed = match &state.keys.get(key) {
            Some(ks) => {
                let age_ok = ks
                    .created_at
                    .is_some_and(|c| now - c >= 3 * NOTICE_OPEN_SECS);
                age_ok && ks.completed_at.is_none() && n24 > prior_n
            }
            None => false,
        };
        let node_named = state.keys.get(key).and_then(|ks| ks.node.clone());
        if (doubling || aged_unclaimed) && n24 >= 3 {
            if let Some(node) = node_named {
                if now
                    - state
                        .keys
                        .get(key)
                        .map(|ks| ks.last_question_ts)
                        .unwrap_or(0)
                    >= NOTICE_OPEN_SECS
                {
                    actions.push(FoldAction::Question {
                        key: key.clone(),
                        node,
                    });
                }
            }
        }
    }
    actions
}

/// `~/.fno/spaces/` - every space journal the fold reads.
fn spaces_dir() -> Option<std::path::PathBuf> {
    crate::paths::spaces_root_opt()
}

/// The registered event types the fold reads. The store refuses a type the
/// registry does not hold, so this list misses no stored failure, and naming
/// the types keeps each read an index seek.
fn failure_types() -> &'static [String] {
    #[derive(serde::Deserialize)]
    struct Registry {
        event_types: BTreeMap<String, serde::de::IgnoredAny>,
    }
    static TYPES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    TYPES.get_or_init(|| {
        let registry: Registry =
            serde_json::from_str(include_str!("event_store/events_schema.json"))
                .expect("events_schema.json must deserialize (generated by build.rs)");
        registry
            .event_types
            .into_keys()
            .filter(|kind| foldable(kind))
            .collect()
    })
}

/// The rows of `types` that every space store committed in the last
/// `window` seconds. The fold runs in the daemon, so the walk is bounded
/// twice: a store nobody wrote inside the window costs a file time check,
/// and any other store answers one read by type and time.
fn space_rows(types: &[String], now: i64, window: i64) -> Vec<crate::event_store::EventRow> {
    let mut out = Vec::new();
    let Some(spaces) = spaces_dir() else {
        return out;
    };
    let Ok(entries) = std::fs::read_dir(&spaces) else {
        return out;
    };
    let query = crate::event_store::EventQuery {
        types: types.to_vec(),
        since_ms: Some((now - window) * 1_000),
        ..Default::default()
    };
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    dirs.sort();
    for space in dirs {
        let journal = space.join("events.jsonl");
        if !written_within(&crate::event_store::store_path(&journal), now, window) {
            continue;
        }
        match crate::event_store::query_events(&journal, &query) {
            Ok(rows) => out.extend(rows),
            Err(e) => eprintln!("notice fold: {} not read: {e}", journal.display()),
        }
    }
    out
}

/// True when the store exists and took a write in the last `window` seconds.
/// A commit lands in the `-wal` file first, so both file times count.
fn written_within(store: &Path, now: i64, window: i64) -> bool {
    let mut wal = store.as_os_str().to_owned();
    wal.push("-wal");
    store.is_file()
        && [store, Path::new(&wal)]
            .into_iter()
            .any(|file| file_age_secs(file, now).is_some_and(|age| age <= window))
}

/// The trailing 7 days of foldable rows from every space store
/// (advance_failed ran 2,705 times in a NON-default space, so the scan is
/// never one store).
pub(crate) fn scan_rows(now: i64) -> Vec<FoldRow> {
    let week = 7 * NOTICE_OPEN_SECS;
    space_rows(failure_types(), now, week)
        .iter()
        .filter_map(|row| fold_row(row, now, week))
        .collect()
}

/// The fields a failure row names its cause and its node with.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct FailureData {
    error: Value,
    reason: Value,
    stage: Value,
    node: Value,
    node_id: Value,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct FailureLine {
    data: FailureData,
}

/// The first of `fields` that holds text.
fn first_text(fields: [&Value; 3]) -> Option<String> {
    fields
        .into_iter()
        .filter_map(Value::as_str)
        .find(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// One stored row as a fold row, when it is foldable and inside the window.
/// A type that carries no `error` says what failed in `reason` or `stage`;
/// without that, every cause of the type would fold into one key.
fn fold_row(row: &crate::event_store::EventRow, now: i64, week: i64) -> Option<FoldRow> {
    let ts = row.ts_ms.div_euclid(1_000);
    if now < ts || now - ts >= week || !foldable(&row.r#type) {
        return None;
    }
    let data = serde_json::from_str::<FailureLine>(&row.line)
        .unwrap_or_default()
        .data;
    Some(FoldRow {
        ts,
        etype: row.r#type.clone(),
        error: first_text([&data.error, &data.reason, &data.stage]).unwrap_or_default(),
        node: first_text([&data.node, &data.node_id, &Value::Null]),
    })
}

fn parse_iso(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|value| value.timestamp())
}

/// The part of a `context_snapshot` row the banner leg reads.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Snapshot {
    session_id: String,
    source_manifest: Vec<Banner>,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Banner {
    source_id: String,
    bytes: Option<u64>,
    content_hash: Option<String>,
}

#[derive(serde::Deserialize)]
struct SnapshotLine {
    data: Snapshot,
}

/// The banner leg (AC17): warning producers whose ONE content_hash reached
/// 3 distinct session_ids inside 24h fold as `banner` rows keyed
/// `banner_repeated:<producer id>`. The snapshot manifest is the source:
/// `data.source_manifest[]` carries source_id + content_hash per producer.
/// A producer that printed nothing hashes the same everywhere, so 0 bytes is
/// silence and never a repeated banner.
pub(crate) fn scan_banners(
    now: i64,
    warning_ids: &std::collections::HashSet<String>,
) -> Vec<FoldRow> {
    let mut out: Vec<FoldRow> = Vec::new();
    if warning_ids.is_empty() {
        return out;
    }
    // (producer id, content_hash) -> distinct sessions in 24h.
    let mut seen: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for row in space_rows(&["context_snapshot".to_string()], now, NOTICE_OPEN_SECS) {
        let Ok(line) = serde_json::from_str::<SnapshotLine>(&row.line) else {
            continue;
        };
        for banner in line.data.source_manifest {
            let printed = banner.bytes.is_some_and(|bytes| bytes > 0);
            let Some(hash) = banner.content_hash.filter(|_| printed) else {
                continue;
            };
            if warning_ids.contains(&banner.source_id) {
                seen.entry((banner.source_id, hash))
                    .or_default()
                    .push(line.data.session_id.clone());
            }
        }
    }
    for ((id, _hash), sids) in seen {
        let distinct: std::collections::HashSet<&String> = sids.iter().collect();
        // One row per distinct session: fold_pass counts rows, so the
        // group's real occurrence count is what crosses the 3-row bar.
        for _ in 0..distinct.len() {
            out.push(FoldRow {
                ts: now,
                etype: "banner".to_string(),
                error: id.clone(),
                node: None,
            });
        }
    }
    out
}

/// The warning producers: ids carrying `"warning": true` in the installed
/// plugin's context-hooks.json. A missing declaration reads as none.
pub(crate) fn warning_producer_ids() -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let Some(root) = plugin_root() else {
        return out;
    };
    let Ok(raw) = std::fs::read_to_string(root.join("hooks").join("context-hooks.json")) else {
        return out;
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    let Some(groups) = v.get("groups").and_then(Value::as_object) else {
        return out;
    };
    for group in groups.values() {
        for producer in group
            .get("producers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if producer.get("warning").and_then(Value::as_bool) == Some(true) {
                if let Some(id) = producer.get("id").and_then(Value::as_str) {
                    out.insert(id.to_string());
                }
            }
        }
    }
    out
}

/// The installed plugin root: the env the harness sets, else the install
/// stamp. A missing root reads as no declaration.
fn plugin_root() -> Option<std::path::PathBuf> {
    if let Ok(root) = std::env::var("CLAUDE_PLUGIN_ROOT") {
        if !root.trim().is_empty() {
            return Some(std::path::PathBuf::from(root));
        }
    }
    let stamp = state_root().ok()?.join("install").join("plugin-root");
    let raw = std::fs::read_to_string(stamp).ok()?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(trimmed))
    }
}

fn fold_state_path() -> Result<std::path::PathBuf, String> {
    Ok(notice_route_dir()?.join("fold.json"))
}

fn load_fold_state() -> FoldState {
    let Ok(path) = fold_state_path() else {
        return FoldState::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_fold_state(state: &FoldState) {
    let Ok(path) = fold_state_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if serde_json::to_string(state)
        .map(|body| std::fs::write(&tmp, body))
        .is_ok()
    {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// The tag a filed node carries, and the fold ledger's key: the first 8
/// hex of the sha256 over the failure key. A free marker: the filing door
/// refuses a `:` tag whose facet it does not know.
pub(crate) fn failure_tag(key: &str) -> String {
    let digest = sha2::Sha256::digest(key.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("failure-key-{}", &hex[..8])
}

/// Append one encounter as the system component: the daemon holds no
/// session identity, so the voter key names the component instead. One
/// locked write, the creation vote's same shape and same-voter refusal.
fn record_system_encounter(node: &str, evidence: &str) -> bool {
    let graph = crate::backlog::settings::graph_path();
    let run = || -> Result<(), String> {
        let base_version = crate::graph_store::base_version(&graph).map_err(|e| e.to_string())?;
        let mut entries = crate::graph_store::read_rows(&graph).map_err(|e| e.to_string())?;
        let Some(row) = entries
            .iter_mut()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(node))
        else {
            return Err(format!("no node resolves to '{node}'"));
        };
        let key = "system:notice-router";
        let Some(obj) = row.as_object_mut() else {
            return Err(format!("node {node} is not an object"));
        };
        let existing = obj
            .get("encounters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if existing
            .iter()
            .any(|p| p.get("voter_key").and_then(Value::as_str) == Some(key))
        {
            return Err(format!(
                "voter {key} already recorded an encounter on {node}"
            ));
        }
        let mut record = serde_json::Map::new();
        record.insert(
            "created_at".into(),
            Value::String(crate::graph_store::now_isoformat()),
        );
        record.insert("evidence".into(), Value::String(evidence.to_string()));
        record.insert("voter_key".into(), Value::String(key.into()));
        record.insert("voter_kind".into(), Value::String("agent".into()));
        record.insert("harness".into(), Value::String("daemon".into()));
        let encounters = obj
            .entry("encounters".to_string())
            .or_insert_with(|| Value::Array(vec![]));
        if !encounters.is_array() {
            *encounters = Value::Array(vec![]);
        }
        encounters
            .as_array_mut()
            .expect("just made an array")
            .push(Value::Object(record));
        crate::graph_store::locked_mutate(
            &graph,
            crate::graph_store::MutateInput {
                entries,
                canonical_path: None,
                base_version,
                plan_rungs: None,
            },
            crate::graph_store::DEFAULT_LOCK_TIMEOUT,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    };
    run().is_ok()
}

/// Run the fold's actions through the backlog doors. Each action mails its
/// owner one `fno/notice-router` mail naming the node. Best-effort: a
/// failed door costs the tick row a detail line, never the pass.
fn execute_fold(
    actions: Vec<FoldAction>,
    state: &mut FoldState,
    w: &crate::owner_ladder::World,
    now: i64,
    detail: &mut Vec<String>,
) -> u64 {
    let mut acted = 0u64;
    // One graph read per pass, and the daemon's shared copy of it: a fresh
    // parse per filing would hold a second whole graph in the daemon.
    let mut graph_rows: Option<Result<Arc<Vec<Value>>, crate::backlog::api::ApiError>> = None;
    for action in actions {
        match action {
            FoldAction::FileNode { key, first_ts, last_ts, count, hint } => {
                let tag = failure_tag(&key);
                let rows = graph_rows.get_or_insert_with(|| {
                    crate::gc_sweep::graph_snapshot::working_rows(
                        &crate::backlog::settings::graph_path(),
                    )
                });
                let known = match rows {
                    Ok(rows) => node_tagged(rows.as_slice(), &tag),
                    Err(e) => {
                        detail.push(format!("fold: {tag} not filed, graph unread: {}", e.0));
                        continue;
                    }
                };
                if let Some(node) = known {
                    state.filed(&key, &node, now);
                    save_fold_state(state);
                    continue;
                }
                let title = format!("Repeated failure: {}", key.split(':').next().unwrap_or("event"));
                let details = format!(
                    "Folded by notice_route: {count} rows of {key} in 24h (first {first_ts}, last {last_ts}). Tag {tag}."
                );
                let mut cmd = crate::loop_dispatch::fno_cmd("fno");
                cmd.args([
                    "backlog", "idea", &title, "--type", "bug", "--difficulty", "low",
                    "--tag", &tag, "--source-kind", "from_observation",
                    "--origin-evidence", key.split(':').next().unwrap_or("event"),
                    // A daemon cannot answer the fold-or-separate choice
                    // prompt: --separate always mints its own node.
                    "--separate",
                    "-J", "--details", &details,
                ]).args(crate::backlog::create_cli::machine_filing_args(&details));
                let new_node = crate::bounded_cmd::output_with_timeout_result(cmd, 30)
                    .ok()
                    .filter(|o| {
                        if !o.status.success() {
                            eprintln!("notice filing refused: {}", String::from_utf8_lossy(&o.stderr));
                        }
                        o.status.success()
                    })
                    .and_then(|o| receipt_id(&String::from_utf8_lossy(&o.stdout)));
                // A refused filing leaves no key state, so the next pass tries
                // again, and it is never counted as an action.
                let Some(node) = new_node else {
                    detail.push(format!("fold: filing refused for {tag}"));
                    continue;
                };
                // Saved at once: a daemon that stops mid-pass keeps the filing.
                state.filed(&key, &node, now);
                save_fold_state(state);
                // The failing node's own owner reads it first, when the row
                // named one.
                let addressee = hint.as_deref().unwrap_or(&node);
                if mail_node_owner(Urgency::Inform, w, Some(addressee), &format!("Repeated failure filed as {node}: {count} rows of {key} in 24h. The node carries tag {tag}."), now) {
                    acted += 1;
                } else {
                    detail.push(format!("fold: undelivered mail for {tag}"));
                }
                acted += 1;
            }
            FoldAction::Encounter { key, node, count } => {
                let evidence = format!("notice_route fold: {count} more rows of the key in 24h");
                // The daemon holds no session identity, so the encounter
                // command's identity gate would refuse (or misattribute the
                // vote to a launcher session): append as the system
                // component through the locked write instead.
                if record_system_encounter(&node, &evidence) {
                    state.keys.get_mut(&key).map(|e| e.last_encounter_ts = now);
                    if mail_node_owner(Urgency::Act, w, Some(&node), &format!("The repeated failure keeps recurring: {count} rows in 24h (node {node})."), now) {
                        acted += 1;
                    }
                } else {
                    detail.push(format!("fold: encounter failed for {node}"));
                }
            }
            FoldAction::Reopen { key, node, count } => {
                let mut cmd = crate::loop_dispatch::fno_cmd("fno");
                cmd.args(["backlog", "update", &node, "--status", "triage"]);
                let ok = crate::bounded_cmd::output_with_timeout_result(cmd, 30)
                    .map(|o| o.status.success())
                    .unwrap_or(false);
                if ok {
                    let entry = state.keys.get_mut(&key);
                    if let Some(e) = entry {
                        e.completed_at = None;
                    }
                    if mail_node_owner(Urgency::Act, w, Some(&node), &format!("A done node recurred: {count} rows of its failure key in 24h; reopened to triage ({node})."), now) {
                        acted += 1;
                    }
                } else {
                    detail.push(format!("fold: reopen failed for {node}"));
                }
            }
            FoldAction::Question { key, node } => {
                if mail_node_owner(Urgency::Act, w, Some(&node), &format!("The failure rate doubled or the node is aging unclaimed: key {key}, node {node}. What should change?"), now) {
                    state.keys.get_mut(&key).map(|e| e.last_question_ts = now);
                    acted += 1;
                }
            }
        }
    }
    acted
}

/// The node id in a `fno backlog idea -J` receipt: the first `"id"` string.
fn receipt_id(stdout: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(stdout).ok()?;
    find_first_id(&v)
}

fn find_first_id(v: &Value) -> Option<String> {
    if let Some(id) = v.get("id").and_then(Value::as_str) {
        if !id.trim().is_empty() {
            return Some(id.to_string());
        }
    }
    for child in v.as_object().map(|m| m.values()).into_iter().flatten() {
        if let Some(found) = find_first_id(child) {
            return Some(found);
        }
    }
    None
}

/// One `fno/notice-router` mail to a node's owner through the ladder.
fn mail_node_owner(
    urgency: Urgency,
    w: &crate::owner_ladder::World,
    node: Option<&str>,
    text: &str,
    now: i64,
) -> bool {
    let owner = crate::owner_ladder::resolve(
        &crate::owner_ladder::Ask {
            node,
            from_session: None,
            start: crate::owner_ladder::Rung::NodeLead,
        },
        w,
    );
    let Some(sid) = owner.session.as_deref().filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let mut runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
    let (sent, lane) = crate::lead_mail::notify_session(
        urgency,
        sid,
        crate::system_sender::system_name("notice-router").as_str(),
        text,
        &mut runner,
    );
    // The same durable rule as the reconcile mail leg: a queued copy
    // lands at the worker's next turn, so it records and reads delivered.
    let reached = crate::burn_watch::wake_reached(sent, lane);
    if reached {
        let fingerprint = {
            let digest =
                sha2::Sha256::digest(format!("fold:{}:{text}", node.unwrap_or("none")).as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            hex
        };
        record_sent(&fingerprint, owner.scope.as_deref().unwrap_or(""), now);
    }
    reached
}

/// Pull each key's filed node's live status back into the state before the
/// pass decides: a node closed (or reopened) by another actor must flip
/// the key to the Reopen (or Encounter) branch the graph implies, never
/// the stale one the fold ledger cached. Best-effort: an unreadable store
/// leaves the cached state standing.
fn refresh_completion(state: &mut FoldState, now: i64) {
    let graph = crate::backlog::settings::graph_path();
    let Ok(rows) = crate::graph_store::read_rows(&graph) else {
        return;
    };
    refresh_from_rows(state, &rows, now);
}

/// The pure half of `refresh_completion`, so the tests can play the
/// graph. Each key follows its filed node through supersession, then
/// reads that live row's status: done completes the key, anything else
/// leaves it open.
fn refresh_from_rows(state: &mut FoldState, rows: &[Value], now: i64) {
    let by_id: std::collections::HashMap<&str, &Value> = rows
        .iter()
        .filter_map(|r| RowFacts::id_of(r).map(|id| (id, r)))
        .collect();
    for ks in state.keys.values_mut() {
        let Some(cached) = ks.node.clone() else {
            continue;
        };
        let Some(origin) = by_id.get(cached.as_str()).copied() else {
            continue;
        };
        let Ok((row, live)) = crate::graph_store::supersession_head(origin, &cached, &by_id) else {
            continue;
        };
        if live != cached {
            ks.node = Some(live);
            ks.retargeted = true;
            ks.completed_at = None;
        }
        let facts = RowFacts::of(row);
        if facts.and_then(|f| f.status().as_str()) == Some("done") {
            if ks.completed_at.is_none() {
                ks.completed_at = facts
                    .and_then(|f| f.completed_at().as_str())
                    .and_then(parse_iso)
                    .or(Some(now));
            }
        } else {
            ks.completed_at = None;
        }
    }
}

/// The hourly fold: scan, decide, execute, persist. Returns (acted, skip).
pub(crate) fn fold_tick(w: &crate::owner_ladder::World) -> (u64, Option<String>) {
    let now = now_epoch();
    let mut state = load_fold_state();
    refresh_completion(&mut state, now);
    let mut rows = scan_rows(now);
    let warnings = warning_producer_ids();
    rows.extend(scan_banners(now, &warnings));
    let actions = fold_pass(&rows, &mut state, now);
    if actions.is_empty() {
        // The refresh retargeted and dated keys above: keep that, or a done
        // head with no date is dated again each hour and its week never ends.
        save_fold_state(&state);
        return (0, Some("no_fold_actions".to_string()));
    }
    let mut detail: Vec<String> = Vec::new();
    let acted = execute_fold(actions, &mut state, w, now, &mut detail);
    save_fold_state(&state);
    if detail.is_empty() {
        (acted, None)
    } else {
        (acted, Some(detail.join("; ").chars().take(160).collect()))
    }
}

#[cfg(test)]
#[path = "notice_route_tests.rs"]
mod tests;
