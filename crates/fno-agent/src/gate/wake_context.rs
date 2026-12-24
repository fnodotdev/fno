//! The wake-context door: a bare resume word ("go", "continue", ...) on a
//! claude `UserPromptSubmit` for a session with an OPEN target run injects
//! the run state and the resume protocol, so a woken worker runs to its
//! next real gate instead of answering a one-word prompt vaguely and
//! stopping. This is the wake half of the wake-resume node's fix: the stop
//! gate already governs the turn end; nothing governed the wake.
//!
//! Applicable means ALL of: the prompt is exactly a wake word, the registry
//! row binds this harness session to a node, a target manifest exists for
//! the session's cwd, the manifest's `harness_session_id` IS this session
//! (the run belongs to this worker, never a sibling), and no legacy
//! terminal status closed the run. Anything else is silent exit 0: nothing
//! optional sits on the foreground path (law d-bad5a42f). An injection
//! appends one `wake` row to the journals - the journal truth the stop
//! gate's fire history already reads, which the wake grace keys on.

use std::io::Read;
use std::path::Path;

/// The bare wake words. Exactly these, trimmed and lowercased: the machinery
/// itself sends "go" (resume_wake arm C) and "continue" (codex route), so a
/// human "go" and a machine wake share one contract. A prompt CONTAINING a
/// wake word ("go fix the flake") is a real instruction, never a wake.
const WAKE_WORDS: [&str; 5] = ["go", "continue", "resume", "go on", "keep going"];

/// Legacy terminal statuses: a run stamped with one is closed and must not
/// resurrect on a wake.
const CLOSED_STATUS: [&str; 3] = ["COMPLETE", "BLOCKED", "ABORTED"];

pub fn run(_rest: &[String]) -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    if let Some(text) = wake_context(&input) {
        println!("{text}");
    }
    0
}

/// The manifest fields the wake decision and the protocol need. A local
/// minimal parser, same shape as loopcheck's `parse_manifest`.
struct ManifestFacts {
    session_id: String,
    harness_session_id: Option<String>,
    graph_node_id: Option<String>,
    input: String,
    plan_path: Option<String>,
    closed: bool,
}

fn manifest_facts(content: &str) -> Option<ManifestFacts> {
    let content = content.trim_start();
    if !content.starts_with("---") {
        return None;
    }
    let after_first = &content[3..];
    let end = after_first.find("\n---")?;
    let mut f = ManifestFacts {
        session_id: String::new(),
        harness_session_id: None,
        graph_node_id: None,
        input: String::new(),
        plan_path: None,
        closed: false,
    };
    for line in after_first[..end].lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim().trim_matches(|c: char| c == '"' || c == '\'');
        match k.trim() {
            "fno_id" => f.session_id = v.to_string(),
            "session_id" => {
                if f.session_id.is_empty() {
                    f.session_id = v.to_string();
                }
            }
            "harness_session_id" => {
                if !v.is_empty() && v != "null" {
                    f.harness_session_id = Some(v.to_string());
                }
            }
            "graph_node_id" => {
                if !v.is_empty() {
                    f.graph_node_id = Some(v.to_string());
                }
            }
            "input" => f.input = v.to_string(),
            "plan_path" => {
                if !v.is_empty() {
                    f.plan_path = Some(v.to_string());
                }
            }
            "status" => {
                if CLOSED_STATUS.contains(&v.to_uppercase().as_str()) {
                    f.closed = true;
                }
            }
            _ => {}
        }
    }
    if f.session_id.is_empty() {
        return None;
    }
    Some(f)
}

/// The hook payload, parsed once at the boundary (Rust rule R1): the four
/// fields the wake decision reads, everything else ignored.
#[derive(serde::Deserialize, Default)]
struct WakePayload {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    harness: String,
}

/// The door's one decision, testable without stdin. `None` = silent.
pub(crate) fn wake_context(payload: &str) -> Option<String> {
    let payload: WakePayload = serde_json::from_str(payload).ok()?;
    let sid = payload.session_id.trim();
    if sid.is_empty() {
        return None;
    }
    if !is_wake_word(&payload.prompt) {
        return None;
    }
    let harness = if payload.harness.trim().is_empty() {
        "claude"
    } else {
        payload.harness.trim()
    };

    let home = crate::paths::AgentsHome::from_env();
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let row = registry.find_by_session(harness, sid)?;
    let node = row.node.clone()?;
    let cwd = if payload.cwd.trim().is_empty() {
        row.cwd.clone()
    } else {
        payload.cwd.clone()
    };

    let manifest_path = crate::paths::worktree_space_dir(Path::new(&cwd)).join("target-state.md");
    let content = std::fs::read_to_string(&manifest_path).ok()?;
    let facts = manifest_facts(&content)?;
    // The run must belong to THIS session: a manifest naming a sibling
    // session is another worker's run, never ours to wake.
    if facts.harness_session_id.as_deref().map(str::trim) != Some(sid) {
        return None;
    }
    if facts.closed {
        return None;
    }
    let text = render_protocol(
        facts.graph_node_id.as_deref().unwrap_or(node.as_str()),
        &facts.input,
        facts.plan_path.as_deref(),
    );
    journal_wake(&cwd, &facts.session_id, sid, node.as_str());
    Some(text)
}

/// The prompt under a daemon arm's mail header; any other prompt as it is. A
/// peer's mail is no wake.
pub(crate) fn under_arm_header(prompt: &str) -> String {
    use crate::mail_header::{classify, delivered_headers, display_body, Framing};
    let from_arm = classify(prompt) == Framing::Header
        && delivered_headers(prompt)
            .first()
            .is_some_and(|h| crate::system_sender::is_system_sender(&h.sender));
    if from_arm {
        display_body(prompt)
    } else {
        prompt.to_string()
    }
}

/// Bare means the trimmed, lowercased prompt EQUALS a wake word.
fn is_wake_word(prompt: &str) -> bool {
    WAKE_WORDS.contains(&under_arm_header(prompt).trim().to_lowercase().as_str())
}

/// The injection: what a woken worker needs to run to its next real gate.
/// Short on purpose - every wake pays this into the model's context.
fn render_protocol(node: &str, input: &str, plan_path: Option<&str>) -> String {
    let plan = plan_path.unwrap_or("no plan bound");
    format!(
        "wake: target run {node} is still open in this session (input: {input}).\n\
         The user's wake word means: continue the mission now.\n\
         - Do not re-init and do not run target start; the claim and manifest are already yours.\n\
         - Work the next concrete step (plan: {plan}).\n\
         - End the turn only by the run's rules: emit the MISSION COMPLETE promise only when the PR is up, CI green and reviews drained; while waiting on an async check, arm ONE harness-tracked watcher and end with a <watching> tag; otherwise keep working.\n\
         - If the run is actually finished or genuinely blocked beyond you, say so plainly instead of idling."
    )
}

/// One `wake` row, project + global journals, shaped like the gate's own
/// rows: `data.session_id` is the manifest's fno session id so the stop
/// gate's per-session reads answer it; the harness id rides beside it.
fn journal_wake(cwd: &str, session_id: &str, harness_session_id: &str, node: &str) {
    let project = crate::paths::events_path(Path::new(cwd));
    let global = crate::gate::loopcheck::global_events_path();
    crate::gate::loopcheck::emit_to_both(
        &project,
        &global,
        "wake",
        serde_json::json!({
            "session_id": session_id,
            "harness_session_id": harness_session_id,
            "node": node,
        }),
    );
}

#[cfg(test)]
#[path = "wake_context_tests.rs"]
mod tests;
