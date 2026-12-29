//! Children fno-agent spawns for lifecycle actions: the bounded
//! `claude stop`; and the all-source token heal, native now. One module
//! answers one question - how every such child runs (cwd pinning, bounds,
//! output contract) - so a dead daemon cwd cannot take them all down at once
//! (: a daemon lazy-started from a worktree the reaper later deleted
//! kept that deleted cwd forever, and every child that inherited it died at
//! getcwd, leaving finished workers unstopable and holding fleet slots).

use crate::harness::Harness;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::client_commands::{backfill_row_aliases, is_identity_token, py_repr_str};

/// The cwd a lifecycle child inherits: this process's cwd while getcwd still
/// resolves, else `fallback`, else the temp dir. These children need no
/// particular directory, only an existing one.
pub(crate) fn lifecycle_child_cwd_from(cwd: std::io::Result<PathBuf>, fallback: &Path) -> PathBuf {
    cwd.unwrap_or_else(|_| {
        if fallback.is_dir() {
            fallback.to_path_buf()
        } else {
            std::env::temp_dir()
        }
    })
}

pub(crate) fn lifecycle_child_cwd(fallback: &Path) -> PathBuf {
    lifecycle_child_cwd_from(std::env::current_dir(), fallback)
}

/// Run `claude stop <short>`, refusing to wait past `timeout`. `kill_on_drop`:
/// on timeout the `output()` future is dropped, so the hung child does not
/// keep running past the deadline this call gave up at (self-review finding:
/// this was hand-duplicated at the RPC call site in daemon.rs; one shared
/// helper now backs both).
pub(crate) async fn bounded_claude_stop(
    short: &str,
    timeout: Duration,
) -> Result<std::io::Result<std::process::Output>, tokio::time::error::Elapsed> {
    bounded_claude_stop_in(short, timeout, None).await
}

/// The same stop, pinned to one claude account root. A session born under an
/// isolated account is invisible to the ambient root, so a stop sent there
/// exits nonzero and leaves the session running.
pub(crate) async fn bounded_claude_stop_in(
    short: &str,
    timeout: Duration,
    config_dir: Option<&Path>,
) -> Result<std::io::Result<std::process::Output>, tokio::time::error::Elapsed> {
    bounded_claude_job_action_in("stop", short, timeout, config_dir).await
}

/// `claude <action> <short>` for a job action such as `stop` or `rm`, with the
/// same cwd pin, account root and bound as the stop.
pub(crate) async fn bounded_claude_job_action_in(
    action: &str,
    short: &str,
    timeout: Duration,
    config_dir: Option<&Path>,
) -> Result<std::io::Result<std::process::Output>, tokio::time::error::Elapsed> {
    let mut command = tokio::process::Command::new("claude");
    command
        .arg(action)
        .arg(short)
        .current_dir(lifecycle_child_cwd(
            crate::paths::AgentsHome::from_env().root(),
        ))
        .kill_on_drop(true);
    if let Some(dir) = config_dir {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    tokio::time::timeout(timeout, command.output()).await
}

fn helper_registry_path(registry_path: &Path) -> std::io::Result<PathBuf> {
    let absolute = if registry_path.is_absolute() {
        registry_path.to_path_buf()
    } else {
        std::env::current_dir()?.join(registry_path)
    };
    if let Ok(canonical) = fs::canonicalize(&absolute) {
        return Ok(canonical);
    }
    if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
        if let Ok(canonical_parent) = fs::canonicalize(parent) {
            return Ok(canonical_parent.join(name));
        }
    }
    Ok(absolute)
}

/// Resolve `token` against the registry and every harness store as one
/// namespace, adopting one unique store-only session on a registry miss.
///
/// `Ok(Some(row))` on resolution, `Ok(None)` only on a clean miss, and
/// `Err(msg)` on ambiguity or unavailable coverage.
pub(crate) fn heal_token(token: &str, registry_path: &Path) -> Result<Option<Value>, String> {
    let registry_path = helper_registry_path(registry_path).map_err(|exc| {
        format!(
            "cannot safely resolve token {} because the registry path does not resolve: {exc}. Use the full session id.",
            py_repr_str(token)
        )
    })?;
    let healed = crate::store_heal::heal_all_sources(token, &registry_path)
        .map_err(|err| err.message().to_string())?;
    let Some(mut row) = healed else {
        return Ok(None);
    };
    finish_healed_row(token, &mut row)?;
    recover_onto_healed_row(
        &mut row,
        &registry_path,
        &crate::claude_ask::ClaudeHome::from_env().projects_dir(),
    );
    Ok(Some(row))
}

/// A healed row skipped `load_registry_entries`, so it gets that loader's
/// alias reconciliation here; a row with no well-formed harness refuses as
/// incomplete rather than failing three frames later.
fn finish_healed_row(token: &str, row: &mut Value) -> Result<(), String> {
    let incomplete = || {
        format!(
            "cannot safely resolve token {} because the healer returned an incomplete row. Use the full session id.",
            py_repr_str(token)
        )
    };
    let obj = row.as_object_mut().ok_or_else(incomplete)?;
    backfill_row_aliases(obj, false);
    if !is_identity_token(obj.get("harness").and_then(Value::as_str)) || !obj.contains_key("name") {
        return Err(incomplete());
    }
    Ok(())
}

/// Fill a freshly healed bare claude row with the route its transcript's
/// birth identity proves, so `fno agent registry adopt` records the route at the
/// heal door instead of at the first relaunch. Acts only on a claude row
/// that records no route and no launch account; every miss (no transcript,
/// an Anthropic birth, no usable route file, a failed write) leaves the row
/// exactly as the healer wrote it - a refusal here belongs to the relaunch,
/// not to adopt.
fn recover_onto_healed_row(row: &mut Value, registry_path: &Path, projects: &Path) {
    if row
        .get("harness")
        .and_then(Value::as_str)
        .map(Harness::parse)
        != Some(Harness::Claude)
    {
        return;
    }
    let non_empty = |k: &str| {
        row.get(k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    if non_empty("route_settings_path") || non_empty("launch_account") {
        return;
    }
    let Some(sid) = ["claude_session_uuid", "harness_session_id"]
        .iter()
        .find_map(|k| non_empty(k).then(|| row[k].as_str().unwrap_or_default().to_string()))
    else {
        return;
    };
    let pins = crate::resume_pin::RowPins::from_json(row);
    let Ok(Some(r)) = crate::route_recovery::recover(pins, &sid, projects) else {
        return;
    };
    if crate::route_recovery::persist(registry_path, &sid, &r).is_ok() {
        row["route_settings_path"] = Value::String(r.route_settings_path.clone());
        row["provider"] = Value::String(r.provider.clone());
        row["requested_model"] = Value::String(r.model.clone());
        row["launch_account"] = Value::String("default".into());
    }
}

#[cfg(test)]
#[path = "lifecycle_child_tests.rs"]
mod tests;
