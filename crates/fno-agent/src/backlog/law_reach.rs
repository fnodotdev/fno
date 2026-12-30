//! A new law reaches the work it changes.
//!
//! Before the law door writes, it reads the live rulings that say nearly the
//! same thing, and refuses until each one is named by `--supersedes` (it dies)
//! or `--keep` (it stands). After the write, it reads the open nodes the law
//! touches and mails each owner session.
//!
//! Both reads compare words, never meaning. A ruling filed under a node id
//! still shares the law's words, so the near read takes subject and decision
//! text together. A node that names the same thing in other words needs
//! `--sweep <word>` from the recorder.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use crate::decision_index;

/// Words that carry no topic: grammar, and the role words every ruling uses.
const FILLER: &[&str] = &[
    "be", "by", "with", "at", "as", "its", "this", "that", "from", "when", "every", "one", "any",
    "never", "only", "must", "may", "are", "was", "were", "has", "have", "each", "so", "if",
    "than", "then", "lead", "review", "agent", "user", "fno", "session", "sessions", "node",
    "nodes",
];

/// A near ruling shares at least this many topic words with the new law, and
/// they are at least half of the shorter word set. Measured on 377 live laws
/// (2026-11-13): 42 sit near another at this bar. The lockstep specimen
/// shares 7 words at 0.78.
const NEAR_MIN_SHARED: usize = 6;
const NEAR_MIN_RATIO: f64 = 0.5;

/// An open node joins the sweep when its words carry this share of the law's
/// word weight (inverse document frequency over the open nodes).
const SWEEP_MIN_SCORE: f64 = 0.3;
const SWEEP_MAX_SCORED: usize = 5;
const SWEEP_MAX_NAMED: usize = 10;

fn s<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn topic_words(text: &str) -> BTreeSet<String> {
    let mut words = crate::rules::tokens(text);
    words.retain(|w| w.len() >= 3 && !FILLER.contains(&w.as_str()));
    words
}

/// The live laws and lead role rulings near a new law in the same scope; a
/// `global` row on either side reaches every scope.
pub(crate) fn near_rulings<'a>(
    index: &'a decision_index::Index,
    subject: &str,
    decision: &str,
    scope: &str,
) -> Vec<&'a Value> {
    let new_words = topic_words(&format!("{subject} {decision}"));
    let in_scope = |r: &str| r == scope || r == "global" || scope == "global";
    let near = |row: &Value| {
        let words = topic_words(&format!("{} {}", s(row, "subject"), s(row, "decision")));
        let shared = words.intersection(&new_words).count();
        let shorter = words.len().min(new_words.len()).max(1);
        shared >= NEAR_MIN_SHARED && shared as f64 / shorter as f64 >= NEAR_MIN_RATIO
    };
    index
        .rows
        .iter()
        .filter(|r| decision_index::is_law(r) || decision_index::authority_of(r) == "role")
        .filter(|r| !s(r, "decision_id").is_empty())
        .filter(|r| in_scope(decision_index::row_scope(r)) && near(r))
        .collect()
}

/// The near-ruling refusal every write door prints before it records, read
/// against the live store. An unreadable store refuses nothing.
pub(crate) fn door_near_refusal(
    subject: &str,
    decision: &str,
    scope: &str,
    supersedes: Option<&str>,
    keep: &[String],
) -> Option<String> {
    let index = decision_index::default_store_live().ok()?;
    let near = near_rulings(&index, subject, decision, scope);
    unnamed_near_refusal(&near, supersedes, keep)
}

/// The decide door's near-ruling refusal. A decision on one subject (a PR
/// hold, a node ruling) competes only with live rulings on that same subject;
/// holds on other PRs share role words but not the ruling.
pub(crate) fn decide_near_refusal(
    subject: &str,
    decision: &str,
    scope: &str,
    supersedes: Option<&str>,
    keep: &[String],
) -> Option<String> {
    let index = decision_index::default_store_live().ok()?;
    let near = same_subject(near_rulings(&index, subject, decision, scope), subject);
    unnamed_near_refusal(&near, supersedes, keep)
}

/// A `--keep` value read as ids: one id, or a comma list of them.
pub(crate) fn split_ids(typed: &str) -> impl Iterator<Item = String> + '_ {
    typed
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(String::from)
}

fn same_subject<'a>(near: Vec<&'a Value>, subject: &str) -> Vec<&'a Value> {
    near.into_iter()
        .filter(|r| s(r, "subject").eq_ignore_ascii_case(subject.trim()))
        .collect()
}

/// A user's own board answer is the ruling, so it never refuses. It
/// supersedes the first live ruling on its own subject that `--keep` does
/// not name, and returns that id and the warning line the door prints. A
/// near ruling on another subject answers another question: it stands, and
/// the warning names it.
pub(crate) fn door_user_supersede(
    subject: &str,
    decision: &str,
    scope: &str,
    keep: &[String],
) -> (Option<String>, Option<String>) {
    let Ok(index) = decision_index::default_store_live() else {
        return (None, None);
    };
    let near = near_rulings(&index, subject, decision, scope);
    user_supersede_of(&near, subject, keep)
}

pub(crate) fn user_supersede_of(
    near: &[&Value],
    subject: &str,
    keep: &[String],
) -> (Option<String>, Option<String>) {
    let kept = |r: &&&Value| {
        keep.iter()
            .any(|k| k.eq_ignore_ascii_case(s(r, "decision_id")))
    };
    let (own, other): (Vec<&Value>, Vec<&Value>) = near
        .iter()
        .copied()
        .partition(|r| s(r, "subject").eq_ignore_ascii_case(subject.trim()));
    let mut open = own.iter().filter(|r| !kept(r));
    let first = open.next();
    let mut lines = Vec::new();
    if let Some(first) = first {
        let text = crate::law_match::one_line(s(first, "decision"), 120);
        lines.push(format!(
            "warning: this answer supersedes {} ({}): {text}",
            s(first, "decision_id"),
            s(first, "subject")
        ));
    }
    let rest: Vec<&str> = open.map(|r| s(r, "decision_id")).collect();
    if !rest.is_empty() {
        lines.push(format!(
            "  near rulings that still stand: {}",
            rest.join(", ")
        ));
    }
    let elsewhere: Vec<&str> = other
        .iter()
        .filter(|r| !kept(r))
        .map(|r| s(r, "decision_id"))
        .collect();
    if !elsewhere.is_empty() {
        let lead = if lines.is_empty() { "warning: " } else { "  " };
        lines.push(format!(
            "{lead}near rulings on other subjects still stand: {}",
            elsewhere.join(", ")
        ));
    }
    let id = first.map(|r| s(r, "decision_id").to_string());
    (id, (!lines.is_empty()).then(|| lines.join("\n")))
}

/// The refusal for near rulings the recorder did not name.
pub(crate) fn unnamed_near_refusal(
    near: &[&Value],
    supersedes: Option<&str>,
    keep: &[String],
) -> Option<String> {
    let named = |id: &str| {
        supersedes.is_some_and(|s| s.eq_ignore_ascii_case(id))
            || keep.iter().any(|k| k.eq_ignore_ascii_case(id))
    };
    let open: Vec<_> = near
        .iter()
        .filter(|r| !named(s(r, "decision_id")))
        .collect();
    if open.is_empty() {
        return None;
    }
    let mut message = format!(
        "{} live ruling(s) say nearly the same thing as this decision. Name each one: \
         --supersedes <id> retires it, --keep <id> keeps it beside the new decision",
        open.len()
    );
    for r in open {
        let text = crate::law_match::one_line(s(r, "decision"), 120);
        let (id, subject) = (s(r, "decision_id"), s(r, "subject"));
        message.push_str(&format!("\n  {id} ({subject}): {text}"));
    }
    Some(message)
}

/// The node id a ruling's subject names, by id or slug. A topic subject
/// names no node and no territory, so it reaches no lead.
fn node_of_subject(entries: &[Value], subject: &str) -> Option<String> {
    entries
        .iter()
        .find(|e| s(e, "id") == subject || s(e, "slug") == subject)
        .map(|e| s(e, "id").to_string())
}

/// The near rulings filed under another subject, in any scope. The door
/// refuses the unnamed ones in its own scope; the lead whose territory
/// holds the other subject never saw this decision land.
pub(crate) fn other_subject_near<'a>(
    index: &'a decision_index::Index,
    subject: &str,
    decision: &str,
) -> Vec<&'a Value> {
    near_rulings(index, subject, decision, "global")
        .into_iter()
        .filter(|r| !s(r, "subject").eq_ignore_ascii_case(subject.trim()))
        .collect()
}

/// After a write: one mail per live lead whose territory holds the subject
/// of a near ruling filed under another subject. Best effort, never a
/// failed write.
pub(crate) fn mail_near_leads(decision_id: &str, subject: &str, decision: &str) {
    let Ok(index) = decision_index::default_store_live() else {
        return;
    };
    let near: Vec<&Value> = other_subject_near(&index, subject, decision)
        .into_iter()
        .filter(|r| !s(r, "decision_id").eq_ignore_ascii_case(decision_id))
        .collect();
    if near.is_empty() {
        return;
    }
    let registry = crate::paths::AgentsHome::from_env().registry_json();
    let Ok(teams) = crate::territory::live_teams(&registry) else {
        return;
    };
    let Ok(entries) = crate::backlog::decisions_cli::read_graph_entries() else {
        return;
    };
    let projects = std::env::current_dir()
        .map_err(|e| e.to_string())
        .and_then(|cwd| crate::org_board::scope::project_map(&cwd));
    let me = crate::decide_door::ambient_agent_handle();
    let label = crate::numbers::display(decision_id);
    let mut mailed: BTreeSet<String> = BTreeSet::new();
    for row in near {
        let Some(node) = node_of_subject(&entries, s(row, "subject")) else {
            continue;
        };
        let covering = teams.iter().filter(|t| {
            crate::territory::compile_scope_ids(&t.scope, &entries, &projects)
                .is_ok_and(|ids| ids.contains(&node))
        });
        for team in covering {
            let Some(session) = team.holder_session.as_deref() else {
                continue;
            };
            let writer = me.as_deref() == Some(crate::identity::canonical_handle(session).as_str());
            if writer || !mailed.insert(session.to_string()) || cfg!(test) {
                continue;
            }
            let text = format!(
                "Decision {label} ({subject}) landed near {} ({}) in your territory: {}. \
                 Read it: fno inbox decisions {decision_id}. Align the work, or reply why it stands.",
                crate::numbers::display(s(row, "decision_id")),
                s(row, "subject"),
                crate::law_match::one_line(decision, 200)
            );
            let runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
            let sender = crate::system_sender::system_name("law-near");
            match crate::first_check::send_mail(runner, &sender, session, &text) {
                Ok(()) => eprintln!("decision: {label} mailed the lead {}.", team.holder),
                Err(e) => eprintln!(
                    "decision: {label} sits near {} in {}'s territory. The mail failed ({e}).",
                    s(row, "decision_id"),
                    team.holder
                ),
            }
        }
    }
}

/// The node fields the sweep reads, parsed once per row.
#[derive(Deserialize, Default)]
#[serde(default)]
struct NodeRow {
    id: String,
    title: String,
    details: String,
    status: String,
    locked_by: String,
    pr_number: Option<u64>,
    plan_path: Option<String>,
}

/// The session id that owns a node, from its lock. A lock that names no
/// session (a handover placeholder) has no owner to mail.
fn owner_session(row: &NodeRow) -> Option<&str> {
    let lock = row.locked_by.as_str();
    let id = lock.rsplit(':').next().unwrap_or(lock).trim();
    let uuid = id.len() == 36
        && id.chars().filter(|c| *c == '-').count() == 4
        && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
    uuid.then_some(id)
}

fn node_text(row: &NodeRow) -> String {
    format!("{} {}", row.title, row.details)
}

/// The open nodes a law touches: the best word matches over the open board
/// (rare words weigh more), then every node that carries a `--sweep` word.
fn touched_nodes(rows: &[Value], law: &str, sweep: &[String]) -> Vec<NodeRow> {
    let closed = ["done", "superseded", "deferred", "archived", "cancelled"];
    let open: Vec<NodeRow> = rows
        .iter()
        .filter_map(|r| NodeRow::deserialize(r).ok())
        .filter(|n| !closed.contains(&n.status.as_str()))
        .collect();
    let docs: Vec<BTreeSet<String>> = open.iter().map(|r| topic_words(&node_text(r))).collect();
    let mut df: BTreeMap<&str, f64> = BTreeMap::new();
    for w in docs.iter().flatten() {
        *df.entry(w.as_str()).or_default() += 1.0;
    }
    let n = docs.len() as f64;
    let idf = |w: &str| {
        let d = df.get(w).copied().unwrap_or(0.0);
        (1.0 + (n - d + 0.5) / (d + 0.5)).ln()
    };
    let query = topic_words(law);
    let total: f64 = query.iter().map(|w| idf(w)).sum();
    let mut scored: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .map(|(i, words)| {
            (
                query.intersection(words).map(|w| idf(w)).sum::<f64>() / total,
                i,
            )
        })
        .filter(|(score, _)| *score >= SWEEP_MIN_SCORE)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut picked: Vec<usize> = scored.iter().take(SWEEP_MAX_SCORED).map(|p| p.1).collect();
    let words: Vec<String> = sweep
        .iter()
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let named: Vec<usize> = open
        .iter()
        .enumerate()
        .filter(|(i, _)| !picked.contains(i))
        .filter(|(_, node)| {
            let text = node_text(node).to_lowercase();
            words.iter().any(|w| text.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .take(SWEEP_MAX_NAMED)
        .collect();
    picked.extend(named);
    let mut slots: Vec<Option<NodeRow>> = open.into_iter().map(Some).collect();
    picked
        .into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}

/// The sweep after a law lands: one mail per owned node, one stderr line per
/// node. Best effort: an unreadable board is one line, never a failed write.
pub(crate) fn sweep_after_law(decision_id: &str, subject: &str, decision: &str, sweep: &[String]) {
    let rows = match crate::backlog::decisions_cli::read_graph_entries() {
        Ok(rows) => rows,
        Err(reason) => return eprintln!("decision: open-work sweep skipped ({reason})"),
    };
    let label = crate::numbers::display(decision_id);
    for row in touched_nodes(&rows, &format!("{subject} {decision}"), sweep) {
        let mut work = format!("node {} ({})", row.id, row.title);
        if let Some(pr) = row.pr_number {
            work.push_str(&format!(", PR {pr}"));
        }
        if let Some(plan) = row.plan_path.as_deref().filter(|p| !p.is_empty()) {
            work.push_str(&format!(", plan {plan}"));
        }
        // A test process never mails the live fleet.
        let Some(owner) = owner_session(&row).filter(|_| !cfg!(test)) else {
            eprintln!("decision: {label} touches {work}. No owner session to mail.");
            continue;
        };
        let text = format!(
            "Law {label} ({subject}) landed: {}. It can change your {work}. \
             Read it: fno inbox decisions {decision_id}. Align the work, or reply why it stands.",
            crate::law_match::one_line(decision, 200)
        );
        let runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
        let sender = crate::system_sender::system_name("law-sweep");
        match crate::first_check::send_mail(runner, &sender, owner, &text) {
            Ok(()) => eprintln!("decision: {label} mailed the owner of {work}."),
            Err(e) => eprintln!("decision: {label} touches {work}. The mail failed ({e})."),
        }
    }
}

#[cfg(test)]
#[path = "law_reach_tests.rs"]
mod tests;
