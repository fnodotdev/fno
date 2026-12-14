//! PermissionRequest hook: hand a claude permission prompt the holder's own
//! answer, given on an fno surface (`fno agent ask --answer` or a mux row).
//!
//! Claude draws its dialog at once while this hook runs, so the wait costs
//! the person at the pane nothing: they can still answer there. The hook
//! posts one request file under
//! `agents/permission-relay/<claude session id>/<hook pid>.json` and polls
//! for `<hook pid>.answer` until [`WAIT`] passes. The ask side writes that
//! answer only for a caller with the human proof and only after the agents
//! listing still names the permission wait, so a prompt already answered in
//! the TUI (which does not end this hook) never takes a stale answer.
//!
//! One file, one mover: the answer is written by the ask side and is only
//! ever moved by the hook taking it, so its absence after the write means
//! the hook took it. An answer nobody takes inside [`TAKE_WAIT`] is taken
//! back by the ask side, which then types the key as before. With no
//! answer the hook prints `{}` and the prompt stays.
//!
//! Only a session a spawned thread row names waits: an interactive session
//! has no fno answer door, so its prompts never park a waiter. EnterWorktree
//! never waits either: Claude applies a decision once every matching hook
//! ends, so a wait here would hold `worktree-relocation-allow`'s allow.
//!
//! The human proof gates the `ask --answer` door, not the files: any
//! process of the same user can write an answer file, exactly as it can
//! type the menu digit into the pane today. The relay adds no reach past
//! that same-user boundary.

use crate::paths::AgentsHome;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the hook waits for an answer. hooks.json registers the entry
/// at 600 s, so the hook always answers before Claude kills it.
pub(crate) const WAIT: Duration = Duration::from_secs(540);
const POLL: Duration = Duration::from_millis(200);
/// How long the ask side waits for the hook to take a written answer.
const TAKE_WAIT: Duration = Duration::from_secs(3);

#[derive(Deserialize, Default)]
struct Payload {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    tool_name: String,
}

/// Entry: read one PermissionRequest payload, wait for the holder's answer,
/// print its decision or `{}`, always exit 0.
pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let home = AgentsHome::from_env();
    if payload.tool_name == "EnterWorktree" {
        return super::emit_allow();
    }
    let Some(dir) = session_dir(home.root(), &payload.session_id) else {
        return super::emit_allow();
    };
    let named = crate::state::load_registry(&home.registry_json())
        .is_ok_and(|r| r.find_by_session("claude", &payload.session_id).is_some());
    if !named {
        return super::emit_allow();
    }
    match wait_answer(&dir, std::process::id(), &payload.tool_name, WAIT).and_then(|a| decision(&a))
    {
        Some(out) => {
            super::emit_line(&out.to_string());
            0
        }
        None => super::emit_allow(),
    }
}

/// Hand `answer` to the one hook waiting on `session_id`. True only when
/// the hook took it; false (no waiter, two waiters, or no take in time)
/// leaves the caller on the key path.
pub(crate) fn hand_answer(home: &AgentsHome, session_id: &str, answer: &str) -> bool {
    session_dir(home.root(), session_id).is_some_and(|dir| hand_to(&dir, answer, TAKE_WAIT))
}

/// The session's request dir. None for an id that is not a plain path
/// component, so a payload cannot point the queue elsewhere.
fn session_dir(agents_root: &Path, session_id: &str) -> Option<PathBuf> {
    let plain = !session_id.is_empty()
        && session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    plain.then(|| agents_root.join("permission-relay").join(session_id))
}

/// Post the request, poll for the answer until `bound`, clean up. The final
/// take after the deadline means an answer written in the last poll is not
/// lost; an answer written after it is the ask side's to take back.
fn wait_answer(dir: &Path, id: u32, tool: &str, bound: Duration) -> Option<String> {
    std::fs::create_dir_all(dir).ok()?;
    let request = dir.join(format!("{id}.json"));
    let body = json!({"pid": id, "tool_name": tool, "written_at": chrono::Utc::now().to_rfc3339()});
    write_atomic(&request, &body.to_string()).ok()?;
    let answer = dir.join(format!("{id}.answer"));
    let taken = dir.join(format!("{id}.taken"));
    let deadline = Instant::now() + bound;
    let got = loop {
        if std::fs::rename(&answer, &taken).is_ok() {
            break std::fs::read_to_string(&taken).ok();
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(POLL);
    };
    let _ = std::fs::remove_file(&taken);
    let _ = std::fs::remove_file(&request);
    let _ = std::fs::remove_dir(dir);
    got.map(|a| a.trim().to_string())
}

/// Write the answer for the one live waiter and wait for the take.
fn hand_to(dir: &Path, answer: &str, take_wait: Duration) -> bool {
    let [id] = live_requests(dir)[..] else {
        return false;
    };
    let path = dir.join(format!("{id}.answer"));
    if write_atomic(&path, answer).is_err() {
        return false;
    }
    let deadline = Instant::now() + take_wait;
    while Instant::now() < deadline {
        if !path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let back = dir.join(format!("{id}.back"));
    if std::fs::rename(&path, &back).is_ok() {
        let _ = std::fs::remove_file(&back);
        return false;
    }
    true
}

/// The pids of the requests whose hook still runs. A crashed hook's file is
/// skipped, not trusted.
fn live_requests(dir: &Path) -> Vec<u32> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_suffix(".json")?.parse::<u32>().ok()
        })
        .filter(|pid| crate::claude_config_tmp::pid_alive(*pid))
        .collect()
}

fn write_atomic(path: &Path, body: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

/// The hook answer for one holder answer. Only `allow_once` and `deny`
/// travel; anything else reads as no decision.
fn decision(answer: &str) -> Option<serde_json::Value> {
    let decision = match answer {
        "allow_once" => json!({"behavior": "allow"}),
        "deny" => json!({
            "behavior": "deny",
            "message": "denied by the session holder from fno (ask --answer deny)"
        }),
        _ => return None,
    };
    Some(json!({
        "hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": decision
        }
    }))
}

#[cfg(test)]
#[path = "permission_relay_tests.rs"]
mod permission_relay_tests;
