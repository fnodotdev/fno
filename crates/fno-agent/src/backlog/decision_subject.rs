//! The typed subject of a decision record.
//!
//! A decision's `subject` has always been one free string: a node id, a PR
//! ref, or a topic. The door now stamps `subject_kind` beside it, and the
//! listing splits it into node, PR and description columns. A row recorded
//! before the stamp carries no kind, so the kind is read from the string.

use serde_json::{json, Value};

/// The kind a subject string names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Node,
    Pr,
    Topic,
}

impl SubjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Pr => "pr",
            Self::Topic => "topic",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "node" => Some(Self::Node),
            "pr" => Some(Self::Pr),
            "topic" => Some(Self::Topic),
            _ => None,
        }
    }
}

/// The kind a subject string names. A node id needs a dash, so a bare word
/// that happens to be hex never reads as a node.
pub fn classify(subject: &str) -> SubjectKind {
    let s = subject.trim();
    if pr_number(s).is_some() {
        SubjectKind::Pr
    } else if s.contains('-')
        && !s.contains(char::is_whitespace)
        && super::node_ref::is_wellformed_node_id(s)
    {
        SubjectKind::Node
    } else {
        SubjectKind::Topic
    }
}

/// The PR number of `owner/repo#N`, a `/pull/N` URL, `PR N`, or `PR #N`.
fn pr_number(s: &str) -> Option<i64> {
    let lower = s.to_ascii_lowercase();
    let tail = if let Some((_, n)) = lower.split_once("/pull/") {
        n
    } else if let Some(n) = lower.strip_prefix("pr-") {
        n
    } else if let Some(n) = lower.strip_prefix("pr ") {
        n.trim_start_matches('#')
    } else {
        let (repo, n) = lower.split_once('#')?;
        if !repo.contains('/') || repo.contains(char::is_whitespace) {
            return None;
        }
        n
    };
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Add `subject_kind` to a decision event's data, next to `subject`.
pub fn stamp(data: &mut Value, subject: &str) {
    data["subject_kind"] = json!(classify(subject).as_str());
}

/// Add the split columns to a listing row: `subject_kind`, `subject_node`,
/// `subject_pr`, `subject_text`. The stored kind wins; a row with none, or an
/// unknown one, is read from its subject string.
pub fn split_into(row: &mut Value) {
    let subject = row
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let kind = row
        .get("subject_kind")
        .and_then(Value::as_str)
        .and_then(SubjectKind::parse)
        .unwrap_or_else(|| classify(&subject));
    let (node, pr, text) = match kind {
        SubjectKind::Node => (subject, String::new(), String::new()),
        SubjectKind::Pr => (
            String::new(),
            pr_number(&subject)
                .map(|n| format!("#{n}"))
                .unwrap_or_default(),
            String::new(),
        ),
        SubjectKind::Topic => (String::new(), String::new(), subject),
    };
    row["subject_kind"] = json!(kind.as_str());
    row["subject_node"] = json!(node);
    row["subject_pr"] = json!(pr);
    row["subject_text"] = json!(text);
}

/// The per-read lookup the cross-fill answers from: the exact-id tier, the
/// primary `pr_number` tier and every `additional_prs` number. Each map keeps
/// the first row claiming a key, so the indexed fill answers the row the
/// per-row scan it replaced would have found first; primary outranks
/// additional on a shared number. One build per read, a hash hit per row.
pub struct CrossFillIndex<'a> {
    by_id: std::collections::HashMap<&'a str, &'a Value>,
    by_primary_pr: std::collections::HashMap<i64, &'a Value>,
    by_additional_pr: std::collections::HashMap<i64, &'a Value>,
}

impl<'a> CrossFillIndex<'a> {
    pub fn new(entries: &'a [Value]) -> Self {
        let mut index = CrossFillIndex {
            by_id: std::collections::HashMap::new(),
            by_primary_pr: std::collections::HashMap::new(),
            by_additional_pr: std::collections::HashMap::new(),
        };
        for e in entries {
            if let Some(id) = e.get("id").and_then(Value::as_str) {
                index.by_id.entry(id).or_insert(e);
            }
            if let Some(n) = e.get("pr_number").and_then(Value::as_i64) {
                index.by_primary_pr.entry(n).or_insert(e);
            }
            if let Some(rows) = e.get("additional_prs").and_then(Value::as_array) {
                for p in rows {
                    if let Some(n) = p.get("number").and_then(Value::as_i64) {
                        index.by_additional_pr.entry(n).or_insert(e);
                    }
                }
            }
        }
        index
    }

    /// The per-row fill, the scan `cross_fill` ran verbatim: a known node
    /// names its PR (its own primary, else its first additional) and a known
    /// PR names its node, primary outranking additional. Advisory: an entry
    /// the graph did not supply, or a PR no row claims, leaves the row
    /// one-sided.
    pub fn cross_fill(&self, row: &mut Value) {
        let node = row
            .get("subject_node")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let pr = row
            .get("subject_pr")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match (node.is_empty(), pr.is_empty()) {
            (false, true) => {
                let entry = self.by_id.get(node.as_str());
                let number = entry
                    .and_then(|e| e.get("pr_number").and_then(Value::as_i64))
                    .or_else(|| {
                        entry.and_then(|e| e.get("additional_prs")).and_then(|a| {
                            a.as_array().and_then(|rows| {
                                rows.iter()
                                    .find_map(|p| p.get("number").and_then(Value::as_i64))
                            })
                        })
                    });
                if let Some(n) = number {
                    row["subject_pr"] = json!(format!("#{n}"));
                }
            }
            (true, false) => {
                let Ok(n) = pr.trim_start_matches('#').parse::<i64>() else {
                    return;
                };
                let hit = self
                    .by_primary_pr
                    .get(&n)
                    .or_else(|| self.by_additional_pr.get(&n));
                if let Some(id) = hit.and_then(|e| e.get("id")).and_then(Value::as_str) {
                    row["subject_node"] = json!(id);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "decision_subject_tests.rs"]
mod tests;
