//! `fno inbox decisions upkeep propose` and `retire`: the pruning pass over
//! live rulings.
//!
//! The index only grows. One-off grants, holds on merged PRs, release cuts
//! that shipped and withdrawn rulings stay live and crowd the few slots a
//! prompt injects. `propose` reads every live row, classifies the ones a
//! measurement can prove dead, and writes a checklist with the evidence per
//! row. It retires nothing: retiring a law is the user's call. `retire`
//! reads the ticked lines back and retracts each through the attended
//! retract door, so the lane checks and the undo receipt are that door's.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;

use crate::decision_index;
use crate::law_match::{row_id, row_subject};
use crate::org_board::budget;

const GRANT_DAYS: i64 = 14;
const HOLD_DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrState {
    Open,
    Merged(String),
    Closed(String),
}

/// What one pass measured outside the rows themselves.
pub(crate) struct Facts<'a> {
    pub now: DateTime<Utc>,
    /// `Some(true)` closed, `Some(false)` open, `None` no such node.
    pub node_closed: &'a dyn Fn(&str) -> Option<bool>,
    /// `Some(true)` for a node whose status is `superseded` but unverified.
    pub node_superseded: &'a dyn Fn(&str) -> bool,
    pub pr_state: &'a dyn Fn(&str, i64) -> Option<PrState>,
    pub tags: &'a BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Proposal {
    pub id: String,
    pub subject: String,
    pub class: &'static str,
    pub mechanical: bool,
    pub reason: String,
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ExpiryKind {
    kind: String,
}

/// The row fields this pass reads, parsed once. A row of an unexpected
/// shape reads as empty, so it never classifies.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct RowView {
    ts: String,
    decision: String,
    number: Option<String>,
    expiry_ref: Option<ExpiryKind>,
}

fn view(row: &Value) -> RowView {
    RowView::deserialize(row).unwrap_or_default()
}

/// The graph fields this pass reads from a node entry.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct NodeView {
    id: String,
    status: String,
}

fn age_days(row: &Value, now: DateTime<Utc>) -> Option<i64> {
    let ts = view(row).ts;
    let at = DateTime::parse_from_rfc3339(&ts).ok()?.with_timezone(&Utc);
    Some((now - at).num_days())
}

/// `<prefix>:<owner/repo>#<n>@...` to its repo (if owner-qualified) and number.
fn door_pr(subject: &str) -> Option<(Option<String>, i64)> {
    let rest = subject.split_once(':')?.1;
    let head = rest.split('@').next()?;
    let (repo, n) = head.split_once('#')?;
    let n = n.parse::<i64>().ok()?;
    Some((repo.contains('/').then(|| repo.to_lowercase()), n))
}

/// Every `x.y.z` in the text, so a `v0.0.18rc4` names 0.0.18.
fn versions_in(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|t| t.trim_matches('.'))
        .filter(|t| {
            let parts: Vec<&str> = t.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.parse::<u32>().is_ok())
        })
        .map(str::to_string)
        .collect()
}

fn node_tokens(subject: &str) -> Vec<String> {
    subject
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|t| {
            t.split_once('-').is_some_and(|(p, h)| {
                !p.is_empty()
                    && p.len() <= 6
                    && p.bytes().all(|b| b.is_ascii_lowercase())
                    && (3..=8).contains(&h.len())
                    && h.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        })
        .map(str::to_string)
        .collect()
}

/// A row its recorder pinned to outlive its node: `--expiry never`, or one
/// of the board answers lead ruling D3356 classed as a general rule.
fn is_standing(row: &Value) -> bool {
    let v = view(row);
    v.expiry_ref.is_some_and(|e| e.kind == "never")
        || decision_index::is_pinned_standing(row_id(row))
        || v.number
            .as_deref()
            .is_some_and(decision_index::is_pinned_standing)
}

/// One arm's answer: class, whether a measurement proved it, the reason.
type Verdict = (&'static str, bool, String);

/// A grant or hold: dead when its PR closed, or when the PR no longer
/// resolves and the row is past its window.
fn door_verdict(prefix: &str, subject: &str, age: Option<i64>, facts: &Facts) -> Option<Verdict> {
    let (repo, number) = door_pr(subject)?;
    if let Some(repo) = &repo {
        match (facts.pr_state)(repo, number) {
            Some(PrState::Merged(at)) => {
                return Some(("pr-closed", true, format!("{repo}#{number} merged {at}")))
            }
            Some(PrState::Closed(at)) => {
                return Some((
                    "pr-closed",
                    true,
                    format!("{repo}#{number} closed unmerged {at}"),
                ))
            }
            Some(PrState::Open) => return None,
            None => {}
        }
    }
    let limit = if prefix == "merge-grant:" {
        GRANT_DAYS
    } else {
        HOLD_DAYS
    };
    let old = age.filter(|a| *a >= limit)?;
    let why = match &repo {
        Some(r) => format!("GitHub does not resolve {r}#{number}"),
        None => format!("repo slug has no owner, so #{number} names a pre-rename repo"),
    };
    Some((
        "stale-door",
        prefix == "merge-grant:",
        format!("{why}; row is {old}d old"),
    ))
}

/// A release ruling is dead once the newest version it names has a tag.
fn release_verdict(subject: &str, text: &str, facts: &Facts) -> Option<Verdict> {
    let mut found = versions_in(subject);
    if found.is_empty() {
        found = versions_in(text);
    }
    let newest = found.into_iter().max_by_key(|v| {
        v.split('.')
            .filter_map(|p| p.parse::<u32>().ok())
            .collect::<Vec<_>>()
    })?;
    facts.tags.contains(&format!("v{newest}")).then(|| {
        (
            "release-cut",
            true,
            format!("tag v{newest} exists, so the cut shipped"),
        )
    })
}

/// A ruling whose subject names nodes: dead when every one is closed.
fn node_verdict(row: &Value, subject: &str, facts: &Facts) -> Option<Verdict> {
    let nodes: Vec<String> = node_tokens(subject)
        .into_iter()
        .filter(|n| (facts.node_closed)(n).is_some())
        .collect();
    if nodes.is_empty() || is_standing(row) {
        return None;
    }
    if nodes.iter().all(|n| (facts.node_closed)(n) == Some(true)) {
        return Some((
            "node-closed",
            true,
            format!(
                "node {} closed; check the ruling is not a general rule",
                nodes.join(", ")
            ),
        ));
    }
    nodes.iter().all(|n| (facts.node_superseded)(n)).then(|| {
        (
            "node-superseded",
            false,
            format!(
                "node {} superseded, the supersession unverified",
                nodes.join(", ")
            ),
        )
    })
}

/// The one classifier: a row to its proposal, or none. Pure over `Facts`.
pub(crate) fn classify(row: &Value, facts: &Facts) -> Option<Proposal> {
    let id = row_id(row).to_string();
    let subject = row_subject(row).trim().to_string();
    let text = view(row).decision.trim().to_string();
    let lower = text.to_lowercase();
    let mk = |class, mechanical, reason: String| {
        Some(Proposal {
            id: id.clone(),
            subject: subject.clone(),
            class,
            mechanical,
            reason,
        })
    };
    if lower.starts_with("withdrawn") {
        return mk("withdrawn", true, "its own text opens WITHDRAWN".into());
    }
    let age = age_days(row, facts.now);
    // A freeze's lift row overrides a freeze record that outlives it, so
    // retracting a lift can re-freeze merges: freezes are never proposed.
    if subject.starts_with("merge-freeze:") {
        return None;
    }
    let door = ["merge-grant:", "pr-hold:"]
        .into_iter()
        .find(|p| subject.starts_with(p));
    let verdict = if let Some(prefix) = door {
        door_verdict(prefix, &subject, age, facts)
    } else if (subject.starts_with("release:") || subject.starts_with("release-"))
        && ["cut", "stable", "scope", "gate"]
            .iter()
            .any(|k| subject.contains(k))
    {
        release_verdict(&subject, &text, facts)
    } else {
        node_verdict(row, &subject, facts)
    };
    verdict.and_then(|(class, mechanical, reason)| mk(class, mechanical, reason))
}

/// Rulings that tune a freeze a later lift row ended. A lift row is a
/// freeze-subject row whose text opens `lift`; it ends the older rows of the
/// same scope (the subject's first word), and itself stays as the record.
pub(crate) fn lifted_freeze_rows(rows: &[Value]) -> Vec<Proposal> {
    let freeze = |r: &Value| {
        let s = row_subject(r);
        s.contains("freeze") && !s.starts_with("merge-freeze:")
    };
    let text = |r: &Value| view(r).decision.trim().to_lowercase();
    let ts = |r: &Value| view(r).ts;
    let mut out = Vec::new();
    for lift in rows
        .iter()
        .filter(|r| freeze(r) && text(r).starts_with("lift"))
    {
        let scope = row_subject(lift).split('-').next().unwrap_or("");
        let lifted_at = ts(lift);
        let named = view(lift)
            .number
            .unwrap_or_else(|| row_id(lift).to_string());
        for r in rows.iter().filter(|r| {
            freeze(r)
                && !text(r).starts_with("lift")
                && row_subject(r).starts_with(scope)
                && ts(r).as_str() < lifted_at.as_str()
        }) {
            out.push(Proposal {
                id: row_id(r).to_string(),
                subject: row_subject(r).to_string(),
                class: "freeze-lifted",
                mechanical: false,
                reason: format!(
                    "{named} lifted the {scope} freeze on {}",
                    lifted_at.get(..10).unwrap_or("")
                ),
            });
        }
    }
    out
}

pub(crate) fn render(live: usize, props: &[Proposal], now: DateTime<Utc>) -> String {
    let mut out = String::new();
    out.push_str("# Decision retirement proposal\n\n");
    out.push_str(&format!(
        "Generated {}. {live} live rulings read; {} proposed ({}%). Nothing is retired yet.\n\n",
        now.format("%Y-%m-%d"),
        props.len(),
        if live == 0 {
            0
        } else {
            props.len() * 100 / live
        }
    ));
    out.push_str("Tick the boxes you approve, then run `fno inbox decisions upkeep retire --from <this file>`. `--all` ticks every line. Each retraction keeps the row in the append-only history, and `fno inbox decisions restore <id>` undoes it.\n");
    for (title, mechanical) in [("Evidence read this run", true), ("Judgment calls", false)] {
        let group: Vec<&Proposal> = props
            .iter()
            .filter(|p| p.mechanical == mechanical)
            .collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {title} ({})\n", group.len()));
        let mut classes: Vec<&str> = group.iter().map(|p| p.class).collect();
        classes.sort();
        classes.dedup();
        for class in classes {
            out.push_str(&format!("\n### {class}\n\n"));
            for p in group.iter().filter(|p| p.class == class) {
                out.push_str(&format!("- [ ] {} `{}`: {}\n", p.id, p.subject, p.reason));
            }
        }
    }
    out
}

/// The ids ticked in a proposal, with each line's reason.
pub(crate) fn ticked(file: &str, all: bool) -> Vec<(String, String)> {
    file.lines()
        .filter_map(|l| {
            let rest = l
                .strip_prefix("- [x] ")
                .or_else(|| l.strip_prefix("- [X] "))
                .or_else(|| all.then(|| l.strip_prefix("- [ ] ")).flatten())?;
            let (id, tail) = rest.split_once(' ')?;
            let reason = tail.split_once("`: ").map_or(tail, |(_, r)| r);
            Some((id.to_string(), reason.trim().to_string()))
        })
        .collect()
}

fn gh_pr_state(repo: &str, number: i64) -> Option<PrState> {
    let argv: Vec<String> = [
        "gh",
        "api",
        format!("repos/{repo}/pulls/{number}").as_str(),
        "--jq",
        "[.state,(.merged|tostring),(.merged_at // .closed_at // \"\")]|@tsv",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let out = budget::run_with_timeout(&argv, Path::new("."), Duration::from_secs(20)).ok()?;
    let text = String::from_utf8_lossy(&out).trim().to_string();
    let mut f = text.split('\t');
    let (state, merged, at) = (f.next()?, f.next()?, f.next().unwrap_or("").to_string());
    Some(match (state, merged) {
        ("open", _) => PrState::Open,
        (_, "true") => PrState::Merged(at),
        _ => PrState::Closed(at),
    })
}

fn git_tags(root: &Path) -> BTreeSet<String> {
    let argv: Vec<String> = ["git", "tag", "-l"].iter().map(|s| s.to_string()).collect();
    budget::run_with_timeout(&argv, root, Duration::from_secs(20))
        .map(|o| {
            String::from_utf8_lossy(&o)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn default_output() -> Option<PathBuf> {
    crate::decision_log::log_path().map(|p| p.with_file_name("decision-retire-proposal.md"))
}

fn usage() -> &'static str {
    "usage: fno inbox decisions upkeep propose [--output FILE] | fno inbox decisions upkeep retire --from FILE [--all]"
}

pub(crate) fn run_propose(args: &[String]) -> i32 {
    let mut output: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.clone().next()) {
            ("--output", Some(v)) => {
                output = Some(PathBuf::from(v));
                it.next();
            }
            _ => {
                eprintln!(
                    "fno inbox decisions upkeep propose: no such option: {a}\n{}",
                    usage()
                );
                return 2;
            }
        }
    }
    let Some(path) = output.or_else(default_output) else {
        eprintln!("fno inbox decisions upkeep propose: no plans dir resolves; pass --output FILE");
        return 1;
    };
    let live = match crate::backlog::decisions_cli::live_rows() {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("fno inbox decisions upkeep propose: the live rows could not be read ({e})");
            return 1;
        }
    };
    let entries = crate::backlog::decisions_cli::read_graph_entries().unwrap_or_default();
    let by_id: HashMap<String, (&Value, NodeView)> = entries
        .iter()
        .filter_map(|e| {
            let n = NodeView::deserialize(e).ok()?;
            (!n.id.is_empty()).then(|| (n.id.clone(), (e, n)))
        })
        .collect();
    let node_closed = |id: &str| {
        by_id
            .get(id)
            .map(|(entry, _)| decision_index::node_closure(entry).is_some())
    };
    let node_superseded = |id: &str| {
        by_id.get(id).is_some_and(|(entry, n)| {
            n.status == "superseded" && decision_index::node_closure(entry).is_none()
        })
    };
    let cache: std::cell::RefCell<HashMap<(String, i64), Option<PrState>>> =
        std::cell::RefCell::new(HashMap::new());
    let pr_state = |repo: &str, n: i64| {
        cache
            .borrow_mut()
            .entry((repo.to_string(), n))
            .or_insert_with(|| gh_pr_state(repo, n))
            .clone()
    };
    let tags = git_tags(&crate::law_match::evidence_repo_root());
    let now = Utc::now();
    let facts = Facts {
        now,
        node_closed: &node_closed,
        node_superseded: &node_superseded,
        pr_state: &pr_state,
        tags: &tags,
    };
    let mut props: Vec<Proposal> = live.iter().filter_map(|r| classify(r, &facts)).collect();
    for p in lifted_freeze_rows(&live) {
        if !props.iter().any(|q| q.id == p.id) {
            props.push(p);
        }
    }
    if let Err(e) = std::fs::write(&path, render(live.len(), &props, now)) {
        eprintln!(
            "fno inbox decisions upkeep propose: write {}: {e}",
            path.display()
        );
        return 1;
    }
    println!(
        "{} proposed of {} live: {}",
        props.len(),
        live.len(),
        path.display()
    );
    0
}

pub(crate) fn run_retire(args: &[String]) -> i32 {
    let (mut from, mut all) = (None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--all" => all = true,
            "--from" => from = it.next().cloned(),
            _ => {
                eprintln!(
                    "fno inbox decisions upkeep retire: no such option: {a}\n{}",
                    usage()
                );
                return 2;
            }
        }
    }
    let Some(from) = from else {
        eprintln!(
            "fno inbox decisions upkeep retire: --from FILE is required\n{}",
            usage()
        );
        return 2;
    };
    let body = match std::fs::read_to_string(&from) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("fno inbox decisions upkeep retire: read {from}: {e}");
            return 1;
        }
    };
    let picked = ticked(&body, all);
    if picked.is_empty() {
        eprintln!("fno inbox decisions upkeep retire: no ticked lines in {from}; nothing retired");
        return 0;
    }
    let file = Path::new(&from)
        .file_name()
        .map_or_else(|| from.clone(), |f| f.to_string_lossy().into_owned());
    let mut failed = 0;
    for (id, reason) in &picked {
        let argv = vec![
            id.clone(),
            "--reason".to_string(),
            format!("pruned by proposal {file}: {reason}"),
        ];
        if crate::law_match::run_retract_door(&argv) != 0 {
            failed += 1;
        }
    }
    println!("{} retired, {failed} refused", picked.len() - failed);
    crate::decision_log::refresh_after(0);
    i32::from(failed > 0)
}

#[cfg(test)]
#[path = "law_prune_tests.rs"]
mod tests;
