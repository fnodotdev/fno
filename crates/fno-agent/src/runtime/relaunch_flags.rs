//! The launch flags a claude job saved for itself, and what of them a
//! relaunch may carry.
//!
//! `claude respawn` replays the whole saved launch. `claude --bg --resume`
//! starts from nothing, so a relaunch that only names the session and the
//! route loses the plugin dir, the system prompt, the setting sources, the
//! MCP choice and the extra folders the worker was spawned with.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Flags that name the session or the way it starts. The relaunch sets its own.
const SESSION_FLAGS: &[&str] = &[
    "--bg",
    "--background",
    "--resume",
    "-r",
    "--continue",
    "-c",
    "--session-id",
    "--fork-session",
    "--name",
    "-n",
    "--reply-on-resume",
];

/// Flags that carry the route: the model, and the settings file that holds the
/// endpoint, the credential and the route's environment.
const ROUTE_FLAGS: &[&str] = &[
    "--model",
    "--fallback-model",
    "--settings",
    "--allow-account-switch",
];

/// Names a permission mode without `--permission-mode`.
pub(crate) const SKIPS_PERMISSIONS: &str = "--dangerously-skip-permissions";

#[derive(Deserialize)]
struct SavedJob {
    #[serde(default, rename = "respawnFlags")]
    respawn_flags: Vec<Value>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    #[serde(rename = "resumeSessionId")]
    resume_session_id: Option<String>,
}

/// Whether the saved job at `state` names other sessions and not `session`.
pub(crate) fn is_job_of_another(state: &Path, session: &str) -> bool {
    let job = std::fs::read(state)
        .ok()
        .and_then(|raw| serde_json::from_slice::<SavedJob>(&raw).ok());
    let Some(job) = job else {
        return false;
    };
    let mut named = [job.session_id, job.resume_session_id]
        .into_iter()
        .flatten()
        .peekable();
    named.peek().is_some() && !named.any(|id| id.eq_ignore_ascii_case(session))
}

/// The flags `jobs/<short>/state.json` replays on a respawn. `None` on any
/// read or parse miss, or when the job saved none.
pub(crate) fn saved_flags(state: &Path) -> Option<Vec<String>> {
    let job: SavedJob = serde_json::from_slice(&std::fs::read(state).ok()?).ok()?;
    let flags: Vec<String> = job
        .respawn_flags
        .iter()
        .filter_map(|flag| flag.as_str().map(str::to_string))
        .collect();
    (!flags.is_empty()).then_some(flags)
}

/// The value `flag` carries in `flags`, as its own token or after `=`.
pub(crate) fn flag_value<'a>(flags: &'a [String], flag: &str) -> Option<&'a str> {
    let mut tokens = flags.iter();
    while let Some(token) = tokens.next() {
        if token == flag {
            return tokens.next().map(String::as_str);
        }
        if let Some(value) = token.strip_prefix(flag).and_then(|t| t.strip_prefix('=')) {
            return Some(value);
        }
    }
    None
}

/// `launch` plus the saved flags it does not set itself. A flag the launch
/// already carries is dropped from the saved ones with its values, so every
/// flag has one value and the launch one permission mode. `keep_route` is true
/// only when `saved` is the launch that goes back on its own route.
pub(crate) fn with_saved_flags(
    launch: Vec<String>,
    saved: &[String],
    keep_route: bool,
) -> Vec<String> {
    with_saved_flags_at(
        launch,
        saved,
        keep_route,
        &crate::claude_ask::claude_plugin_root_noted,
    )
}

/// A saved `--plugin-dir` whose folder no longer holds a plugin (an update
/// moved the stage, or a Codex cache path) is swapped for `root()`, or
/// dropped when no root resolves. A live one is kept.
fn live_plugin_dirs(saved: &[String], root: &dyn Fn() -> Option<PathBuf>) -> Vec<String> {
    let dead = |dir: &str| {
        !Path::new(dir)
            .join(".claude-plugin")
            .join("plugin.json")
            .is_file()
    };
    let mut out = Vec::with_capacity(saved.len());
    let mut tokens = saved.iter();
    while let Some(token) = tokens.next() {
        let inline = token.strip_prefix("--plugin-dir=");
        if token != "--plugin-dir" && inline.is_none() {
            out.push(token.clone());
            continue;
        }
        let dir = match inline {
            Some(dir) => dir.to_string(),
            None => match tokens.next() {
                Some(dir) => dir.clone(),
                None => break,
            },
        };
        if !dead(&dir) {
            out.push("--plugin-dir".to_string());
            out.push(dir);
        } else if let Some(live) = root() {
            out.push("--plugin-dir".to_string());
            out.push(live.to_string_lossy().into_owned());
        }
    }
    out
}

fn with_saved_flags_at(
    mut launch: Vec<String>,
    saved: &[String],
    keep_route: bool,
    root: &dyn Fn() -> Option<PathBuf>,
) -> Vec<String> {
    let saved = live_plugin_dirs(saved, root);
    let saved = saved.as_slice();
    let own: Vec<String> = launch
        .iter()
        .filter_map(|token| flag_name(token).map(str::to_string))
        .collect();
    let names_a_mode = own.iter().any(|flag| flag == "--permission-mode");
    let mut dropping = false;
    for token in saved {
        if let Some(flag) = flag_name(token) {
            dropping = SESSION_FLAGS.contains(&flag)
                || (!keep_route && ROUTE_FLAGS.contains(&flag))
                || (names_a_mode && flag == SKIPS_PERMISSIONS)
                || own.iter().any(|o| o == flag);
        }
        if !dropping {
            launch.push(token.clone());
        }
    }
    launch
}

fn flag_name(token: &str) -> Option<&str> {
    token
        .starts_with('-')
        .then(|| token.split('=').next().unwrap_or(token))
}

/// Whether a saved `--settings` file applies `route`. The file a worker is
/// spawned with is the route file plus the worker's own identity, so the
/// identity keys do not count: a byte compare read every such worker as moved,
/// and its revive went to `claude --bg --resume`, which copies a listed job.
pub(crate) fn same_route_file(saved: &str, route: &str) -> bool {
    if saved == route {
        return true;
    }
    let (Ok(a), Ok(b)) = (std::fs::read(saved), std::fs::read(route)) else {
        return false;
    };
    a == b || route_env(&a).is_some_and(|env| Some(env) == route_env(&b))
}

fn settings_env(bytes: &[u8]) -> Option<Map<String, Value>> {
    #[derive(Deserialize)]
    struct Settings {
        env: Map<String, Value>,
    }
    serde_json::from_slice::<Settings>(bytes)
        .ok()
        .map(|settings| settings.env)
}

fn route_env(bytes: &[u8]) -> Option<Map<String, Value>> {
    let mut env = settings_env(bytes)?;
    env.retain(|key, _| !crate::route_settings::is_identity_key(key));
    Some(env)
}

/// The worker's own identity in a saved settings file: its name, its claim
/// holder and its git author. It belongs to the session, not to the route.
pub(crate) fn identity_env(settings: &str) -> Map<String, Value> {
    let mut env = std::fs::read(settings)
        .ok()
        .and_then(|bytes| settings_env(&bytes))
        .unwrap_or_default();
    env.retain(|key, _| crate::route_settings::is_identity_key(key));
    env
}

#[cfg(test)]
#[path = "relaunch_flags_tests.rs"]
mod tests;
