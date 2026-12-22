//! `org init --rebind-from`: move a live role to a new harness session id.
//!
//! A lead spawned as a pane and then backgrounded into the claude agent view
//! continues under a NEW session id with a new transcript, while its role row
//! and scope manifest keep the old one. The SessionStart register hook never
//! restamps a promoted row in place (it conservatively branches; backgrounding
//! drops `FNO_AGENT_SELF`, so the restamp key is gone), and `org init --force`
//! re-arms by a fresh rewrite that re-mints fno_id/created_at and drops
//! `role_grantor`, term and shape. This is the deliberate repair door: one
//! flag on the existing init action (law d-fe66560a bars a new action), the
//! operator names the move explicitly, and every other manifest and row field
//! survives byte-for-byte.

use crate::client_commands::py_repr_str;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;
use serde_json::json;
use std::path::{Path, PathBuf};
/// `org init --rebind-from OLD`: move the role named by the scope's existing
/// manifest from its current session to `new_session`. Exit 0 printed the
/// receipt; exit 2 refused with the reason on stderr and nothing was written.
pub fn run(scope: &str, new_session: &str, from: Option<&str>) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match rebind(&cwd, scope, new_session, from) {
        Ok(receipt) => {
            for line in receipt {
                println!("{line}");
            }
            0
        }
        Err(message) => {
            eprintln!("lead: {message}");
            2
        }
    }
}

/// One rebinding, on injected paths: refuse or move. The manifest rewrite
/// runs first (its expect-session guard is the authority check) and the
/// registry move second; the error on a registry failure names the split
/// state, because the next run must not guess.
pub(crate) fn rebind(
    cwd: &Path,
    scope: &str,
    new_session: &str,
    from: Option<&str>,
) -> Result<Vec<String>, String> {
    if !fno_mail::session::is_uuid_shape(new_session) {
        return Err(format!(
            "--harness-session-id needs a full 36-char session uuid, got {}: the stop hook \
             matches the manifest id against the transcript basename, and a short id matches \
             no transcript, so the gate would arm dead.",
            py_repr_str(new_session)
        ));
    }
    let root = crate::paths::space_dir(cwd);
    let manifest_path = crate::lead_state::manifest_path(&root, scope)?;
    let content = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let parsed = crate::lead_termination::parse_lead_manifest(&content)
        .ok_or_else(|| format!("manifest unreadable: {}", manifest_path.display()))?;
    let old = parsed
        .harness_session_id
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("manifest names no session: {}", manifest_path.display()))?;
    if new_session == old {
        return Err(format!(
            "the manifest already names {old}; nothing to rebind"
        ));
    }
    if let Some(from) = from {
        if from != old {
            return Err(format!(
                "--rebind-from names {from}, but the manifest names {old}: the scope's \
                 session moved under you. Re-read with `fno agent hq` before touching \
                 anything."
            ));
        }
    }
    let harness = parsed
        .harness
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "claude".to_string());
    let home = AgentsHome::from_env();
    let (folded, row_moved_to) =
        match preflight_registry(&home.registry_json(), &harness, &old, new_session) {
            Ok(folded) => (folded, None),
            Err(preflight_refusal) => {
                // A hand-off settle can move the role row to the
                // successor before the manifest restamps, so the old session's
                // row reads role-less and the preflight refuses. When the role
                // sits unambiguously on the new session, the registry leg is
                // already done and only the manifest restamps.
                let holder =
                    manifest_only_holder(&home.registry_json(), &harness, scope, &old, new_session)
                        .ok_or(preflight_refusal)?;
                (Vec::new(), Some(holder))
            }
        };
    let listed_job = (harness.as_harness() == Harness::Claude)
        .then(|| crate::claude_roster::read_all_agents_union())
        .and_then(|snapshot| {
            snapshot
                .job_for_session(new_session)
                .map(|row| row.short_id.clone())
        });
    let manifest_only = row_moved_to.is_some();
    crate::lead_state::set_manifest_fields(
        &root,
        scope,
        &[("harness_session_id", new_session)],
        Some(&old),
    )?;
    apply_registry_rebind(
        &home,
        &harness,
        &old,
        new_session,
        &folded,
        row_moved_to.as_deref(),
        listed_job.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    emit_rebind(
        &home,
        scope,
        &harness,
        &old,
        new_session,
        &manifest_path,
        manifest_only,
    );
    let mut lines = vec![
        if manifest_only {
            "lead: role rebound (manifest only; the registry row already moved)".to_string()
        } else {
            "lead: role rebound".to_string()
        },
        format!("  scope: {scope}"),
        format!("  manifest: {}", manifest_path.display()),
        format!("  session: {old} -> {new_session}"),
    ];
    for name in &folded {
        lines.push(format!("  folded stray row: {name}"));
    }
    Ok(lines)
}

fn emit_rebind(
    home: &AgentsHome,
    scope: &str,
    harness: &str,
    old: &str,
    new_session: &str,
    manifest_path: &Path,
    manifest_only: bool,
) {
    let events = crate::events::EventEmitter::new(home.events_jsonl(), "agents");
    let _ = events.emit(
        "session_id_restamped",
        &json!({
            "scope": scope,
            "harness": harness,
            "predecessor": old,
            "successor": new_session,
            "manifest": manifest_path.display().to_string(),
            "cause": if manifest_only {
                "org_init_rebind_from_manifest_only"
            } else {
                "org_init_rebind_from"
            },
        }),
    );
}

/// Preflight the registry BEFORE any write: exactly one row must name the
/// old session and hold the role, and no roled stray may already sit on the
/// new session. Returns the retiring (foldable stray) names.
fn preflight_registry(
    path: &Path,
    harness: &str,
    old: &str,
    new_session: &str,
) -> Result<Vec<String>, String> {
    let reg = crate::state::load_registry(path).map_err(|e| format!("registry unreadable: {e}"))?;
    let holders: Vec<&crate::state::RegistryEntry> = reg
        .entries
        .iter()
        .filter(|e| {
            e.harness.as_deref() == Some(harness) && e.harness_session_id.as_deref() == Some(old)
        })
        .collect();
    match holders[..] {
        [] => Err(
            "no registry row names the old session; the role row is gone or already moved"
                .to_string(),
        ),
        [one] => {
            if one.role_scope.as_deref().is_none_or(|s| s.is_empty()) {
                return Err(format!(
                    "the row on the old session ({}) holds no role; nothing to move",
                    one.name
                ));
            }
            let strays = stray_names_in(&reg.entries, harness, new_session);
            for name in &strays {
                let roled = reg
                    .entries
                    .iter()
                    .find(|e| &e.name == name)
                    .and_then(|e| e.role_scope.as_deref())
                    .is_some_and(|s| !s.is_empty());
                if roled {
                    return Err(format!(
                        "session {new_session} already has a roled row ({name})"
                    ));
                }
            }
            Ok(strays)
        }
        _ => Err(format!(
            "{} rows name the old session; rebinding an ambiguous role is refused",
            holders.len()
        )),
    }
}

/// Move the one role row from `old` to `new_session` under the registry
/// write lock. Folds stray un-roled rows already sitting on `new_session`
/// (the fresh row registering the backgrounded session mis-attributes the
/// live session once the role row lands); refuses a stray that holds a role.
fn apply_registry_rebind(
    home: &AgentsHome,
    harness: &str,
    old: &str,
    new_session: &str,
    folded: &[String],
    holder: Option<&str>,
    job: Option<&str>,
) -> std::io::Result<()> {
    if let Some(holder) = holder {
        stamp_moved_lineage(home, harness, new_session, old, holder, job);
        Ok(())
    } else {
        move_registry_row(home, harness, old, new_session, folded, job).map_err(|e| std::io::Error::other(format!(
            "registry move failed after the manifest rewrite: {e}; the manifest now names {new_session} but the row still names {old}"
        )))
    }
}

fn move_registry_row(
    home: &AgentsHome,
    harness: &str,
    old: &str,
    new_session: &str,
    retiring: &[String],
    job: Option<&str>,
) -> Result<(), String> {
    let path = home.registry_json();
    let retire: std::collections::BTreeSet<String> = retiring.iter().cloned().collect();
    crate::state::update_registry_retiring(&path, &retire, |reg| {
        // Fold first: re-check each stray's role under the lock (the
        // preflight read is stale by then), carry its name onto the holder's
        // aliases, then remove it. An alias keeps mail and resolve_agent
        // answering the label the backgrounded session registered under.
        let mut folded_aliases: Vec<String> = Vec::new();
        let mut transcript = None;
        for name in retiring {
            let Some(pos) = reg.entries.iter().position(|e| &e.name == name) else {
                continue;
            };
            if reg.entries[pos]
                .role_scope
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            {
                return Err(format!(
                    "stray row {name} gained a role under the lock; rerun the rebind"
                ));
            }
            let stray = reg.entries.remove(pos);
            if stray.harness_session_id.as_deref() == Some(new_session) {
                transcript = stray.transcript_path;
            }
            folded_aliases.push(stray.name);
        }
        let mut holder = Vec::new();
        for (i, e) in reg.entries.iter().enumerate() {
            if e.harness.as_deref() == Some(harness) && e.harness_session_id.as_deref() == Some(old)
            {
                holder.push(i);
            }
        }
        let holder_idx = match holder[..] {
            [i] => i,
            _ => return Err("the row set changed under the lock; rerun the rebind".to_string()),
        };
        {
            let row = &mut reg.entries[holder_idx];
            if !row.predecessor_session_ids.iter().any(|p| p == old) {
                row.predecessor_session_ids.push(old.to_string());
            }
            for alias in &folded_aliases {
                if !row.aliases.contains(alias) {
                    row.aliases.push(alias.clone());
                }
            }
            row.harness_session_id = Some(new_session.to_string());
            if transcript.is_some() {
                row.transcript_path = transcript;
            }
            if harness.as_harness() == Harness::Claude && row.mux.is_none() {
                let lead = new_session
                    .split('-')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let stale = old.split('-').next().unwrap_or("").to_ascii_lowercase();
                if job.is_some() || row.short_id.is_empty() || row.short_id == stale {
                    row.short_id = job.unwrap_or(&lead).to_string();
                }
            }
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?
}

/// The row that already holds this scope's role on the new session, when the
/// whole move is unambiguous: at most one row names the old session, and
/// exactly one row anywhere on this harness holds the role and sits on the
/// new session. This is the split state a hand-off settle leaves when it
/// moves the role before the manifest restamps (the dry-run launch incident): the preflight's
/// role-less-old-row refusal with the registry leg already done.
fn manifest_only_holder(
    path: &Path,
    harness: &str,
    scope: &str,
    old: &str,
    new_session: &str,
) -> Option<String> {
    let reg = crate::state::load_registry(path).ok()?;
    let old_rows = reg
        .entries
        .iter()
        .filter(|e| {
            e.harness.as_deref() == Some(harness) && e.harness_session_id.as_deref() == Some(old)
        })
        .count();
    if old_rows > 1 {
        return None;
    }
    let holders: Vec<&crate::state::RegistryEntry> = reg
        .entries
        .iter()
        .filter(|e| e.harness.as_deref() == Some(harness) && e.role_scope.as_deref() == Some(scope))
        .collect();
    match holders[..] {
        [one] if one.harness_session_id.as_deref() == Some(new_session) => Some(one.name.clone()),
        _ => None,
    }
}

/// Stamp the provenance the registry move would have written. The manifest
/// already names the successor and lineage is provenance, not authority, so
/// this is best-effort: a failure leaves the split the receipt names.
fn stamp_moved_lineage(
    home: &AgentsHome,
    harness: &str,
    new_session: &str,
    old: &str,
    holder_name: &str,
    job: Option<&str>,
) {
    let path = home.registry_json();
    // Best-effort by design: lineage is provenance, not authority, and the
    // receipt names the split when the stamp fails.
    let _lineage =
        crate::state::update_registry_retiring(&path, &std::collections::BTreeSet::new(), |reg| {
            for row in &mut reg.entries {
                if row.name == holder_name
                    && row.harness_session_id.as_deref() == Some(new_session)
                    && !row.predecessor_session_ids.iter().any(|p| p == old)
                {
                    row.predecessor_session_ids.push(old.to_string());
                    if harness.as_harness() == Harness::Claude && row.mux.is_none() {
                        let stale = old.split('-').next().unwrap_or("").to_ascii_lowercase();
                        if job.is_some() || row.short_id.is_empty() || row.short_id == stale {
                            row.short_id = job
                                .unwrap_or(new_session)
                                .split('-')
                                .next()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                        }
                    }
                }
            }
            Ok::<(), String>(())
        });
}

fn stray_names_in(
    entries: &[crate::state::RegistryEntry],
    harness: &str,
    new_session: &str,
) -> Vec<String> {
    entries
        .iter()
        .filter(|e| {
            e.harness.as_deref() == Some(harness)
                && e.harness_session_id.as_deref() == Some(new_session)
                && e.role_scope.as_deref().is_none_or(|s| s.is_empty())
        })
        .map(|e| e.name.clone())
        .collect()
}

#[cfg(test)]
#[path = "lead_rebind_tests.rs"]
mod tests;
