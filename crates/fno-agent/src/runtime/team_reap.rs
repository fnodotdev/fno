//! The dead-team sweep: a manifest-only team whose holder session is
//! proven dead leaves its territory. The org (`org_vacancies`) DETECTS
//! these teams; this module is the REMEDY, run by the daemon retire arm and
//! the manual `fno agent registry reap` command. A vacate hands territory back, so it
//! refuses over guessing: holder death and territory emptiness are both
//! re-checked under the manifest flock and the registry lock before anything
//! is removed.

use crate::harness::{AsHarness, Harness};
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::claude_roster::ClaudeAgentsSnapshot;

/// Is the manifest's holder session dead? One function so the org and the
/// sweep cannot disagree about who is dead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HolderVerdict {
    /// Positive death evidence; the string is the receipt.
    Dead(String),
    /// The holder answers live; the team keeps.
    Live(String),
    /// No witness answered; the team keeps and the reason is named.
    Unknown(String),
}

/// The one non-claude answer, so the verdict and the callers that skip the
/// roster read for a predetermined case cannot drift apart on the wording.
pub(crate) fn no_witness_reason(harness: Option<&str>) -> Option<String> {
    harness
        .filter(|h| !h.is_empty() && h.as_harness() != Harness::Claude)
        .map(|h| format!("no death witness for harness {h}"))
}

/// Order matters: the roster witness (a) answers first because it needs no
/// transcript, then presence in a non-terminal state reads live, then the
/// transcript witness (b) fires only on a KNOWN, warning-free roster - a
/// partial list could hide the row, and absence from it is not death. The
/// absence proof is the shared predicate, so it cannot diverge between the
/// readers that apply it. Absence plus a quiet transcript is NOT death: a
/// machine reboot empties the roster and lets every transcript go quiet
/// while its sessions stay resumable, so the verdict names the orphan for
/// the org instead of handing the sweep a death receipt. Only
/// `claude_death_reason`'s positive witnesses (terminal roster state, gone
/// roster pid) read Dead.
pub(crate) fn holder_verdict(
    harness: Option<&str>,
    session: &str,
    snapshot: &ClaudeAgentsSnapshot,
    transcript_age_s: &dyn Fn(&str) -> Option<i64>,
    window_s: i64,
) -> HolderVerdict {
    if let Some(reason) = no_witness_reason(harness) {
        return HolderVerdict::Unknown(reason);
    }
    // The synthesized holder is a query object, never a minted row; built
    // exactly as org_vacancies does today so both readers key identically.
    let mut holder = crate::state::RegistryEntry::new(
        Some(session.to_string()),
        crate::state::Lineage::captured((None, None, None)),
    );
    holder.harness = Some("claude".into());
    if let Some(reason) = crate::daemon::row_death_reason(&holder, snapshot) {
        return HolderVerdict::Dead(reason);
    }
    let row_id = crate::daemon::roster_death::claude_row_id(&holder);
    if let Some(row) = row_id.as_deref().and_then(|id| snapshot.find(id)) {
        let word = row.state.clone().unwrap_or_else(|| "listed".to_string());
        return HolderVerdict::Live(format!("roster {word}"));
    }
    if !crate::daemon::roster_death::claude_row_provably_absent(Some(snapshot), row_id.as_deref()) {
        // Either the row IS listed (non-terminal state, live pid) or the
        // read cannot prove absence. Name which.
        if !snapshot.is_known() {
            return HolderVerdict::Unknown("roster unreadable".to_string());
        }
        let warnings = snapshot.warning_text();
        if !warnings.is_empty() {
            return HolderVerdict::Unknown(format!("roster partial: {warnings}"));
        }
        let word = row_id
            .as_deref()
            .and_then(|id| snapshot.find(id))
            .and_then(|row| row.state.clone())
            .unwrap_or_else(|| "listed".to_string());
        return HolderVerdict::Live(format!("roster {word}"));
    }
    let Some(age) = transcript_age_s(session) else {
        return HolderVerdict::Unknown("transcript not found".to_string());
    };
    if age > window_s {
        HolderVerdict::Unknown(format!(
            "absent from the roster; transcript quiet {age}s > window {window_s}s; silence is not death"
        ))
    } else {
        HolderVerdict::Live(format!("transcript quiet {age}s <= {window_s}s"))
    }
}

/// Has the team outlived the window? `None` when the manifest has no
/// parsable `created_at`, which the reaper keeps and the org lists.
pub(crate) fn team_outlived_window(
    content: &str,
    now: DateTime<Utc>,
    window_s: i64,
) -> Option<bool> {
    crate::claude_adopt::manifest_field(content, "created_at")
        .and_then(|c| DateTime::parse_from_rfc3339(&c).ok())
        .map(|c| {
            now.signed_duration_since(c.with_timezone(&Utc))
                .num_seconds()
                > window_s
        })
}

/// One pass of the dead-team sweep. Every candidate lands in exactly one
/// bucket: `vacated` (applied when `apply`, projected only otherwise),
/// `kept` with its reason, or the whole sweep lands in `unread` when the
/// registry could not be read - a failed read never vacates.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct TeamReap {
    pub vacated: Vec<VacatedRole>,
    pub kept: Vec<KeptRole>,
    pub unread: Option<String>,
    /// Team-name records dropped (or would-drop, dry run) by the sweep's
    /// prune of `team_names.json`: scopes with no live team or a mismatched
    /// holder session.
    #[serde(default)]
    pub names_pruned: Vec<String>,
    /// Successions reverted (or would-revert, dry run): a successor that died
    /// unbound past the window, its team restored to the predecessor.
    #[serde(default)]
    pub successions_reverted: Vec<crate::team_names::RevertedSuccession>,
    /// Pending successions the sweep kept, with the reason (a live successor).
    #[serde(default)]
    pub successions_kept: Vec<String>,
}

/// A team this sweep vacated (or would vacate, under a dry run).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VacatedRole {
    pub scope: String,
    pub level: Option<u32>,
    pub manifest_path: String,
    pub holder_session: Option<String>,
    /// The death receipt: which witness answered and what it saw.
    pub evidence: String,
    /// The live team one rung up that takes the territory, else `operator`.
    /// The sweep grants nothing; territory falls back by construction.
    pub inheritor: String,
    /// Terminal rows whose stale team fields cleared in the vacate's
    /// registry write. Empty under a dry run.
    pub cleared_rows: Vec<String>,
}

/// A team this sweep kept, with the reason nothing was written.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeptRole {
    pub scope: String,
    pub reason: String,
}

#[allow(clippy::too_many_arguments)]
pub fn sweep(
    root: &Path,
    registry_path: &Path,
    cwd: &Path,
    events: &crate::events::EventEmitter,
    apply: bool,
    roster: &dyn Fn() -> ClaudeAgentsSnapshot,
    transcript_age_s: &dyn Fn(&str) -> Option<i64>,
    now: DateTime<Utc>,
) -> TeamReap {
    // Three check-in intervals: the reap window, apart from the verdict close window.
    let window_s = 3 * crate::lead_verdict_inputs::checkin_interval_secs(cwd);
    let live = match crate::territory::live_teams(registry_path) {
        Ok(live) => live,
        Err(e) => {
            return TeamReap {
                unread: Some(e.0),
                ..Default::default()
            }
        }
    };
    let held_keys: std::collections::BTreeSet<String> = live
        .iter()
        .map(|c| crate::lead_state::territory_key(&c.scope))
        .collect();
    let manifests = crate::lead_state::collect_lead_manifests(root);
    let superseded = crate::lead_state::superseded_manifests(&manifests);
    let mut roster_read: Option<ClaudeAgentsSnapshot> = None;
    let mut out = TeamReap::default();
    let mut dead: Vec<VacatedRole> = Vec::new();
    for (path, content) in &manifests {
        let Some(scope) = crate::claude_adopt::manifest_field(content, "role_scope") else {
            continue;
        };
        if superseded.contains(path) {
            continue;
        }
        // A live row holding the territory (a split team, a succession successor)
        // is never a candidate, whatever the manifest names.
        let key = crate::lead_state::territory_key(&scope);
        if held_keys.contains(&key) {
            continue;
        }
        let mut keep = |reason: String| {
            out.kept.push(KeptRole {
                scope: scope.clone(),
                reason,
            })
        };
        let Some(session) = crate::claude_adopt::manifest_field(content, "harness_session_id")
        else {
            keep("manifest names no holder session".to_string());
            continue;
        };
        let harness = crate::claude_adopt::manifest_field(content, "harness");
        // Same laziness contract as the org: a non-claude harness has a
        // predetermined verdict, so it spends no roster read.
        if let Some(reason) = no_witness_reason(harness.as_deref()) {
            keep(reason);
            continue;
        }
        let snapshot = roster_read.get_or_insert_with(roster);
        let evidence = match holder_verdict(
            harness.as_deref(),
            &session,
            snapshot,
            transcript_age_s,
            window_s,
        ) {
            crate::team_reap::HolderVerdict::Dead(evidence) => evidence,
            crate::team_reap::HolderVerdict::Live(reason) => {
                keep(reason);
                continue;
            }
            crate::team_reap::HolderVerdict::Unknown(reason) => {
                keep(reason);
                continue;
            }
        };
        let team_age = team_outlived_window(content, now, window_s);
        match team_age {
            Some(true) => {}
            Some(false) => {
                keep("teamed inside the window".to_string());
                continue;
            }
            None => {
                keep("manifest has no parsable created_at".to_string());
                continue;
            }
        }
        let level =
            crate::claude_adopt::manifest_field(content, "role_level").and_then(|v| v.parse().ok());
        let inheritor = inheritor_for(level, &scope, &live, cwd);
        dead.push(VacatedRole {
            scope,
            level,
            manifest_path: path.display().to_string(),
            holder_session: Some(session),
            evidence,
            inheritor,
            cleared_rows: Vec::new(),
        });
    }
    if apply {
        for v in dead {
            match vacate(
                Path::new(&v.manifest_path),
                &v.scope,
                v.holder_session.as_deref(),
                registry_path,
                &v.evidence,
                &v.inheritor,
                events,
            ) {
                Ok(cleared_rows) => out.vacated.push(VacatedRole { cleared_rows, ..v }),
                Err(reason) => out.kept.push(KeptRole {
                    scope: v.scope.clone(),
                    reason,
                }),
            }
        }
    } else {
        // A dry run reports the same list and removes and emits nothing.
        out.vacated = dead;
    }
    out
}

/// The vacate, in the spawn path's own lock order: REGISTRY FIRST, then the
/// manifest flock. The teamed spawn path arms its manifest from inside its
/// `update_registry` closure (`dispatch.py` `_write`), so this reaper must
/// never hold the manifest lock while waiting for the registry lock - that
/// AB/BA ordering would deadlock both operations. Under the registry lock a
/// non-terminal row holding the scope refuses the whole vacate; stale team
/// fields on terminal rows clear. Then, under the manifest flock: re-read
/// the manifest and refuse a successor armed mid-sweep, rename the manifest
/// to `<name>.md.vacated` (kept, so a boot revival that re-seats the holder
/// can restore the role) and remove the cancel sentinel, and journal one
/// `agent_team_vacated` with
/// cause `holder_dead`. A refusal at the registry write touches nothing; a
/// refusal at the manifest re-read leaves the manifest standing.
pub(crate) fn vacate(
    manifest_path: &Path,
    scope: &str,
    expect_session: Option<&str>,
    registry_path: &Path,
    evidence: &str,
    inheritor: &str,
    events: &crate::events::EventEmitter,
) -> Result<Vec<String>, String> {
    let key = crate::lead_state::territory_key(scope);
    let claims = |e: &crate::state::RegistryEntry| {
        e.role_scope
            .as_deref()
            .map(|s| crate::lead_state::territory_key(s) == key)
            .unwrap_or(false)
    };
    let mut cleared: Vec<String> = Vec::new();
    let mut refused: Option<String> = None;
    let write = crate::state::update_registry(registry_path, |reg| {
        if let Some(row) = reg
            .entries
            .iter()
            .find(|e| !crate::lead_state::is_terminal(e) && claims(e))
        {
            refused = Some(format!("row {} took the scope mid-sweep", row.name));
            return;
        }
        for row in reg
            .entries
            .iter_mut()
            .filter(|e| crate::lead_state::is_terminal(e) && claims(e))
        {
            row.role_level = None;
            row.role_scope = None;
            row.role_grantor = None;
            cleared.push(row.name.clone());
        }
    });
    if let Some(reason) = refused {
        return Err(reason);
    }
    write.map_err(|e| format!("registry write refused: {e}"))?;
    let lock_path = manifest_path.with_extension("md.lock");
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let lock = crate::chokepoint::take(&crate::chokepoint::TEAM_REAP, &lock_path)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let content = fs::read_to_string(manifest_path)
            .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
        let named = crate::claude_adopt::manifest_field(&content, "harness_session_id");
        if let (Some(expect), Some(named)) = (expect_session, named.as_deref()) {
            if named != expect {
                return Err(format!(
                    "refusing to vacate {scope:?}: the manifest now names session {named}, not {expect}"
                ));
            }
        }
        let grantor = crate::claude_adopt::manifest_field(&content, "role_grantor");
        let level = crate::claude_adopt::manifest_field(&content, "role_level")
            .and_then(|v| v.parse::<u32>().ok());
        // The manifest is renamed aside, never destroyed: a boot revival
        // that re-seats this holder reads the role grant back out of the
        // .vacated file. A failed rename refuses the whole vacate (the role
        // is kept and retried next pass) rather than leave the manifest
        // standing as an always-again candidate.
        let vacated_path = match manifest_path.file_name() {
            Some(name) => {
                manifest_path.with_file_name(format!("{}.vacated", name.to_string_lossy()))
            }
            None => {
                return Err(format!(
                    "cannot vacate {}: the manifest has no file name",
                    manifest_path.display()
                ))
            }
        };
        fs::rename(manifest_path, &vacated_path)
            .map_err(|e| format!("cannot set aside {}: {e}", manifest_path.display()))?;
        let cancelled = manifest_path.with_extension("cancelled");
        if cancelled.is_file() {
            let _ = fs::remove_file(&cancelled);
        }
        let _ = events.emit(
            "agent_team_vacated",
            &serde_json::json!({
                "scope": scope, "level": level, "holder_session": expect_session,
                "grantor": grantor, "cause": "holder_dead",
                "evidence": evidence, "inheritor": inheritor,
                "manifest_vacated": vacated_path.display().to_string(),
            }),
        );
        Ok(cleared)
    })();
    drop(lock);
    result
}

/// The live team one rung up that inherits the territory: for a level-2
/// scope, the level-1 team over the single project every member belongs to
/// (graph read); for level 1, the level-0 team containing it; else
/// `operator`. Mirrors the org's `find_presiding_team`. The sweep never
/// teams anyone; territory falls back to its project by construction.
fn inheritor_for(
    level: Option<u32>,
    scope: &str,
    live: &[crate::territory::Team],
    cwd: &Path,
) -> String {
    presiding_holder(level, scope, live, cwd).unwrap_or_else(|| "operator".to_string())
}

/// The holder of the live team one rung above `scope`, or None. `lead done`
/// and `lead escalate` read the same rung rule the sweep's inheritor does.
pub(crate) fn presiding_holder(
    level: Option<u32>,
    scope: &str,
    live: &[crate::territory::Team],
    cwd: &Path,
) -> Option<String> {
    let members = |s: &str| -> Vec<String> {
        s.split(',')
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .collect()
    };
    match level {
        Some(2) => {
            let entries = crate::territory::graph_entries(cwd).unwrap_or_default();
            let project_of = |member: &str| {
                entries
                    .iter()
                    .find(|e| e.get("id").and_then(serde_json::Value::as_str) == Some(member))
                    .and_then(|e| e.get("project").and_then(serde_json::Value::as_str))
                    .filter(|p| !p.is_empty())
            };
            let projects: std::collections::BTreeSet<&str> = members(scope)
                .iter()
                .filter_map(|m| project_of(m))
                .collect();
            if projects.len() != 1 {
                return None;
            }
            let project = crate::territory::canonical_scope(projects.into_iter().next()?);
            live.iter()
                .find(|c| c.level == 1 && c.scope == project)
                .map(|c| c.holder.clone())
        }
        Some(1) => live
            .iter()
            .find(|c| c.level == 0 && members(&c.scope).iter().any(|m| m == scope))
            .map(|c| c.holder.clone()),
        _ => None,
    }
}

/// Production transcript-age seam: seconds since the session's claude
/// transcript was last written. `None` is "no transcript", never "fresh".
/// Public: the `fno-agent` bin client's `reap` command runs the sweep with it.
pub fn transcript_age_now(session: &str) -> Option<i64> {
    let path = crate::claude_drive::find_transcript(session)?;
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let anchor = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    // Awake time only: a transcript last written before this boot idles from
    // the boot, never through the powered-off stretch.
    Some(crate::awake_idle_secs(anchor, now))
}

/// The daemon arm and manual command entry: resolve the spaces root, registry
/// and events paths from `home`, the window from `cwd`'s config.
pub fn production_sweep(home: &crate::paths::AgentsHome, cwd: &Path, apply: bool) -> TeamReap {
    let events = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let mut out = sweep(
        &crate::paths::spaces_root(),
        &home.registry_json(),
        cwd,
        &events,
        apply,
        &crate::claude_roster::read_all_agents_union,
        &transcript_age_now,
        Utc::now(),
    );
    // The succession revert runs BEFORE the prune: a pending record whose
    // successor died unbound restores its predecessor's session, so the prune's
    // own live-team rule judges the reverted state, not the pre-revert
    // limbo.
    let window_s = 3 * crate::lead_verdict_inputs::checkin_interval_secs(cwd);
    match crate::team_names::revert_stale_pending(
        &home.team_names_json(),
        &home.registry_json(),
        Utc::now(),
        window_s,
        apply,
    ) {
        Ok((reverted, kept)) => {
            if apply {
                for r in &reverted {
                    let _ = events.emit(
                        "team_succession_reverted",
                        &serde_json::json!({
                            "scope": r.scope, "successor_name": r.successor_name,
                            "predecessor_name": r.predecessor_name,
                            "predecessor_session": r.predecessor_session,
                            "evidence": r.evidence,
                        }),
                    );
                    crate::succession_txn::rolled_back(r);
                }
            }
            out.successions_reverted = reverted;
            out.successions_kept = kept;
        }
        Err(e) => eprintln!("team-reap: succession revert: {e}"),
    }
    // The name prune reads the same live-team truth the sweep judged with:
    // a record whose scope has no live team (a stale `fno agent hq` or
    // `reclaim_team` grant, a reaped lead) is the machine sweep's to drop
    // (laws d-b97b70eb, d-3e73d257), not a hand edit.
    let pruned = if apply {
        crate::team_names::prune(&home.team_names_json(), &home.registry_json())
    } else {
        crate::team_names::prune_dry(&home.team_names_json(), &home.registry_json())
    };
    out.names_pruned = pruned.unwrap_or_else(|e| {
        eprintln!("team-reap: team names: {e}");
        Vec::new()
    });
    // Land this machine's name history on the fleet ledger, so a machine
    // that names nobody for a while still burns its names for its peers.
    if apply {
        if let Err(e) = crate::team_names::history_sync(&home.team_names_json()) {
            eprintln!("team-reap: name ledger: {e}");
        }
    }
    out
}

#[cfg(test)]
#[path = "team_reap_tests.rs"]
mod tests;
