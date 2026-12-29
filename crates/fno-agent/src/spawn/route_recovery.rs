//! The route a bare row's session launched on, recovered from evidence.
//!
//! A registry row that records no model, provider or route (an adopted row,
//! or one whose fields never healed) would resume on the account default.
//! The transcript's birth identity names the model the session was born to
//! serve; the recorded route settings name the provider and carry the route
//! file. Recovery answers with that route or refuses by name - never a
//! default-endpoint launch.

use std::path::{Path, PathBuf};

/// The route a bare row's session launched on, ready to record and to ride
/// the relaunch argv as `--settings`.
#[derive(Debug, Clone)]
pub struct Recovered {
    pub provider: String,
    pub model: String,
    pub route_settings_path: String,
}

/// The newest usable recorded route file for `provider` + `model`.
///
/// A file qualifies when its env names the model, its stamp names the
/// provider, it carries no top-level `sandbox` block (a sandbox names one
/// spawn's worktree paths), it carries no worker's own identity (the name and
/// the git author of one session) and [`crate::reentry::validate_route_settings`]
/// still accepts it. Newest by mtime wins - a content-addressed file is
/// written once, so its mtime is when that composition first appeared - and
/// ties break by the greater file name so the pick is deterministic.
pub fn route_file_for(provider: &str, model: &str) -> Option<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for (path, v) in crate::claude_adopt::route_settings_files() {
        let Some(env) = v.get("env").and_then(|e| e.as_object()) else {
            continue;
        };
        if env.get("ANTHROPIC_MODEL").and_then(|m| m.as_str()) != Some(model) {
            continue;
        }
        if env.get("FNO_ROUTE_PROVIDER").and_then(|p| p.as_str()) != Some(provider) {
            continue;
        }
        if v.get("sandbox").is_some()
            || env
                .keys()
                .any(|key| crate::route_settings::is_identity_key(key))
        {
            continue;
        }
        let path_str = path.to_string_lossy().to_string();
        if crate::reentry::validate_route_settings(&path_str).is_err() {
            continue;
        }
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((mtime, path));
    }
    pick_newest(candidates)
}

/// Newest by mtime, ties by the greater path. Pure so the tie-break is
/// testable without mtime surgery.
fn pick_newest(candidates: Vec<(std::time::SystemTime, PathBuf)>) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for (mtime, path) in candidates {
        let better = match &best {
            None => true,
            Some((bt, bp)) => mtime > *bt || (mtime == *bt && path > *bp),
        };
        if better {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, p)| p)
}

/// Which recorded route did this bare row's session launch on?
///
/// `Ok(None)` means nothing to restore: the session resolves on its own
/// evidence (an Anthropic birth, no transcript, or a row that already
/// answers). `Err` is the refusal text resume_pin named - a route the
/// recorded files do not serve, so the relaunch refuses instead of guessing.
pub fn recover(
    pins: crate::resume_pin::RowPins,
    session_id: &str,
    projects: &Path,
) -> Result<Option<Recovered>, String> {
    let transcript = crate::claude_drive::find_transcript_in(projects, session_id);
    let lookup: crate::resume_pin::RouteProviderOf<'_> =
        &|m| crate::claude_adopt::provider_from_route_settings(m);
    match crate::resume_pin::resolve(Some(pins), transcript.as_deref(), false, session_id, lookup) {
        Ok(_) => Ok(None),
        Err(u) if u.lost_route.is_some() => {
            let (p, m) = u.lost_route.expect("lost_route checked above");
            match route_file_for(&p, &m) {
                Some(path) => Ok(Some(Recovered {
                    provider: p,
                    model: m,
                    route_settings_path: path.to_string_lossy().to_string(),
                })),
                None => Err(u.text),
            }
        }
        // A model the evidence names but no route file serves: refuse here
        // too - the relaunch must not land on the account default.
        Err(u) if u.model.is_some() => Err(u.text),
        // Nothing established the model at all: today's behavior, no answer.
        Err(_) => Ok(None),
    }
}

/// The session-id match `persist`, `write_fields` and the resume re-route
/// share: a row answers to any of its three recorded ids.
pub fn row_matches_session(e: &crate::state::RegistryEntry, session_id: &str) -> bool {
    e.harness_session_id.as_deref() == Some(session_id)
        || e.claude_session_uuid.as_deref() == Some(session_id)
        || e.related_session_id.as_deref() == Some(session_id)
}

/// The row that owns the session. A fork's row names its origin as the related
/// id, so a row that runs the session itself comes before one that only
/// mentions it, whatever their order.
pub fn row_of_session(entries: &[crate::state::RegistryEntry], session_id: &str) -> Option<usize> {
    entries
        .iter()
        .position(|e| e.harness_session_id.as_deref() == Some(session_id))
        .or_else(|| {
            entries
                .iter()
                .position(|e| row_matches_session(e, session_id))
        })
}

/// Write a recovered route onto the row the session id names, filling ONLY
/// empty fields. The session id is the key, never the row name, and the
/// running `model` is never stored - the birth model is the spawn's request,
/// which is what `requested_model` records. `launch_account` becomes
/// `"default"` because the transcript was found under the default root.
/// Returns whether anything changed.
pub fn persist(
    registry_path: &Path,
    session_id: &str,
    r: &Recovered,
) -> Result<bool, crate::state::StateError> {
    crate::state::update_registry(registry_path, |reg| {
        let is_blank = |s: &Option<String>| s.as_deref().is_none_or(str::is_empty);
        let row = row_of_session(&reg.entries, session_id).and_then(|at| reg.entries.get_mut(at));
        let Some(entry) = row else {
            return false;
        };
        let mut changed = false;
        // The provider slot overwrites: recovery resolves the spawn
        // contract's own route, the fact this session actually ran on,
        // while a first-party default already on the row (the adopt mint's
        // stamp or the load backfill) is provisional. Every source a row's
        // provider could carry (spawn stamp, route-settings match, this
        // recovery) derives from the same contract, so the write refines
        // toward the same value or corrects a default; it never demotes a
        // deliberate re-route (those go through write_fields).
        // Written before the fill closure is defined, which holds a borrow
        // on `changed` through its last call.
        if entry.provider.as_deref() != Some(r.provider.as_str()) {
            entry.provider = Some(r.provider.clone());
            changed = true;
        }
        let mut fill = |slot: &mut Option<String>, value: String| {
            if is_blank(slot) {
                *slot = Some(value);
                changed = true;
            }
        };
        fill(
            &mut entry.route_settings_path,
            r.route_settings_path.clone(),
        );
        fill(&mut entry.requested_model, r.model.clone());
        fill(&mut entry.launch_account, "default".to_string());
        changed
    })
}

/// The four row fields a route is made of. A re-route keeps the old ones in
/// memory, so a failed launch writes back exactly what was there, a blank
/// field included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteFields {
    pub provider: Option<String>,
    pub requested_model: Option<String>,
    pub route_settings_path: Option<String>,
    pub launch_account: Option<String>,
}

impl RouteFields {
    pub fn of(entry: &crate::state::RegistryEntry) -> Self {
        Self {
            provider: entry.provider.clone(),
            requested_model: entry.requested_model.clone(),
            route_settings_path: entry.route_settings_path.clone(),
            launch_account: entry.launch_account.clone(),
        }
    }

    pub fn apply(&self, entry: &mut crate::state::RegistryEntry) {
        entry.provider.clone_from(&self.provider);
        entry.requested_model.clone_from(&self.requested_model);
        entry
            .route_settings_path
            .clone_from(&self.route_settings_path);
        entry.launch_account.clone_from(&self.launch_account);
    }
}

/// Put `fields` on the row the session id names, in one write: the re-route
/// twin of [`persist`]. The running `model` is untouched, because the
/// relaunched process reports its own. Returns whether the row was found.
pub fn write_fields(
    registry_path: &Path,
    session_id: &str,
    fields: &RouteFields,
) -> Result<bool, crate::state::StateError> {
    crate::state::update_registry(registry_path, |reg| {
        let row = row_of_session(&reg.entries, session_id).and_then(|at| reg.entries.get_mut(at));
        let found = row.is_some();
        if let Some(entry) = row {
            fields.apply(entry);
        }
        found
    })
}

#[cfg(test)]
#[path = "route_recovery_tests.rs"]
mod tests;
