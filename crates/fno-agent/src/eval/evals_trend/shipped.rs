//! `--by-cohort --shipped`: for each cohort, the PRs, nodes and plan files
//! that landed on main since the previous cohort's tree, so a score move has
//! named suspects. A cohort names a tree (`bank_rev`), so the join is git.

use super::Row;
use crate::evals_predict::{commit_time, git};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// `shipped` per cohort id. A cohort whose tree git cannot resolve reads
/// `unresolved`, never an empty list that would claim nothing shipped. The
/// oldest cohort has no predecessor and reads `first`.
pub(super) fn fold(rows: &[Row], repo: &Path, plans: Option<&Path>) -> BTreeMap<String, Value> {
    let mut tree_of: BTreeMap<String, String> = BTreeMap::new();
    for r in rows {
        if let (Some(id), Some(sha)) = (&r.experiment_id, &r.bank_rev) {
            tree_of.entry(id.clone()).or_insert_with(|| sha.clone());
        }
    }
    let mut out = BTreeMap::new();
    let mut timed: Vec<(i64, String, String)> = Vec::new();
    for (id, sha) in &tree_of {
        match commit_time(repo, sha) {
            Some(t) => timed.push((t, id.clone(), sha.clone())),
            None => {
                out.insert(id.clone(), json!({"unresolved": true}));
            }
        }
    }
    timed.sort();
    let plan_names: Vec<String> = plans
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|it| {
            it.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    let mut prev: Option<&str> = None;
    for (_, id, sha) in &timed {
        let range = format!("{}..{sha}", prev.unwrap_or(""));
        let entry = match prev {
            None => json!({"first": true}),
            Some(p) if p == sha.as_str() => {
                json!({"since": p, "prs": [], "nodes": [], "plans": []})
            }
            Some(p) => match git(
                repo,
                &[
                    "log",
                    "--first-parent",
                    "--format=%s%x1f%b%x1e",
                    range.as_str(),
                ],
            ) {
                Some(log) => landed(&log, p, &plan_names),
                None => json!({"unresolved": true}),
            },
        };
        out.insert(id.clone(), entry);
        prev = Some(sha.as_str());
    }
    out
}

fn landed(log: &str, since: &str, plan_names: &[String]) -> Value {
    let mut prs = BTreeSet::new();
    let mut nodes = BTreeSet::new();
    for commit in log.split('\x1e').filter(|c| !c.trim().is_empty()) {
        let subject = commit.split('\x1f').next().unwrap_or("");
        if let Some(n) = pr_number(subject) {
            prs.insert(n);
        }
        nodes.extend(node_ids(commit));
    }
    let plans: BTreeSet<&String> = plan_names
        .iter()
        .filter(|name| {
            nodes.iter().any(|n| {
                name.ends_with(&format!("-{n}.md")) || name.ends_with(&format!("-{n}.md.artifacts"))
            })
        })
        .collect();
    json!({"since": since, "prs": prs, "nodes": nodes, "plans": plans})
}

/// The squash-merge suffix `(#1374)` on a subject line.
fn pr_number(subject: &str) -> Option<u64> {
    let tail = subject.trim_end().strip_suffix(')')?;
    tail.rsplit_once("(#")?.1.parse().ok()
}

/// Tokens shaped like a node id: one to four lowercase letters, a dash, four
/// hex digits. Inference from commit text, so a commit that happens to carry
/// such a token (`fix-dead`) lists it; the plan join then finds no plan.
fn node_ids(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .filter(|tok| {
            tok.split_once('-').is_some_and(|(p, h)| {
                (1..=4).contains(&p.len())
                    && p.bytes().all(|b| b.is_ascii_lowercase())
                    && h.len() == 4
                    && h.bytes().all(|b| b.is_ascii_hexdigit())
            })
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_and_node_tokens() {
        assert_eq!(pr_number("feat(x): thing (#1374)"), Some(1374));
        assert_eq!(pr_number("no number here"), None);
        let ids = node_ids("closes x-3bba and fno-a3f9, not re-export or x-3bbaa");
        assert_eq!(
            ids.into_iter().collect::<Vec<_>>(),
            vec!["fno-a3f9".to_string(), "x-3bba".to_string()]
        );
    }

    fn row(cohort: &str, tree: &str) -> Row {
        Row {
            task_id: "t".into(),
            tier: "golden".into(),
            pass: true,
            ts: None,
            variant: None,
            bank_rev: Some(tree.into()),
            experiment_id: Some(cohort.into()),
            raw: json!({}),
        }
    }

    #[test]
    fn fold_names_commits_between_trees_and_flags_unresolved() {
        let dir = tempfile::TempDir::new().unwrap();
        let g = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            String::from_utf8(ok.stdout).unwrap().trim().to_string()
        };
        g(&["init", "-q", "-b", "main"]);
        g(&["commit", "-q", "--allow-empty", "-m", "base (#1)"]);
        let a = g(&["rev-parse", "HEAD"]);
        g(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "feat: x (#2)",
            "-m",
            "node x-3bba",
        ]);
        let b = g(&["rev-parse", "HEAD"]);
        let rows = [row("c-a", &a), row("c-b", &b), row("c-off", "deadbeef")];
        let plans = tempfile::TempDir::new().unwrap();
        std::fs::write(plans.path().join("20261217-evals-x-3bba.md"), "").unwrap();
        let out = fold(&rows, dir.path(), Some(plans.path()));
        assert_eq!(out["c-a"], json!({"first": true}));
        assert_eq!(out["c-b"]["prs"], json!([2]));
        assert_eq!(out["c-b"]["nodes"], json!(["x-3bba"]));
        assert_eq!(out["c-b"]["plans"], json!(["20261217-evals-x-3bba.md"]));
        assert_eq!(out["c-off"], json!({"unresolved": true}));
    }
}
