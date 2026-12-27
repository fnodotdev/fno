//! The open-PR cap: the spawn gate holds a new `/fno:target` seat while the
//! repo has more than `agents.max_open_prs` open PRs.
//!
//! 36 open PRs once put 64 CI runs in the queue against 3 running, so every
//! PR waited on every other. Work on a node that already has a PR (fix,
//! review, merge) is exempt: it shrinks the pile instead of growing it. A node
//! holds a PR when its graph row links one, or when an open PR's head branch
//! carries the node id (a worker that never recorded the link still owns it).
//! A draft PR is parked work, so it does not count toward the cap; the
//! refusal names how many drafts it skipped.

use std::path::Path;

use serde_json::Value;

use crate::spawn_gate::{GateInput, Refusal, EXIT_OPEN_PR_CAP};

/// The decision core, pure so a test needs no GitHub. `0` disables; an
/// unreadable count passes (fail open, as the disk term does).
pub(crate) fn open_pr_term(open: Option<usize>, cap: u32) -> Option<String> {
    let open = open?;
    (cap > 0 && open > cap as usize)
        .then(|| format!("{open} open PRs is above the max_open_prs cap {cap}"))
}

/// Only a seat that starts new delivery work counts: its seed is the target
/// command and its node has no PR yet.
fn is_new_target_seat(
    input: &GateInput,
    node: Option<&str>,
    node_has_pr: impl Fn(&str) -> bool,
) -> bool {
    // The `execute` phase also holds fix, tdd and do seats; only the target
    // command opens new delivery work.
    let command = input
        .seed
        .as_deref()
        .and_then(|s| s.split_whitespace().next())
        .and_then(crate::provider::parse_command_token)
        .map(|(command, _)| command);
    if command != Some("target") {
        return false;
    }
    !node.is_some_and(node_has_pr)
}

fn node_has_pr_at(graph: &Path, node: &str) -> bool {
    let rows = crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some([node.to_string()].into_iter().collect()),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap_or_default();
    rows.iter().any(|row| {
        let set = |key: &str| row.get(key).is_some_and(|v| !v.is_null() && v != "");
        set("pr_number") || set("pr_url")
    })
}

fn node_has_pr(node: &str) -> bool {
    node_has_pr_at(&crate::graph_get::default_graph_path(), node)
}

/// The ready (non-draft) open PR count, the draft count the cap skipped, and
/// each open PR's head branch. A draft head still exempts its node.
pub(crate) struct OpenPrs {
    count: usize,
    drafts: usize,
    heads: Vec<String>,
}

impl OpenPrs {
    #[cfg(test)]
    fn counted(count: usize) -> Self {
        OpenPrs {
            count,
            drafts: 0,
            heads: Vec::new(),
        }
    }

    /// Any open head with a path segment that starts with the node id carries
    /// it: `feat/x-1-slug`, `feature/x-1-slug` and `bugfix/x-1-slug` all hold
    /// node x-1. The trailing dash keeps `x-1` from matching `x-1d`, and the
    /// segment start keeps it from matching `box-x-1-a`.
    fn holds_node(&self, node: &str) -> bool {
        let needle = format!("{node}-");
        self.heads
            .iter()
            .any(|h| h.split('/').any(|seg| seg.starts_with(&needle)))
    }
}

fn count_open_prs(cwd: &Path) -> Result<OpenPrs, String> {
    let pages = crate::pr_push::gh_api_pages_conditional(
        "gh",
        cwd,
        "repos/{owner}/{repo}/pulls?state=open&per_page=100",
    )?;
    let prs: Vec<&Value> = pages.iter().filter_map(Value::as_array).flatten().collect();
    let heads = prs
        .iter()
        .filter_map(|pr| pr.pointer("/head/ref").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let drafts = prs
        .iter()
        .filter(|pr| {
            pr.pointer("/draft")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .count();
    Ok(OpenPrs {
        count: prs.len() - drafts,
        drafts,
        heads,
    })
}

/// The open non-draft PR count the gate reads, or `None` when GitHub does not answer.
pub(crate) fn open_pr_count(cwd: &Path) -> Option<usize> {
    count_open_prs(cwd).ok().map(|prs| prs.count)
}

/// The gate's read. Hard like the disk axis: `--force` does not lift it,
/// because a forced seat still opens a PR into the same CI queue.
pub(crate) fn open_pr_gate(config_cwd: &Path, input: &GateInput) -> Result<(), Refusal> {
    gate_with(config_cwd, input, node_has_pr, count_open_prs)
}

fn gate_with(
    config_cwd: &Path,
    input: &GateInput,
    has_pr: impl Fn(&str) -> bool,
    count: impl Fn(&Path) -> Result<OpenPrs, String>,
) -> Result<(), Refusal> {
    let cap = crate::agents_config::max_open_prs(config_cwd);
    // The node the seat works: the spawn's --node, or the command slot of
    // its prompt-first seed. Both exemption legs read this one resolution.
    let node = input.node.clone().or_else(|| {
        input
            .seed
            .as_deref()
            .and_then(crate::backlog::node_seed::scan_seed_node)
    });
    if cap == 0 || !is_new_target_seat(input, node.as_deref(), has_pr) {
        return Ok(());
    }
    let prs = match count(config_cwd) {
        Ok(prs) => Some(prs),
        Err(e) => {
            eprintln!(
                "{} open-PR count unreadable, passing: {e}",
                crate::spawn_gate::NOTE
            );
            None
        }
    };
    if let (Some(prs), Some(node)) = (&prs, node.as_deref()) {
        if prs.holds_node(node) {
            return Ok(());
        }
    }
    let open = prs.as_ref().map(|p| p.count);
    let drafts = prs.as_ref().map_or(0, |p| p.drafts);
    let Some(term) = open_pr_term(open, cap) else {
        return Ok(());
    };
    eprintln!(
        "spawn-gate: {term} ({drafts} draft PRs not counted); holding the new target seat. Merge or close PRs, then respawn; \
         fix, review and merge work on a node that already holds an open PR still runs. To change the limit: set \
         agents.max_open_prs in ~/.fno/config.toml (0 disables)."
    );
    Err(Refusal::with_receipt(
        EXIT_OPEN_PR_CAP,
        serde_json::json!({
            "status": "refused",
            "reason": "open_pr_cap",
            "open_prs": open,
            "draft_prs_skipped": drafts,
            "max_open_prs": cap,
            "remedy": "merge or close open PRs; a spawn for a node that already holds an open PR (graph pr link, or an open branch naming <node>-) is exempt",
        }),
    )
    .ev("axis", serde_json::json!("open_prs")))
}

#[cfg(test)]
#[path = "spawn_gate_open_prs_tests.rs"]
mod tests;
