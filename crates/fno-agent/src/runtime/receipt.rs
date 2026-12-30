//! Recovery receipts for a registry row that left the registry.
//!
//! Moved out of `daemon.rs` so the write choke point
//! (`state::update_registry`) can stage the same receipt for a row removed
//! through ANY door, not only the reap sweep. `daemon.rs` re-exports the
//! moved items, so existing reap-path references are unchanged.
//!
//! The durability ordering is load-bearing and shared by both callers:
//! receipt FIRST, then the event, so an auditor never sees a removal
//! announced with no recovery path beside it.

use crate::harness::{AsHarness, Harness};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use crate::paths::AgentsHome;
use crate::state;

use super::gc_sweep::GcSummary;

/// The capability-table key for the interactive resume form.
const INTERACTIVE_RESUME_FORM: &str = "interactive_resume";

/// The door that produced a receipt. The vocabulary is closed: a new
/// removal door extends this enum, and the compiler then refuses its
/// writer until it names itself through the required builder parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Writer {
    /// The scheduled retirement sweep and `fno-agent reap --apply`.
    GcSweep,
    /// The roster sweep for harness rows no fno row names.
    RosterReap,
    /// The registry choke point: the surface is whatever argv named.
    RegistryWrite,
}

impl Writer {
    pub fn surface(self) -> String {
        match self {
            Writer::GcSweep => "gc-sweep".to_string(),
            Writer::RosterReap => "roster-reap".to_string(),
            // One command serves a human shell and a daemon loop, so the
            // surface is the whole bounded invocation, not the binary.
            Writer::RegistryWrite => crate::state::invocation_command(),
        }
    }
    /// RegistryWrite reads the invocation: the daemon lane is unattended,
    /// any other invocation is a session's call. The lane argv (not the
    /// exe name) classifies, so any image spelling and any `.exe` suffix
    /// read the same.
    pub fn trigger(self) -> &'static str {
        match self {
            Writer::RegistryWrite => {
                // argv is how the process was actually launched; the
                // nested daemon argv names the daemon lane on every image
                // spelling, `.exe` included.
                let argv: Vec<String> = std::env::args_os()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                let lane = crate::lane::DAEMON_LANE_ARGV;
                let nested =
                    argv.len() > lane.len() && argv.iter().skip(1).zip(lane).all(|(a, b)| a == b);
                if nested {
                    "unattended"
                } else {
                    "session"
                }
            }
            _ => "unattended",
        }
    }
}

/// One reaped row's recovery record. Built from the registry row
/// itself - the fields present on every row - plus the harness-DECLARED
/// interactive resume form read from the capability table (the same single
/// source `fno agent fleet history` renders), and enriched from the ledger entry
/// when one exists. Written durably BEFORE the retain drops the row, so a
/// reaped row stays recoverable even when its ledger entry does not exist and
/// never will (leads, blueprint and rescue sessions never open a PR, so no
/// target run ever writes them one).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReapReceipt {
    pub row_name: String,
    pub short_id: String,
    pub harness: String,
    pub harness_session_id: String,
    pub cwd: String,
    pub log_path: Option<String>,
    pub created_at: String,
    pub reaped_at: String,
    /// The resume command, rendered from the capability table's
    /// `interactive_resume` form. Never hardcoded here.
    pub resume: String,
    /// Ledger enrichment (node / pr / plan) when the session resolves there.
    /// The ledger stays the richer source; this is the copy that survives
    /// when the row has no ledger entry at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger: Option<Value>,
    /// The SURFACE that took the row, never the process that ran it:
    /// `gc-sweep`, `roster-reap`, `merge-reaper`, or the argv command for a
    /// removal that came through the registry choke point. Empty only on
    /// a receipt written before this field was required.
    #[serde(default)]
    pub removed_by: String,
    /// `unattended` for a sweep nobody asked for, `session` for a call a
    /// session made. `fno agent session rm` is reachable from both, so the writer
    /// name alone cannot separate them. Empty on pre-stamp receipts.
    #[serde(default)]
    pub removal_trigger: String,
    /// Which `gc::idle_window` basis fired this `Retire` verdict
    /// (`gc::retire_rule`), e.g. `"grace (tail done): idle 1140s past
    /// 900s"`. `None` for a receipt a door other than `gc_sweep` wrote, and
    /// for any receipt written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire_rule: Option<String>,
    /// Receipt schema version. v1 receipts predate the field and read as
    /// `None` (migration reads old receipts without inventing fields); every
    /// new write stamps `Some(2)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    /// The native identity, store context and team lineage needed after the
    /// registry row leaves the live projection. `None` on a v1 receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<serde_json::Value>,
    /// Where the native history lives (transcript paths, index records), so
    /// resume can find the same session after every active surface is gone.
    /// `None` on a v1 receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_locator: Option<serde_json::Value>,
    /// Known model provenance: what was requested and/or observed for this
    /// session's lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provenance: Option<serde_json::Value>,
    /// The resume command as TOKENS with no shell quoting implied. The v1
    /// `resume` string stays for rendering; tokens are what a launcher runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume_argv: Vec<String>,
    /// Per-effect retirement progress, appended as effects land so a
    /// crash/retry continues instead of repeating (task 3). Empty on
    /// a v1 receipt and on every receipt until the first effect records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectRecord>,
    /// Assignment evidence: the node links and completion basis this
    /// retirement was decided on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<serde_json::Value>,
    /// Set when the retention window expired the expendable detail (ledger
    /// enrichment, per-effect rows) but the identity-critical core was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_expired_at: Option<String>,
    /// The binary that applied the retirement, stamped at write time as
    /// provenance. Absent on v1 receipts. The pin `reap --verify` audits
    /// against is `retirement_contract`, not this stamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer_build: Option<String>,
    /// The retirement contract the writer promised
    /// (`gc_verify::retirement_contract`): the pin `reap --verify` audits
    /// against. Absent on receipts written before the stamp existed, and
    /// those skip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_contract: Option<String>,
}

/// One retirement effect's durable record: what ran, what answered, when.
/// The outcome vocabulary is the typed outcome set the lifecycle reports;
/// a partial failure is never an overall success because each effect names
/// its own.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EffectRecord {
    pub op: String,
    /// `confirmed-removed` | `confirmed-already-absent` | `kept` |
    /// `failed` | `not-applicable`
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub at: String,
}

/// Load one receipt from disk. All v2 fields default, so a v1 file reads
/// with them absent rather than invented.
pub fn read_reap_receipt(path: &std::path::Path) -> std::io::Result<ReapReceipt> {
    let raw = std::fs::read(path)?;
    serde_json::from_slice(&raw)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

/// Expire the expendable fields of one aged receipt, keeping the identity
/// core. Returns true when the file still exists (rewritten); false when it
/// was already gone. A receipt with nothing expendable left is left
/// byte-identical.
pub fn expire_receipt_details(receipt: &mut ReapReceipt) -> bool {
    let mut changed = false;
    if receipt.ledger.is_some() {
        receipt.ledger = None;
        changed = true;
    }
    if !receipt.effects.is_empty() {
        receipt.effects.clear();
        changed = true;
    }
    if receipt.log_path.take().is_some() {
        changed = true;
    }
    if changed && receipt.details_expired_at.is_none() {
        receipt.details_expired_at = Some(crate::daemon::now_rfc3339_like());
    }
    changed
}

/// One receipt's remembered read: what `stat` answered when the file was
/// last read, and what that read concluded. A verdict is a function of the
/// file's bytes, so an unchanged modification time and length serve the
/// stored verdict without opening the file again.
#[derive(Clone, Debug)]
struct ReceiptMemo {
    mtime: SystemTime,
    len: u64,
    verdict: ReceiptVerdict,
}

#[derive(Clone, Debug)]
enum ReceiptVerdict {
    /// Parsed: the receipt's `reaped_at`, and whether any expendable
    /// detail is left to strip. `nothing_left == false` sends a
    /// past-window pass back to the file, because the strip needs the
    /// detail it removes.
    Parsed {
        reaped_at: String,
        nothing_left: bool,
    },
    /// Malformed bytes, or an unparseable `reaped_at`: the keep row's
    /// reason, reported on every pass while the file stays this way. An
    /// I/O read error is never a verdict: it is not a fact about the
    /// bytes, so it stores nothing and the next pass reads again.
    Bad { reason: String },
}

/// Keyed by directory, then file name, so two homes in one process
/// (tests, staged roots) never read each other's memory.
static RECEIPT_MEMO: LazyLock<Mutex<HashMap<PathBuf, HashMap<String, ReceiptMemo>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn receipt_has_expendable(receipt: &ReapReceipt) -> bool {
    receipt.ledger.is_some() || !receipt.effects.is_empty() || receipt.log_path.is_some()
}

/// The retention sweep's receipt pass, with a memory of what each file
/// answered last time. The first pass after a daemon start reads every
/// receipt; after that, a file whose modification time and length are
/// unchanged serves its stored verdict at the cost of one `stat`, and a
/// changed file is the control that reads again. The bucket strings and
/// the never-delete rule are the plain walk's, unchanged: a receipt is
/// reported every pass while it stays as it is, a failed read is never
/// evidence of age, and a receipt restored from a backup needs no special
/// case (its stat differs, so it simply reads again).
pub(crate) fn expire_receipt_pass(home: &AgentsHome, retain_days: u64, summary: &mut GcSummary) {
    let dir = home.root().join("reap-receipts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return; // nothing was ever written: no store, no expiry
    };
    let now = crate::runtime::gc_sweep::row_timestamp(Some(&Value::String(
        crate::daemon::now_rfc3339_like(),
    )));
    let Some(now) = now else {
        return; // the clock itself unreadable: prune nothing
    };
    let window_secs = retain_days.saturating_mul(86_400);
    let mut seen: HashSet<String> = HashSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        seen.insert(name.clone());
        let stat = std::fs::metadata(&path);
        match memo_verdict(&dir, &name, &stat) {
            Some(ReceiptVerdict::Bad { reason }) => {
                summary.kept_receipts.push((name, reason));
                continue;
            }
            Some(ReceiptVerdict::Parsed {
                reaped_at,
                nothing_left,
            }) => {
                if in_window(&reaped_at, now, window_secs) {
                    continue; // in the window: the plain walk named nothing
                }
                if nothing_left {
                    summary
                        .kept_receipts
                        .push((name, "past retention window; identity core kept".into()));
                    continue;
                }
                // Due with detail left: the strip needs the bytes it
                // removes, so fall through to the plain read below.
            }
            None => {}
        }
        read_and_classify(&dir, &path, name, stat, now, window_secs, summary);
    }
    // Names whose file is gone stop costing a lookup.
    if let Ok(mut memo) = RECEIPT_MEMO.lock() {
        if let Some(per_dir) = memo.get_mut(&dir) {
            per_dir.retain(|key, _| seen.contains(key));
        }
    }
}

/// Whether `reaped_at` still sits inside the retention window. An
/// unparseable stamp is never in-window: the caller then reads the file
/// and reports it, as the plain walk does.
fn in_window(reaped_at: &str, now: chrono::DateTime<chrono::Utc>, window_secs: u64) -> bool {
    crate::runtime::gc_sweep::row_timestamp(Some(&Value::String(reaped_at.to_string())))
        .map(|reaped| {
            let age_secs = (now - reaped).num_seconds().max(0) as u64;
            age_secs <= window_secs
        })
        .unwrap_or(false)
}

/// The plain read-and-classify walk for one receipt: today's buckets,
/// plus the memory write so the next unchanged pass skips this read.
fn read_and_classify(
    dir: &Path,
    path: &Path,
    name: String,
    stat: Result<std::fs::Metadata, std::io::Error>,
    now: chrono::DateTime<chrono::Utc>,
    window_secs: u64,
    summary: &mut GcSummary,
) {
    summary.receipt_reads += 1;
    // An I/O fault is not a fact about the bytes: a full file table or a
    // permission error leaves the file time and length alone, so it
    // stores nothing, drops any old entry, and the next pass reads again.
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(err) => {
            forget(dir, &name);
            summary
                .kept_receipts
                .push((name, format!("receipt unreadable: {err}")));
            return;
        }
    };
    let receipt = match serde_json::from_slice::<ReapReceipt>(&raw) {
        Ok(receipt) => receipt,
        Err(e) => {
            let reason = format!("receipt malformed: {e}");
            remember(
                dir,
                &name,
                &stat,
                ReceiptVerdict::Bad {
                    reason: reason.clone(),
                },
            );
            summary.kept_receipts.push((name, reason));
            return;
        }
    };
    let reaped = match crate::runtime::gc_sweep::row_timestamp(Some(&Value::String(
        receipt.reaped_at.clone(),
    ))) {
        Some(ts) => ts,
        None => {
            let reason = "reaped_at missing or unparseable; a failed read is not evidence of age";
            remember(
                dir,
                &name,
                &stat,
                ReceiptVerdict::Bad {
                    reason: reason.to_string(),
                },
            );
            summary.kept_receipts.push((name, reason.to_string()));
            return;
        }
    };
    let age_secs = (now - reaped).num_seconds().max(0) as u64;
    if age_secs <= window_secs {
        // In the window: the plain walk named nothing, and the memory
        // keeps the stamp so the window crossing later costs no read.
        remember_parsed(
            dir,
            &name,
            &stat,
            &receipt.reaped_at,
            !receipt_has_expendable(&receipt),
        );
        return;
    }
    strip_past_window(dir, path, name, &stat, receipt, summary);
}

/// The past-window tail of the plain walk: strip the expendable detail,
/// keep the identity core, and record the verdict the next pass serves.
fn strip_past_window(
    dir: &Path,
    path: &Path,
    name: String,
    stat: &Result<std::fs::Metadata, std::io::Error>,
    mut receipt: ReapReceipt,
    summary: &mut GcSummary,
) {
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
                // The bytes on disk are unchanged, so the memory stores
                // nothing_left=false and the next pass retries, as the
                // plain walk re-read and retried.
                remember_parsed(dir, &name, stat, &receipt.reaped_at, false);
                summary
                    .kept_receipts
                    .push((name, format!("expiry rewrite failed: {err}")));
                return;
            }
        };
        match std::fs::write(path, body) {
            Ok(()) => {
                // The file changed: no stored entry serves the new bytes,
                // so the next pass reads and remembers the stripped form.
                forget(dir, &name);
                summary.expired_receipts.push(name);
            }
            Err(err) => {
                remember_parsed(dir, &name, stat, &receipt.reaped_at, false);
                summary
                    .kept_receipts
                    .push((name, format!("expiry rewrite failed: {err}")));
            }
        }
    }
    // Nothing expendable left: the receipt is already the identity
    // core only; leave it byte-identical and name it as kept.
    else {
        remember_parsed(dir, &name, stat, &receipt.reaped_at, true);
        summary
            .kept_receipts
            .push((name, "past retention window; identity core kept".into()));
    }
}

/// The stored verdict for `name`, served only while the file's stat still
/// matches what the reading pass saw. A changed or failed stat reads as no
/// entry: the caller reads the file, as the plain walk does.
fn memo_verdict(
    dir: &Path,
    name: &str,
    stat: &Result<std::fs::Metadata, std::io::Error>,
) -> Option<ReceiptVerdict> {
    let meta = stat.as_ref().ok()?;
    let mtime = meta.modified().ok()?;
    let memo = RECEIPT_MEMO.lock().unwrap_or_else(|e| e.into_inner());
    memo.get(dir)?
        .get(name)
        .filter(|entry| entry.mtime == mtime && entry.len == meta.len())
        .map(|entry| entry.verdict.clone())
}

fn remember(
    dir: &Path,
    name: &str,
    stat: &Result<std::fs::Metadata, std::io::Error>,
    verdict: ReceiptVerdict,
) {
    // A stat that failed or answers no mtime stores nothing: the next pass
    // reads the file, as the plain walk did.
    let Ok(meta) = stat else { return };
    let Ok(mtime) = meta.modified() else { return };
    let entry = ReceiptMemo {
        mtime,
        len: meta.len(),
        verdict,
    };
    let mut memo = RECEIPT_MEMO.lock().unwrap_or_else(|e| e.into_inner());
    memo.entry(dir.to_path_buf())
        .or_default()
        .insert(name.to_string(), entry);
}

fn remember_parsed(
    dir: &Path,
    name: &str,
    stat: &Result<std::fs::Metadata, std::io::Error>,
    reaped_at: &str,
    nothing_left: bool,
) {
    remember(
        dir,
        name,
        stat,
        ReceiptVerdict::Parsed {
            reaped_at: reaped_at.to_string(),
            nothing_left,
        },
    );
}

fn forget(dir: &Path, name: &str) {
    if let Ok(mut memo) = RECEIPT_MEMO.lock() {
        if let Some(per_dir) = memo.get_mut(dir) {
            per_dir.remove(name);
        }
    }
}

impl ReapReceipt {
    pub(crate) fn resume_unavailable_reason(&self) -> Option<&str> {
        if !self.resume_argv.is_empty() {
            return None;
        }
        #[derive(serde::Deserialize)]
        struct Identity<'a> {
            resume_unavailable: Option<&'a str>,
        }
        Identity::deserialize(self.identity.as_ref()?)
            .ok()?
            .resume_unavailable
            .filter(|reason| !reason.trim().is_empty())
    }
}

/// Sanitize a receipt filename component: the session id comes from registry
/// rows and is not guaranteed filename-safe across harnesses.
pub fn receipt_filename_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Where reap receipts live: `<agents home>/reap-receipts/`, one file per
/// reaped row keyed by its resume identity, or row incarnation when absent.
pub fn reap_receipt_path(home: &AgentsHome, receipt: &ReapReceipt) -> std::path::PathBuf {
    home.root()
        .join("reap-receipts")
        .join(row_receipt_file_name(
            &receipt.harness,
            &receipt.harness_session_id,
            &receipt.row_name,
            &receipt.created_at,
        ))
}

/// The receipt filename for one resume identity: `<harness>-<session id>`
/// in the sanitized alphabet, so every writer lands on the same key.
fn receipt_file_name(harness: &str, session_id: &str) -> String {
    format!(
        "{}-{}.json",
        receipt_filename_part(harness),
        receipt_filename_part(session_id)
    )
}

fn row_receipt_file_name(harness: &str, session_id: &str, name: &str, created_at: &str) -> String {
    if !session_id.trim().is_empty() {
        return receipt_file_name(harness, session_id);
    }
    let key = format!("{harness}\0{name}\0{created_at}");
    format!(
        "unidentified-{}.json",
        blake3::hash(key.as_bytes()).to_hex()
    )
}

/// The receipt path for one resume identity, so a reader without a receipt
/// in hand (the verify gate's event-derived cohort) spells the key once.
pub fn reap_receipt_path_for(
    home: &AgentsHome,
    harness: &str,
    session_id: &str,
) -> std::path::PathBuf {
    home.root()
        .join("reap-receipts")
        .join(receipt_file_name(harness, session_id))
}

/// Persist one receipt durably. 0600 like the rest of the agents tree.
pub fn write_reap_receipt(home: &AgentsHome, receipt: &ReapReceipt) -> std::io::Result<()> {
    let path = reap_receipt_path(home, receipt);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(receipt)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?,
    )?;
    let _ = crate::paths::set_file_mode_0600(&path);
    Ok(())
}

/// The message a receipt's spawn revival carries: the session resumes its
/// own transcript, so the prompt only says to go on.
pub(crate) const RESUME_MESSAGE: &str =
    "continue: this session was reaped and is resumed; pick up where the transcript ends";

/// A bare `claude --resume` lands on the account default, so the recipe asks
/// resume_pin the way the reentry plan does: pin the row's model, or name the
/// fno door that rebuilds a route a copied command cannot carry.
fn claude_resume_recipe(
    e: &state::RegistryEntry,
    sid: &str,
    mut argv: Vec<String>,
    route_provider_of: crate::resume_pin::RouteProviderOf<'_>,
) -> Vec<String> {
    let pins = crate::resume_pin::RowPins::from_entry(e);
    match crate::resume_pin::resolve(Some(pins), None, false, sid, route_provider_of) {
        Ok(pin) => {
            crate::resume_pin::append_axes(
                &mut argv,
                pin.argv_model.as_deref(),
                pin.effort.as_deref(),
            );
            argv
        }
        Err(crate::resume_pin::Unpinned {
            lost_route: Some((provider, model)),
            ..
        }) => {
            // Spawn's own form: the message is the positional, the row name
            // rides `--name` (a revival keeps its name), and the route is one
            // `--route provider/model` token. `-P` is a tombstone that exits 2.
            let route = format!("{provider}/{model}");
            [
                "fno",
                "agent",
                "spawn",
                RESUME_MESSAGE,
                "--name",
                &e.name,
                "--resume",
                sid,
                "--route",
                &route,
            ]
            .map(str::to_string)
            .to_vec()
        }
        Err(_) => argv,
    }
}

/// Build the receipt from the row, or say exactly why it cannot be built.
///
/// Supported identities keep their declared resume command. A missing identity
/// or an explicitly unsupported resume form keeps a terminal record instead;
/// an unreadable capability table or unknown harness still refuses.
pub fn build_reap_receipt(
    e: &state::RegistryEntry,
    ledger: Option<&Value>,
    writer: Writer,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<std::path::PathBuf>>,
) -> Result<ReapReceipt, String> {
    let harness = e.harness_name();
    let sid = e.harness_session_id.as_deref().unwrap_or_default();
    let contract = crate::harness_capabilities::HarnessContract::packaged()
        .map_err(|err| format!("capability table unreadable: {err}"))?;
    let unavailable = if harness.trim().is_empty() {
        Some("missing harness identity")
    } else {
        let caps = contract
            .capabilities(harness)
            .map_err(|err| format!("capability lookup failed: {err}"))?;
        if sid.trim().is_empty() {
            Some("missing harness session identity")
        } else {
            let form = caps
                .resume_strategy
                .forms
                .get(INTERACTIVE_RESUME_FORM)
                .ok_or_else(|| format!("no interactive resume declaration for {harness}"))?;
            (form.kind == "unsupported").then_some("interactive resume is unsupported")
        }
    };
    let argv = if unavailable.is_some() {
        Vec::new()
    } else {
        contract
            .render_session_argv(harness, "interactive_resume", Some(sid))
            .map_err(|err| format!("no interactive resume form declared: {err}"))?
    };
    // A bare `claude --resume` lands on the account default, so a claude
    // argv asks resume_pin first; every other harness keeps its table form.
    let argv = if harness.as_harness() == Harness::Claude && unavailable.is_none() {
        claude_resume_recipe(e, sid, argv, &|m| {
            crate::claude_adopt::provider_from_route_settings(m)
        })
    } else {
        argv
    };
    // The native locator: every transcript candidate the harness's own store
    // holds for this session, supplied by the caller's index. A store read that
    // fails leaves the locator absent rather than inventing a recovery path.
    // The receipt still preserves the recorded identity and its limits.
    let transcripts = store_matches(e).unwrap_or_default();
    let mut identity = serde_json::Map::from_iter([
        ("harness".into(), json!(harness)),
        ("session_id".into(), json!(sid)),
        ("short_id".into(), json!(e.short_id)),
        (
            "store_root".into(),
            json!(store_root_for(harness).map(|p| p.to_string_lossy().to_string())),
        ),
        ("cwd".into(), json!(e.cwd)),
        ("role_level".into(), json!(e.role_level)),
        ("spawned_by_session".into(), json!(e.spawned_by_session)),
    ]);
    if let Some(reason) = unavailable {
        identity.insert("resume_unavailable".into(), json!(reason));
    }
    Ok(ReapReceipt {
        row_name: e.name.clone(),
        short_id: e.short_id.clone(),
        harness: harness.to_string(),
        harness_session_id: sid.to_string(),
        cwd: e.cwd.clone(),
        log_path: e.log_path.clone(),
        created_at: e.created_at.clone(),
        reaped_at: crate::daemon::now_rfc3339_like(),
        // The rendered form a human copies. A claude line is shell-quoted,
        // so a token like `glm-5.3-flash[1m]` survives zsh's glob; harnesses
        // whose table form composes a pre_exec `sh -c` script keep the raw
        // join, because the script token is already shell-quoted content and
        // quoting it again would corrupt it. resume_argv stays raw either way.
        resume: if let Some(reason) = unavailable {
            format!("not resumable: {reason}")
        } else if harness.as_harness() == Harness::Claude {
            argv.iter()
                .map(|t| crate::client_commands::shlex_quote(t))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            argv.join(" ")
        },
        ledger: ledger.cloned(),
        removed_by: writer.surface(),
        removal_trigger: writer.trigger().to_string(),
        // Set by the caller (gc_sweep::stage_session_retirement) once the
        // row's gc_decide verdict is known; this builder runs before that.
        retire_rule: None,
        schema_version: Some(2),
        identity: Some(Value::Object(identity)),
        native_locator: Some(serde_json::json!({ "transcripts": transcripts })),
        model_provenance: model_provenance_of(e),
        resume_argv: argv,
        effects: Vec::new(),
        assignment: None,
        details_expired_at: None,
        writer_build: Some(crate::gc_verify::current_build()),
        retirement_contract: Some(crate::gc_verify::retirement_contract()),
    })
}

/// The spawn-axes `reap_receipt` answer: the removal receipt for one row the
/// Python registry choke point dropped, from the builder every Rust door
/// uses. `{"row", "removed_by"}` in; `{"file", "receipt"}` or `{"refused"}`
/// out. The caller writes the file.
pub fn decide_reap_receipt(ask: &Value) -> Value {
    let refused = |reason: String| json!({ "refused": reason });
    let row: state::RegistryEntry = match ask.get("row").map(|v| serde_json::from_value(v.clone()))
    {
        Some(Ok(row)) => row,
        Some(Err(err)) => return refused(format!("row unreadable: {err}")),
        None => return refused("no row in the ask".to_string()),
    };
    let index = std::cell::RefCell::new(crate::gc_inventory::HarnessStoreIndex::default());
    match build_reap_receipt(&row, None, Writer::RegistryWrite, &|e| {
        index.borrow_mut().matches(e)
    }) {
        Ok(mut receipt) => {
            if let Some(by) = ask.get("removed_by").and_then(Value::as_str) {
                if !by.is_empty() {
                    receipt.removed_by = by.to_string();
                }
            }
            json!({
                "file": row_receipt_file_name(&receipt.harness, &receipt.harness_session_id, &receipt.row_name, &receipt.created_at),
                "receipt": receipt,
            })
        }
        Err(err) => refused(err),
    }
}

/// The store root one harness's transcripts live under, for the receipt's
/// identity record. `None` for a harness with no transcript store fno reads.
fn store_root_for(harness: &str) -> Option<std::path::PathBuf> {
    match harness.as_harness() {
        Harness::Claude => std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".claude").join("projects")),
        Harness::Codex => crate::client_commands::codex_home().map(|h| h.join("sessions")),
        _ => None,
    }
}

/// Requested/observed model provenance from the row's axis fields, in the
/// shape (a bare model is two facts; the basis travels beside it). Present
/// whenever ANY of model, provider or effort is: a row with a provider and no
/// model still proves its vendor, an absent value stays absent.
fn model_provenance_of(e: &state::RegistryEntry) -> Option<serde_json::Value> {
    let model = e.model.as_deref();
    let effort = e.effort.as_deref().or(e.requested_effort.as_deref());
    if model.is_none() && e.provider.is_none() && effort.is_none() {
        return None;
    }
    let mut out = serde_json::Map::new();
    if let Some(model) = model {
        out.insert(
            "model".to_string(),
            serde_json::Value::String(model.to_string()),
        );
    }
    if let Some(provider) = e.provider.as_deref() {
        out.insert(
            "provider".to_string(),
            serde_json::Value::String(provider.to_string()),
        );
    }
    if let Some(effort) = effort {
        out.insert(
            "effort".to_string(),
            serde_json::Value::String(effort.to_string()),
        );
    }
    if let Some(basis) = e.model_basis.as_deref() {
        out.insert(
            "basis".to_string(),
            serde_json::Value::String(basis.to_string()),
        );
    }
    Some(serde_json::Value::Object(out))
}

/// Stage the removal accounting for one row a write path is about to drop:
/// the receipt first, then the `registry_row_removed` event naming
/// the row, the remover and the reason. A receipt that cannot be built or
/// persisted still announces the removal (`receipt_staged: false`, the build
/// error as `reason`, the attempted harness-side outcome as `active_surface`):
/// an unrecoverable removal that is announced is strictly better than a silent
/// one, and refusing the write would turn an audit gap into an outage.
/// Best-effort by contract - an emission failure never fails the write that
/// triggered it.
pub fn stage_removal_accounting(
    home: &AgentsHome,
    entry: &state::RegistryEntry,
    remover: &str,
    emitter: &crate::events::EventEmitter,
    store_matches: &dyn Fn(&state::RegistryEntry) -> Option<Vec<std::path::PathBuf>>,
) {
    // The active-surface outcome outlives the receipt write on purpose. The
    // harness-side removal happens BEFORE that write, so a write that fails
    // leaves the harness row already gone with no receipt on disk - the event
    // is then the only durable record of it, and must name it. `None` means
    // no attempt was made, never "attempted, outcome unknown".
    let mut active_surface: Option<&'static str> = None;
    let already_staged = home
        .root()
        .join("reap-receipts")
        .join(row_receipt_file_name(
            entry.harness_name(),
            entry.harness_session_id.as_deref().unwrap_or_default(),
            &entry.name,
            &entry.created_at,
        ))
        .exists();
    let (receipt_staged, reason) = if already_staged {
        (true, "receipt already staged for this session".to_string())
    } else {
        match build_reap_receipt(entry, None, Writer::RegistryWrite, store_matches) {
            Ok(mut receipt) => {
                let outcome = crate::gc_native::apply_active_surface_removal(entry);
                active_surface = Some(outcome.as_str());
                receipt
                    .effects
                    .push(outcome.effect_record("active-surface"));
                match write_reap_receipt(home, &receipt) {
                    Ok(()) => (
                        true,
                        format!("removed by an update_registry write ({})", outcome.as_str()),
                    ),
                    Err(err) => (false, format!("receipt did not persist: {err}")),
                }
            }
            Err(err) => (false, err),
        }
    };
    let _ = emitter.emit(
        "registry_row_removed",
        &json!({
            "name": entry.name,
            "short_id": entry.short_id,
            "harness": entry.harness_name(),
            "harness_session_id": entry.harness_session_id.clone().unwrap_or_default(),
            "remover": remover,
            "reason": reason,
            "receipt_staged": receipt_staged,
            "active_surface": active_surface,
            "pid": std::process::id(),
        }),
    );
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
