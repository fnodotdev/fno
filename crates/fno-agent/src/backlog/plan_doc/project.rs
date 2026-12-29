//! The graph-to-doc converger, ported 1:1 from `cli/src/fno/plan/_project.py`.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::codec::{self, Value as Fv};
use super::node_accessors as na;
use super::rollup::{self};
use super::status::{canonical_status, project_plan_status};
use super::write_or_warn;

/// Graph-authoritative fields mirrored into frontmatter.
pub const MIRROR_KEYS: &[&str] = &[
    "priority",
    "blocks_everything",
    "blocked_by",
    "tags",
    "project",
    "size",
    "parent",
    "parent_slug",
    "parent_link",
    "related_links",
];

/// Mirror keys whose graph value can legitimately be cleared to None. For
/// these, an explicit None means "clear the stale doc mirror", not "skip".
/// Parent and link mirrors clear when their graph relation or target disappears.
pub const CLEARABLE_KEYS: &[&str] = &[
    "size",
    "parent",
    "parent_slug",
    "parent_link",
    "related_links",
];

/// One per-node projection. `mirror_keys` opts the NAMED node into writing
/// extra keys beyond MIRROR_KEYS; `clear_keys` names keys to delete; `force`
/// names the legitimate backward moves (unsupersede, reopen).
pub struct ProjectOpts<'a> {
    pub mirror_keys: &'a std::collections::BTreeSet<String>,
    pub force_status_off_terminal: bool,
    pub clear_keys: &'a std::collections::BTreeSet<String>,
}

/// Upsert the mirror fields from `node` into `plan_path`'s frontmatter.
/// Returns true when the file was rewritten. Never fails the caller: read
/// failures go to the warnings list. `write_or_warn` serializes the write
/// under the sidecar lock.
pub fn project_node(
    node: &Value,
    plan_path: &Path,
    opts: &ProjectOpts<'_>,
    warnings: &mut Vec<String>,
) -> bool {
    let (target, mut fields, rest) = match codec::read_plan_file(plan_path) {
        Ok(ok) => ok,
        Err(e) => {
            warnings.push(format!(
                "warning: plan projection skipped, cannot read {}: {e}",
                plan_path.display()
            ));
            return false;
        }
    };
    let mut changed = false;
    let mut keys: Vec<String> = MIRROR_KEYS.iter().map(|s| s.to_string()).collect();
    let mut mirror_opt: Vec<String> = opts.mirror_keys.iter().cloned().collect();
    mirror_opt.sort();
    let mut clear_opt: Vec<String> = opts.clear_keys.iter().cloned().collect();
    clear_opt.sort();
    // Order: MIRROR_KEYS, then sorted opt-ins, then sorted clears, deduped -
    // dict.fromkeys over the Python concatenation.
    for k in mirror_opt.into_iter().chain(clear_opt) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    for key in &keys {
        if opts.clear_keys.contains(key) {
            if fields.contains_key(key) {
                fields.remove(key);
                changed = true;
            }
            continue;
        }
        let Some(raw) = node.get(key) else {
            continue;
        };
        if raw.is_null() {
            // A clearable key set to None means the graph dropped its value
            // (de-orphan / --size null): remove the stale doc mirror. Any
            // other None is a partial dict and must never clobber the doc.
            if CLEARABLE_KEYS.contains(&key.as_str()) && fields.contains_key(key) {
                fields.remove(key);
                changed = true;
            }
            continue;
        }
        let value = match raw {
            Value::Array(items) => {
                let items: Vec<String> = items.iter().map(na::py_str).collect();
                Fv::List(items)
            }
            v => Fv::Scalar(na::py_str(v)),
        };
        if !fields
            .get(key)
            .is_some_and(|current| mirror_values_equal(current, &value))
        {
            fields.insert(key, value);
            changed = true;
        }
    }

    // Epic rollup counters, the epic `waves_total` summary, and a child's
    // `wave` stratum: computed views, repainted every projection. Present =>
    // write the str form (int counters still serialize bareword); None =>
    // delete if present; absent => leave alone.
    for key in rollup::ROLLUP_KEYS
        .iter()
        .copied()
        .chain(["waves_total", "wave"])
    {
        let Some(raw) = node.get(key) else {
            continue;
        };
        if raw.is_null() {
            if fields.contains_key(key) {
                fields.remove(key);
                changed = true;
            }
            continue;
        }
        let s = na::py_str(raw);
        if fields.get(key) != Some(&Fv::Scalar(s.clone())) {
            fields.insert(key, Fv::Scalar(s));
            changed = true;
        }
    }

    // Heal the docs the old shared-key projection damaged, and ONLY those:
    // the old int was written only on the epic branch, and the value must look
    // like that int.
    let stale_waves = fields.get("waves").cloned();
    if node.get("waves_total").is_some_and(|v| !v.is_null())
        && matches!(&stale_waves, Some(Fv::Scalar(s)) if s.trim().chars().all(|c| c.is_ascii_digit()) && !s.trim().is_empty())
    {
        fields.remove("waves");
        changed = true;
    }

    // Status projection: forward-only, stamps done_at on the terminal write.
    let graph_status = na::s_field(node, "status").map(str::to_string);
    if let Some(graph_status) = graph_status {
        let current_status = match fields.get("status") {
            Some(Fv::Scalar(s)) => Some(s.clone()),
            _ => None,
        };
        if opts.force_status_off_terminal
            && ["superseded", "done"]
                .contains(&canonical_status(current_status.as_deref()).as_str())
            && graph_status != canonical_status(current_status.as_deref())
        {
            let forced = if graph_status == "done" || graph_status == "in_review" {
                graph_status.clone()
            } else {
                "design".to_string()
            };
            if forced != "superseded" && current_status.as_deref() != Some(forced.as_str()) {
                fields.insert("status", Fv::Scalar(forced.clone()));
                changed = true;
                if forced == "done" && !fields.contains_key("done_at") {
                    fields.insert("done_at", Fv::Scalar(super::now_stamp()));
                }
            }
        } else if let Some(projected) =
            project_plan_status(current_status.as_deref(), &graph_status)
        {
            // Count waves, not PRs: a done projection onto a plan with
            // unshipped waves waits, like the graduate gate beside it.
            let held = projected == "done" && super::stamp::unshipped_waves(&fields, plan_path);
            if !held && current_status.as_deref() != Some(projected.as_str()) {
                fields.insert("status", Fv::Scalar(projected.clone()));
                changed = true;
                if projected == "done" && !fields.contains_key("done_at") {
                    fields.insert("done_at", Fv::Scalar(super::now_stamp()));
                }
            }
        }
    }

    if changed {
        write_or_warn(&target, &fields, &rest, warnings);
    }
    changed
}

/// Project each named node's mirror fields onto its linked plan. Best-effort
/// and per-node isolated; returns (docs rewritten, warnings). `root`
/// absolutizes relative plan paths; a relative path with no root is a warning
/// (intake absolutizes, so this is defensive only).
pub fn project_graph_nodes(
    entries: &[Value],
    node_ids: &[String],
    root: Option<&str>,
    mirror_keys_for: Option<(String, Vec<String>)>,
    force_status_off_terminal_for: Option<String>,
    clear_keys_for: Option<(String, Vec<String>)>,
) -> (usize, Vec<String>) {
    project_graph_nodes_near(
        entries,
        node_ids,
        true,
        root,
        mirror_keys_for,
        force_status_off_terminal_for,
        clear_keys_for,
    )
}

/// [`project_graph_nodes`], with the siblings of each node left alone unless
/// `siblings` says the change can move their waves or links.
pub(crate) fn project_graph_nodes_near(
    entries: &[Value],
    node_ids: &[String],
    siblings: bool,
    root: Option<&str>,
    mirror_keys_for: Option<(String, Vec<String>)>,
    force_status_off_terminal_for: Option<String>,
    clear_keys_for: Option<(String, Vec<String>)>,
) -> (usize, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    for id in node_ids {
        if !id.is_empty() && seen.insert(id.clone()) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() {
        return (0, warnings);
    }

    // Parent-repaint hop: a child mutation also repaints its parent epic's
    // doc so its rollup counters stay live. Walk up two hops with siblings.
    expand_repaint_targets(entries, &mut ids, siblings);

    let slug_by_id: std::collections::HashMap<&str, Option<&str>> = entries
        .iter()
        .filter(|n| n.is_object())
        .map(|n| (na::s_field(n, "id").unwrap_or(""), na::s_field(n, "slug")))
        .collect();
    let mut doc_stem_cache: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();

    let mut rewritten = 0usize;
    for nid in &ids {
        let Some(node) = na::find_node(entries, nid) else {
            continue;
        };
        let Some(plan_path) = na::s_field(node, "plan_path") else {
            continue;
        };
        if plan_path.is_empty() {
            continue;
        }
        let mut p = PathBuf::from(plan_path);
        if !p.is_absolute() {
            let Some(root) = root else {
                warnings.push(format!(
                    "warning: plan projection skipped for {nid}: relative plan_path with no root"
                ));
                continue;
            };
            p = PathBuf::from(root).join(p);
        }
        p = codec::resolve_plan_path(&p);
        if !p.is_file() {
            continue;
        }
        let mut augmented =
            with_parent_fields(node, &slug_by_id, entries, root, &mut doc_stem_cache);
        if na::s_field(node, "type") == Some("epic") {
            let r = rollup::compute_rollup(nid, entries);
            let (_map, max_wave) = rollup::compute_waves(nid, entries);
            augmented["children_total"] = json!(r.total.to_string());
            augmented["children_done"] = json!(r.done.to_string());
            augmented["children_in_flight"] = json!(r.in_flight.to_string());
            augmented["children_blocked"] = json!(r.blocked.to_string());
            augmented["progress"] = json!(r.progress);
            augmented["waves_total"] = json!((max_wave + 1).to_string());
        } else {
            for k in rollup::ROLLUP_KEYS.iter().chain(["waves_total"].iter()) {
                augmented[k] = Value::Null;
            }
        }
        // A node's own stratum within its parent epic; None (=> cleared) when
        // it has no epic parent.
        let wave_val: Value = match na::s_field(node, "parent") {
            Some(parent_id) => match na::find_node(entries, parent_id) {
                Some(parent) if na::s_field(parent, "type") == Some("epic") => {
                    let (wave_map, _) = rollup::compute_waves(parent_id, entries);
                    match wave_map.get(nid) {
                        Some(w) => json!(w.to_string()),
                        None => Value::Null,
                    }
                }
                _ => Value::Null,
            },
            None => Value::Null,
        };
        augmented["wave"] = wave_val;

        let mirror_keys = mirror_keys_for
            .as_ref()
            .filter(|(id, _)| id == nid)
            .map(|(_, keys)| keys.iter().cloned().collect())
            .unwrap_or_default();
        let clear_keys = clear_keys_for
            .as_ref()
            .filter(|(id, _)| id == nid)
            .map(|(_, keys)| keys.iter().cloned().collect())
            .unwrap_or_default();
        let force = force_status_off_terminal_for.as_deref() == Some(nid.as_str());
        let opts = ProjectOpts {
            mirror_keys: &mirror_keys,
            force_status_off_terminal: force,
            clear_keys: &clear_keys,
        };
        if project_node(&augmented, &p, &opts, &mut warnings) {
            rewritten += 1;
        }
    }
    (rewritten, warnings)
}

/// Add each projected node's ancestors AND its siblings so a child transition
/// repaints the epic + mission rollup (two hops) and every sibling's derived
/// wave. Order-preserving, deduped; sibling expansion only at hop 0 (at the
/// mission hop the "siblings" are other epics sharing neither strata nor
/// rollup).
fn expand_repaint_targets(entries: &[Value], ids: &mut Vec<String>, siblings: bool) {
    let by_id: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter(|n| n.is_object())
        .filter_map(|n| na::s_field(n, "id").map(|id| (id, n)))
        .collect();
    let mut children_by_parent: std::collections::HashMap<&str, Vec<&str>> = Default::default();
    for n in entries.iter().filter(|n| n.is_object()) {
        if let (Some(nid), Some(pid)) = (na::s_field(n, "id"), na::s_field(n, "parent")) {
            children_by_parent.entry(pid).or_default().push(nid);
        }
    }
    let mut seen: std::collections::HashSet<String> = ids.iter().cloned().collect();
    let snapshot = ids.clone();
    for nid in &snapshot {
        let mut cur = by_id.get(nid.as_str()).copied();
        let mut hops = 0;
        while let Some(node) = cur {
            if hops >= 2 {
                break;
            }
            let Some(parent) = na::s_field(node, "parent") else {
                break;
            };
            let parent = parent.to_string();
            if seen.insert(parent.clone()) {
                ids.push(parent.clone());
            }
            if hops == 0 && siblings {
                for sib in children_by_parent
                    .get(parent.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                {
                    if seen.insert(sib.to_string()) {
                        ids.push(sib.to_string());
                    }
                }
            }
            cur = by_id.get(parent.as_str()).copied();
            hops += 1;
        }
    }
}

/// A shallow copy with parent-derived fields and links to existing plan files.
fn with_parent_fields(
    node: &Value,
    slug_by_id: &std::collections::HashMap<&str, Option<&str>>,
    entries: &[Value],
    root: Option<&str>,
    doc_stem_cache: &mut std::collections::HashMap<String, Option<String>>,
) -> Value {
    let mut copy = node.clone();
    let Some(obj) = copy.as_object_mut() else {
        return copy;
    };

    let parent_id = na::s_field(node, "parent");
    let slug = parent_id.and_then(|pid| slug_by_id.get(pid).copied().flatten());
    obj.insert(
        "parent_slug".to_string(),
        slug.map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null),
    );
    let parent_link = parent_id.and_then(|pid| {
        doc_stem_for_id(pid, entries, root, doc_stem_cache)
            .map(|stem| Value::String(format!("[[{stem}|{pid}]]")))
    });
    obj.insert(
        "parent_link".to_string(),
        parent_link.unwrap_or(Value::Null),
    );

    let mut seen = std::collections::HashSet::new();
    let related_links: Vec<String> = node
        .get("related")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| seen.insert(*id))
        .filter_map(|id| {
            doc_stem_for_id(id, entries, root, doc_stem_cache)
                .map(|stem| format!("[[{stem}|{id}]]"))
        })
        .collect();
    obj.insert(
        "related_links".to_string(),
        if related_links.is_empty() {
            Value::Null
        } else {
            json!(related_links)
        },
    );
    copy
}

/// Return the stem for an existing linked plan, resolving relative paths at the projection root.
fn doc_stem_for_id(
    node_id: &str,
    entries: &[Value],
    root: Option<&str>,
    cache: &mut std::collections::HashMap<String, Option<String>>,
) -> Option<String> {
    if let Some(cached) = cache.get(node_id) {
        return cached.clone();
    }
    let stem = na::find_node(entries, node_id)
        .and_then(|node| na::s_field(node, "plan_path"))
        .and_then(|plan_path| {
            let path = PathBuf::from(plan_path);
            let path = if path.is_absolute() {
                path
            } else {
                PathBuf::from(root?).join(path)
            };
            let path = codec::resolve_plan_path(&path);
            if !path.is_file() {
                return None;
            }
            path.file_stem()?.to_str().map(str::to_string)
        });
    cache.insert(node_id.to_string(), stem.clone());
    stem
}

/// List formatting is presentation; equal list values keep their existing YAML form.
fn mirror_values_equal(current: &Fv, projected: &Fv) -> bool {
    match (current, projected) {
        (Fv::List(a) | Fv::BlockList(a), Fv::List(b) | Fv::BlockList(b)) => a == b,
        _ => current == projected,
    }
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
