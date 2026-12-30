//! `fno-agent hook rules --event prompt|skill|pre-tool`: the hook decision
//! points. Each fire builds one `crate::rules::Event` from the payload, asks
//! `rules_source::rule`, and prints the harness shape: a PreToolUse deny for
//! block, `additionalContext` for warn and inject, `{}` for allow. A fire
//! never fails the tool on its own error: a garbage payload allows, and an
//! unreadable source rides the context as an `Unread:` line.

use super::front::Payload;
use crate::rules::{Decision, Event, Fire};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Past this the caller may already have dropped the answer: the codex shim
/// stops the hook at 2 s, the claude prompt front at 4 s.
const LATE: Duration = Duration::from_millis(1500);

pub fn run(event: &str) -> i32 {
    let started = Instant::now();
    let payload = crate::hook::read_stdin();
    let Ok(hook) = serde_json::from_str::<Value>(&payload) else {
        return crate::hook::emit_allow();
    };
    let cwd = hook
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let Some(ev) = event_of(event, &hook, &cwd) else {
        return crate::hook::emit_allow();
    };
    emit_skill_invoked(&cwd, &ev);
    let mut ruling = crate::rules_source::rule(&cwd, &ev);
    // A quiet machine shows nothing, so nothing is recorded as seen.
    let quiet = crate::join_marker::quiet_here();
    if let Some(reader) = Payload::parse(&payload)
        .reader()
        .filter(|_| !quiet && once_only(&cwd, &ev.kind))
    {
        let late = || started.elapsed() > LATE;
        drop_seen(&seen_root(), &mut ruling, &reader, &ev, late);
    }
    let hook_event = hook
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match render(&ev, &ruling.decision, &ruling.unread, &hook_event) {
        Rendered::Block(reason) => {
            let refusal =
                crate::hook::refusal::Refusal::new(crate::hook::refusal::Guard::Law, reason);
            if hook_event == "PreToolUse" {
                crate::hook::refusal::emit_one(refusal)
            } else {
                crate::hook::emit_block(&refusal.render())
            }
        }
        // A block still refuses on a quiet machine. Context does not speak.
        Rendered::Context(_) if quiet => crate::hook::emit_allow(),
        Rendered::Context(out) => {
            crate::hook::emit_line(&out.to_string());
            0
        }
        Rendered::Allow => crate::hook::emit_allow(),
    }
}

/// One `skill_invoked` row for an fno skill: a typed `/fno:x` prompt or a
/// Skill call. Other skills are a person's own and stay unwritten.
fn emit_skill_invoked(cwd: &Path, ev: &Event) {
    let Some(skill) = ev.skill.as_deref().filter(|s| s.starts_with("fno:")) else {
        return;
    };
    let skill: String = skill
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
        .collect();
    let via = if ev.kind == "prompt" {
        "prompt"
    } else {
        "tool"
    };
    let path =
        crate::state_path::resolve("events", cwd).unwrap_or_else(|| crate::paths::events_path(cwd));
    let data = json!({
        "skill": skill,
        "harness": ev.harness.as_deref().unwrap_or("unknown"),
        "via": via,
        "session": ev.session.as_deref().unwrap_or(""),
    });
    if let Err(e) = crate::events::EventEmitter::new(path, "hook").emit("skill_invoked", &data) {
        eprintln!("rules hook: the skill_invoked row did not land: {e}");
    }
}

/// The event a payload describes, or `None` for a payload with nothing to
/// decide (an empty prompt, a pre-tool call with no tool name).
fn event_of(kind: &str, hook: &Value, cwd: &Path) -> Option<Event> {
    // One PreToolUse registration covers Skill too: a Skill call is the
    // skill event.
    let kind = match hook.get("tool_name").and_then(Value::as_str) {
        Some("Skill") if kind == "pre-tool" => "skill",
        _ => kind,
    };
    let input = hook.get("tool_input");
    let read = |k: &str| input.and_then(|i| i.get(k)).and_then(Value::as_str);
    let mut ev = Event {
        kind: kind.to_string(),
        session: hook
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..Event::default()
    };
    ev.harness = Some(caller_harness(ev.session.as_deref(), |key| {
        std::env::var(key).ok().filter(|v| !v.is_empty())
    }));
    match kind {
        "prompt" => {
            let prompt = hook.get("prompt").and_then(Value::as_str)?;
            let head = prompt.split_whitespace().next().unwrap_or("");
            if let Some(skill) = head.strip_prefix('/').or_else(|| head.strip_prefix('$')) {
                ev.skill = Some(footnote_skill(skill, hook_plugin_root().as_deref()));
            }
            ev.text = Some(prompt.to_string());
        }
        "skill" => {
            let name = read("skill")
                .or_else(|| read("name"))
                .or_else(|| read("command"))?;
            let name = name.trim_start_matches(['/', '$']);
            ev.skill = Some(name.to_string());
            ev.text = Some(format!("{name} {}", read("args").unwrap_or("")));
        }
        "pre-tool" => {
            ev.tool = Some(hook.get("tool_name").and_then(Value::as_str)?.to_string());
            ev.command = read("command").map(str::to_owned);
            ev.paths = crate::hook::write_gate::write_targets(
                read("file_path").unwrap_or(""),
                read("command").unwrap_or(""),
            )
            .into_iter()
            .map(|p| repo_relative(&p, cwd))
            .collect();
        }
        _ => return None,
    }
    ev.node = ev
        .text
        .as_deref()
        .and_then(crate::rules_source::node_in_text);
    ev.project =
        crate::law_match::resolve_project(Some(cwd), &crate::law_match::settings_sources()).ok();
    Some(ev)
}

/// The harness that fired the hook. A hosted wire names itself. Else the
/// session id's shape names it (claude, codex and opencode mint different
/// ones), as in the delegation guard.
fn caller_harness(session: Option<&str>, env: impl Fn(&str) -> Option<String>) -> String {
    env("FNO_HOOK_HARNESS")
        .or_else(|| env("FNO_PLATFORM").filter(|p| p == "codex" || p == "gemini"))
        .or_else(|| {
            session
                .and_then(crate::identity::harness_of_session_id)
                .map(str::to_string)
        })
        .or_else(|| env("CODEX_THREAD_ID").map(|_| "codex".to_string()))
        .unwrap_or_else(|| "claude".to_string())
}

fn hook_plugin_root() -> Option<PathBuf> {
    std::env::var_os("FNO_HOOK_PLUGIN_ROOT").map(PathBuf::from)
}

/// pi spells a skill `skill:<name>`. A name the plugin ships reads as
/// `fno:<name>`; any other skill is a person's own and keeps its spelling.
fn footnote_skill(skill: &str, plugin_root: Option<&Path>) -> String {
    let shipped = skill.strip_prefix("skill:").filter(|name| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            && plugin_root.is_some_and(|r| r.join("skills").join(name).join("SKILL.md").is_file())
    });
    match shipped {
        Some(name) => format!("fno:{name}"),
        None => skill.to_string(),
    }
}

/// A rule's path globs are repo-relative; an absolute target under the cwd's
/// repo is cut to its relative form, any other path rides as written.
fn repo_relative(path: &str, cwd: &Path) -> String {
    let mut root = cwd.to_path_buf();
    while !root.join(".git").exists() {
        if !root.pop() {
            return path.to_string();
        }
    }
    Path::new(path)
        .strip_prefix(&root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

/// The state root the `rules-seen` sets live under.
pub(super) fn seen_root() -> PathBuf {
    crate::decision_index::default_state_path("rules-seen")
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `context.repeat_rules = true` turns the once-per-context delivery off at
/// prompts and skill calls. A tool call never repeats a rule.
fn once_only(cwd: &Path, kind: &str) -> bool {
    let repeat = crate::agents_config::config_lookup(cwd, &["context", "repeat_rules"]);
    kind == "pre-tool" || repeat.and_then(|v| v.as_bool()) != Some(true)
}

/// The seen entries the inform rules own. The unread reasons and the
/// premises notice share the file and are not theirs to clear.
const INFORM: &str = "inform:";

/// What an inform fire delivered: its rule, then a digest of the project and
/// the words, so an edit or a project switch reads as new.
fn inform_key(f: &Fire, project: &str) -> Option<(String, String)> {
    if f.action != "inform" || f.deliver != "context" {
        return None;
    }
    let digest = Sha256::digest(format!("{project}\0{}\0{}", f.text, f.instead));
    let rule = format!("{INFORM}{}:", f.rule);
    let key = format!("{rule}{digest:x}");
    Some((rule, key))
}

/// An inform rule prints once per reader until its words or the project
/// change, or the context is emptied ([`forget_seen`]). An unread source
/// prints once at a pre-tool event, where it is the same on every call, and
/// every time elsewhere. Warn and block always print. A late answer is not
/// marked, so a drop repeats the rule and never loses it.
fn drop_seen(
    root: &Path,
    ruling: &mut crate::rules_source::Ruling,
    reader: &str,
    ev: &Event,
    late: impl Fn() -> bool,
) {
    let project = ev.project.as_deref().unwrap_or("");
    let quiet_unread = ev.kind == "pre-tool";
    let fires = &mut ruling.decision.fires;
    let unread = &mut ruling.unread;
    let informs = fires.iter().any(|f| inform_key(f, project).is_some());
    if !informs && (!quiet_unread || unread.is_empty()) {
        return;
    }
    crate::announce::update_cursor(root, "rules-seen", reader, |seen| {
        let unread_key = |reason: &String| format!("unread:{reason}");
        fires.retain(|f| inform_key(f, project).is_none_or(|(_, key)| !seen.contains(&key)));
        unread.retain(|r| !quiet_unread || !seen.contains(&unread_key(r)));
        if late() {
            return false;
        }
        let told: Vec<_> = fires
            .iter()
            .filter_map(|f| inform_key(f, project))
            .collect();
        // The last words win: an edit that is undone is told again.
        seen.retain(|k| !told.iter().any(|(rule, _)| k.starts_with(rule)));
        let mut fresh = !told.is_empty();
        seen.extend(told.into_iter().map(|(_, key)| key));
        if quiet_unread {
            fresh |= !unread.is_empty();
            seen.extend(unread.iter().map(unread_key));
        }
        fresh
    });
}

/// The reader's context was emptied, so every rule is new to it again.
pub(super) fn forget_seen(root: &Path, payload: &Payload) {
    let Some(reader) = payload.reader() else {
        return;
    };
    crate::announce::update_cursor(root, "rules-seen", &reader, |seen| {
        let before = seen.len();
        seen.retain(|k| !k.starts_with(INFORM));
        seen.len() != before
    });
}

enum Rendered {
    Block(String),
    Context(Value),
    Allow,
}

fn render(ev: &Event, decision: &Decision, unread: &[String], hook_event: &str) -> Rendered {
    if decision.verdict == "block" {
        return Rendered::Block(format!("Refused by rule: {}", decision.reasons.join("; ")));
    }
    // The rules list speaks in short numbers: a law-sourced rule prints its
    // D number, the hash stays the internal key. One store read per render -
    // this hook runs on every prompt. An unnumbered law keeps the law- form
    // until the beat mints one.
    let held = crate::numbers::labels();
    let lines: Vec<String> = decision
        .fires
        .iter()
        .filter(|f| f.deliver == "context")
        .map(|f| {
            let label = f
                .law
                .as_deref()
                .and_then(|law| held.get(law).cloned())
                .unwrap_or_else(|| f.rule.clone());
            let mut line = format!("- {} ({}): {}", label, f.action, f.text);
            if !f.instead.is_empty() {
                line.push_str(&format!(" Instead: {}", f.instead));
            }
            line
        })
        .collect();
    if lines.is_empty() && unread.is_empty() {
        return Rendered::Allow;
    }
    let mut text = format!("## Rules governing this {}\n\n", ev.kind);
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    for reason in unread {
        text.push_str(&format!("Unread: {reason}\n"));
    }
    Rendered::Context(json!({
        "hookSpecificOutput": {
            "hookEventName": hook_event,
            "additionalContext": text,
        }
    }))
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
