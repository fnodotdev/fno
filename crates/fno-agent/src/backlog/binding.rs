//! PR claim binding: validate and bind a PR's closure claims as one
//! graph-owned mutation, ported from graph/_reconcile.py. Validation
//! completes before any row changes, so unknown or cross-repository claims
//! cannot leave a partial binding behind.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

use super::merge_evidence::{blocking_pr_refs, node_pr_refs, primary_docs_twin_number};
use super::node_ref::find_node_index;
use super::pr_link::repo_slug_from_url;
use crate::backlog_ready::node_is_open;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PrRowBinding {
    pub node_id: String,
    /// filled_primary | appended_additional | already_bound | already_done
    /// | released
    pub action: &'static str,
}

#[derive(Debug, Clone)]
pub(crate) struct PrRowBindResult {
    pub outcome: &'static str,
    pub bindings: Vec<PrRowBinding>,
    pub refusal: Option<String>,
}

impl PrRowBindResult {
    fn refused(refusal: impl Into<String>) -> Self {
        Self {
            outcome: "refused",
            bindings: Vec::new(),
            refusal: Some(refusal.into()),
        }
    }

    /// The ids this bind actually bound.
    pub fn bound_ids(&self) -> Vec<String> {
        self.bindings
            .iter()
            .filter(|b| matches!(b.action, "filled_primary" | "appended_additional"))
            .map(|b| b.node_id.clone())
            .collect()
    }
}

/// Whether every claimed node already holds this PR's full link, its repo and
/// its number. [`bind_pr_rows`] changes no row then.
pub(crate) fn links_are_stored(
    entries: &[Value],
    claimed_ids: &[String],
    pr_number: i64,
    pr_url: Option<&str>,
    repo: Option<&str>,
) -> bool {
    let ours = repo
        .map(str::to_string)
        .or_else(|| repo_slug_from_url(pr_url));
    let Some(ours) = ours.filter(|_| !claimed_ids.is_empty()) else {
        return false;
    };
    let holds_link = |node: &Value| {
        node_pr_refs(node).iter().any(|(number, url)| {
            *number == pr_number
                && repo_slug_from_url(url.as_deref())
                    .is_some_and(|slug| slug.eq_ignore_ascii_case(&ours))
        })
    };
    claimed_ids.iter().all(|id| {
        find_node_index(entries, id)
            .and_then(|index| entries.get(index))
            .is_some_and(holds_link)
    })
}

/// Validate and bind every PR claim as one mutation. Callers may run this
/// against a copy for a dry-run or under the graph lock for persistence.
///
/// `open_pr` marks a claim from an open-binding heal (the PR is open on
/// GitHub). A finished node then records it in `additional_prs`, the same
/// state `--add-pr` writes by hand, instead of answering `already_done`.
/// A closing PR's claim still skips: closure never re-binds a done row.
pub(crate) fn bind_pr_rows(
    entries: &mut [Value],
    claimed_ids: &[String],
    pr_number: i64,
    pr_url: Option<&str>,
    repo: Option<&str>,
    rebind: bool,
    open_pr: bool,
    aliases: &BTreeMap<String, String>,
) -> PrRowBindResult {
    if claimed_ids.is_empty() {
        return PrRowBindResult::refused("no closure claims to bind");
    }
    let our_repo = repo
        .map(str::to_string)
        .or_else(|| repo_slug_from_url(pr_url));
    // Validation pass first: the same rows pass two would find.
    let mut resolved: Vec<usize> = Vec::with_capacity(claimed_ids.len());
    for nid in claimed_ids {
        let Some(index) = find_node_index(entries, nid) else {
            return PrRowBindResult::refused(format!("unknown node: {nid}"));
        };
        let Some(entry) = entries.get(index) else {
            return PrRowBindResult::refused(format!("unknown node: {nid}"));
        };
        if let Some(our) = &our_repo {
            for (number, url) in blocking_pr_refs(entry) {
                let Some(existing_repo) = repo_slug_from_url(url.as_deref()) else {
                    return PrRowBindResult::refused(format!(
                        "{nid} already carries a PR #{number} ref with no \
                         resolvable repo; this PR is {our} - refusing an \
                         unverifiable cross-repo claim"
                    ));
                };
                if !crate::backlog::pr_link::same_repo_slug(&existing_repo, our, aliases) {
                    if primary_docs_twin_number(entry) == Some(number) {
                        // The twin won the primary slot (the state the 404
                        // hint once produced): the shape is broken, and the
                        // sanctioned repair demotes it. The refusal names
                        // that door instead of a bare cross-repo claim.
                        return PrRowBindResult::refused(format!(
                            "{nid} carries docs PR #{number} in its primary \
                             slot; run `fno backlog reconcile --node {nid} \
                             --repair-docs-twin` to demote it - refusing a \
                             docs-twin primary"
                        ));
                    }
                    return PrRowBindResult::refused(format!(
                        "{nid} already carries a {existing_repo} PR ref; \
                         this PR is {our} - refusing a cross-repo claim"
                    ));
                }
            }
        } else if !blocking_pr_refs(entry).is_empty() {
            return PrRowBindResult::refused(format!(
                "{nid} already carries a PR ref and this PR's repo is \
                 unresolvable - refusing an unscoped claim"
            ));
        }
        resolved.push(index);
    }

    // Mutation pass, claim order kept.
    let claimed: BTreeSet<&str> = claimed_ids.iter().map(String::as_str).collect();
    let mut bindings: Vec<PrRowBinding> = Vec::with_capacity(resolved.len());
    for (nid, index) in claimed_ids.iter().zip(resolved) {
        let node = &mut entries[index];
        // The claim line predates the release: skip it, bind the rest.
        let released_from = node
            .get("released_from")
            .and_then(Value::as_str)
            .map(|r| claimed.contains(r))
            .unwrap_or(false);
        let contained_in = node
            .get("contained_in")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        if released_from && !contained_in {
            bindings.push(PrRowBinding {
                node_id: nid.clone(),
                action: "released",
            });
            continue;
        }
        let refs = node_pr_refs(node);
        let primary_absent = !node.get("pr_number").map(Value::is_i64).unwrap_or(false);
        let bound = refs.iter().any(|(number, _)| *number == pr_number);
        let action = if bound && rebind && primary_absent {
            // A closed PR reopened after the closed-PR leg moved it aside.
            let obj = node.as_object_mut().expect("graph rows are objects");
            if let Some(rows) = obj.get_mut("additional_prs").and_then(Value::as_array_mut) {
                rows.retain(|r| r.get("number").and_then(Value::as_i64) != Some(pr_number));
            }
            obj.insert("pr_number".into(), json!(pr_number));
            obj.insert("pr_url".into(), json!(pr_url));
            "filled_primary"
        } else if bound {
            "already_bound"
        } else if !node_is_open(node) {
            // A finished row keeps its primary untouched: the follow-up
            // lands in additional_prs, where the openness machinery judges
            // whether it still holds a worker.
            if open_pr {
                let obj = node.as_object_mut().expect("graph rows are objects");
                let mut additional: Vec<Value> = obj
                    .get("additional_prs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                additional.push(json!({"number": pr_number, "url": pr_url}));
                obj.insert("additional_prs".into(), Value::Array(additional));
                "appended_additional"
            } else {
                "already_done"
            }
        } else if rebind && node.get("pr_number").map(Value::is_i64).unwrap_or(false) {
            let obj = node.as_object_mut().expect("graph rows are objects");
            let old = json!({
                "number": obj.get("pr_number").cloned().unwrap_or(Value::Null),
                "url": obj.get("pr_url").cloned().unwrap_or(Value::Null),
            });
            let mut additional = vec![old];
            additional.extend(
                obj.get("additional_prs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            obj.insert("additional_prs".into(), Value::Array(additional));
            obj.insert("pr_number".into(), json!(pr_number));
            obj.insert("pr_url".into(), json!(pr_url));
            obj.insert("merge_status".into(), Value::Null);
            "appended_additional"
        } else if !node.get("pr_number").map(Value::is_i64).unwrap_or(false) {
            let obj = node.as_object_mut().expect("graph rows are objects");
            obj.insert("pr_number".into(), json!(pr_number));
            obj.insert("pr_url".into(), json!(pr_url));
            "filled_primary"
        } else {
            let obj = node.as_object_mut().expect("graph rows are objects");
            let mut additional: Vec<Value> = obj
                .get("additional_prs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            additional.push(json!({"number": pr_number, "url": pr_url}));
            obj.insert("additional_prs".into(), Value::Array(additional));
            "appended_additional"
        };
        bindings.push(PrRowBinding {
            node_id: nid.clone(),
            action,
        });
    }

    PrRowBindResult {
        outcome: "bound",
        bindings,
        refusal: None,
    }
}

/// Does `entry`'s own `cwd` sit inside `our_root` (or is it missing)?
///
/// Full contract: docs/architecture/backlog-graph-command-contracts.md
pub(crate) fn node_cwd_in_repo(entry: &Value, our_root: &str) -> bool {
    let Some(raw_cwd) = entry.get("cwd").and_then(Value::as_str) else {
        return true;
    };
    if raw_cwd.is_empty() {
        return true;
    }
    let expanded = expanduser(raw_cwd);
    let norm = normalize_path(&expanded);
    let root_norm = normalize_path(our_root);
    let prefix = format!("{}/", root_norm.trim_end_matches('/'));
    norm == root_norm || norm.starts_with(&prefix)
}

/// `os.path.expanduser` for the shapes a node cwd carries: a leading `~`
/// or `~/`. An unmatched `~user` stays verbatim, as the Python twin's.
fn expanduser(path: &str) -> String {
    if path == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| path.to_string());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{home}/{rest}");
        }
    }
    path.to_string()
}

/// Lexical normalization (`os.path.normpath` for the prefix shapes this
/// comparison sees): `.` and `..` resolved, duplicate slashes collapsed,
/// no filesystem access.
fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

/// The docs-twin repair outcome: `repaired` carries what moved, `refused`
/// the reason. The refusal-in-struct shape `PrRowBindResult` uses.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DocsTwinRepair {
    pub action: &'static str, // repaired | refused
    pub detail: Option<String>,
}

/// Demote a docs twin from a node's primary slot: clear `pr_number`,
/// `pr_url` and `merge_status`, leaving the twin in `additional_prs` with
/// note "docs". The primary number sitting in the docs-noted set is the
/// proof the primary IS the twin; any other primary refuses, and so does a
/// primary twin with no additional row to prove it (nothing there says the
/// primary was docs). Validation first, one mutation, like `bind_pr_rows`.
pub(crate) fn repair_docs_twin_primary(entries: &mut [Value], node_id: &str) -> DocsTwinRepair {
    let refused = |why: String| DocsTwinRepair {
        action: "refused",
        detail: Some(why),
    };
    let Some(index) = find_node_index(entries, node_id) else {
        return refused(format!("unknown node: {node_id}"));
    };
    let node = &mut entries[index];
    let Some(primary) = primary_docs_twin_number(node) else {
        return refused(format!(
            "{node_id}'s primary is not a proven docs twin: no primary PR, \
             or no additional_prs row names it with note docs at a repo the \
             aliases join"
        ));
    };
    let obj = node.as_object_mut().expect("graph rows are objects");
    obj.remove("pr_number");
    obj.remove("pr_url");
    obj.remove("merge_status");
    DocsTwinRepair {
        action: "repaired",
        detail: Some(format!(
            "{node_id}: primary docs PR #{primary} demoted; the twin stays \
             in additional_prs with note docs"
        )),
    }
}

#[cfg(test)]
#[path = "binding_tests.rs"]
mod tests;
