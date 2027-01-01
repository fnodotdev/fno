//! The UserPromptSubmit entry: the open list where the user types.
//!
//! Reads `prompt` from the hook payload. A turn that carries the mail
//! envelope, or that the provenance classifier reads as machine-shaped,
//! renders nothing. Otherwise it arms the conversation hold (a real
//! message whose Enter the mux witnessed) and prints one
//! `hookSpecificOutput` whose `additionalContext` lists the cached
//! projection (top five ready items) and a count. It never folds a
//! journal: the daemon's `attention` arm writes `~/.fno/state/attention/items.json`,
//! this reads it.
//!
//! A question is news once. `seen.json` beside the cache records, for the
//! user and not per session, which ids the block already showed. A turn
//! lists only ids not yet shown, or ids whose deadline window has newly
//! passed; a snoozed question never lists. Everything else is one count.

use crate::attention::{quiet_from, Quiet};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// A cache older than this names its age instead of the items.
const CACHE_MAX_AGE_SECS: u64 = 120;
const MAX_ITEMS: usize = 5;

/// `fno-agent hook prompt`: payload on stdin, the envelope (or nothing) on
/// stdout, exit 0 always.
pub fn run(_args: &[String]) -> i32 {
    let input = super::read_stdin();
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let prompt = payload.get("prompt").and_then(Value::as_str).unwrap_or("");
    if crate::mail_inject::contains_fno_mail_tag_anywhere(prompt)
        || crate::provenance::classify(prompt).is_err()
    {
        return 0;
    }
    // A real user message whose Enter the mux witnessed arms the
    // conversation hold (C2). Past the machine-prompt skip, silent, and
    // before the attention render.
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !session_id.is_empty() {
        crate::mail_hold::conversation_prompt(session_id, prompt);
    }
    // Role audience: a worker session never sees the fleet projection. The
    // hold armed above; a lead the user types to still reads the block.
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let role =
        crate::owner_ladder::role_now(session_id, &crate::paths::AgentsHome::from_env(), &cwd);
    if role == crate::owner_ladder::Role::Worker {
        return 0;
    }
    let event_name = payload
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("UserPromptSubmit");
    // The return block leads, and only a lead's chat gets it.
    let back = return_note(session_id, &cwd);
    let text = match read_cache() {
        None => {
            "No attention cache yet: the daemon's attention arm writes it every beat.".to_string()
        }
        Some((as_of, items)) => {
            let now = now_secs();
            if now.saturating_sub(as_of) > CACHE_MAX_AGE_SECS {
                format!(
                    "Attention cache is {}s old (max {CACHE_MAX_AGE_SECS}s); showing nothing.",
                    now.saturating_sub(as_of)
                )
            } else {
                let seen_file = seen_path();
                let seen = seen_file
                    .as_deref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .map(|raw| parse_seen(&raw))
                    .unwrap_or_default();
                let (fresh, next) = select_new(&items, &seen, now as i64);
                if let Some(path) = seen_file.as_deref().filter(|_| next != seen) {
                    write_seen(path, &next);
                }
                if fresh.is_empty() {
                    standing_line(items.len())
                } else {
                    let mut block = render_block(&fresh);
                    if items.len() > fresh.len() {
                        block.push_str(&format!(
                            "\n{} more sit on your list (fno inbox outstanding).",
                            items.len() - fresh.len()
                        ));
                    }
                    block
                }
            }
        }
    };
    let text = match back {
        Some(back) => format!("{back}\n\n{text}"),
        None => text,
    };
    super::emit_line(
        &json!({
            "hookSpecificOutput": {
                "hookEventName": event_name,
                "additionalContext": text,
            }
        })
        .to_string(),
    );
    0
}

/// What a lead reads on the user's first turn after an absence: how long they
/// were away, and the one open question in its scope that blocks the most.
/// Once for each return.
fn return_note(session_id: &str, cwd: &std::path::Path) -> Option<String> {
    if session_id.is_empty() {
        return None;
    }
    let home = crate::paths::AgentsHome::from_env();
    let now = crate::provider_cap::now_epoch_secs();
    let (began, lasted) = crate::user_presence::absence_ended(&home, session_id, now)?;
    let row = crate::state::load_registry(&home.registry_json())
        .ok()?
        .entries
        .into_iter()
        .find(|e| e.harness_session_id.as_deref() == Some(session_id))?;
    let scope = row.role_scope?;
    let marker = crate::attention_arm::attention_dir()
        .ok()?
        .join("return-seen.json");
    if !crate::operator_notice::mark_once(
        &marker,
        &format!("user_return:{session_id}"),
        &began.to_string(),
    ) {
        return None;
    }
    let mut out = format!(
        "The user was away {} and is back.",
        crate::user_presence::span(lasted)
    );
    let graph = crate::paths_cli::graph_json(cwd);
    let level = row.role_level.map(i64::from);
    let ids = crate::lead_answers::scope_node_ids(&graph, cwd, &scope, level).unwrap_or_default();
    let items = read_cache().map(|(_, items)| items).unwrap_or_default();
    if let Some(question) = blocking_question(&items, &ids, &node_priorities(&graph)) {
        out.push_str(&format!(
            " Answer their message first, then end that reply with this one question, naming its number: {question}"
        ));
    }
    Some(out)
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct OpenAsk {
    kind: String,
    node: Option<String>,
    number: Option<String>,
    title: String,
    created_at: String,
}

#[derive(serde::Deserialize)]
struct NodePriority {
    id: String,
    #[serde(default)]
    priority: Option<String>,
}

fn node_priorities(graph: &std::path::Path) -> HashMap<String, String> {
    let query = crate::backlog::RowQuery {
        fields: Some(["id", "priority"].map(str::to_string).into_iter().collect()),
        ..Default::default()
    };
    crate::graph_store::read_rows_where(graph, &query)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| serde_json::from_value::<NodePriority>(row).ok())
        .filter_map(|n| Some((n.id, n.priority?)))
        .collect()
}

/// The open question in `scope` on the highest-priority node, oldest first.
pub(crate) fn blocking_question(
    items: &[Value],
    scope: &std::collections::BTreeSet<String>,
    priorities: &HashMap<String, String>,
) -> Option<String> {
    items
        .iter()
        .filter_map(|i| serde_json::from_value::<OpenAsk>(i.clone()).ok())
        .filter(|a| a.kind == "question")
        .filter(|a| a.node.as_ref().is_some_and(|n| scope.contains(n)))
        .min_by_key(|a| {
            let priority = a.node.as_ref().and_then(|n| priorities.get(n)).cloned();
            (
                priority.unwrap_or_else(|| "p9".to_string()),
                a.created_at.clone(),
            )
        })
        .map(|a| format!("{}: {}", a.number.unwrap_or_default(), a.title))
}

/// The fields `select_new` reads from one cached item, typed once.
#[derive(serde::Deserialize, Default)]
struct QuietFields {
    id: Option<String>,
    #[serde(default)]
    created_at: String,
    deadline: Option<String>,
    snoozed_until: Option<String>,
}

/// The recorded epoch for an id shown before its deadline. A due epoch is
/// never negative, so the first due window always beats it.
const SHOWN_EARLY: i64 = -1;

fn seen_path() -> Option<PathBuf> {
    Some(
        crate::attention_arm::attention_dir()
            .ok()?
            .join("seen.json"),
    )
}

/// `{id: epoch}`; a corrupt or unreadable record reads as empty.
pub(crate) fn parse_seen(raw: &str) -> HashMap<String, i64> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Atomic write; the temp name carries the pid so two prompts at once do
/// not share one. A lost write only shows a question once more.
pub(crate) fn write_seen(path: &std::path::Path, seen: &HashMap<String, i64>) {
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if serde_json::to_string(seen)
        .map(|s| std::fs::write(&tmp, s))
        .unwrap_or(Err(std::io::Error::other("serialize")))
        .is_ok()
    {
        drop(std::fs::rename(&tmp, path));
    }
}

/// The items this turn should list and the record to write back. An item
/// lists when it is unseen and not snoozed, or when its deadline window is
/// newer than the one the record holds. Ids no longer in the cache leave
/// the record.
fn select_new(
    items: &[Value],
    seen: &HashMap<String, i64>,
    now: i64,
) -> (Vec<Value>, HashMap<String, i64>) {
    let mut fresh = Vec::new();
    let mut next = HashMap::new();
    for item in items {
        let fields = serde_json::from_value::<QuietFields>(item.clone()).unwrap_or_default();
        let Some(id) = fields.id.as_deref() else {
            fresh.push(item.clone());
            continue;
        };
        let recorded = seen.get(id).copied();
        let quiet = quiet_from(
            &fields.created_at,
            fields.deadline.as_deref(),
            fields.snoozed_until.as_deref(),
            now,
        );
        let (show, mark) = match quiet {
            Quiet::Snoozed(_) => (false, recorded),
            Quiet::BeforeDeadline(_) => (recorded.is_none(), recorded.or(Some(SHOWN_EARLY))),
            Quiet::Due { epoch } => {
                let epoch = epoch as i64;
                let show = recorded.is_none_or(|r| epoch > r);
                (show, if show { Some(epoch) } else { recorded })
            }
        };
        if show {
            fresh.push(item.clone());
        }
        if let Some(mark) = mark {
            next.insert(id.to_string(), mark);
        }
    }
    (fresh, next)
}

/// The block when nothing is new: one line, never the standing list.
fn standing_line(total: usize) -> String {
    match total {
        0 => String::from("Nothing is waiting on you."),
        1 => String::from(
            "Nothing new is waiting on you. 1 question sits on your list (fno inbox outstanding).",
        ),
        n => format!(
            "Nothing new is waiting on you. {n} questions sit on your list (fno inbox outstanding)."
        ),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `{as_of, items}` as the arm writes it; a malformed cache reads as absent.
fn read_cache() -> Option<(u64, Vec<Value>)> {
    let path = crate::attention_arm::attention_dir()
        .ok()?
        .join("items.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    Some((
        v.get("as_of").and_then(Value::as_u64)?,
        v.get("items")
            .and_then(Value::as_array)?
            .iter()
            .filter(|i| i.get("ready").and_then(Value::as_bool) == Some(true))
            .cloned()
            .collect(),
    ))
}

/// The one field render_block reads beyond the title line: the cached probe
/// reading the attention arm joined in. Unknown fields deserialize away.
#[derive(serde::Deserialize, Default)]
struct ItemProbe {
    #[serde(default)]
    probe: Option<crate::question_probe::ProbeReading>,
}

fn render_block(items: &[Value]) -> String {
    let total = items.len();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    let mut lines: Vec<String> = items
        .iter()
        .take(MAX_ITEMS)
        .map(|i| {
            let number = i
                .get("number")
                .and_then(Value::as_str)
                .map(|n| format!("{n} "))
                .unwrap_or_default();
            let kind = i.get("kind").and_then(Value::as_str).unwrap_or("?");
            let title = i.get("title").and_then(Value::as_str).unwrap_or("");
            let asker = i
                .get("asker")
                .and_then(|a| a.get("handle"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let host = i
                .get("host")
                .and_then(Value::as_str)
                .map(|h| format!(" on {h}"))
                .unwrap_or_default();
            let probe = serde_json::from_value::<ItemProbe>(i.clone())
                .ok()
                .and_then(|v| v.probe);
            let suffix = crate::question_probe::check_suffix(probe.as_ref(), now);
            if asker.is_empty() {
                format!("- {number}{kind}: {title}{host}{suffix}")
            } else {
                format!("- {number}{kind}: {title} (from {asker}{host}){suffix}")
            }
        })
        .collect();
    if total > MAX_ITEMS {
        lines.push(format!(
            "... and {} more; the full list is on your questions file.",
            total - MAX_ITEMS
        ));
    }
    if lines.is_empty() {
        return String::from("Nothing is waiting on you.");
    }
    let mut out = format!("Waiting on you ({}):\n", total);
    out.push_str(&lines.join("\n"));
    out
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
