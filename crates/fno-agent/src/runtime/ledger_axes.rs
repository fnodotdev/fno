//! The ledger axis fill and the reconcile backstop writer.
//!
//! Reconcile (backlog/reconcile_cli.rs) calls `ledger_backstop_core`
//! in-process; this module owns the logic. The fill joins every
//! `type == "execution"` row that misses an axis key to ONE delivering
//! session and takes each absent key from three sources in order: the live
//! registry row, the reap receipt, the graph session row. Provider comes
//! only from the registry or a receipt, never inferred from a harness or
//! model value. The same `/tmp/fno-ledger.lock` the Python writers hold
//! serializes the read-modify-write; the write itself is atomic (temp file
//! in the ledger's directory, then rename).

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;

pub(crate) const LOCK_PATH: &str = "/tmp/fno-ledger.lock";
const UNRESOLVED: &str = "unresolved:no-harness-session";
const AXES: [&str; 4] = ["harness", "provider", "model", "effort"];
/// Terminal reasons that mark a NON-delivery attempt (the ported
/// `_NON_DELIVERY_TERMINALS`): a merged PR never stamps onto one.
const NON_DELIVERY: [&str; 5] = ["Budget", "NoProgress", "Interrupted", "Aborted", "NoWork"];

fn string_param(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn ledger_backstop_core(graph: &[Value], params: &Value) -> Result<Value, String> {
    let ledger_path = string_param(params, "ledger_path").ok_or_else(|| {
        "ledger_path is required (the caller passes paths.ledger_json())".to_string()
    })?;
    let registry_path = string_param(params, "registry_path");
    let dry_run = params
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let node_id = string_param(params, "node_id");
    let pr_number = params.get("pr_number").and_then(Value::as_i64);
    if node_id.is_some() && pr_number.is_none() {
        return Err("pr_number is required when node_id is present".to_string());
    }
    let pr_url = string_param(params, "pr_url");
    let project = string_param(params, "project");
    let merged_at = string_param(params, "merged_at");
    let plan_path = string_param(params, "plan_path");
    let node_sessions: Vec<String> = params
        .get("node_sessions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let ledger = Path::new(&ledger_path);
    if let Some(parent) = ledger.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let lock = crate::chokepoint::take(&crate::chokepoint::LEDGER, Path::new(LOCK_PATH))
        .map_err(|e| e.to_string())?;
    let result = run_locked(
        graph,
        ledger,
        registry_path.as_deref(),
        node_id.as_deref(),
        pr_number,
        pr_url.as_deref(),
        project.as_deref(),
        merged_at.as_deref(),
        plan_path.as_deref(),
        &node_sessions,
        dry_run,
    );
    drop(lock);
    result
}

#[allow(clippy::too_many_arguments)]
fn run_locked(
    graph: &[Value],
    ledger: &Path,
    registry_path: Option<&str>,
    node_id: Option<&str>,
    pr_number: Option<i64>,
    pr_url: Option<&str>,
    project: Option<&str>,
    merged_at: Option<&str>,
    plan_path: Option<&str>,
    node_sessions: &[String],
    dry_run: bool,
) -> Result<Value, String> {
    let mut doc: Value = match std::fs::read_to_string(ledger) {
        // A missing ledger reads as empty - the ported `_load_ledger_data`
        // behavior; the write below creates it. Corrupt still refuses: the
        // Python recovery path stays the only writer that backs a ledger up.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"entries": []}),
        Err(e) => return Err(format!("ledger {} unreadable: {e}", ledger.display())),
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| {
            format!(
                "ledger {} is corrupt ({e}); refusing to write - the Python recovery path owns ledger backups",
                ledger.display()
            )
        })?,
    };
    if doc.get("entries").and_then(Value::as_array).is_none() {
        return Err(format!(
            "ledger {} carries no entries array; refusing to write",
            ledger.display()
        ));
    }
    let entries = doc["entries"].as_array_mut().expect("checked above");

    let mut outcome: Option<&'static str> = None;
    let mut touched: Option<usize> = None;
    if let (Some(node_id), Some(pr_number)) = (node_id, pr_number) {
        let (word, row) = upsert(
            entries,
            node_id,
            pr_number,
            pr_url,
            project,
            merged_at,
            plan_path,
            node_sessions,
        );
        outcome = Some(word);
        touched = row;
    }
    let fill = fill_axes(entries, graph, registry_path);
    // The write carries the UPSERT too: a created/stamped row whose axes the
    // fill cannot resolve (no sources) must still persist - the old gate
    // (`fill.changed > 0` only) silently dropped every such row.
    let mutated = !matches!(outcome.as_deref(), None | Some("already-present"));
    if (mutated || fill.changed > 0) && !dry_run {
        write_ledger(ledger, &doc)?;
        // Every run reader folds the store, so the PR join this row carries
        // must land there too, not only in the file. The carrier's declared
        // sources are the run writers; the backstop completes a target run.
        // An undeclared test process never writes the operator's store.
        let hermetic = !cfg!(test) || crate::paths::test_root_declared();
        if let Some(row) = touched
            .and_then(|i| doc.get("entries").and_then(|e| e.get(i)))
            .filter(|_| hermetic)
        {
            let cwd = std::env::current_dir().unwrap_or_default();
            crate::ledger_register::emit_run_recorded(&cwd, "target", row);
        }
    }
    Ok(json!({
        "outcome": outcome,
        "fill": {
            "scanned": fill.scanned,
            "changed": fill.changed,
            "harness": fill.harness,
            "provider": fill.provider,
            "model": fill.model,
            "effort": fill.effort,
            "unresolved": fill.unresolved,
        }
    }))
}

/// The ported `upsert_ledger_pr`: same outcomes, same row shape, same key
/// order (`preserve_order` keeps the created row byte-compatible with the
/// Python writer's dict).
#[allow(clippy::too_many_arguments)]
fn upsert(
    entries: &mut Vec<Value>,
    node_id: &str,
    pr_number: i64,
    pr_url: Option<&str>,
    project: Option<&str>,
    merged_at: Option<&str>,
    plan_path: Option<&str>,
    node_sessions: &[String],
) -> (&'static str, Option<usize>) {
    let rows: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.get("type").and_then(Value::as_str) == Some("execution")
                && e.get("graph_node_id").and_then(Value::as_str) == Some(node_id)
        })
        .map(|(i, _)| i)
        .collect();
    // Already correctly attributed to THIS merge.
    if rows
        .iter()
        .any(|&i| entries[i].get("pr_number").and_then(Value::as_i64) == Some(pr_number))
    {
        return ("already-present", None);
    }
    // Stamp a DELIVERY row that finalized without resolving its PR - never a
    // failed attempt (Budget/NoProgress/... stays unstamped; the delivery
    // gets a fresh backstop instead).
    let stamp = rows.into_iter().find(|&i| {
        entries[i]
            .get("pr_number")
            .and_then(Value::as_i64)
            .is_none()
            && entries[i]
                .get("termination_reason")
                .and_then(Value::as_str)
                .map_or(true, |tr| !NON_DELIVERY.contains(&tr))
    });
    if let Some(i) = stamp {
        entries[i]["pr_number"] = json!(pr_number);
        if let Some(url) = pr_url {
            entries[i]["pr_url"] = json!(url);
        }
        return ("stamped", Some(i));
    }
    let mut row = Map::new();
    row.insert("type".into(), json!("execution"));
    row.insert("status".into(), json!("done"));
    row.insert("graph_node_id".into(), json!(node_id));
    row.insert("pr_number".into(), json!(pr_number));
    row.insert("pr_url".into(), pr_url.map_or(Value::Null, |u| json!(u)));
    row.insert("project".into(), project.map_or(Value::Null, |p| json!(p)));
    row.insert(
        "plan_path".into(),
        plan_path.map_or(Value::Null, |s| json!(s)),
    );
    row.insert(
        "completed".into(),
        utc_iso(merged_at).map_or(Value::Null, |s| json!(s)),
    );
    row.insert("backstop".into(), json!(true));
    row.insert("termination_reason".into(), json!("reconcile-backstop"));
    row.insert("session_id".into(), Value::Null);
    row.insert("sessions".into(), sessions_or_unresolved(node_sessions));
    entries.push(Value::Object(row));
    ("created", Some(entries.len() - 1))
}

/// The ported `_utc_iso`: aware UTC with a `+00:00` suffix at seconds
/// precision; a naive input reads as UTC; an unparseable string is stored
/// verbatim rather than losing the row.
pub(crate) fn utc_iso(value: Option<&str>) -> Option<String> {
    let raw = value?;
    if raw.trim().is_empty() {
        return Some(raw.to_string());
    }
    let normalized = raw.replace('Z', "+00:00");
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&normalized) {
        return Some(
            dt.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        );
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(
            dt.and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        );
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
        return Some(
            d.and_hms_opt(0, 0, 0)
                .expect("midnight is a valid time")
                .and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        );
    }
    Some(raw.to_string())
}

/// The ported `sessions_or_unresolved`: distinct non-empty ids in order, or
/// the explicit unresolved marker.
pub(crate) fn sessions_or_unresolved(candidates: &[String]) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for c in candidates {
        let s = c.trim();
        if !s.is_empty() && !out.iter().any(|v| v.as_str() == Some(s)) {
            out.push(json!(s));
        }
    }
    if out.is_empty() {
        out.push(json!(UNRESOLVED));
    }
    Value::Array(out)
}

/// Write one execution row keyed on `fno_id`, under the ledger lock. A
/// session that reports its spend again updates its row, so a resumed
/// session never counts twice. An unreadable ledger refuses: never reset it.
pub(crate) fn upsert_execution(ledger: &Path, row: Value) -> Result<(), String> {
    let fno_id = row
        .get("fno_id")
        .and_then(Value::as_str)
        .ok_or("execution row has no fno_id")?
        .to_string();
    if let Some(parent) = ledger.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let lock = crate::chokepoint::take(&crate::chokepoint::LEDGER, Path::new(LOCK_PATH))
        .map_err(|e| e.to_string())?;
    let result = upsert_locked(ledger, &fno_id, row);
    drop(lock);
    result
}

fn upsert_locked(ledger: &Path, fno_id: &str, row: Value) -> Result<(), String> {
    let mut data: Value = match std::fs::read_to_string(ledger) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("{}: not JSON: {e}", ledger.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"entries": []}),
        Err(e) => return Err(format!("{}: {e}", ledger.display())),
    };
    let entries = match data.as_array_mut() {
        Some(list) => list,
        None => data
            .get_mut("entries")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| format!("{}: no entries list", ledger.display()))?,
    };
    match entries
        .iter_mut()
        .find(|e| e["type"] == "execution" && e["fno_id"] == fno_id)
    {
        // Merge, never replace: other writers stamp the row (pr_number),
        // and a resume that lost a field (plan_path) must not null it.
        Some(existing) => {
            if let (Some(old), Value::Object(new)) = (existing.as_object_mut(), row) {
                old.extend(new.into_iter().filter(|(_, v)| !v.is_null()));
            }
        }
        None => entries.push(row),
    }
    write_ledger(ledger, &data)
}

/// Atomic replace, matching `_write_ledger_data`: temp file in the ledger's
/// directory, then rename. Pretty JSON, 2-space indent, trailing newline.
pub(crate) fn write_ledger(path: &Path, doc: &Value) -> Result<(), String> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().map_or_else(
        || "ledger.json".to_string(),
        |n| n.to_string_lossy().to_string(),
    );
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let write = || -> Result<(), String> {
        let body = serde_json::to_string_pretty(doc)
            .map_err(|e| format!("ledger re-serialize failed: {e}"))?;
        std::fs::write(&tmp, body + "\n").map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .map_err(|e| format!("{} -> {}: {e}", tmp.display(), path.display()))
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// The ported `harvest_ledger_sessions`: fill an ABSENT `sessions` key on
/// every execution row from its graph node, never overwrite, under the same
/// ledger lock the append path takes. Returns (filled, marked). An
/// unreadable ledger reads as nothing to fill - a fill-only leg never
/// resets a corrupt file.
pub(crate) fn harvest_sessions(
    ledger: &Path,
    nodes_by_id: &serde_json::Map<String, Value>,
    dry_run: bool,
) -> Result<(usize, usize), String> {
    if !ledger.exists() {
        return Ok((0, 0));
    }
    let Ok(lock) =
        crate::chokepoint::take(&crate::chokepoint::LEDGER_HARVEST, Path::new(LOCK_PATH))
    else {
        return Ok((0, 0));
    };
    let result = harvest_locked(ledger, nodes_by_id, dry_run);
    drop(lock);
    result
}

fn harvest_locked(
    ledger: &Path,
    nodes_by_id: &serde_json::Map<String, Value>,
    dry_run: bool,
) -> Result<(usize, usize), String> {
    let text = std::fs::read_to_string(ledger).map_err(|e| format!("{}: {e}", ledger.display()))?;
    let mut data: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"entries": []}));
    let Some(entries) = data.get_mut("entries").and_then(Value::as_array_mut) else {
        return Ok((0, 0));
    };
    let mut filled = 0;
    let mut marked = 0;
    for row in entries.iter_mut() {
        if row.get("type").and_then(Value::as_str) != Some("execution") {
            continue;
        }
        if row.get("sessions").is_some() {
            continue; // the Python leg skips the KEY's presence, null included
        }
        let node = row
            .get("graph_node_id")
            .and_then(Value::as_str)
            .and_then(|id| nodes_by_id.get(id));
        let ids: Vec<String> = node
            .and_then(|n| n.get("sessions"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|s| s.get("session_id"))
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        row["sessions"] = sessions_or_unresolved(&ids);
        if ids.is_empty() {
            marked += 1;
        } else {
            filled += 1;
        }
    }
    if !dry_run && (filled > 0 || marked > 0) {
        write_ledger(ledger, &data)?;
    }
    Ok((filled, marked))
}

#[derive(Default)]
struct FillCounts {
    scanned: usize,
    changed: usize,
    harness: usize,
    provider: usize,
    model: usize,
    effort: usize,
    unresolved: usize,
}

/// One graph session row (a node's `sessions[]` entry), reduced to the axes
/// the fill reads and the stamp the "latest" choice orders on.
struct GraphSession {
    session_id: String,
    phase: String,
    harness: Option<String>,
    effort: Option<String>,
    /// `observed_model.model` when its kind is `observed`; never a request.
    model: Option<String>,
    stamp: Option<chrono::NaiveDateTime>,
}

/// The axes one reap receipt answers, read through `model_provenance`.
struct ReceiptAxes {
    harness: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    effort: Option<String>,
}

fn fill_axes(entries: &mut [Value], graph: &[Value], registry_path: Option<&str>) -> FillCounts {
    let registry = registry_path.and_then(|p| crate::state::load_registry(Path::new(p)).ok());
    let sessions = collect_graph_sessions(graph);
    let mut receipts: Option<HashMap<String, ReceiptAxes>> = None;
    let mut counts = FillCounts::default();
    for row in entries.iter_mut() {
        if row.get("type").and_then(Value::as_str) != Some("execution") {
            continue;
        }
        let missing_before: Vec<String> = AXES
            .iter()
            .filter(|a| axis_value(row, a).is_none())
            .map(|a| a.to_string())
            .collect();
        if missing_before.is_empty() {
            continue;
        }
        counts.scanned += 1;
        let ids = row_ids(row);
        let chosen = choose_graph_session(&sessions, &ids);
        let mut sid = chosen.as_ref().map(|g| g.session_id.clone()).or_else(|| {
            ids.iter()
                .find(|id| {
                    registry
                        .as_ref()
                        .is_some_and(|r| r.find_name_or_full_session_id(id).is_some())
                })
                .cloned()
        });
        if let Some(sid) = &sid {
            // Source 1: the live registry row.
            if let Some(reg) = &registry {
                if let Some(e) = reg.find_name_or_full_session_id(sid) {
                    fill_axis(row, "harness", e.harness.clone(), &mut counts);
                    fill_axis(row, "provider", e.provider.clone(), &mut counts);
                    fill_axis(
                        row,
                        "model",
                        e.model.clone().or_else(|| e.requested_model.clone()),
                        &mut counts,
                    );
                    fill_axis(
                        row,
                        "effort",
                        e.effort.clone().or_else(|| e.requested_effort.clone()),
                        &mut counts,
                    );
                }
            }
            // Source 2: the reap receipts, indexed once - a session's own
            // final provenance outranks the graph's observed sample.
            if AXES.iter().any(|a| axis_value(row, a).is_none()) {
                if receipts.is_none() {
                    receipts = Some(index_receipts(registry_path));
                }
                if let Some(r) = receipts.as_ref().expect("just indexed").get(sid) {
                    fill_axis(row, "harness", r.harness.clone(), &mut counts);
                    fill_axis(row, "provider", r.provider.clone(), &mut counts);
                    fill_axis(row, "model", r.model.clone(), &mut counts);
                    fill_axis(row, "effort", r.effort.clone(), &mut counts);
                }
            }
            // Source 3: the chosen graph session row. Provider is never a
            // graph answer - the graph never learns the vendor axis.
            if let Some(g) = chosen {
                fill_axis(row, "harness", g.harness.clone(), &mut counts);
                fill_axis(row, "model", g.model.clone(), &mut counts);
                fill_axis(row, "effort", g.effort.clone(), &mut counts);
            }
        }
        // Receipt fallback for a row whose sid no earlier source resolved: the
        // receipt key itself names the session.
        if AXES.iter().any(|a| axis_value(row, a).is_none()) {
            if receipts.is_none() {
                receipts = Some(index_receipts(registry_path));
            }
            let map = receipts.as_ref().expect("just indexed");
            if sid.is_none() {
                sid = ids.iter().find(|id| map.contains_key(*id)).cloned();
            }
            if let Some(sid) = &sid {
                if let Some(r) = map.get(sid) {
                    fill_axis(row, "harness", r.harness.clone(), &mut counts);
                    fill_axis(row, "provider", r.provider.clone(), &mut counts);
                    fill_axis(row, "model", r.model.clone(), &mut counts);
                    fill_axis(row, "effort", r.effort.clone(), &mut counts);
                }
            }
        }
        if AXES.iter().any(|a| axis_value(row, a).is_none()) {
            counts.unresolved += 1;
        }
        if AXES
            .iter()
            .any(|a| axis_value(row, a).is_some() && missing_before.contains(&a.to_string()))
        {
            counts.changed += 1;
        }
    }
    counts
}

/// A key the fill may write: present unless absent or null.
fn axis_value<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row.get(key).filter(|v| !v.is_null())
}

fn fill_axis(row: &mut Value, key: &str, value: Option<String>, counts: &mut FillCounts) {
    let Some(v) = value else { return };
    if axis_value(row, key).is_none() {
        row[key] = json!(v);
        match key {
            "harness" => counts.harness += 1,
            "provider" => counts.provider += 1,
            "model" => counts.model += 1,
            "effort" => counts.effort += 1,
            _ => {}
        }
    }
}

/// The ids one ledger row names: its `sessions` minus `unresolved:` markers,
/// plus the scalar `session_id` and `fno_id`.
fn row_ids(row: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let push = |s: &str, ids: &mut Vec<String>| {
        if !s.is_empty() && !ids.contains(&s.to_string()) {
            ids.push(s.to_string());
        }
    };
    if let Some(list) = row.get("sessions").and_then(Value::as_array) {
        for v in list {
            if let Some(s) = v.as_str() {
                if !s.starts_with("unresolved:") {
                    push(s, &mut ids);
                }
            }
        }
    }
    for key in ["session_id", "fno_id"] {
        if let Some(s) = row.get(key).and_then(Value::as_str) {
            push(s, &mut ids);
        }
    }
    ids
}

/// The ONE delivering session: the latest `ship`-phase graph row whose id the
/// row names, else the latest `execute`-phase row.
fn choose_graph_session<'a>(
    sessions: &'a [GraphSession],
    ids: &[String],
) -> Option<&'a GraphSession> {
    let in_ids = |g: &GraphSession| ids.iter().any(|i| i == &g.session_id);
    let latest = |phase: &str| {
        sessions
            .iter()
            .filter(|g| g.phase == phase && in_ids(g))
            .max_by(|a, b| a.stamp.cmp(&b.stamp))
    };
    latest("ship").or_else(|| latest("execute"))
}

fn collect_graph_sessions(graph: &[Value]) -> Vec<GraphSession> {
    let mut out = Vec::new();
    for node in graph {
        let Some(list) = node.get("sessions").and_then(Value::as_array) else {
            continue;
        };
        for s in list {
            let Some(sid) = s
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let model = s
                .get("observed_model")
                .filter(|o| o.get("kind").and_then(Value::as_str) == Some("observed"))
                .and_then(|o| o.get("model").and_then(Value::as_str))
                .map(str::to_string);
            let stamp = [s.get("ended_at"), s.get("started_at")]
                .into_iter()
                .find_map(|v| v.and_then(Value::as_str))
                .and_then(parse_local);
            out.push(GraphSession {
                session_id: sid.to_string(),
                phase: s
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                harness: s.get("harness").and_then(Value::as_str).map(str::to_string),
                effort: s.get("effort").and_then(Value::as_str).map(str::to_string),
                model,
                stamp,
            });
        }
    }
    out
}

/// The fold's `_parse_ts` shape: an aware stamp lands on the local timeline
/// before its tzinfo is stripped, so offsets do not read as shifts.
fn parse_local(raw: &str) -> Option<chrono::NaiveDateTime> {
    let normalized = raw.replace('Z', "+00:00");
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.with_timezone(&chrono::Local).naive_local());
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(dt);
    }
    chrono::NaiveDate::parse_from_str(&normalized, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// Index the reap receipts beside the registry once per call. A receipt that
/// cannot be read is skipped; absence answers absence.
fn index_receipts(registry_path: Option<&str>) -> HashMap<String, ReceiptAxes> {
    let mut map = HashMap::new();
    let Some(registry_path) = registry_path else {
        return map;
    };
    let Some(dir) = Path::new(registry_path)
        .parent()
        .map(|p| p.join("reap-receipts"))
    else {
        return map;
    };
    let Ok(list) = std::fs::read_dir(&dir) else {
        return map;
    };
    for entry in list.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(receipt) = crate::receipt::read_reap_receipt(&path) else {
            continue;
        };
        let provenance = receipt.model_provenance.unwrap_or(Value::Null);
        let axis = |key: &str| {
            provenance
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        map.insert(
            receipt.harness_session_id.clone(),
            ReceiptAxes {
                harness: Some(receipt.harness.clone()).filter(|h| !h.is_empty()),
                model: axis("model"),
                provider: axis("provider"),
                effort: axis("effort"),
            },
        );
    }
    map
}

// ---------------------------------------------------------------------------
// The PR -> sessions join over the event store's run rows. `pr-watch
// pr-sessions` is its transport door; retro and carveout call it directly.
// ---------------------------------------------------------------------------

/// Opening words of every reason that names an INFRA failure - something that
/// should have worked did not - as opposed to a benign no-match. Kept beside
/// the return sites that produce them so the two cannot drift apart silently.
const INFRA_REASON_OPENERS: [&str; 2] = ["repo slug unresolved", "run history unreadable"];

/// Whether `reason` names a broken environment rather than a clean miss.
///
/// A caller that flattens the result to a bare list needs this: without it a
/// store that would not open reads exactly like "this PR has no owning
/// session", and the infra failure is never investigated.
pub(crate) fn reason_is_infra_failure(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| INFRA_REASON_OPENERS.iter().any(|op| r.starts_with(op)))
}

/// Python truthiness over a JSON value: a falsy `session_id` (null, empty
/// string, 0, empty list) contributes nothing, the same as `if e.get(...)`.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `str()` over a JSON scalar: strings stay bare, everything else gets
/// its JSON spelling. The join only ever feeds the result through `.strip()`.
fn python_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Whether `entry`'s `pr_url` names PR `pr` in the repo `slug_l`.
///
/// The url is the ONLY attribution signal. A url-less row carries no repo, and
/// the run history is GLOBAL, so a bare `pr`/`pr_number` match can claim a
/// foreign repo's session for this PR - it attributes nothing and the caller
/// takes its designed read-only path instead.
fn entry_owns_pr(entry: &Value, pr: i64, slug_l: &str) -> bool {
    // A hand-written url may carry a query, fragment, or trailing slash, and
    // the owner/repo slug is case-insensitive. Normalizing here prevents a
    // false "no owning session" - the same silently-wrong-empty this join
    // replaces.
    let url_s = entry
        .get("pr_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_lowercase();
    !url_s.is_empty() && url_s.ends_with(&format!("/{slug_l}/pull/{pr}"))
}

/// Return `(session_ids, reason)` for the PR's owning run rows, read from the
/// event store behind `runs_journal`.
///
/// `reason` is None when ids were resolved, and otherwise a printable phrase
/// naming why none were: an unresolvable repo, an absent or unreadable store,
/// or a genuine no-match. Callers MUST surface it - "no owning session" that
/// is really "the store would not open" is the failure this returns for.
/// Attribution needs a `pr_url`; a url-less row resolves nothing for every
/// caller alike.
pub(crate) fn pr_sessions(
    runs_journal: Option<&Path>,
    pr: i64,
    repo_slug: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let Some(slug) = repo_slug.filter(|s| !s.is_empty()) else {
        return (
            Vec::new(),
            Some(format!(
                "repo slug unresolved, so PR #{pr} cannot be attributed across repos"
            )),
        );
    };
    let Some(journal) = runs_journal else {
        return (Vec::new(), Some("no run history at <unset>".to_string()));
    };
    let store = match crate::event_store::try_store_path(journal) {
        Ok(store) => store,
        Err(exc) => return (Vec::new(), Some(format!("run history unreadable: {exc}"))),
    };
    if !store.exists() {
        return (
            Vec::new(),
            Some(format!("no run history at {}", store.display())),
        );
    }
    let filter = crate::event_store::runs::RunFilter::default();
    let entries = match crate::event_store::runs::query_runs(journal, &filter) {
        Ok(rows) => rows,
        Err(exc) => return (Vec::new(), Some(format!("run history unreadable: {exc}"))),
    };

    let slug_l = slug.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for e in &entries {
        if !e.is_object() || !entry_owns_pr(e, pr, &slug_l) {
            continue;
        }
        // Defensive: a non-list `sessions` (e.g. a stray string) must NOT be
        // spread into per-character ids - guard the type before iterating.
        let mut sids: Vec<String> = e
            .get("sessions")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(python_str).collect())
            .unwrap_or_default();
        if e.get("session_id").is_some_and(truthy) {
            sids.push(python_str(e.get("session_id").unwrap()));
        }
        for s in sids {
            // Strip: a whitespace-padded id would not match the same id
            // elsewhere, and a whitespace-only one is junk that must not
            // become a filter.
            let s = s.trim().to_string();
            // The unresolved marker says "we looked and found nothing"; it is
            // not a session and must never reach a consumer's id filter. When
            // it is the only value, `out` stays empty and the honest
            // `no run row` reason below is the answer.
            if s == UNRESOLVED {
                continue;
            }
            if !s.is_empty() && seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    if out.is_empty() {
        return (Vec::new(), Some(format!("no run row for PR #{pr}")));
    }
    (out, None)
}

#[cfg(test)]
#[path = "ledger_axes_tests.rs"]
mod tests;
