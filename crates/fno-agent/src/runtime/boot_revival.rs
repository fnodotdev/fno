//! Bring the fleet back after a reboot.
//!
//! On the first daemon start of a boot, every registry worker that was live
//! at the boot comes back without a retire-arm tap. A claude row answers the
//! `claude agents --json --all` listing: it names the job stopped or failed,
//! and `claude respawn <job id>` restarts it. A keeper-lane row of a harness
//! whose `[harness.<h>.keeper]` carries `resume_session_id` (agy,
//! cursor-agent) never rides that listing - it never lists their jobs - and
//! comes back through its own keeper revival on the contract's resume form.
//! A worker whose node is done or superseded stays stopped.
//! A worker an `fno agent session stop` or `claude stop` stopped on purpose (an
//! Exited row still carrying its stop record) stays stopped on any node.
//! Leads go first. A revival re-seats a row that already held a seat, so it
//! never asks the spawn gate. One receipt row per worker lands in
//! `<agents home>/boot-revival.json`; that file's boot stamp makes the pass
//! run once per boot, and its `done` marker tells the daemon's retire arm
//! whether the pass has finished - the arm holds its vacates and row reaps
//! until it has, so a power loss cannot end a lead before the revival that
//! would have re-seated it.
//!
//! The receipt is not the whole delivery: after the pass, a failed row
//! reaches its spawned_by lead as durable mail (reason, re-spawn line,
//! stale claim), and a revived worker reaches its own row with its open PR
//! and that PR's CI verdict, so nobody wakes idle.

use crate::backlog::row_facts::RowFacts;
use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::harness::Harness;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::claude_roster::ClaudeAgentsSnapshot;
use crate::paths::AgentsHome;
use crate::state::RegistryEntry;

const RECEIPT_FILE: &str = "boot-revival.json";

/// The batch's in-process in-flight guard: a second `start` while the batch
/// thread is alive returns instead of re-planning under it (the listing
/// would still read the pre-respawn world and double-respawn).
static BATCH_RUNNING: AtomicBool = AtomicBool::new(false);

/// The in-flight guard's read, for tests that must await the pass thread
/// before writing a receipt of their own: the thread's final stamp lands
/// after the caller's, and a test that overwrites mid-flight races it.
#[cfg(test)]
pub(crate) fn batch_running_for_tests() -> bool {
    BATCH_RUNNING.load(Ordering::SeqCst)
}

/// The hold's bound in seconds past boot: revival protection is not a veto.
/// A listing that never reads (a broken harness CLI) must not hold the
/// retire arm forever, so 30 minutes past boot the sweeps resume and the
/// failure stays in the events.
const REVIVAL_HOLD_CEILING_SECS: u64 = 30 * 60;

/// Why the retire arm holds its vacates and row reaps: `Some` while this
/// boot's revival pass has not finished and the boot is recent enough for
/// the hold to bind, `None` when the pass is done, or when the host cannot
/// even name its boot (a gate nobody can evaluate is no gate).
pub(crate) fn hold_reason(home: &AgentsHome) -> Option<String> {
    let Some(boot) = boot_time() else {
        return None;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX);
    hold_reason_at(home, boot, now)
}

/// The pure hold read, boot and now injected: a test pins both so the
/// hold legs run no matter how long the runner host has been up.
pub(crate) fn hold_reason_at(home: &AgentsHome, boot_epoch_s: u64, now_s: u64) -> Option<String> {
    if boot_age_past_ceiling_at(boot_epoch_s, now_s) {
        return None;
    }
    let receipt = home.root().join(RECEIPT_FILE);
    let parsed = std::fs::read_to_string(&receipt)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    match parsed {
        None => Some("no receipt for this boot yet".to_string()),
        Some(v) => {
            let matches_boot = ran_this_boot(v.get("boot").and_then(Value::as_u64), boot_epoch_s);
            let done = v.get("done").and_then(Value::as_bool).unwrap_or(false);
            match (matches_boot, done) {
                (true, true) => None,
                (true, false) => Some("this boot's revival pass has not finished".to_string()),
                (false, _) => Some("the receipt is from an earlier boot".to_string()),
            }
        }
    }
}

/// The pure ceiling read, boot and now injected so the test pins a young
/// and an old boot without depending on the runner's own uptime.
fn boot_age_past_ceiling_at(boot_epoch_s: u64, now_s: u64) -> bool {
    now_s.saturating_sub(boot_epoch_s) > REVIVAL_HOLD_CEILING_SECS
}

/// The sender stamp the pass's mail carries, so a drain attributes the rows
/// to the boot pass the way `lead_mail::SETTLE_SENDER` does for the settle
/// arm.
pub(crate) const SENDER: &str = "fno/boot-revival";

/// macOS moves `kern.boottime` when the wall clock is stepped, so two reads
/// in one boot can differ by a few seconds.
pub(crate) const BOOT_DRIFT_S: u64 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReceiptRow {
    pub(crate) name: String,
    /// "revived", "skipped" or "failed".
    pub(crate) outcome: String,
    pub(crate) reason: String,
}

impl ReceiptRow {
    pub(crate) fn new(name: &str, outcome: &'static str, reason: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            outcome: outcome.to_string(),
            reason: reason.into(),
        }
    }
}

/// The worker-revive concurrency bound. The 2026-10-29 boot measured twelve
/// parallel respawns racing one supervisor birth and losing (exit 16); the
/// batch runs this many at a time behind one upfront birth.
pub(crate) const REVIVE_CONCURRENCY: usize = 3;

/// Plan the pass, stamp the receipt, and revive off the caller's thread.
/// Planning reads the registry before the startup sweep rewrites a single
/// status, so a row still reads the way it did when the machine went down.
/// A receipt from this boot that reads unfinished (a daemon that died
/// mid-batch) re-runs the batch: the listing re-reads live truth, so a row
/// the earlier pass already revived lists working and is skipped, making a
/// re-run complete the pass instead of double-respawning it.
pub(crate) fn start(home: &AgentsHome) {
    let Some(boot) = boot_time() else {
        return;
    };
    let receipt = home.root().join(RECEIPT_FILE);
    if receipt_done_for_boot(&receipt, boot) {
        return;
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    let listing = crate::claude_roster::read_all_agents_union_fresh();
    // An unread listing reads every claude job as unlisted. The claude rows
    // wait as named skip rows; keeper rows need no listing and revive
    // regardless. Stamping done then would skip the claude fleet for good,
    // so the receipt stays unfinished and the retire arm's interval kick
    // retries until a listing reads, bounded by the hold ceiling.
    let listing_readable = listing.is_known();
    if !listing_readable {
        eprintln!(
            "boot revival: claude agents --json --all unread ({}); claude rows wait for the retire arm's interval kick",
            listing.warning_text()
        );
    } else if !listing.warning_text().is_empty() {
        eprintln!("boot revival: {}", listing.warning_text());
    }
    if BATCH_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (closed, merged) = closed_and_merged_nodes();
    let (leads, workers, keepers, mut rows) =
        plan(&registry.entries, &listing, &closed, &merged, boot);
    // Stamp before the batch. The in-process guard holds the same-daemon
    // case; a re-run after death is safe because the listing re-reads live
    // truth, and the tap is the fallback for a row the pass never reached.
    write_receipt(&receipt, boot, &rows, false);
    let pass_home = home.clone();
    std::thread::spawn(move || {
        rows.extend(revive_batch(
            &pass_home,
            &leads,
            &workers,
            &keepers,
            |plan| crate::claude_supervisor::guard_birth_for_plan(&plan.env),
            revive_unattended,
            |home, name| {
                crate::reentry::resolve_reentry(
                    &home.registry_json(),
                    name,
                    crate::reentry::ReentryTransition::Resume,
                    None,
                    None,
                    Some(home),
                )
            },
        ));
        let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Re-seat before the gate opens: the first post-revival sweep
            // must read the world after the role re-seat, not before it.
            reseat_vacated_roles(&pass_home, &revived_names(&rows));
            write_receipt(&receipt, boot, &rows, listing_readable);
            notify(&pass_home, &rows);
        }));
        // The guard releases on every path: a panicked batch leaves the
        // receipt unfinished on purpose, so a later kick re-runs it.
        BATCH_RUNNING.store(false, Ordering::SeqCst);
        if passed.is_err() {
            eprintln!("boot revival: the batch panicked; the receipt stays unfinished");
        }
    });
}

/// The revived rows' names, the re-seat's join-key input.
fn revived_names(rows: &[ReceiptRow]) -> Vec<String> {
    rows.iter()
        .filter(|r| r.outcome == "revived")
        .map(|r| r.name.clone())
        .collect()
}

/// Whether the receipt names this boot AND reads finished: the one shape
/// that lets `start` return without work and the retire arm run its sweeps.
/// An older receipt predates the `done` field and reads unfinished.
fn receipt_done_for_boot(receipt: &Path, boot: u64) -> bool {
    std::fs::read_to_string(receipt)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .map(|v| {
            ran_this_boot(v.get("boot").and_then(Value::as_u64), boot)
                && v.get("done").and_then(Value::as_bool).unwrap_or(false)
        })
        .unwrap_or(false)
}

/// Re-seat the roles of revived holders: for each revived row whose session
/// a `.md.vacated` lead manifest names, restore the manifest and re-stamp
/// the row, refusing over a live rival or a manifest a successor armed
/// meanwhile. A reboot vacate keeps the manifest aside precisely so this can
/// run; without it a revived lead would come back roleless. Best effort: a
/// refusal prints and the revive outcome stands.
fn reseat_vacated_roles(home: &AgentsHome, revived: &[String]) {
    if revived.is_empty() {
        return;
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    for name in revived {
        if let Err(reason) = reseat_one_name(home, &registry.entries, name, "daemon") {
            eprintln!("boot revival: {reason}");
        }
    }
}

/// The manual resume's share of the re-seat: a revival by session id must
/// come back holding the seat its vacate set aside, not wait for the next
/// boot or a fresh grant. Best effort like the boot pass: a refusal prints
/// on the resume's stderr and the resume stands.
pub(crate) fn reseat_resumed_row(home: &AgentsHome, row_name: &str) {
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    if let Err(reason) = reseat_one_name(home, &registry.entries, row_name, "agents") {
        eprintln!("fno agent session resume: {reason}");
    }
}

/// The register door's share: a lead re-seated by hand registers under its
/// old session id, and `register` reads only live manifests, so the vacated
/// one is restored here. Best effort like the other doors.
pub(crate) fn reseat_registered_row(home: &AgentsHome, row_name: &str) {
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    if let Err(reason) = reseat_one_name(home, &registry.entries, row_name, "agents") {
        eprintln!("fno agent registry register: {reason}");
    }
}

/// One row's re-seat scan: every `.md.vacated` lead manifest in the row's
/// space whose `harness_session_id` names the row's session gets restored
/// onto the row, with one `agent_team_reseated` event per restore stamped
/// `source` (the boot pass and the resume door stay distinguishable in the
/// journal). A row with no session, no leads dir, or no matching manifest
/// answers `Ok` - the common no-op for a worker resume.
fn reseat_one_name(
    home: &AgentsHome,
    entries: &[RegistryEntry],
    name: &str,
    source: &str,
) -> Result<(), String> {
    let Some(row) = entries.iter().find(|e| e.name == name) else {
        return Ok(());
    };
    let Some(sid) = row.harness_session_id.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let leads = crate::paths::space_dir(std::path::Path::new(&row.cwd)).join("leads");
    let Ok(read) = std::fs::read_dir(&leads) else {
        return Ok(());
    };
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), source);
    let mut first: Option<String> = None;
    let mut vacated: Vec<std::path::PathBuf> = read.flatten().map(|e| e.path()).collect();
    vacated.sort();
    for path in vacated {
        let is_vacated = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".md.vacated"));
        if !is_vacated {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if crate::claude_adopt::manifest_field(&content, "harness_session_id").as_deref()
            != Some(sid)
        {
            continue;
        }
        let Some(scope) = crate::claude_adopt::manifest_field(&content, "role_scope")
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let Some(level) = crate::claude_adopt::manifest_field(&content, "role_level")
            .and_then(|l| l.parse::<u32>().ok())
        else {
            continue;
        };
        let grantor = crate::claude_adopt::manifest_field(&content, "role_grantor")
            .filter(|g| !g.trim().is_empty())
            .unwrap_or_else(|| "spawn".to_string());
        match reseat_one(
            &home.registry_json(),
            &row.name,
            &scope,
            level,
            &grantor,
            &path,
        ) {
            Ok(()) => {
                let _ = emitter.emit(
                    "agent_team_reseated",
                    &serde_json::json!({
                        "scope": scope, "level": level, "holder_session": sid,
                        "grantor": grantor, "row": row.name,
                    }),
                );
            }
            Err(reason) => {
                // One refused manifest never stops the scan: the boot loop
                // printed and kept going, so the first refusal is held and
                // the remaining manifests still get their pass.
                if first.is_none() {
                    first = Some(format!(
                        "re-seat for {} over {scope} refused ({reason})",
                        row.name
                    ));
                }
            }
        }
    }
    match first {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// One re-seat: re-stamp the row under the live-rival check (registry
/// first, the vacate's own order), then restore the manifest under the
/// destination's flock. A destination that already exists refuses - a
/// successor armed while this holder was down keeps the seat - and the
/// vacated file stays standing for a later pass.
fn reseat_one(
    registry_path: &Path,
    row_name: &str,
    scope: &str,
    level: u32,
    grantor: &str,
    vacated_path: &Path,
) -> Result<(), String> {
    let key = crate::lead_state::territory_key(scope);
    let refused = crate::state::update_registry(registry_path, |doc| {
        let rival = doc.entries.iter().any(|r| {
            r.name != row_name
                && !crate::lead_state::is_terminal(r)
                && r.role_scope
                    .as_deref()
                    .is_some_and(|s| crate::lead_state::territory_key(s) == key)
        });
        if rival {
            return None;
        }
        let row = doc.entries.iter_mut().find(|r| r.name == row_name)?;
        row.role_scope = Some(scope.to_string());
        row.role_level = Some(level);
        row.role_grantor = Some(grantor.to_string());
        Some(())
    })
    .map_err(|e| format!("registry write refused: {e}"))?;
    if refused.is_none() {
        return Err(format!(
            "a live rival holds {scope:?}; the territory stays theirs"
        ));
    }
    let Some(file_name) = vacated_path.file_name().and_then(|n| n.to_str()) else {
        return Err(format!(
            "cannot restore {}: no file name",
            vacated_path.display()
        ));
    };
    let live_path = vacated_path.with_file_name(file_name.trim_end_matches(".vacated"));
    let lock_path = live_path.with_extension("md.lock");
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {parent:?}: {e}"))?;
    }
    let lock = crate::chokepoint::take(&crate::chokepoint::TEAM_REAP, &lock_path)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        if live_path.exists() {
            return Err(format!(
                "{} exists; a successor armed while this holder was down",
                live_path.display()
            ));
        }
        std::fs::rename(vacated_path, &live_path)
            .map_err(|e| format!("cannot restore {}: {e}", live_path.display()))
    })();
    drop(lock);
    result
}

/// The config-dir overlay a plan's guard addresses, the dedupe key for the
/// upfront birth: two plans in one config dir share one supervisor.
fn plan_env_key(plan: &crate::reentry::ReentryPlan) -> String {
    plan.env
        .get("CLAUDE_CONFIG_DIR")
        .cloned()
        .unwrap_or_default()
}

/// The pass body: one supervisor birth per distinct plan env before any
/// respawn, leads sequentially, then the workers through bounded chunks,
/// then one sequential retry over every failed row. `resolve_fn`, `guard_fn`
/// and `revive_fn` are injected so tests observe the ordering without
/// spawning claude. Keeper rows chunk through the same bound without the
/// claude resolve: that resolve exists to feed the supervisor birth guard,
/// and a keeper launch takes no claude birth.
fn revive_batch<F, G, R>(
    home: &AgentsHome,
    leads: &[String],
    workers: &[String],
    keepers: &[String],
    guard_fn: G,
    revive_fn: F,
    resolve_fn: R,
) -> Vec<ReceiptRow>
where
    G: Fn(&crate::reentry::ReentryPlan) -> crate::claude_supervisor::BirthVerdict,
    F: Fn(&AgentsHome, &str) -> ReceiptRow + Sync,
    R: Fn(&AgentsHome, &str) -> Result<crate::reentry::ReentryPlan, String>,
{
    let mut rows: Vec<ReceiptRow> = Vec::new();
    // Resolve each worker once for the upfront birth: the guard is
    // idempotent, so one call per distinct config dir turns twelve racing
    // births into one. The batch threads re-resolve inside revive(); the
    // plans here feed the guard only.
    let (planned, resolve_failed) = resolve_via(home, workers, &resolve_fn);
    let mut seen = HashSet::new();
    for (_, plan) in &planned {
        if seen.insert(plan_env_key(plan)) {
            if let crate::claude_supervisor::BirthVerdict::Refuse(reason) = guard_fn(plan) {
                // One line, then every claude row fails with the cure: reviving
                // any of them lazily births the refused supervisor anyway.
                // Keeper rows launch no claude process, so they keep going.
                eprintln!("fno: boot revival stopped: {reason}");
                for name in planned.iter().map(|(n, _)| n).chain(leads.iter()) {
                    rows.push(ReceiptRow::new(
                        name,
                        "failed",
                        "claude supervisor birth refused",
                    ));
                }
                for chunk in keepers.chunks(REVIVE_CONCURRENCY) {
                    revive_chunk(home, chunk, &revive_fn, &mut rows);
                }
                rows.extend(resolve_failed);
                return rows;
            }
        }
    }
    for name in leads {
        rows.push(revive_fn(home, name));
    }
    // Chunks iterate the RESOLVED workers only: a worker whose resolution
    // failed already owns its failed row from resolve_failed, and a second
    // attempt through the batch would record the name twice and retry it
    // twice.
    for chunk in planned.chunks(REVIVE_CONCURRENCY) {
        let names: Vec<String> = chunk.iter().map(|(name, _)| name.clone()).collect();
        revive_chunk(home, &names, &revive_fn, &mut rows);
    }
    // Keeper rows skip the resolve phase entirely, for the reason in the
    // doc comment above.
    for chunk in keepers.chunks(REVIVE_CONCURRENCY) {
        revive_chunk(home, chunk, &revive_fn, &mut rows);
    }
    rows.extend(resolve_failed);
    let failed: Vec<String> = rows
        .iter()
        .filter(|r| r.outcome == "failed")
        .map(|r| r.name.clone())
        .collect();
    for name in &failed {
        let retried = revive_fn(home, name);
        if let Some(slot) = rows.iter_mut().find(|r| &r.name == name) {
            *slot = retried;
        }
    }
    rows
}

/// One bounded chunk of revivals on scoped threads. A panicked thread's row
/// still lands, so the receipt keeps one row per name and the retry loop
/// sees it.
fn revive_chunk<F>(home: &AgentsHome, names: &[String], revive_fn: &F, rows: &mut Vec<ReceiptRow>)
where
    F: Fn(&AgentsHome, &str) -> ReceiptRow + Sync,
{
    std::thread::scope(|s| {
        let handles: Vec<_> = names
            .iter()
            .map(|name| {
                let home = home.clone();
                let value = name.clone();
                let handle = s.spawn(move || revive_fn(&home, &value));
                (name.clone(), handle)
            })
            .collect();
        for (name, handle) in handles {
            match handle.join() {
                Ok(row) => rows.push(row),
                // A panicked thread's row still lands, so the receipt
                // keeps one row per worker and the retry loop sees it.
                Err(_) => rows.push(ReceiptRow::new(&name, "failed", "revive thread panicked")),
            }
        }
    });
}

/// resolve_targets over an injected resolver, the tests' seam for plans.
fn resolve_via<R>(
    home: &AgentsHome,
    names: &[String],
    resolve_fn: &R,
) -> (Vec<(String, crate::reentry::ReentryPlan)>, Vec<ReceiptRow>)
where
    R: Fn(&AgentsHome, &str) -> Result<crate::reentry::ReentryPlan, String>,
{
    let mut planned = Vec::new();
    let mut failed = Vec::new();
    for name in names {
        match resolve_fn(home, name) {
            Ok(plan) => planned.push((name.clone(), plan)),
            Err(reason) => failed.push(ReceiptRow::new(name, "failed", reason)),
        }
    }
    (planned, failed)
}

/// Post-pass delivery: a failed row reaches its spawned_by lead with the
/// reason, the exact re-spawn line and the stale claim to release; a revived
/// worker reaches its own row with its open PR and that PR's CI verdict. A
/// send failure prints and never unwinds the pass - the revival already
/// happened, and a mail outage must not read as one.
fn notify(home: &AgentsHome, rows: &[ReceiptRow]) {
    notify_as(home, rows, SENDER, "boot revival");
}

/// The labeled notify: the restart watch pass reuses the same failure mail
/// and worker wake with its own sender and first line, so a drain can tell
/// a boot pass's rows from a daemon-restart pass's.
pub(crate) fn notify_as(home: &AgentsHome, rows: &[ReceiptRow], sender: &str, what: &str) {
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    for row in rows.iter().filter(|r| r.outcome == "failed") {
        let Some(worker) = registry.entries.iter().find(|e| e.name == row.name) else {
            continue;
        };
        if let Err(error) = mail_failure(home, &registry.entries, worker, sender, what, &row.reason)
        {
            eprintln!("{what}: lead mail for {} unsent ({error})", row.name);
        }
    }
    for row in rows.iter().filter(|r| r.outcome == "revived") {
        let Some(worker) = registry.entries.iter().find(|e| e.name == row.name) else {
            continue;
        };
        // A lead's wake rides its own loop; the idle-wake gap is a worker's.
        if worker.role_level.is_some() {
            continue;
        }
        if let Err(error) = mail_wake(worker) {
            eprintln!("{what}: wake mail for {} unsent ({error})", row.name);
        }
    }
}

/// One durable envelope to the lead the worker's spawned_by session names,
/// falling back to the row's scope team. Neither resolves: receipt-only,
/// the mail cannot invent an address.
fn mail_failure(
    home: &AgentsHome,
    entries: &[RegistryEntry],
    worker: &RegistryEntry,
    sender: &str,
    what: &str,
    reason: &str,
) -> Result<(), String> {
    let body = failure_body(home, worker, what, reason);
    match spawned_lead_name(entries, worker) {
        Some(lead) => crate::lead_mail::send_to_name(sender, &lead, &body),
        None => match worker.role_scope.as_deref() {
            Some(scope) => crate::lead_mail::send(sender, scope, &body).map(|_| ()),
            None => Err("no spawner row and no scope on the worker row".to_string()),
        },
    }
}

/// The registry row the worker's current owner session names (the birth
/// edge where no succession reown narrows it). The full session id is the
/// join key (the registry's keying law); a finished row loses to a live
/// one, and the first row wins among equals.
fn spawned_lead_name(entries: &[RegistryEntry], worker: &RegistryEntry) -> Option<String> {
    let sid = worker.current_owner_session()?;
    let mut matches: Vec<&RegistryEntry> = entries
        .iter()
        .filter(|e| e.harness_session_id.as_deref() == Some(sid))
        .collect();
    matches.sort_by_key(|e| !crate::state::is_non_terminal(e.status));
    matches.first().map(|e| e.name.clone())
}

/// The lead's brief: who failed and why, the exact line to bring it back,
/// and the stale claim to release so the board stops counting a ghost
/// driver.
fn failure_body(home: &AgentsHome, worker: &RegistryEntry, what: &str, reason: &str) -> String {
    let node = worker.node.as_deref().unwrap_or("none");
    let mut lines = vec![
        format!("{what} could not bring back {} (node {node}).", worker.name),
        format!("reason: {reason}"),
        format!("re-spawn: {}", respawn_line(home, worker)),
    ];
    if let Some(node) = worker.node.as_deref() {
        lines.push(format!(
            "stale claim to release: fno agent claim release node:{node} --force --reason \"{what} failed this worker\""
        ));
    }
    lines.join("\n")
}

/// The canonical re-entry plan's argv when one resolves; otherwise the
/// row-name resume form the row's own route settings serve. Best effort by
/// design: the lead reruns or repairs it.
fn respawn_line(home: &AgentsHome, worker: &RegistryEntry) -> String {
    if let Ok(plan) = crate::reentry::resolve_reentry(
        &home.registry_json(),
        &worker.name,
        crate::reentry::ReentryTransition::Revive,
        None,
        None,
        None,
    ) {
        return plan.argv.join(" ");
    }
    match worker
        .harness_session_id
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        // The id is the key (law d-e952ed19); the name in the line is
        // display, and `fno agent session resume` resolves it.
        Some(sid) => format!("fno agent session resume {sid}"),
        None => "no session id on the row; see fno-agent reentry-plan".to_string(),
    }
}

/// One line to the revived worker: its node, the open PR on it, that PR's
/// CI verdict, and the watcher to re-arm. A node with no recorded PR still
/// gets a line: a respawned claude job idles until something prompts it, so
/// sending nothing left a pre-PR worker silent until a lead resumed it by hand.
fn mail_wake(worker: &RegistryEntry) -> Result<(), String> {
    let Some(node) = worker.node.as_deref() else {
        return Ok(());
    };
    let pr = open_pr(node).map(|(number, url, merged)| {
        let verdict = if merged {
            "merged".to_string()
        } else {
            ci_verdict(worker, number)
        };
        (url, verdict)
    });
    crate::lead_mail::send_to_name(SENDER, &worker.name, &wake_body(node, pr.as_ref()))
}

/// The wake line's text, split from the sends so a test reads both shapes.
fn wake_body(node: &str, pr: Option<&(String, String)>) -> String {
    match pr {
        Some((url, verdict)) => format!(
            "Revived after the reboot. Node {node}: {url} CI {verdict}. Re-arm your watcher, continue."
        ),
        None => format!(
            "Revived after the reboot. Node {node}: no PR read from the graph. Check `fno backlog get {node}`, then continue the target from current evidence."
        ),
    }
}

/// The node's recorded PR: number, url, and whether the primary ship already
/// merged. A read failure answers None - the wake line does not invent a PR.
fn open_pr(node: &str) -> Option<(u64, String, bool)> {
    let rows = crate::graph_store::read_rows_where(
        &crate::graph_get::default_graph_path(),
        &crate::backlog::RowQuery {
            fields: Some(
                ["id", "pr_number", "pr_url", "merge_status"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: false,
            ..Default::default()
        },
    )
    .ok()?;
    let row = rows.iter().find(|r| RowFacts::id_of(r) == Some(node))?;
    let number = row.get("pr_number").and_then(Value::as_u64)?;
    let url = row.get("pr_url").and_then(Value::as_str)?.to_string();
    let merged = row.get("merge_status").and_then(Value::as_str) == Some("merged");
    Some((number, url, merged))
}

/// The PR's CI verdict through the status door's cache - the same read the
/// merge guard's checks read answers through - or "unread" when the door
/// refuses. The wake line never guesses a verdict it could not read.
fn ci_verdict(worker: &RegistryEntry, pr: u64) -> String {
    let (_code, stdout, _stderr) =
        crate::pr_status::cache::run_door("status-read", &json!({ "cwd": worker.cwd, "pr": pr }));
    serde_json::from_str::<Value>(&stdout)
        .ok()
        .and_then(|v| v.get("verdict").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "unread".to_string())
}

/// The failed rows of THIS boot, for the lead check-in's reading. A receipt
/// from an older boot, or no receipt at all, reads empty: a stale failure is
/// not this boot's news. `None` means the receipt exists but is unreadable -
/// the caller renders that as a failed reading, never a silent zero.
pub(crate) fn failed_rows_this_boot(home: &AgentsHome) -> Option<Vec<ReceiptRow>> {
    let receipt = home.root().join(RECEIPT_FILE);
    let raw = match std::fs::read_to_string(&receipt) {
        Ok(raw) => raw,
        // No pass has run this boot: clean, not failed.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        // Exists but unreadable: unmeasured, never a silent zero.
        return None;
    };
    let boot = boot_time()?;
    if !ran_this_boot(v.get("boot").and_then(Value::as_u64), boot) {
        return Some(Vec::new());
    }
    let Some(rows) = v.get("rows").and_then(Value::as_array) else {
        return Some(Vec::new());
    };
    Some(
        rows.iter()
            .filter_map(|r| {
                let name = r.get("name")?.as_str()?.to_string();
                let reason = r.get("reason")?.as_str()?.to_string();
                (r.get("outcome")?.as_str()? == "failed")
                    .then_some(ReceiptRow::new(&name, "failed", reason))
            })
            .collect(),
    )
}

/// Split the registry into leads, claude workers, keeper-lane rows, and the
/// rows skipped with their reason. A row counts only when it was live at the
/// boot: a live-ish status, or an exit stamped after the boot began. Claude
/// rows answer the `claude agents` listing; keeper rows skip it (it never
/// lists their jobs) and ride their own list, because the batch resolves
/// claude workers only to feed the supervisor birth guard a keeper launch
/// does not take.
pub(crate) fn plan(
    entries: &[RegistryEntry],
    listing: &ClaudeAgentsSnapshot,
    closed_nodes: &HashSet<String>,
    merged_nodes: &HashSet<String>,
    boot: u64,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<ReceiptRow>) {
    let mut leads = Vec::new();
    let mut workers = Vec::new();
    let mut keepers = Vec::new();
    let mut skipped = Vec::new();
    let listing_readable = listing.is_known();
    let contract = crate::harness_capabilities::HarnessContract::packaged();
    for e in entries {
        if e.mux.is_some() {
            continue;
        }
        let exited_after_boot = e
            .exited_at
            .as_deref()
            .and_then(crate::state::rfc3339_like_to_secs)
            .is_some_and(|at| at >= boot);
        if !crate::state::is_non_terminal(e.status) && !exited_after_boot {
            continue;
        }
        // A stop someone ran through `fno agent session stop` or `claude stop`
        // still stands on the row: the worker was put down on purpose, so a
        // daemon restart or a reboot must not bring it back. A resume clears
        // the record, which is the one way back.
        if deliberate_stop(e) && e.stop.as_ref().is_some_and(|s| s.by == "stop-command") {
            skipped.push(ReceiptRow::new(
                &e.name,
                "skipped",
                "stopped on purpose by a stop command; resume it by hand",
            ));
            continue;
        }
        if e.harness_kind() == Harness::Claude {
            // An unread listing reads every claude job as unlisted, so the
            // claude half waits as a named skip row and the retire arm's
            // interval kick retries it; the receipt stamps done only when
            // the listing read, which is what keeps that kick coming.
            if !listing_readable {
                skipped.push(ReceiptRow::new(
                    &e.name,
                    "skipped",
                    format!(
                        "claude agents --json --all unread ({}); the retire arm's interval kick retries",
                        listing.warning_text()
                    ),
                ));
                continue;
            }
        } else {
            // A keeper-lane row: the contract decides. A harness whose
            // keeper carries no same-id revival skips with that named,
            // never silence, and the listing match below is claude's
            // answer, never the keeper row's.
            let carries = contract
                .as_ref()
                .ok()
                .map(|c| crate::resume_route::keeper_carries_revival(c, e.harness_name()))
                .unwrap_or(false);
            if !carries {
                skipped.push(ReceiptRow::new(
                    &e.name,
                    "skipped",
                    format!(
                        "[harness.{}.keeper] does not carry resume_session_id",
                        e.harness_name()
                    ),
                ));
                continue;
            }
            if e.harness_session_id
                .as_deref()
                .filter(|s| s.len() >= 8)
                .is_none()
            {
                skipped.push(ReceiptRow::new(
                    &e.name,
                    "skipped",
                    "no session id recorded",
                ));
                continue;
            }
            if let Some(node) = e.node.as_deref().filter(|n| closed_nodes.contains(*n)) {
                skipped.push(ReceiptRow::new(
                    &e.name,
                    "skipped",
                    format!("node {node} is done or superseded"),
                ));
                continue;
            }
            if e.role_level.is_some() {
                leads.push(e.name.clone());
            } else if let Some(node) = e
                .node
                .as_deref()
                .filter(|n| merged_nodes.contains(*n))
                .filter(|_| deliberate_stop(e))
            {
                skipped.push(ReceiptRow::new(
                    &e.name,
                    "skipped",
                    format!("node {node}'s PR merged; worker stopped on purpose; never revived"),
                ));
            } else {
                keepers.push(e.name.clone());
            }
            continue;
        }
        let Some(sid) = e.harness_session_id.as_deref().filter(|s| s.len() >= 8) else {
            skipped.push(ReceiptRow::new(
                &e.name,
                "skipped",
                "no session id recorded",
            ));
            continue;
        };
        if let Some(node) = e.node.as_deref().filter(|n| closed_nodes.contains(*n)) {
            skipped.push(ReceiptRow::new(
                &e.name,
                "skipped",
                format!("node {node} is done or superseded"),
            ));
            continue;
        }
        let job: String = sid.chars().take(8).collect();
        let state = listing.find(&job).and_then(|row| row.state.clone());
        match state.as_deref() {
            Some("stopped" | "failed") => {
                if e.role_level.is_some() {
                    leads.push(e.name.clone());
                } else if let Some(node) = e
                    .node
                    .as_deref()
                    .filter(|n| merged_nodes.contains(*n))
                    .filter(|_| deliberate_stop(e))
                {
                    skipped.push(ReceiptRow::new(
                        &e.name,
                        "skipped",
                        format!(
                            "node {node}'s PR merged; worker stopped on purpose; never revived"
                        ),
                    ));
                } else {
                    workers.push(e.name.clone());
                }
            }
            Some(other) => skipped.push(ReceiptRow::new(
                &e.name,
                "skipped",
                format!("claude agents lists job {job} as {other}"),
            )),
            None => skipped.push(ReceiptRow::new(
                &e.name,
                "skipped",
                format!("claude agents does not list job {job}"),
            )),
        }
    }
    (leads, workers, keepers, skipped)
}

/// One revival through the dispatcher: a claude row takes the canonical
/// re-entry plan (`claude respawn <job id>`), a keeper-lane row takes its
/// own keeper revival on the contract's resume form. A revive no user asked
/// for: `autonomy.mode` may hold either. The row's own cwd picks the project
/// config. A hold reads `failed`, so the lead hears of it and the explicit
/// rerun can reach it.
pub(crate) fn revive_unattended(home: &AgentsHome, name: &str) -> ReceiptRow {
    let entry = crate::state::load_registry(&home.registry_json())
        .ok()
        .and_then(|r| r.entries.into_iter().find(|e| e.name == name));
    let Some(entry) = entry else {
        return ReceiptRow::new(name, "failed", "no registry row left to revive");
    };
    if !crate::autonomy_policy::restart_allowed(std::path::Path::new(&entry.cwd)) {
        return ReceiptRow::new(name, "failed", "autonomy.mode holds unattended restart");
    }
    if entry.harness_kind() == Harness::Claude {
        crate::spawn::peak::warn_resume(crate::spawn::peak::entry_held(
            std::path::Path::new(&entry.cwd),
            &entry,
            crate::spawn::peak::now_epoch(),
        ));
        return revive(home, name);
    }
    revive_keeper(home, &entry)
}

/// The keeper half of the dispatcher: the same gate, reservation and launch
/// the manual `fno agent session resume` door runs for a KeeperRevive row,
/// sized to a receipt row instead of an exit code. The contract decides: a
/// harness whose keeper lane carries no same-id revival is a failed row
/// naming the missing word, never the claude resolver's refusal.
fn revive_keeper(home: &AgentsHome, entry: &RegistryEntry) -> ReceiptRow {
    let name = &entry.name;
    let harness = entry.harness_name();
    let contract = match crate::harness_capabilities::HarnessContract::packaged() {
        Ok(contract) => contract,
        Err(_) => {
            return ReceiptRow::new(name, "failed", "harness contract unread");
        }
    };
    if !crate::resume_route::keeper_carries_revival(&contract, harness) {
        return ReceiptRow::new(
            name,
            "failed",
            format!("[harness.{harness}.keeper] does not carry resume_session_id"),
        );
    }
    let Some(sid) = entry.harness_session_id.as_deref().filter(|s| s.len() >= 8) else {
        return ReceiptRow::new(name, "failed", "no session id recorded");
    };
    let argv = match contract.render_session_argv_raw(harness, "interactive_resume", Some(sid)) {
        Ok(argv) => argv,
        Err(_) => {
            return ReceiptRow::new(name, "failed", "the resume form did not render");
        }
    };
    // A keeper already answering this session is the session itself: skip
    // with that named, the same short-circuit revive_with takes, so a
    // reboot survivor never reads revived and a kick re-run never re-mails.
    let sock = crate::convert::keeper_rebind::thread_socket_path(
        home.root().parent().unwrap_or(home.root()),
        name,
    );
    if let crate::daemon::KeeperProbe::Answered(reply) =
        crate::daemon::probe_keeper_socket(&sock, std::time::Duration::from_secs(2))
    {
        if reply.get("session_id").and_then(Value::as_str) == Some(sid) {
            return ReceiptRow::new(
                name,
                "skipped",
                "already live on its keeper; nothing launched",
            );
        }
    }
    // The manual door reserves before anything launches; the reservation is
    // what revive_with's failure releases read against.
    if let Some(code) = crate::resume_gate::gate_and_reserve(home, name, sid, harness) {
        crate::resume_gate::settle_reserved(code);
        return ReceiptRow::new(name, "failed", format!("resume gate refused (exit {code})"));
    }
    let code = crate::keeper_revival::revive(home, name, harness, sid, &entry.cwd, &argv, None);
    crate::resume_gate::settle_reserved(code);
    match code {
        0 => ReceiptRow::new(name, "revived", argv.join(" ")),
        code => ReceiptRow::new(
            name,
            "failed",
            format!("{harness} keeper revival exited {code}"),
        ),
    }
}

/// The rerun's dispatcher: an explicit operator command, so the autonomy
/// hold does not bind (the same bypass the claude rerun always had), and a
/// keeper row still takes its own launch.
fn rerun_revive(home: &AgentsHome, name: &str) -> ReceiptRow {
    let entry = crate::state::load_registry(&home.registry_json())
        .ok()
        .and_then(|r| r.entries.into_iter().find(|e| e.name == name));
    match entry {
        Some(e) if e.harness_kind() != Harness::Claude => revive_keeper(home, &e),
        _ => revive(home, name),
    }
}

pub(crate) fn revive(home: &AgentsHome, name: &str) -> ReceiptRow {
    match crate::reentry::resolve_reentry(
        &home.registry_json(),
        name,
        crate::reentry::ReentryTransition::Resume,
        None,
        None,
        Some(home),
    ) {
        Ok(plan) => match crate::resume_wake::run_and_confirm_respawn(
            &plan,
            name,
            "revive",
            "agent_revived",
            home,
        ) {
            0 => ReceiptRow::new(name, "revived", plan.argv.join(" ")),
            code => ReceiptRow::new(
                name,
                "failed",
                format!("{} exited {code}", plan.argv.join(" ")),
            ),
        },
        Err(reason) => ReceiptRow::new(name, "failed", reason),
    }
}

/// The nodes a revival must leave alone: done or superseded. A merged PR
/// under a live node is a multi-ship node mid-flight; its worker comes back
/// UNLESS a stop someone ran through fno still stands on the row (an Exited
/// row carrying its `StopRecord`): a worker whose work delivered and whose
/// stop was never resumed past is never revived. The node's own status
/// stays the authority for closure - the primary PR's merge state once read
/// a multi-ship node closed and left its worker down during the 2026-10-10
/// reboot.
fn closed_row(row: &Value) -> bool {
    crate::graph_store::is_terminal_entry(row)
}

/// True when a stop someone ran through fno STILL STANDS on this row: the
/// row reads Exited and carries the `StopRecord` that stop stamped. A row
/// that reads live resumed after any older stop, so its record is stale and
/// says nothing about the death this pass is deciding on - which is what
/// keeps a rebooted multi-ship worker coming back.
fn deliberate_stop(e: &RegistryEntry) -> bool {
    matches!(e.status, crate::AgentStatus::Exited) && e.stop.is_some()
}

/// The closed and merged sets for this boot's pass.
pub(crate) fn closed_and_merged_nodes() -> (HashSet<String>, HashSet<String>) {
    let rows = crate::graph_store::read_rows_where(
        &crate::graph_get::default_graph_path(),
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "deferred_kind",
                    "superseded_by",
                    "completed_at",
                    "id",
                    "status",
                    "merge_status",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    let mut closed = HashSet::new();
    let mut merged = HashSet::new();
    for row in &rows {
        let Some(id) = RowFacts::id_of(row) else {
            continue;
        };
        if closed_row(row) {
            closed.insert(id.to_string());
        }
        if row.get("merge_status").and_then(Value::as_str) == Some("merged") {
            merged.insert(id.to_string());
        }
    }
    (closed, merged)
}

fn ran_this_boot(recorded: Option<u64>, boot: u64) -> bool {
    recorded.is_some_and(|at| at.abs_diff(boot) <= BOOT_DRIFT_S)
}

pub(crate) fn write_receipt(receipt: &Path, boot: u64, rows: &[ReceiptRow], done: bool) {
    let body = serde_json::json!({ "boot": boot, "rows": rows, "done": done });
    let tmp = receipt.with_extension("json.tmp");
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, receipt);
    }
}

struct ReceiptBody {
    boot: u64,
    rows: Vec<ReceiptRow>,
}

fn read_receipt(receipt: &Path) -> Result<ReceiptBody, String> {
    let raw = std::fs::read_to_string(receipt)
        .map_err(|e| format!("receipt {} unreadable ({e})", receipt.display()))?;
    let body: Value = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "receipt {} does not parse ({e}); a corrupted receipt is a failed reading, never a silent zero",
            receipt.display()
        )
    })?;
    let boot = body
        .get("boot")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("receipt {} carries no boot stamp", receipt.display()))?;
    let rows: Vec<ReceiptRow> =
        serde_json::from_value(body.get("rows").cloned().unwrap_or(json!([])))
            .map_err(|e| format!("receipt {} rows unreadable ({e})", receipt.display()))?;
    Ok(ReceiptBody { boot, rows })
}

/// Merge a rerun into the receipt rows: every rerun-set row takes its fresh
/// reading (a revive outcome, else the re-judged skip); rows outside the set
/// keep the old line. Returns the merged rows and whether any rerun row
/// still reads failed.
fn merge_rerun_rows(
    old: Vec<ReceiptRow>,
    rerun: &HashSet<String>,
    revived: Vec<ReceiptRow>,
    fresh_skips: Vec<ReceiptRow>,
) -> (Vec<ReceiptRow>, bool) {
    let fresh: std::collections::HashMap<String, ReceiptRow> = fresh_skips
        .into_iter()
        .map(|r| (r.name.clone(), r))
        .collect();
    let revived: std::collections::HashMap<String, ReceiptRow> =
        revived.into_iter().map(|r| (r.name.clone(), r)).collect();
    let mut any_failed = false;
    let mut rows = old;
    for row in rows.iter_mut() {
        if !rerun.contains(&row.name) {
            continue;
        }
        if let Some(new) = revived.get(&row.name) {
            *row = new.clone();
        } else if let Some(skip) = fresh.get(&row.name) {
            *row = skip.clone();
        }
        if row.outcome == "failed" {
            any_failed = true;
        }
    }
    (rows, any_failed)
}

/// `fno agent session recover --boot-failed`: re-judge this boot's failed
/// and skipped rows through the same pass rules, revive the survivors
/// through the same bounded batch, and rewrite the receipt in place. Exit 0
/// when no rerun row reads failed at the end, 1 otherwise.
pub(crate) fn rerun_failed(home: &AgentsHome) -> i32 {
    let receipt = home.root().join(RECEIPT_FILE);
    let body = match read_receipt(&receipt) {
        Ok(body) => body,
        Err(reason) => {
            eprintln!("fno agent session recover: {reason}");
            return 1;
        }
    };
    let boot = body.boot;
    // A receipt from an earlier boot selects rows against that boot's world:
    // a worker stopped during the current boot would read eligible against
    // the old stamp. Refuse rather than rerun the wrong boot.
    match boot_time() {
        Some(now) if ran_this_boot(Some(boot), now) => {}
        Some(now) => {
            eprintln!(
                "fno agent session recover: receipt {} is from an earlier boot (stamp {boot}, now {now}); this boot has not produced its own receipt yet",
                receipt.display()
            );
            return 1;
        }
        None => {
            eprintln!("fno agent session recover: boot time unreadable; refusing to rerun against an unverifiable receipt");
            return 1;
        }
    }
    let old_rows = body.rows;
    let rerun: HashSet<String> = old_rows
        .iter()
        .filter(|r| r.outcome != "revived")
        .map(|r| r.name.clone())
        .collect();
    if rerun.is_empty() {
        println!("boot revival rerun: no failed or skipped rows this boot");
        return 0;
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        eprintln!(
            "fno agent session recover: registry {} unreadable",
            home.registry_json().display()
        );
        return 1;
    };
    let listing = crate::claude_roster::read_all_agents_union_fresh();
    // The unread-listing refusal scoped to the claude half: claude rows
    // re-judge to named skip rows while keeper rows still re-judge and
    // revive.
    let (closed, merged) = closed_and_merged_nodes();
    let (mut leads, mut workers, mut keepers, fresh_skips) =
        plan(&registry.entries, &listing, &closed, &merged, boot);
    leads.retain(|n| rerun.contains(n));
    workers.retain(|n| rerun.contains(n));
    keepers.retain(|n| rerun.contains(n));
    let fresh_skips: Vec<ReceiptRow> = fresh_skips
        .into_iter()
        .filter(|r| rerun.contains(&r.name))
        .collect();
    let run_rows = revive_batch(
        home,
        &leads,
        &workers,
        &keepers,
        |plan| crate::claude_supervisor::guard_birth_for_plan(&plan.env),
        rerun_revive,
        |home, name| {
            crate::reentry::resolve_reentry(
                &home.registry_json(),
                name,
                crate::reentry::ReentryTransition::Resume,
                None,
                None,
                Some(home),
            )
        },
    );
    let (merged_rows, any_failed) =
        merge_rerun_rows(old_rows, &rerun, run_rows.clone(), fresh_skips);
    write_receipt(&receipt, boot, &merged_rows, true);
    for row in merged_rows.iter().filter(|r| rerun.contains(&r.name)) {
        println!("{}: {} ({})", row.name, row.outcome, row.reason);
    }
    notify(home, &run_rows);
    if any_failed {
        1
    } else {
        0
    }
}

/// This boot's start, in epoch seconds.
pub(crate) fn boot_time() -> Option<u64> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        return stat
            .lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|n| n.trim().parse().ok());
    }
    let out = std::process::Command::new("sysctl")
        .args(["-n", "kern.boottime"])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    parse_boottime(&String::from_utf8_lossy(&out.stdout))
}

/// `{ sec = 1790338000, usec = 123 } Thu Sep 24 ...` -> 1790338000.
fn parse_boottime(text: &str) -> Option<u64> {
    let rest = text.split("sec = ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
#[path = "boot_revival_tests.rs"]
mod tests;
