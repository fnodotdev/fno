//! The per-plan blueprint quality report (`--plan-report`). One row per node
//! carrying a blueprint session row in the window, keyed by node id. This
//! view has no Python oracle: every field names its source in code, and a
//! field that cannot be read says `{"unmeasured": "<reason>"}` rather than a
//! zero. The four aggregates answer the epic's questions with their
//! denominators; the timing fold buckets the blueprint-to-execute gap and
//! counts under `never_executed` every node a gap number cannot come from:
//! no execute row at all or no later execute start (AC7), and a blueprint
//! row with no end stamp, whose gap reads `no blueprint end`.

use super::plan_join::{
    declared_list, parse_ac_ids, parse_ownership_files, probe_evidence, read_plan_doc,
    read_summary, score_fidelity,
};
use super::readers::{parse_ts, pct};
use super::views::{in_window, node_maps, node_outcome, round2, RunInputs};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

type Local = chrono::DateTime<chrono::Local>;

/// The timing buckets in report order; a row lands in exactly one.
const BUCKETS: [&str; 4] = ["under_1h", "h1_24", "over_24h", "never_executed"];

fn unmeasured(reason: &str) -> Value {
    json!({ "unmeasured": reason })
}

/// A field is unmeasured when it is exactly the `{"unmeasured": reason}`
/// object a reader refused to fake.
fn is_unmeasured(v: &Value) -> bool {
    v.as_object()
        .map(|o| o.len() == 1 && o.contains_key("unmeasured"))
        .unwrap_or(false)
}

/// The PR's changed files, local first: one `gh pr diff` per row measured 28
/// to 45 s a call (329 merged rows in a 28-day window cost 3.2 h), so the
/// report looks the PR up in the node's own checkout and pays gh only when
/// that lookup cannot answer. The parity golden pins the gh leg: its fixture
/// nodes carry no `cwd`, so the local arm refuses at once.
fn read_diff(node: &Value) -> Option<Vec<String>> {
    read_diff_local(node).or_else(|| super::plan_join::read_diff(node))
}

/// The PR number as text when the row carries a real one.
fn truthy_pr(node: &Value) -> Option<String> {
    let pr = node.get("pr_number")?;
    let falsy =
        pr.is_null() || pr.as_i64() == Some(0) || pr.as_str().map(str::is_empty).unwrap_or(false);
    if falsy {
        return None;
    }
    match pr {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// The changed files of PR N from the node's checkout (`cwd`): the newest
/// commit whose subject carries `(#N)` (GitHub merge and squash subjects end
/// with the number) diffed against its first parent, which is the PR base
/// under both merge shapes. None when the node names no local dir, git
/// cannot find the number, or a read fails; the ladder then falls to gh.
fn read_diff_local(node: &Value) -> Option<Vec<String>> {
    let pr = truthy_pr(node)?;
    let cwd = node
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    if !std::path::Path::new(cwd).is_dir() {
        return None;
    }
    let pat = format!("(#{})", pr);
    // The grep is a cheap pre-filter over the message; the subject match
    // below is the real gate, so a body-only mention never wins.
    let log = std::process::Command::new("git")
        .args([
            "-C",
            cwd,
            "log",
            "--all",
            "--fixed-strings",
            &format!("--grep={}", pat),
            "--format=%H%x09%s",
        ])
        .output()
        .ok()?;
    if !log.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&log.stdout)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, subject)| subject.contains(&pat))
        .map(|(found, _)| found.to_string())?;
    let diff = std::process::Command::new("git")
        .args(["-C", cwd, "diff", "--name-only", &format!("{}^", sha), &sha])
        .output()
        .ok()?;
    if !diff.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&diff.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// A session row's window stamp: `ended_at` when the row closed, else
/// `started_at`.
fn row_stamp(row: &Value) -> Option<&Value> {
    row.get("ended_at")
        .filter(|v| !v.is_null())
        .or_else(|| row.get("started_at"))
}

/// This node's blueprint rows in the window, in seq order. AC5's planned
/// count is the distinct node set this filter admits.
pub(crate) fn blueprint_rows<'a>(
    sessions: &'a [Value],
    cutoff: Local,
    now: Local,
) -> Vec<&'a Value> {
    sessions
        .iter()
        .filter(|s| s.get("phase").and_then(Value::as_str) == Some("blueprint"))
        .filter(|s| in_window(row_stamp(s), cutoff, now))
        .collect()
}

/// Blueprint end to first LATER execute start, in hours. `None` when no
/// execute starts after the blueprint closed (AC7 keeps the null; the
/// aggregate buckets the row under never_executed).
pub(crate) fn gap_hours(bp_end: Local, executes: &[&Value]) -> Option<f64> {
    let mut best: Option<f64> = None;
    for row in executes {
        let Some(start) = parse_ts(row.get("started_at")) else {
            continue;
        };
        if start <= bp_end {
            continue;
        }
        let hours = (start - bp_end).num_seconds() as f64 / 3600.0;
        best = Some(best.map_or(hours, |b| b.min(hours)));
    }
    best.map(round2)
}

fn bucket_of(gap: &Value) -> &'static str {
    match gap.as_f64() {
        Some(h) if h < 1.0 => "under_1h",
        Some(h) if h <= 24.0 => "h1_24",
        Some(_) => "over_24h",
        None => "never_executed",
    }
}

/// The body after a `## <name>` heading, up to the next `## ` heading.
fn section_after<'a>(doc: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("## {name}");
    let start = doc.find(&marker)? + marker.len();
    let rest = &doc[start..];
    Some(&rest[..rest.find("\n## ").unwrap_or(rest.len())])
}

fn count_lines(section: &str, prefix: &str) -> i64 {
    section
        .lines()
        .filter(|l| l.trim_start().starts_with(prefix))
        .count() as i64
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Nearest `vision_path` walking up the parent chain, self first; `none`
/// when no ancestor carries one.
fn nearest_vision(id: &str, by_id: &BTreeMap<String, &Value>) -> String {
    let mut current = Some(id.to_string());
    let mut seen = HashSet::new();
    while let Some(nid) = current {
        if !seen.insert(nid.clone()) {
            break;
        }
        let Some(node) = by_id.get(&nid) else {
            break;
        };
        if let Some(v) = node.get("vision_path").and_then(Value::as_str) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
        current = node
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
    }
    "none".to_string()
}

/// Nearest ancestor that reads as an epic (slug prefix or kind), self
/// excluded; `none` when the chain tops out first.
fn nearest_epic(id: &str, by_id: &BTreeMap<String, &Value>) -> String {
    let mut current = by_id
        .get(id)
        .and_then(|n| n.get("parent").and_then(Value::as_str))
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let mut seen = HashSet::new();
    while let Some(nid) = current {
        if !seen.insert(nid.clone()) {
            break;
        }
        let Some(node) = by_id.get(&nid) else {
            break;
        };
        let is_epic = node
            .get("slug")
            .and_then(Value::as_str)
            .map(|s| s.starts_with("epic-"))
            .unwrap_or(false)
            || node.get("kind").and_then(Value::as_str) == Some("epic");
        if is_epic {
            return node
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or(&nid)
                .to_string();
        }
        current = node
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
    }
    "none".to_string()
}

pub(crate) fn build_plan_report(
    inputs: &RunInputs,
    since_days: i64,
    now: Local,
    loop_events: &[Value],
    help_events: &[Value],
) -> Result<Value, String> {
    let cutoff = now - chrono::Duration::days(since_days);
    let maps = node_maps(&inputs.graph_nodes);
    let mut rows: Vec<Value> = Vec::new();
    for node in &inputs.graph_nodes {
        let Some(nid) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(sessions) = node.get("sessions").and_then(Value::as_array) else {
            continue;
        };
        let bp = blueprint_rows(sessions, cutoff, now);
        if bp.is_empty() {
            continue;
        }
        rows.push(plan_row(
            node,
            nid,
            &bp,
            sessions,
            cutoff,
            now,
            inputs,
            &maps,
            loop_events,
            help_events,
        ));
    }
    Ok(aggregate(rows, since_days))
}

/// One node's report row. `latest` blueprint row wins for the how-it-ran
/// fields; earlier rows surface only through `re_blueprint`.
#[allow(clippy::too_many_arguments)]
fn plan_row(
    node: &Value,
    nid: &str,
    bp: &[&Value],
    sessions: &[Value],
    cutoff: Local,
    now: Local,
    inputs: &RunInputs,
    maps: &super::views::NodeMaps<'_>,
    loop_events: &[Value],
    help_events: &[Value],
) -> Value {
    let latest = bp[bp.len() - 1];
    let bp_start = parse_ts(latest.get("started_at"));
    let bp_end = parse_ts(latest.get("ended_at"));
    let duration = match (bp_start, bp_end) {
        (Some(s), Some(e)) => json!(round2((e - s).num_seconds() as f64 / 60.0)),
        _ => unmeasured("blueprint window unstamped"),
    };
    let model = match latest.get("observed_model") {
        Some(v) if !v.is_null() => v.clone(),
        _ => unmeasured("no observed_model"),
    };
    let harness = latest
        .get("harness")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or_else(|| unmeasured("no harness"));
    let lane = latest
        .get("extras")
        .and_then(|e| e.get("lane"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or_else(|| unmeasured("lane unrecorded"));

    let doc = read_plan_doc(node.get("plan_path"));
    let readable = doc.is_some();
    let summary = read_summary(node);
    let diff = read_diff(node);
    // score_fidelity nulls a scope field when the plan is unreadable, the
    // diff is missing, or the plan declares no file table; the row says
    // which.
    let scope_reason = if !readable {
        "plan unreadable"
    } else if diff.is_none() {
        "no diff"
    } else {
        "no file table"
    };
    let fidelity = score_fidelity(doc.as_deref(), summary.as_deref(), diff.as_deref());
    let scope = fidelity.get("scope_drift").filter(|v| !v.is_null());
    let (untouched, unplanned) = match scope {
        Some(s) => (
            json!(s
                .get("untouched")
                .and_then(Value::as_array)
                .map_or(0, Vec::len) as i64),
            json!(s
                .get("unplanned")
                .and_then(Value::as_array)
                .map_or(0, Vec::len) as i64),
        ),
        None => (unmeasured(scope_reason), unmeasured(scope_reason)),
    };
    let dm = fidelity
        .get("data_model_surprise")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| unmeasured(scope_reason));
    let ac = match fidelity.get("ac_coverage") {
        Some(v) if !v.is_null() => v.clone(),
        _ => {
            if !readable {
                unmeasured("plan unreadable")
            } else if summary.is_none() {
                unmeasured("no summary")
            } else {
                unmeasured("no acceptance ids")
            }
        }
    };
    let expected = if !readable {
        json!({
            "acceptance": unmeasured("plan unreadable"),
            "done_probes": unmeasured("plan unreadable"),
            "close_probes": unmeasured("plan unreadable"),
            "files_to_modify": unmeasured("plan unreadable"),
        })
    } else {
        let text = doc.as_deref().unwrap_or_default();
        let files = match parse_ownership_files(text) {
            Some(f) => json!(f.len() as i64),
            None => unmeasured("no file table"),
        };
        json!({
            "acceptance": parse_ac_ids(text).len() as i64,
            "done_probes": declared_list(Some(text), "done_probes").len() as i64,
            "close_probes": declared_list(Some(text), "close_probes").len() as i64,
            "files_to_modify": files,
        })
    };
    let probes = if !readable {
        json!({
            "declared": unmeasured("plan unreadable"),
            "passed": unmeasured("plan unreadable"),
        })
    } else {
        let declared = declared_list(doc.as_deref(), "done_probes");
        // loop_check stamps the manifest's target session id, and a spawned
        // blueprint ships through a later session than its own row, so the
        // evidence folds over every session of the node; last fire wins.
        let mut folded = Map::new();
        for s in sessions {
            if let Value::Object(found) =
                probe_evidence(loop_events, s.get("session_id").and_then(Value::as_str))
            {
                folded.extend(found);
            }
        }
        let evidence = Value::Object(folded);
        let passed = declared
            .iter()
            .filter(|c| evidence.get(c.as_str()) == Some(&json!("pass")))
            .count() as i64;
        json!({"declared": declared.len() as i64, "passed": passed})
    };
    let (unknowns_open, routes_chosen) = match doc.as_deref() {
        Some(d) => (
            json!(section_after(d, "Unknowns").map_or(0, |s| count_lines(s, "- [ ]"))),
            json!(section_after(d, "Routes").map_or(0, |s| count_lines(s, "chosen:"))),
        ),
        None => (unmeasured("plan unreadable"), unmeasured("plan unreadable")),
    };
    let close_hash = latest
        .get("extras")
        .and_then(|e| e.get("plan_sha256"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let changed_after_close = match (close_hash, doc.as_deref()) {
        (Some(hash), Some(d)) => json!(sha256_hex(d.as_bytes()) != hash),
        (Some(_), None) => unmeasured("plan unreadable"),
        (None, _) => unmeasured("no close hash"),
    };
    let executes: Vec<&Value> = sessions
        .iter()
        .filter(|s| s.get("phase").and_then(Value::as_str) == Some("execute"))
        .filter(|s| in_window(row_stamp(s), cutoff, now))
        .collect();
    let gap = match (bp_end, gap_hours_opt(bp_end, &executes)) {
        (Some(_), Some(h)) => json!(h),
        (Some(_), None) => Value::Null,
        (None, _) => unmeasured("no blueprint end"),
    };
    let exec_before = match (bp_end, executes.is_empty()) {
        (_, true) => json!(false),
        (Some(end), false) => json!(executes
            .iter()
            .any(|s| parse_ts(s.get("started_at")).is_some_and(|t| t < end))),
        (None, false) => unmeasured("no blueprint end"),
    };
    let pr_truthy = truthy_pr(node).is_some();
    let additional = node
        .get("additional_prs")
        .and_then(Value::as_array)
        .map_or(0, |a| a.len() as i64);
    let surfaces = match &diff {
        Some(files) => {
            let set: BTreeSet<String> = files
                .iter()
                .filter_map(|f| f.split('/').next().map(str::to_string))
                .collect();
            json!(set)
        }
        None => unmeasured("no diff"),
    };
    let child_nodes = inputs
        .graph_nodes
        .iter()
        .filter(|n| n.get("parent").and_then(Value::as_str) == Some(nid))
        .count() as i64;
    let outcome = match parse_ts(node.get("completed_at")) {
        Some(shipped) => json!(node_outcome(nid, Some(shipped), &maps.by_id, &maps.fixes)),
        None => json!("unshipped"),
    };
    let helps = help_events
        .iter()
        .filter(|e| {
            e.get("data")
                .and_then(|d| d.get("class"))
                .and_then(Value::as_str)
                == Some("stale-plan")
                && e.get("node").and_then(Value::as_str) == Some(nid)
        })
        .count() as i64;
    json!({
        "node": nid,
        "slug": node.get("slug").and_then(Value::as_str).unwrap_or(nid),
        "kind": node.get("kind").and_then(Value::as_str).unwrap_or("unrecorded"),
        "vision": nearest_vision(nid, &maps.by_id),
        "epic": nearest_epic(nid, &maps.by_id),
        "model": model,
        "harness": harness,
        "lane": lane,
        "session_batch_size": unmeasured("no writer records it"),
        "duration_minutes": duration,
        "expected": expected,
        "came_out": {
            "merged_prs": json!(if pr_truthy { 1 + additional } else { additional }),
            "surfaces": surfaces,
            "child_nodes": child_nodes,
            "outcome": outcome,
        },
        "full_plan": {
            "untouched": untouched,
            "probes": probes,
            "ac_coverage": ac,
            "unknowns_open": unknowns_open,
        },
        "weak_parts": {
            "re_blueprint": bp.len() as i64,
            "plan_changed_after_close": changed_after_close,
            "execute_before_blueprint_end": exec_before,
            "stale_plan_helps": helps,
        },
        "ahead_of_plan": {
            "unplanned": unplanned,
            "data_model_surprise": dm,
            "routes_chosen": routes_chosen,
        },
        "timing": {"gap_hours": gap},
    })
}

/// `gap_hours` with the end stamp already resolved, so the caller can say
/// which leg was missing.
fn gap_hours_opt(bp_end: Option<Local>, executes: &[&Value]) -> Option<f64> {
    let end = bp_end?;
    gap_hours(end, executes)
}

/// The coverage block, the four aggregate answers, and the rows.
fn aggregate(rows: Vec<Value>, since_days: i64) -> Value {
    let planned = rows.len() as i64;
    let joined = rows
        .iter()
        .filter(|r| !is_unmeasured(&r["expected"]["acceptance"]))
        .count() as i64;
    let with_lane = rows
        .iter()
        .filter(|r| r.get("lane").and_then(Value::as_str).is_some())
        .count() as i64;
    let no_close_hash = rows
        .iter()
        .filter(|r| is_unmeasured(&r["weak_parts"]["plan_changed_after_close"]))
        .count() as i64;
    let mut coverage = Map::new();
    coverage.insert("planned".into(), json!(planned));
    coverage.insert("joined".into(), json!(joined));
    // The n<5 rule: a rate only rides a denominator that can carry one.
    if planned >= 5 {
        coverage.insert("joined_pct".into(), json!(pct(joined, planned)));
    }
    coverage.insert("with_lane".into(), json!(with_lane));
    coverage.insert(
        "unmeasured".into(),
        json!({
            "plan_unreadable": planned - joined,
            "lane_unrecorded": planned - with_lane,
            "session_batch_size": planned,
            "no_close_hash": no_close_hash,
        }),
    );

    let mut by_model: BTreeMap<String, i64> = BTreeMap::new();
    let mut by_harness: BTreeMap<String, i64> = BTreeMap::new();
    let mut durations: Vec<f64> = Vec::new();
    for r in &rows {
        let key = match r.get("model") {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !is_unmeasured(v) => v.to_string(),
            _ => "unrecorded".to_string(),
        };
        *by_model.entry(key).or_insert(0) += 1;
        let hkey = match r.get("harness") {
            Some(Value::String(s)) => s.clone(),
            _ => "unrecorded".to_string(),
        };
        *by_harness.entry(hkey).or_insert(0) += 1;
        if let Some(d) = r.get("duration_minutes").and_then(Value::as_f64) {
            durations.push(d);
        }
    }
    durations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let duration_stats = if durations.is_empty() {
        unmeasured("no blueprint window stamped")
    } else {
        let mid = durations.len() / 2;
        let median = if durations.len() % 2 == 1 {
            durations[mid]
        } else {
            (durations[mid - 1] + durations[mid]) / 2.0
        };
        json!({"n": durations.len() as i64, "median": round2(median)})
    };
    let count_str = |get: &dyn Fn(&Value) -> bool| rows.iter().filter(|r| get(r)).count() as i64;
    let with_vision = count_str(&|r| r["vision"].as_str() != Some("none"));
    let under_epic = count_str(&|r| r["epic"].as_str() != Some("none"));

    let outcome_named = |name: &str| {
        rows.iter()
            .filter(|r| r["came_out"]["outcome"] == json!(name))
            .count() as i64
    };
    let never_executed = rows
        .iter()
        .filter(|r| r["timing"]["gap_hours"].as_f64().is_none())
        .count() as i64;

    let re_blueprinted = rows
        .iter()
        .filter(|r| r["weak_parts"]["re_blueprint"].as_i64().unwrap_or(1) > 1)
        .count() as i64;
    let changed_after_close = rows
        .iter()
        .filter(|r| r["weak_parts"]["plan_changed_after_close"] == json!(true))
        .count() as i64;
    let exec_before = rows
        .iter()
        .filter(|r| r["weak_parts"]["execute_before_blueprint_end"] == json!(true))
        .count() as i64;
    let helps_total: i64 = rows
        .iter()
        .filter_map(|r| r["weak_parts"]["stale_plan_helps"].as_i64())
        .sum();

    // Bucket tallies in BUCKETS order: n, merged_clean, reverted, bounced.
    let mut tallies = vec![(0i64, 0i64, 0i64, 0i64); BUCKETS.len()];
    let mut by_kind: BTreeMap<String, [i64; 4]> = BTreeMap::new();
    for r in &rows {
        let b = bucket_of(&r["timing"]["gap_hours"]);
        let slot = BUCKETS.iter().position(|name| *name == b).unwrap_or(3);
        let e = &mut tallies[slot];
        e.0 += 1;
        match r["came_out"]["outcome"].as_str().unwrap_or("") {
            "merged_clean" => e.1 += 1,
            "reverted" => e.2 += 1,
            "bounced" => e.3 += 1,
            _ => {}
        }
        let kind = r
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unrecorded")
            .to_string();
        by_kind.entry(kind).or_default()[slot] += 1;
    }
    let mut buckets = Map::new();
    for (i, name) in BUCKETS.iter().enumerate() {
        let (n, mc, rv, bo) = tallies[i];
        let v = if *name == "never_executed" {
            json!({"n": n})
        } else {
            json!({"n": n, "merged_clean": mc, "reverted": rv, "bounced": bo})
        };
        buckets.insert((*name).to_string(), v);
    }
    let mut by_kind_json = Map::new();
    for (kind, counts) in &by_kind {
        let mut m = Map::new();
        for (i, name) in BUCKETS.iter().enumerate() {
            m.insert((*name).to_string(), json!(counts[i]));
        }
        by_kind_json.insert(kind.clone(), Value::Object(m));
    }

    json!({
        "state": "ok",
        "since_days": since_days,
        "coverage": Value::Object(coverage),
        "questions": {
            "creation": {
                "plans": planned,
                "with_vision": with_vision,
                "under_epic": under_epic,
                "by_model": by_model,
                "by_harness": by_harness,
                "duration_minutes": duration_stats,
            },
            "outcome": {
                "plans": planned,
                "merged_clean": outcome_named("merged_clean"),
                "reverted": outcome_named("reverted"),
                "bounced": outcome_named("bounced"),
                "unshipped": outcome_named("unshipped"),
                "never_executed": never_executed,
                "merged_prs": rows.iter().filter_map(|r| r["came_out"]["merged_prs"].as_i64()).sum::<i64>(),
            },
            "implementation": {
                "plans": planned,
                "re_blueprinted": re_blueprinted,
                "changed_after_close": changed_after_close,
                "execute_before_blueprint_end": exec_before,
                "stale_plan_helps": helps_total,
            },
            "timing": {
                "buckets": Value::Object(buckets),
                "by_kind": Value::Object(by_kind_json),
            },
        },
        "plans": rows,
    })
}
