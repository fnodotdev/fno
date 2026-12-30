//! The prompt-parked reading: every live worker whose pane currently shows a
//! harness permission, approval, or picker prompt (a manifest `blocked`
//! verdict over the pane's grid). wake-a9770da3 sat 56m on an Enter/ExitWorktree
//! prompt while the lead checkin, agents top and the watchdog all read
//! `in_progress` - the state badge answers "working or idle", never "is a
//! prompt up". This reading asks exactly that question over every pane the
//! mux can see, joined to the registry by `fno_id`.
//!
//! Detection reuses the bundled manifests (claude `permission_prompt`,
//! codex `approval_prompt`, ...) through [`Manifest::evaluate_answerable`], so
//! the pinned rules and the answer keystrokes stay in one place. A pane with
//! no registry join or an unknown harness is skipped, never guessed. So is a
//! codex thread's viewer pane: its prompt belongs to the thread, which answers
//! over the app-server, so the row comes from the thread's own approval record
//! and never from the grid. The mux
//! being unreachable reads as no panes, not as a failed beat - a dead server
//! has no answerable prompts - but the reading carries
//! `server_reachable: false` so the fact stays named.

use crate::harness::{AsHarness, Harness};
use crate::manifest::{load_manifest, Manifest};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The system-sender arm parked-prompt announcements ride to the bell. The
/// `fno/` prefix is what marks the row system in the read model.
const ANNOUNCE_FROM: &str = "fno/prompt-parked";

/// The withdrawal's own sender. Supersede matches on `to`+`subject` alone,
/// never `from`, so a distinct sender draws from a separate hourly rate
/// budget (`announce.rs`'s per-`from` limit) instead of competing with
/// entry sends for the same one.
const ANNOUNCE_FROM_WITHDRAW: &str = "fno/prompt-parked-clear";

/// The lead's own check-in already carries the live row to the user; a
/// worker with no part in the prompt never gets paged.
const ANNOUNCE_SCOPE: &str = "leads";

/// The withdrawal's own TTL, short rather than the entry's default: once an
/// answered prompt's wait has ended, the withdrawal itself should stop
/// standing soon after, so a reader past that window sees nothing for the
/// subject at all instead of a second lingering notice.
const ANNOUNCE_WITHDRAW_EXPIRES: &str = "5m";

/// One worker parked on a prompt.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParkedRow {
    pub holder: String,
    pub harness: String,
    pub pane_id: u64,
    pub rule_id: String,
    /// First line of the prompt body (display only; empty falls back to the
    /// rule id).
    pub prompt_head: String,
    /// The keystroke that answers the first menu option, when the pinned
    /// grammar extracted a clean numbered menu.
    pub answer_key: Option<String>,
}

impl ParkedRow {
    /// The check-in line: the finding and the remedy in one sentence. A codex
    /// folder-trust row names the daemon as the answerer: it auto-answers
    /// within its interval, so a lead pressing 1 after it lands would inject
    /// a stray digit into the idle composer.
    pub(crate) fn line(&self) -> String {
        let head = if self.prompt_head.is_empty() {
            self.rule_id.as_str()
        } else {
            self.prompt_head.as_str()
        };
        if self.rule_id == "trust_prompt"
            && self.harness.as_harness() == Harness::Codex
            && self.answer_key.is_some()
        {
            return format!(
                "WAITING ON APPROVAL: {} ({}) pane {} {} - the daemon answers this itself",
                self.holder, self.harness, self.pane_id, head
            );
        }
        match &self.answer_key {
            // The pane answer is typed by a person at the pane; the notice
            // names no command, so a worker reading the bell cannot answer
            // someone else's prompt.
            Some(_) => format!(
                "WAITING ON APPROVAL: {} ({}) pane {} {} - a person answers in the pane",
                self.holder, self.harness, self.pane_id, head
            ),
            None => format!(
                "WAITING ON APPROVAL: {} ({}) pane {} {} - no numbered menu; focus or attach to answer",
                self.holder, self.harness, self.pane_id, head
            ),
        }
    }
}

/// Classify one pane's grid text against one parsed manifest. Pure so the
/// classifier is testable without a registry, a mux, or a binary.
pub(crate) fn classify_pane(
    holder: &str,
    harness: &str,
    pane_id: u64,
    manifest: &Manifest,
    text: &str,
) -> Option<ParkedRow> {
    let screen = crate::readiness::ScreenView {
        visible_text: text,
        cursor_row: 0,
        cursor_col: 0,
        osc_title: None,
        osc_progress: None,
    };
    let (verdict, answerable) = manifest.evaluate_answerable(&screen)?;
    if verdict.state != "blocked" {
        return None;
    }
    let prompt_head = answerable
        .as_ref()
        .and_then(|a| a.prompt.lines().next())
        .map(|l| l.trim().to_string())
        .unwrap_or_default();
    let answer_key = answerable.and_then(|a| {
        a.options
            .first()
            .map(|o| String::from_utf8_lossy(&o.keystroke).to_string())
    });
    Some(ParkedRow {
        holder: holder.to_string(),
        harness: harness.to_string(),
        pane_id,
        rule_id: verdict.rule_id.to_string(),
        prompt_head,
        answer_key,
    })
}

/// True when the registry row is past answering anything.
fn row_terminal(status: &crate::AgentStatus) -> bool {
    matches!(
        status,
        crate::AgentStatus::Exited
            | crate::AgentStatus::PermanentDead
            | crate::AgentStatus::Orphaned
            | crate::AgentStatus::Failed
    )
}

/// The reading: every joined pane read once, the parked rows returned. The
/// lead's own session is a worker like any other - a lead parked on its own
/// prompt cannot run this reading anyway, so no self-exclusion exists.
/// `pub(crate)`: the daemon's trust-answer sweep replays it, so the pinned
/// classifier (not a second join) answers the pane.
pub(crate) fn reading() -> Result<Value, String> {
    let home = crate::paths::AgentsHome::from_env();
    let reg = crate::state::load_registry(&home.registry_json())
        .map_err(|e| format!("registry unreadable: {e}"))?;
    let mut value = reading_with(&reg, Some(&home.manifests_dir()))?;
    let now = crate::claims::now_ms();
    let snapshot = crate::claude_roster::read_all_agents_union();
    // A failed thread read never hides the pane rows already read. Its own
    // reachability is a SEPARATE flag from the pane mux's: an unknown claude
    // listing (the roster read itself came back unknown) is as much a
    // failed read as `observe` returning Err, so either sets it false.
    let mut thread_reachable = snapshot.is_known();
    match crate::prompt_wait::observe(&home, now, &snapshot) {
        Ok(waiting) => add_thread_rows(&mut value, &waiting, now),
        Err(e) => {
            eprintln!("prompt_parked: thread prompt read failed: {e}");
            thread_reachable = false;
        }
    }
    let codex_reachable = crate::codex_approval::pending_reachable(&home);
    add_codex_rows(
        &mut value,
        &reg,
        &home,
        crate::codex_approval::pending(&home),
    );
    if let Some(obj) = value.as_object_mut() {
        obj.insert("thread_reachable".into(), json!(thread_reachable));
        obj.insert("codex_reachable".into(), json!(codex_reachable));
    }
    Ok(value)
}

/// Fold in the native thread workers past the prompt-wait bound. They have
/// no pane, so the mux scrape never sees them. A worker the scrape already
/// named keeps its pane row, which carries the answering key.
fn add_thread_rows(value: &mut Value, waiting: &[crate::prompt_wait::Waiting], now: i64) {
    let Some(rows) = value.get_mut("rows").and_then(Value::as_array_mut) else {
        return;
    };
    let named: HashSet<String> = rows
        .iter()
        .filter_map(|r| r.get("holder").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    for w in waiting
        .iter()
        .filter(|w| w.overdue(now) && !named.contains(&w.name))
    {
        let mut w = w.clone();
        w.read_dialog();
        let (holder, line) = (&w.name, w.line(now));
        rows.push(json!({
            "holder": holder, "harness": "claude", "short_id": w.short_id, "line": line,
            "source": "thread",
        }));
    }
}

/// Fold in every approval a codex thread is waiting on, with what the server
/// sent. A record whose thread has no live row is left out.
fn add_codex_rows(
    value: &mut Value,
    reg: &crate::state::Registry,
    home: &crate::paths::AgentsHome,
    records: Vec<crate::codex_approval::Record>,
) {
    let Some(rows) = value.pointer_mut("/rows").and_then(Value::as_array_mut) else {
        return;
    };
    for record in records {
        let Some(entry) = reg.entries.iter().find(|e| {
            crate::daemon::is_codex_thread_entry(e)
                && !row_terminal(&e.status)
                && e.harness_session_id.as_deref() == Some(record.thread_id.as_str())
        }) else {
            continue;
        };
        for approval in record.pending {
            let line = format!(
                "WAITING ON APPROVAL: {} (codex thread {}) asks {} in turn {} item {}, offers {} - answer in the owning session",
                entry.name,
                approval.thread_id,
                approval.headline(home),
                approval.turn_id,
                approval.item_id,
                approval.offered()
            );
            rows.push(json!({
                "holder": entry.name,
                "harness": "codex",
                "approval": approval,
                "line": line,
                "source": "codex",
            }));
        }
    }
}

/// `fno_id` to worker name and harness, for every row whose prompt a pane
/// answers. A codex thread's pane is only a viewer, so its row is absent.
fn pane_workers(reg: &crate::state::Registry) -> HashMap<&str, (&str, &str)> {
    reg.entries
        .iter()
        .filter(|e| !row_terminal(&e.status) && !crate::daemon::is_codex_thread_entry(e))
        .filter_map(|e| {
            let id = e.fno_id.as_deref().filter(|s| !s.is_empty())?;
            Some((id, (e.name.as_str(), e.harness_name())))
        })
        .collect()
}

/// The injected core of [`reading`], so the composition is testable without
/// env races over `FNO_AGENT_HOME`.
fn reading_with(
    reg: &crate::state::Registry,
    override_dir: Option<&std::path::Path>,
) -> Result<Value, String> {
    let by_fno = pane_workers(reg);
    let Some(panes) = crate::scrape::mux_pane_ls(None) else {
        return Ok(json!({"server_reachable": false, "rows": [], "unread": []}));
    };
    let mut manifests: BTreeMap<String, Option<Manifest>> = BTreeMap::new();
    let mut rows = Vec::new();
    // A holder whose own pane this beat could not classify - the manifest
    // failed to load, or the grid text itself could not be read. Distinct
    // from a holder simply absent: an absence this beat is possibly a real
    // exit, but an unread pane tells us nothing either way, so the caller
    // must never read it as "answered".
    let mut unread: Vec<String> = Vec::new();
    for row in panes {
        let Some(fno_id) = row.fno_id.as_deref() else {
            continue;
        };
        let Some((holder, harness)) = by_fno.get(fno_id) else {
            continue;
        };
        let manifest = manifests
            .entry((*harness).to_string())
            .or_insert_with(|| match load_manifest(harness, override_dir) {
                Some(Ok(m)) => Some(m),
                Some(Err(e)) => {
                    // Present-but-malformed (a bad hand-authored override)
                    // fails loud, the way the scrape sweep does - a silent
                    // skip would disable detection for the whole harness.
                    eprintln!("prompt_parked: manifest {harness} unusable: {e}");
                    None
                }
                None => None,
            })
            .as_ref();
        let Some(manifest) = manifest else {
            unread.push((*holder).to_string());
            continue;
        };
        let Some(text) = crate::scrape::mux_pane_read(None, row.pane_id) else {
            unread.push((*holder).to_string());
            continue;
        };
        if let Some(parked) = classify_pane(holder, harness, row.pane_id, manifest, &text) {
            rows.push(parked);
        }
    }
    rows.sort_by(|a, b| a.holder.cmp(&b.holder).then(a.pane_id.cmp(&b.pane_id)));
    unread.sort();
    unread.dedup();
    Ok(json!({
        "server_reachable": true,
        "rows": rows.iter().map(|r| json!({
            "holder": r.holder,
            "harness": r.harness,
            "pane_id": r.pane_id,
            "rule_id": r.rule_id,
            "prompt_head": r.prompt_head,
            "answer_key": r.answer_key,
            "line": r.line(),
            "source": "pane",
        })).collect::<Vec<_>>(),
        "unread": unread,
    }))
}

/// The worker names in one beat's `prompt_parked` reading, for the
/// enter-detection the announce keys on.
fn parked_workers(value: Option<&Value>) -> HashSet<String> {
    value
        .and_then(|v| v.get("rows"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("holder").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The attention rows the beat's change derivation folds in, so a parked
/// worker never journals as "no change".
pub(super) fn attention(data: &Map<String, Value>) -> Vec<String> {
    data.get("prompt_parked_rows")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("line").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The workers parked now that were NOT parked in the previous beat. Pure, so
/// the enter-detection is testable without a bus.
fn entered_workers(current: Option<&Value>, previous: Option<&Value>) -> Vec<String> {
    let now = parked_workers(current);
    let before = parked_workers(previous);
    let mut entered: Vec<String> = now.difference(&before).cloned().collect();
    entered.sort();
    entered
}

/// The one typed read of a beat's `prompt_parked` value - `server_reachable`
/// and `unread` past this point never walk the raw `Value` again
/// (docs/rust-style.md R1).
fn parsed(current: Option<&Value>) -> super::de::PromptParkedPayload {
    current
        .map(super::de::parse::<super::de::PromptParkedPayload>)
        .unwrap_or_default()
}

/// The holders this beat's reading could not classify (manifest unusable,
/// or the pane's own grid text unreadable). A holder named here is neither
/// confirmed parked nor confirmed clear.
fn unread_workers(current: Option<&Value>) -> HashSet<String> {
    parsed(current)
        .unread
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// Each row's holder to the source that produced it (`pane`, `thread` or
/// `codex`). A row from before this field existed - the one beat right
/// after a deploy - reads as `pane`, the only source there was before.
fn row_sources(value: Option<&Value>) -> HashMap<String, String> {
    let rows = parsed(value).rows.unwrap_or_default();
    super::de::parse_vec::<super::de::ParkedRowSource>(&rows)
        .into_iter()
        .filter_map(|r| Some((r.holder?, r.source.unwrap_or_else(|| "pane".to_string()))))
        .collect()
}

/// The workers parked in the previous beat that are NOT parked now (the
/// prompt was answered, or the worker left). Pure, symmetric to
/// [`entered_workers`], so the exit-detection a withdrawal needs is testable
/// without a bus. Withdraw a wait only when ITS OWN source was read this
/// beat: a pane holder needs `server_reachable` and not `unread`; a thread
/// holder needs `thread_reachable` (the claude listing itself, not just
/// `observe`, must have come back known); a codex holder needs
/// `codex_reachable`. A failed or unreachable source's empty rows answer
/// nothing, and reading that as "every parked worker on that source
/// answered" is exactly the false-clear this reading must never produce -
/// one source going dark must never clear a worker waiting on a different
/// one.
fn exited_workers(current: Option<&Value>, previous: Option<&Value>) -> Vec<String> {
    let now = parked_workers(current);
    let unread = unread_workers(current);
    let payload = parsed(current);
    let pane_ok = payload.server_reachable.unwrap_or(false);
    let thread_ok = payload.thread_reachable.unwrap_or(false);
    let codex_ok = payload.codex_reachable.unwrap_or(false);
    let mut exited: Vec<String> = row_sources(previous)
        .into_iter()
        .filter(|(holder, _)| !now.contains(holder))
        .filter(|(holder, source)| match source.as_str() {
            "thread" => thread_ok,
            "codex" => codex_ok,
            _ => pane_ok && !unread.contains(holder),
        })
        .map(|(holder, _)| holder)
        .collect();
    exited.sort();
    exited
}

/// Announce to the lead every worker that ENTERED a prompt this beat
/// (present now, absent from the previous beat's rows), and withdraw the
/// notice for every worker that EXITED one (the wait ended - answered, or
/// the worker simply left). Best-effort: a failed announce prints to
/// stderr and never fails the beat; the check-in lines stay the live truth
/// either way. The withdrawal is a same-subject, same-scope send:
/// [`crate::announce::announce_scope`] supersedes the prior standing row
/// by subject+scope, so a session that reads at the NEXT beat after the
/// wait ends never sees the stale notice, instead of relying on the
/// notice's own expiry alone.
pub(super) fn announce_transitions(data: &Map<String, Value>, previous_data: Option<&Value>) {
    let current = data.get("prompt_parked");
    let previous = previous_data.and_then(|p| p.get("prompt_parked"));
    let entered = entered_workers(current, previous);
    let exited = exited_workers(current, previous);
    if !entered.is_empty() {
        let rows = data
            .get("prompt_parked_rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for row in &rows {
            let Some(holder) = row.get("holder").and_then(Value::as_str) else {
                continue;
            };
            if !entered.iter().any(|h| h == holder) {
                continue;
            }
            let line = row.get("line").and_then(Value::as_str).unwrap_or(holder);
            let subject = format!("waiting on approval: {holder}");
            if let Err((_, e)) = crate::announce::announce_scope(
                ANNOUNCE_FROM,
                ANNOUNCE_SCOPE,
                &subject,
                line,
                crate::announce::DEFAULT_EXPIRES,
            ) {
                eprintln!("fno-agent lead-checkin: prompt-parked announce failed: {e}");
            }
        }
    }
    for holder in &exited {
        let subject = format!("waiting on approval: {holder}");
        // Never claim the worker answered: it may only have left (the pane
        // closed, the session ended) without anyone touching the prompt.
        // "wait ended" is true of both.
        let body = format!("{holder}'s wait ended; the notice above is withdrawn.");
        if let Err((_, e)) = crate::announce::announce_scope(
            ANNOUNCE_FROM_WITHDRAW,
            ANNOUNCE_SCOPE,
            &subject,
            &body,
            ANNOUNCE_WITHDRAW_EXPIRES,
        ) {
            eprintln!("fno-agent lead-checkin: prompt-parked withdraw failed: {e}");
        }
    }
}

/// The render: one line per parked worker, or a READER FAILED line. A clean
/// read prints nothing - the beat's silence is the good news.
pub(super) fn lines(readings: &[crate::lead_checkin::Reading]) -> Vec<String> {
    let reading = readings.iter().find(|r| r.name == "prompt_parked");
    let Some(reading) = reading else {
        return Vec::new();
    };
    if !reading.ok {
        return vec![format!("READER FAILED prompt_parked: {}", reading.error)];
    }
    reading
        .value
        .get("rows")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("line").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "lead_checkin_prompt_parked_tests.rs"]
mod tests;
