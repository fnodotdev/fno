//! The think-close rule. A think node ends in a study doc whose recommendation
//! section ranks follow-up work. Closing the node must not leave that work as
//! prose: each item names a node id or a not-now reason, or the close refuses
//! and lists the unfiled items.
//!
//! Narrow on purpose. The rule fires only when the node ran a think session and
//! nothing that builds, and a study doc is reachable (the `plan_path`, or an `.md` path in the
//! close note or the stored completion note), and that doc has one of the
//! recommendation headings below. Anything else closes as it always did.

use super::backlog_ready::resolve_plan_probe;
use super::workflows::text_at;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;

const HEADINGS: &[&str] = &["ranked gaps", "recommendations", "next steps"];

/// A study node: it ran a think session and nothing that builds. A node that
/// went on to blueprint, execute or ship closes on its PR, and its plan's
/// "Next steps" list is not a study's recommendations.
fn is_study_node(node: &Value) -> bool {
    let phases: Vec<&str> = node
        .get("sessions")
        .and_then(Value::as_array)
        .map(|s| s.iter().filter_map(|x| text_at(x, "phase")).collect())
        .unwrap_or_default();
    phases.contains(&"think")
        && phases
            .iter()
            .all(|p| *p == "think" || *p == "review")
}

fn candidate_docs(node: &Value, note: Option<&str>) -> Vec<PathBuf> {
    let mut docs: Vec<PathBuf> = resolve_plan_probe(node).into_iter().collect();
    let cwd = text_at(node, "cwd").unwrap_or("");
    let stored = text_at(node, "completion_note");
    for text in [note, stored].into_iter().flatten() {
        for token in text.split_whitespace() {
            let token = token.trim_matches(|c: char| ",;:()\"'`".contains(c));
            let token = token.trim_end_matches('.');
            if !token.ends_with(".md") {
                continue;
            }
            let p = PathBuf::from(token);
            docs.push(if p.is_absolute() {
                p
            } else {
                PathBuf::from(cwd).join(p)
            });
        }
    }
    docs
}

/// The top-level list items under the first recommendation heading, each as
/// its full text (continuation lines joined).
fn recommendation_items(doc: &str) -> Vec<String> {
    let mut in_section = false;
    let mut level = 0;
    let mut items: Vec<String> = Vec::new();
    let marker = Regex::new(r"^\s{0,3}(?:\d+[.)]|[-*])\s+(.*)$").expect("static pattern");
    for line in doc.lines() {
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            let title = line[hashes..].trim().to_lowercase();
            if in_section && hashes <= level {
                break;
            }
            if !in_section && HEADINGS.contains(&title.as_str()) {
                in_section = true;
                level = hashes;
            }
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(cap) = marker.captures(line) {
            items.push(cap[1].to_string());
        } else if let Some(last) = items.last_mut() {
            if !line.trim().is_empty() {
                last.push(' ');
                last.push_str(line.trim());
            }
        }
    }
    items
}

fn names_live_node(item: &str, rows: &[Value]) -> bool {
    let id = Regex::new(r"\b[a-z][a-z0-9]{0,7}-[0-9a-f]{4,8}\b").expect("static pattern");
    id.find_iter(item).any(|m| {
        m.as_str().bytes().any(|b| b.is_ascii_digit())
            && rows.iter().any(|r| text_at(r, "id") == Some(m.as_str()))
    })
}

fn gives_not_now_reason(item: &str) -> bool {
    let lower = item.to_lowercase();
    ["not now", "not-now", "not recommended now"]
        .iter()
        .any(|m| lower.contains(m))
}

/// The unfiled recommendation items of this node's study doc, oldest first.
/// Empty means the close may go on.
pub(crate) fn unfiled_items(node: &Value, rows: &[Value], note: Option<&str>) -> Vec<String> {
    if !is_study_node(node) {
        return Vec::new();
    }
    for path in candidate_docs(node, note) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let items = recommendation_items(&text);
        if items.is_empty() {
            continue;
        }
        return items
            .into_iter()
            .filter(|i| !names_live_node(i, rows) && !gives_not_now_reason(i))
            .collect();
    }
    Vec::new()
}

/// The refusal text, or `None` when every item is filed.
pub(crate) fn refusal(node: &Value, rows: &[Value], note: Option<&str>) -> Option<String> {
    let unfiled = unfiled_items(node, rows, note);
    if unfiled.is_empty() {
        return None;
    }
    let id = text_at(node, "id").unwrap_or("this node");
    let list: Vec<String> = unfiled
        .iter()
        .map(|i| {
            let short: String = i.chars().take(100).collect();
            format!("  - {short}")
        })
        .collect();
    Some(format!(
        "refused: {id} is a think node and its study doc has {n} recommendation item(s) with no \
         node id and no not-now reason. Nothing was written.\n{list}\n\
         File each as a node (fno backlog idea ...) and write the node id on its line in the \
         doc, or write \"not now: <reason>\" on the line. Then close again.",
        n = unfiled.len(),
        list = list.join("\n"),
    ))
}

#[cfg(test)]
#[path = "think_close_tests.rs"]
mod tests;
