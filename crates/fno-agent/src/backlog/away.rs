//! The away report: what finished while the user was gone and what waits on them.
//!
//! A pure fold over rows `day` already reads: graph rows, the decision
//! journal and the open operator questions. It adds no store of its own.

use chrono::{DateTime, FixedOffset};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use super::outstanding::Question;

const ITEM_CAP: usize = 25;

fn in_window(raw: Option<&str>, from: DateTime<FixedOffset>, to: DateTime<FixedOffset>) -> bool {
    raw.and_then(|r| DateTime::parse_from_rfc3339(r).ok())
        .is_some_and(|ts| ts >= from && ts < to)
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub fn fold_away(
    entries: &[Value],
    decisions_raw: &str,
    asks: &[Question],
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
) -> Value {
    let mut closed = Vec::new();
    let mut merged = Vec::new();
    let mut started = Vec::new();
    for entry in entries {
        let Some(id) = text(entry, "id") else {
            continue;
        };
        let title = text(entry, "title").unwrap_or("");
        if in_window(text(entry, "completed_at"), from, to) {
            let pr = entry.pointer("/pr_number").and_then(Value::as_i64);
            closed.push(json!({"node": id, "title": title, "project": text(entry, "project"), "pr_number": pr}));
            if let Some(pr) = pr.filter(|_| text(entry, "merge_status") == Some("merged")) {
                merged.push(json!({"pr_number": pr, "pr_url": text(entry, "pr_url"), "node": id, "title": title}));
            }
        }
        let began = entry
            .pointer("/sessions")
            .and_then(Value::as_array)
            .is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|s| in_window(text(s, "started_at"), from, to))
            });
        if began {
            started.push(json!({"node": id, "title": title, "status": text(entry, "status")}));
        }
    }
    let mut rulings = Vec::new();
    for line in decisions_raw.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if text(&row, "type") != Some("operator_decision") || !in_window(text(&row, "ts"), from, to)
        {
            continue;
        }
        let Some(data) = row.pointer("/data") else {
            continue;
        };
        rulings.push(json!({
            "id": text(data, "decision_id"),
            "subject": text(data, "subject"),
            "decision": text(data, "decision"),
            "by": text(data, "authority_source"),
        }));
    }
    let waiting: Vec<Value> = asks
        .iter()
        .map(|q| {
            json!({
                "id": q.id,
                "node": q.node,
                "asked_at": q.ts,
                "question": q.question,
                "action": q.ask,
                "options": q.options,
            })
        })
        .collect();
    json!({
        "closed": closed,
        "merged": merged,
        "started": started,
        "rulings": rulings,
        "waiting": waiting,
    })
}

/// The member set one lead's stored team scope expands to: row-id members
/// are epic territories (descendants join through `children`, cycle-safe);
/// the rest are project names, alias-normalized by `canonical_members`.
pub(crate) struct Territory {
    projects: HashSet<String>,
    ids: HashSet<String>,
}

impl Territory {
    /// A row holds when its id is a member-or-descendant id, or its project
    /// is a member project.
    fn holds_row(&self, row: &Value) -> bool {
        text(row, "id").is_some_and(|id| self.ids.contains(id))
            || text(row, "project").is_some_and(|p| self.projects.contains(p))
    }

    /// An ask or ruling is in-territory when its node/subject resolves to a
    /// member-or-descendant id, or to a row whose project is a member
    /// project. Unresolvable references stay visible (conservative).
    fn holds_ref(&self, id_project: &HashMap<&str, &str>, node: Option<&str>) -> bool {
        match node {
            None => true,
            Some(node) if self.ids.contains(node) => true,
            Some(node) => match id_project.get(node) {
                Some(project) => self.projects.contains(project),
                None => true,
            },
        }
    }
}

/// Resolve one lead's territory from its stored `role_scope`.
pub(crate) fn lead_territory(
    name: &str,
    scope: &str,
    projects: &HashMap<String, String>,
    entries: &[Value],
) -> Result<Territory, String> {
    let members = crate::loop_lead::canonical_members(scope, projects);
    if members.is_empty() {
        return Err(format!("fno-agent day: lead '{name}' carries an empty territory (role_scope is unset or blank)"));
    }
    let ids_by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| text(entry, "id").map(|id| (id, entry)))
        .collect();
    let mut territory = Territory {
        projects: HashSet::new(),
        ids: HashSet::new(),
    };
    let mut queue: Vec<&str> = Vec::new();
    for member in &members {
        if ids_by_id.contains_key(member.as_str()) {
            queue.push(member.as_str());
        } else {
            territory.projects.insert(member.clone());
        }
    }
    while let Some(id) = queue.pop() {
        if !territory.ids.insert(id.to_string()) {
            continue;
        }
        if let Some(entry) = ids_by_id.get(id) {
            let kids = entry.get("children").and_then(Value::as_array);
            for kid in kids.into_iter().flatten() {
                let kid_id = kid.as_str().or_else(|| text(kid, "id"));
                if let Some(kid_id) = kid_id {
                    queue.push(kid_id);
                }
            }
        }
    }
    Ok(territory)
}

/// Keep only the rows, asks and rulings inside `territory`; unresolvable
/// references pass through so a morning report never silently loses a row
/// the user must tackle.
pub(crate) fn scope_away_inputs(
    entries: &mut Vec<Value>,
    asks: &mut Vec<Question>,
    decisions_raw: &mut String,
    territory: &Territory,
) {
    let id_project: HashMap<&str, &str> = entries
        .iter()
        .filter_map(|entry| {
            let id = text(entry, "id")?;
            let project = text(entry, "project")?;
            Some((id, project))
        })
        .collect();
    // The id map is read BEFORE the retain: an ask whose node maps to a row
    // the retain drops is provably out-of-territory, not unresolvable.
    entries.retain(|row| territory.holds_row(row));
    asks.retain(|q| match q.node.as_deref() {
        None => true,
        Some(node) => territory.holds_ref(&id_project, Some(node)),
    });
    let kept: Vec<&str> = decisions_raw
        .lines()
        .filter(|line| {
            let Ok(row) = serde_json::from_str::<Value>(line.trim()) else {
                return true;
            };
            let subject = text(&row, "subject").or_else(|| {
                row.get("data")
                    .and_then(|d| d.get("subject"))
                    .and_then(Value::as_str)
            });
            match subject {
                Some(subject) => territory.holds_ref(&id_project, Some(subject)),
                None => true,
            }
        })
        .collect();
    *decisions_raw = kept.join("\n");
}

fn section(out: &mut Vec<String>, title: &str, rows: &[Value], line: impl Fn(&Value) -> String) {
    out.push(format!("## {title} ({})", rows.len()));
    if rows.is_empty() {
        out.push("- none".to_string());
    }
    for row in rows.iter().take(ITEM_CAP) {
        out.push(format!("- {}", line(row)));
    }
    if rows.len() > ITEM_CAP {
        out.push(format!(
            "- and {} more (use --json for all)",
            rows.len() - ITEM_CAP
        ));
    }
}

fn s<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn render(payload: &Value) -> String {
    let away = &payload["away"];
    let list = |key: &str| away[key].as_array().cloned().unwrap_or_default();
    let lead = payload
        .pointer("/away/lead")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let head = match lead {
        Some(name) => format!(
            "# Away report for {name}: {} to {}",
            payload
                .pointer("/window/from")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .pointer("/window/to")
                .and_then(Value::as_str)
                .unwrap_or("")
        ),
        None => format!(
            "# Away report: {} to {}",
            payload
                .pointer("/window/from")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .pointer("/window/to")
                .and_then(Value::as_str)
                .unwrap_or("")
        ),
    };
    let mut out = vec![head];
    section(&mut out, "Waiting on you", &list("waiting"), |q| {
        let action = if s(q, "action").is_empty() {
            s(q, "question")
        } else {
            s(q, "action")
        };
        let options = q["options"].as_array().map(|o| {
            o.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" | ")
        });
        match options.filter(|o| !o.is_empty()) {
            Some(o) => format!("{} {}: {action} [{o}]", s(q, "id"), s(q, "node")),
            None => format!("{} {}: {action}", s(q, "id"), s(q, "node")),
        }
    });
    section(&mut out, "PRs merged", &list("merged"), |r| {
        format!("#{} {} ({})", r["pr_number"], s(r, "title"), s(r, "node"))
    });
    section(&mut out, "Nodes closed", &list("closed"), |r| {
        format!("{} {}", s(r, "node"), s(r, "title"))
    });
    section(&mut out, "Rulings", &list("rulings"), |r| {
        format!("{} {}: {}", s(r, "id"), s(r, "subject"), s(r, "decision"))
    });
    section(&mut out, "Work started", &list("started"), |r| {
        format!("{} {} [{}]", s(r, "node"), s(r, "title"), s(r, "status"))
    });
    out.join("\n")
}

#[cfg(test)]
#[path = "away_tests.rs"]
mod tests;
