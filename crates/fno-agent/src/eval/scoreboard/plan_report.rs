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
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

type Local = chrono::DateTime<chrono::Local>;

/// The timing buckets in report order; a row lands in exactly one.
const BUCKETS: [&str; 4] = ["under_1h", "h1_24", "over_24h", "never_executed"];

// ---------------------------------------------------------------------------
// Intake types: the graph and journal rows this report reads, deserialized
// once at the boundary (docs/rust-style.md R1). Scalar fields stay `Value`
// so one mistyped scalar degrades that field, never the row; only a
// structural mismatch the store never writes (a non-array sessions list, a
// scalar extras) drops the row, and it stays dropped everywhere: rows,
// parent walks, child counts.
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct NodeRow {
    pub(crate) id: Option<Value>,
    pub(crate) slug: Option<Value>,
    #[serde(rename = "type")]
    pub(crate) kind: Option<Value>,
    pub(crate) parent: Option<Value>,
    pub(crate) vision_path: Option<Value>,
    pub(crate) plan_path: Option<Value>,
    pub(crate) cwd: Option<Value>,
    pub(crate) completed_at: Option<Value>,
    pub(crate) pr_number: Option<Value>,
    pub(crate) additional_prs: Option<Value>,
    pub(crate) sessions: Vec<SessionRow>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct SessionRow {
    pub(crate) phase: Option<Value>,
    pub(crate) started_at: Option<Value>,
    pub(crate) ended_at: Option<Value>,
    pub(crate) session_id: Option<Value>,
    pub(crate) observed_model: Option<Value>,
    pub(crate) harness: Option<Value>,
    pub(crate) extras: Option<ExtrasRow>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct ExtrasRow {
    lane: Option<Value>,
    plan_sha256: Option<Value>,
}

/// The slice of `score_fidelity`'s output this report reads. A null metric
/// reads as `None`, the same unmeasured answer the fidelity view gives.
#[derive(Deserialize, Default)]
#[serde(default)]
struct FidelityOut {
    scope_drift: Option<ScopeDrift>,
    data_model_surprise: Option<Value>,
    ac_coverage: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ScopeDrift {
    unplanned: Vec<Value>,
    untouched: Vec<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HelpEvent {
    data: HelpData,
    node: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HelpData {
    class: Option<Value>,
}

// ---------------------------------------------------------------------------
// Output types. Field declaration order is the JSON key order: serde_json's
// preserve_order feature makes both paths emit fields in declaration order.
// ---------------------------------------------------------------------------

/// The full report: the coverage block, the four answers, and the rows.
#[derive(Serialize)]
struct PlanReport {
    state: &'static str,
    since_days: i64,
    coverage: Value,
    questions: Value,
    plans: Vec<PlanRowData>,
}

/// One node's report row.
#[derive(Serialize)]
struct PlanRowData {
    node: String,
    slug: String,
    kind: String,
    vision: String,
    epic: String,
    model: Value,
    harness: Value,
    lane: Value,
    session_batch_size: Value,
    duration_minutes: Value,
    expected: Expected,
    came_out: CameOut,
    full_plan: FullPlan,
    weak_parts: WeakParts,
    ahead_of_plan: AheadOfPlan,
    timing: TimingRow,
}

#[derive(Serialize)]
struct Expected {
    acceptance: Value,
    done_probes: Value,
    close_probes: Value,
    files_to_modify: Value,
}

#[derive(Serialize)]
struct CameOut {
    merged_prs: i64,
    surfaces: Value,
    child_nodes: i64,
    outcome: Value,
}

#[derive(Serialize)]
struct FullPlan {
    untouched: Value,
    probes: Value,
    ac_coverage: Value,
    unknowns_open: Value,
}

#[derive(Serialize)]
struct WeakParts {
    re_blueprint: i64,
    plan_changed_after_close: Value,
    execute_before_blueprint_end: Value,
    stale_plan_helps: i64,
}

#[derive(Serialize)]
struct AheadOfPlan {
    unplanned: Value,
    data_model_surprise: Value,
    routes_chosen: Value,
}

#[derive(Serialize)]
struct TimingRow {
    gap_hours: Value,
}

/// The how-it-ran quartet off the winning blueprint row, plus its end stamp
/// for the gap arithmetic.
struct HowItRan {
    model: Value,
    harness: Value,
    lane: Value,
    duration: Value,
    bp_end: Option<Local>,
}

/// The scope subtree `score_fidelity` returned: what the plan declared
/// versus what the PR did.
struct FidelityBlocks {
    untouched: Value,
    unplanned: Value,
    dm: Value,
    ac: Value,
}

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
fn read_diff(raw: &Value, node: &NodeRow) -> Option<Vec<String>> {
    read_diff_local(node).or_else(|| super::plan_join::read_diff(raw))
}

/// The PR number as text when the row carries a real one.
fn truthy_pr(pr: Option<&Value>) -> Option<String> {
    let pr = pr?;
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
fn read_diff_local(node: &NodeRow) -> Option<Vec<String>> {
    let pr = truthy_pr(node.pr_number.as_ref())?;
    let cwd = node
        .cwd
        .as_ref()
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    if !std::path::Path::new(cwd).is_dir() {
        return None;
    }
    let pat = format!("(#{})", pr);
    // The grep is a cheap pre-filter over the message; the subject match
    // below is the real gate, so a body-only mention never wins. Both calls
    // run through gh_budget::output, the spawn seam the clippy gate pins.
    let mut log_cmd = std::process::Command::new("git");
    log_cmd.args([
        "-C",
        cwd,
        "log",
        "--all",
        "--fixed-strings",
        &format!("--grep={}", pat),
        "--format=%H%x09%s",
    ]);
    let log = crate::gh_budget::output(log_cmd).ok()?;
    if !log.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&log.stdout)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, subject)| subject.contains(&pat))
        .map(|(found, _)| found.to_string())?;
    let mut diff_cmd = std::process::Command::new("git");
    diff_cmd.args(["-C", cwd, "diff", "--name-only", &format!("{}^", sha), &sha]);
    let diff = crate::gh_budget::output(diff_cmd).ok()?;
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
fn row_stamp(row: &SessionRow) -> Option<&Value> {
    row.ended_at
        .as_ref()
        .filter(|v| !v.is_null())
        .or(row.started_at.as_ref())
}

/// This node's blueprint rows in the window, in seq order. AC5's planned
/// count is the distinct node set this filter admits.
pub(crate) fn blueprint_rows<'a>(
    sessions: &'a [SessionRow],
    cutoff: Local,
    now: Local,
) -> Vec<&'a SessionRow> {
    sessions
        .iter()
        .filter(|s| s.phase.as_ref().and_then(Value::as_str) == Some("blueprint"))
        .filter(|s| in_window(row_stamp(s), cutoff, now))
        .collect()
}

/// Blueprint end to first LATER execute start, in hours. `None` when no
/// execute starts after the blueprint closed (AC7 keeps the null; the
/// aggregate buckets the row under never_executed).
pub(crate) fn gap_hours(bp_end: Local, executes: &[&SessionRow]) -> Option<f64> {
    let mut best: Option<f64> = None;
    for row in executes {
        let Some(start) = parse_ts(row.started_at.as_ref()) else {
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

/// Lines opening with `prefix`, bare or behind a `- `/`* ` list marker
/// (`/target` appends `chosen:` either way).
fn count_lines(section: &str, prefix: &str) -> i64 {
    section
        .lines()
        .map(str::trim_start)
        .filter(|l| {
            l.starts_with(prefix)
                || l.strip_prefix("- ")
                    .or_else(|| l.strip_prefix("* "))
                    .is_some_and(|rest| rest.starts_with(prefix))
        })
        .count() as i64
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Nearest `vision_path` walking up the parent chain, self first; `none`
/// when no ancestor carries one.
fn nearest_vision(id: &str, by_id: &BTreeMap<String, NodeRow>) -> String {
    let mut current = Some(id.to_string());
    let mut seen = HashSet::new();
    while let Some(nid) = current {
        if !seen.insert(nid.clone()) {
            break;
        }
        let Some(node) = by_id.get(&nid) else {
            break;
        };
        if let Some(v) = node.vision_path.as_ref().and_then(Value::as_str) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
        current = node
            .parent
            .as_ref()
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
    }
    "none".to_string()
}

/// Nearest ancestor that reads as an epic (slug prefix or kind), self
/// excluded; `none` when the chain tops out first.
fn nearest_epic(id: &str, by_id: &BTreeMap<String, NodeRow>) -> String {
    let mut current = by_id
        .get(id)
        .and_then(|n| n.parent.as_ref().and_then(Value::as_str))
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
            .slug
            .as_ref()
            .and_then(Value::as_str)
            .map(|s| s.starts_with("epic-"))
            .unwrap_or(false)
            || node.kind.as_ref().and_then(Value::as_str) == Some("epic");
        if is_epic {
            return node
                .slug
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or(&nid)
                .to_string();
        }
        current = node
            .parent
            .as_ref()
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
) -> Result<Value, serde_json::Error> {
    let cutoff = now - chrono::Duration::days(since_days);
    let maps = node_maps(&inputs.graph_nodes);
    // One typed pass at the boundary (docs/rust-style.md R1). The raw row
    // rides beside its typed twin only for the plan_join passthroughs, which
    // read fields this module does not own.
    let typed: Vec<Option<NodeRow>> = inputs
        .graph_nodes
        .iter()
        .map(|v| serde_json::from_value::<NodeRow>(v.clone()).ok())
        .collect();
    let by_id: BTreeMap<String, NodeRow> = typed
        .iter()
        .filter_map(|n| n.as_ref())
        .filter_map(|n| {
            n.id.as_ref()
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), n.clone()))
        })
        .collect();
    let helps: Vec<HelpEvent> = help_events
        .iter()
        .filter_map(|e| serde_json::from_value::<HelpEvent>(e.clone()).ok())
        .collect();
    let mut rows: Vec<PlanRowData> = Vec::new();
    for (raw, node) in inputs.graph_nodes.iter().zip(&typed) {
        let Some(node) = node else {
            continue;
        };
        let Some(nid) = node.id.as_ref().and_then(Value::as_str) else {
            continue;
        };
        let bp = blueprint_rows(&node.sessions, cutoff, now);
        let Some(latest) = bp.last() else {
            continue;
        };
        rows.push(plan_row(
            raw,
            node,
            nid,
            latest,
            &bp,
            cutoff,
            now,
            &maps,
            &by_id,
            &helps,
            loop_events,
        ));
    }
    let report = aggregate(rows, since_days);
    serde_json::to_value(&report)
}

/// One node's report row. `latest` blueprint row wins for the how-it-ran
/// fields; earlier rows surface only through `re_blueprint`.
#[allow(clippy::too_many_arguments)]
fn plan_row(
    raw: &Value,
    node: &NodeRow,
    nid: &str,
    latest: &SessionRow,
    bp: &[&SessionRow],
    cutoff: Local,
    now: Local,
    maps: &super::views::NodeMaps<'_>,
    by_id: &BTreeMap<String, NodeRow>,
    helps: &[HelpEvent],
    loop_events: &[Value],
) -> PlanRowData {
    let ran = how_it_ran(latest);
    let doc = read_plan_doc(node.plan_path.as_ref());
    let readable = doc.is_some();
    let summary = read_summary(raw);
    let diff = read_diff(raw, node);
    let fidelity = fidelity_blocks(
        readable,
        diff.is_some(),
        doc.as_deref(),
        summary.as_deref(),
        diff.as_deref(),
    );
    let expected = expected_block(readable, doc.as_deref());
    let probes = probes_block(readable, doc.as_deref(), &node.sessions, loop_events);
    let (unknowns_open, routes_chosen) = match doc.as_deref() {
        Some(d) => (
            json!(section_after(d, "Unknowns").map_or(0, |s| count_lines(s, "- [ ]"))),
            json!(section_after(d, "Routes").map_or(0, |s| count_lines(s, "chosen:"))),
        ),
        None => (unmeasured("plan unreadable"), unmeasured("plan unreadable")),
    };
    let changed_after_close = plan_moved_since_close(latest, doc.as_deref());
    let (gap, exec_before) = timing_row(ran.bp_end, &node.sessions, cutoff, now);
    let came_out = came_out_block(node, nid, diff.as_deref(), by_id, maps);
    let helps_count = helps
        .iter()
        .filter(|e| {
            e.data.class.as_ref().and_then(Value::as_str) == Some("stale-plan")
                && e.node.as_ref().and_then(Value::as_str) == Some(nid)
        })
        .count() as i64;
    PlanRowData {
        node: nid.to_string(),
        slug: node
            .slug
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or(nid)
            .to_string(),
        kind: node
            .kind
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or("unrecorded")
            .to_string(),
        vision: nearest_vision(nid, by_id),
        epic: nearest_epic(nid, by_id),
        model: ran.model,
        harness: ran.harness,
        lane: ran.lane,
        session_batch_size: unmeasured("no writer records it"),
        duration_minutes: ran.duration,
        expected,
        came_out,
        full_plan: FullPlan {
            untouched: fidelity.untouched,
            probes,
            ac_coverage: fidelity.ac,
            unknowns_open,
        },
        weak_parts: WeakParts {
            re_blueprint: bp.len() as i64,
            plan_changed_after_close: changed_after_close,
            execute_before_blueprint_end: exec_before,
            stale_plan_helps: helps_count,
        },
        ahead_of_plan: AheadOfPlan {
            unplanned: fidelity.unplanned,
            data_model_surprise: fidelity.dm,
            routes_chosen,
        },
        timing: TimingRow { gap_hours: gap },
    }
}

/// Whether the plan file moved after the blueprint closed: its hash now
/// against the hash the close stamped.
fn plan_moved_since_close(latest: &SessionRow, doc: Option<&str>) -> Value {
    let close_hash = latest
        .extras
        .as_ref()
        .and_then(|e| e.plan_sha256.as_ref())
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    match (close_hash, doc) {
        (Some(hash), Some(d)) => json!(sha256_hex(d.as_bytes()) != hash),
        (Some(_), None) => unmeasured("plan unreadable"),
        (None, _) => unmeasured("no close hash"),
    }
}

/// What came out of the plan: PR count, touched surfaces, child nodes and
/// the shipped outcome.
fn came_out_block(
    node: &NodeRow,
    nid: &str,
    diff: Option<&[String]>,
    by_id: &BTreeMap<String, NodeRow>,
    maps: &super::views::NodeMaps<'_>,
) -> CameOut {
    let pr_truthy = truthy_pr(node.pr_number.as_ref()).is_some();
    let additional = node
        .additional_prs
        .as_ref()
        .and_then(Value::as_array)
        .map_or(0, |a| a.len() as i64);
    let surfaces = match diff {
        Some(files) => {
            let set: BTreeSet<String> = files
                .iter()
                .filter_map(|f| f.split('/').next().map(str::to_string))
                .collect();
            json!(set)
        }
        None => unmeasured("no diff"),
    };
    let child_nodes = by_id
        .values()
        .filter(|n| n.parent.as_ref().and_then(Value::as_str) == Some(nid))
        .count() as i64;
    let outcome = match parse_ts(node.completed_at.as_ref()) {
        Some(shipped) => json!(node_outcome(nid, Some(shipped), &maps.by_id, &maps.fixes)),
        None => json!("unshipped"),
    };
    CameOut {
        merged_prs: if pr_truthy {
            1 + additional
        } else {
            additional
        },
        surfaces,
        child_nodes,
        outcome,
    }
}

/// The how-it-ran quartet off the winning blueprint row.
fn how_it_ran(latest: &SessionRow) -> HowItRan {
    let bp_start = parse_ts(latest.started_at.as_ref());
    let bp_end = parse_ts(latest.ended_at.as_ref());
    let duration = match (bp_start, bp_end) {
        (Some(s), Some(e)) => json!(round2((e - s).num_seconds() as f64 / 60.0)),
        _ => unmeasured("blueprint window unstamped"),
    };
    let model = match latest.observed_model.as_ref() {
        Some(v) if !v.is_null() => v.clone(),
        _ => unmeasured("no observed_model"),
    };
    let harness = latest
        .harness
        .as_ref()
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or_else(|| unmeasured("no harness"));
    let lane = latest
        .extras
        .as_ref()
        .and_then(|e| e.lane.as_ref())
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or_else(|| unmeasured("lane unrecorded"));
    HowItRan {
        model,
        harness,
        lane,
        duration,
        bp_end,
    }
}

/// Reads `score_fidelity`'s output through `FidelityOut`; plan_join owns
/// the scoring, this report only counts what it returned.
fn fidelity_blocks(
    readable: bool,
    diff_present: bool,
    doc: Option<&str>,
    summary: Option<&str>,
    diff: Option<&[String]>,
) -> FidelityBlocks {
    let scope_reason = if !readable {
        "plan unreadable"
    } else if !diff_present {
        "no diff"
    } else {
        "no file table"
    };
    let fidelity: FidelityOut =
        serde_json::from_value(score_fidelity(doc, summary, diff)).unwrap_or_default();
    let (untouched, unplanned) = match fidelity.scope_drift {
        Some(s) => (
            json!(s.untouched.len() as i64),
            json!(s.unplanned.len() as i64),
        ),
        None => (unmeasured(scope_reason), unmeasured(scope_reason)),
    };
    let dm = fidelity
        .data_model_surprise
        .unwrap_or_else(|| unmeasured(scope_reason));
    let ac = match fidelity.ac_coverage {
        Some(v) => v,
        None => {
            if !readable {
                unmeasured("plan unreadable")
            } else if summary.is_none() {
                unmeasured("no summary")
            } else {
                unmeasured("no acceptance ids")
            }
        }
    };
    FidelityBlocks {
        untouched,
        unplanned,
        dm,
        ac,
    }
}

/// The expected-from-the-plan block, straight off the document sections.
fn expected_block(readable: bool, doc: Option<&str>) -> Expected {
    if !readable {
        let u = unmeasured("plan unreadable");
        Expected {
            acceptance: u.clone(),
            done_probes: u.clone(),
            close_probes: u.clone(),
            files_to_modify: u,
        }
    } else {
        let text = doc.unwrap_or_default();
        let files = match parse_ownership_files(text) {
            Some(f) => json!(f.len() as i64),
            None => unmeasured("no file table"),
        };
        Expected {
            acceptance: json!(parse_ac_ids(text).len() as i64),
            done_probes: json!(declared_list(Some(text), "done_probes").len() as i64),
            close_probes: json!(declared_list(Some(text), "close_probes").len() as i64),
            files_to_modify: files,
        }
    }
}

/// The probe tally: declared from the plan, passed folded over every
/// session of the node. loop_check stamps the manifest's target session id,
/// and a spawned blueprint ships through a later session than its own row,
/// so the evidence folds across sessions; last fire wins.
fn probes_block(
    readable: bool,
    doc: Option<&str>,
    sessions: &[SessionRow],
    loop_events: &[Value],
) -> Value {
    if !readable {
        let u = unmeasured("plan unreadable");
        return json!({"declared": u, "passed": u});
    }
    let declared = declared_list(doc, "done_probes");
    let mut folded = Map::new();
    for s in sessions {
        if let Value::Object(found) =
            probe_evidence(loop_events, s.session_id.as_ref().and_then(Value::as_str))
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
}

/// The gap hours and the executed-before-blueprint-ended flag; both need
/// the end stamp and the in-window execute rows.
fn timing_row(
    bp_end: Option<Local>,
    sessions: &[SessionRow],
    cutoff: Local,
    now: Local,
) -> (Value, Value) {
    let executes: Vec<&SessionRow> = sessions
        .iter()
        .filter(|s| s.phase.as_ref().and_then(Value::as_str) == Some("execute"))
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
            .any(|s| parse_ts(s.started_at.as_ref()).is_some_and(|t| t < end))),
        (None, false) => unmeasured("no blueprint end"),
    };
    (gap, exec_before)
}

/// `gap_hours` with the end stamp already resolved, so the caller can say
/// which leg was missing.
fn gap_hours_opt(bp_end: Option<Local>, executes: &[&SessionRow]) -> Option<f64> {
    let end = bp_end?;
    gap_hours(end, executes)
}

/// The coverage block with its denominators. The n<5 rule: a rate only
/// rides a denominator that can carry one.
fn coverage_block(rows: &[PlanRowData]) -> Value {
    let planned = rows.len() as i64;
    let joined = rows
        .iter()
        .filter(|r| !is_unmeasured(&r.expected.acceptance))
        .count() as i64;
    let with_lane = rows.iter().filter(|r| r.lane.as_str().is_some()).count() as i64;
    let no_close_hash = rows
        .iter()
        .filter(|r| is_unmeasured(&r.weak_parts.plan_changed_after_close))
        .count() as i64;
    let mut coverage = Map::new();
    coverage.insert("planned".into(), json!(planned));
    coverage.insert("joined".into(), json!(joined));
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
    Value::Object(coverage)
}

/// The by-model and by-harness tallies plus the blueprint-length median.
fn creation_maps(rows: &[PlanRowData]) -> (BTreeMap<String, i64>, BTreeMap<String, i64>, Value) {
    let mut by_model: BTreeMap<String, i64> = BTreeMap::new();
    let mut by_harness: BTreeMap<String, i64> = BTreeMap::new();
    let mut durations: Vec<f64> = Vec::new();
    for r in rows {
        let key = match &r.model {
            Value::String(s) => s.clone(),
            v if !is_unmeasured(v) => v.to_string(),
            _ => "unrecorded".to_string(),
        };
        *by_model.entry(key).or_insert(0) += 1;
        let hkey = match &r.harness {
            Value::String(s) => s.clone(),
            _ => "unrecorded".to_string(),
        };
        *by_harness.entry(hkey).or_insert(0) += 1;
        if let Some(d) = r.duration_minutes.as_f64() {
            durations.push(d);
        }
    }
    let stats = match median_of(&durations) {
        Some(m) => json!({"n": durations.len() as i64, "median": round2(m)}),
        None => unmeasured("no blueprint window stamped"),
    };
    (by_model, by_harness, stats)
}

/// The middle value of an even or odd sample; `None` only for an empty
/// slice.
fn median_of(samples: &[f64]) -> Option<f64> {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    match sorted.len() % 2 {
        1 => sorted.get(mid).copied(),
        _ => {
            let lo = mid.checked_sub(1).and_then(|i| sorted.get(i));
            match (lo, sorted.get(mid)) {
                (Some(a), Some(b)) => Some((a + b) / 2.0),
                _ => None,
            }
        }
    }
}

/// The gap-bucket table: per-bucket tallies in BUCKETS order plus the
/// per-kind grid.
fn timing_block(rows: &[PlanRowData]) -> Value {
    let mut tallies = vec![(0i64, 0i64, 0i64, 0i64); BUCKETS.len()];
    let mut by_kind: BTreeMap<String, [i64; 4]> = BTreeMap::new();
    for r in rows {
        let b = bucket_of(&r.timing.gap_hours);
        let slot = BUCKETS.iter().position(|name| *name == b).unwrap_or(3);
        if let Some(e) = tallies.get_mut(slot) {
            e.0 += 1;
            match r.came_out.outcome.as_str().unwrap_or("") {
                "merged_clean" => e.1 += 1,
                "reverted" => e.2 += 1,
                "bounced" => e.3 += 1,
                _ => {}
            }
        }
        if let Some(c) = by_kind.entry(r.kind.clone()).or_default().get_mut(slot) {
            *c += 1;
        }
    }
    let mut buckets = Map::new();
    for (name, &(n, mc, rv, bo)) in BUCKETS.iter().zip(tallies.iter()) {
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
        for (name, c) in BUCKETS.iter().zip(counts.iter()) {
            m.insert((*name).to_string(), json!(*c));
        }
        by_kind_json.insert(kind.clone(), Value::Object(m));
    }
    json!({"buckets": Value::Object(buckets), "by_kind": Value::Object(by_kind_json)})
}

/// The coverage block, the four aggregate answers, and the rows.
fn aggregate(rows: Vec<PlanRowData>, since_days: i64) -> PlanReport {
    let planned = rows.len() as i64;
    let (by_model, by_harness, duration_stats) = creation_maps(&rows);
    let with_vision = rows.iter().filter(|r| r.vision != "none").count() as i64;
    let under_epic = rows.iter().filter(|r| r.epic != "none").count() as i64;
    let outcome_named = |name: &str| {
        rows.iter()
            .filter(|r| r.came_out.outcome.as_str() == Some(name))
            .count() as i64
    };
    let never_executed = rows
        .iter()
        .filter(|r| r.timing.gap_hours.as_f64().is_none())
        .count() as i64;
    let re_blueprinted = rows
        .iter()
        .filter(|r| r.weak_parts.re_blueprint > 1)
        .count() as i64;
    let changed_after_close = rows
        .iter()
        .filter(|r| r.weak_parts.plan_changed_after_close == json!(true))
        .count() as i64;
    let exec_before = rows
        .iter()
        .filter(|r| r.weak_parts.execute_before_blueprint_end == json!(true))
        .count() as i64;
    let helps_total: i64 = rows.iter().map(|r| r.weak_parts.stale_plan_helps).sum();
    let questions = json!({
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
            "merged_prs": rows.iter().map(|r| r.came_out.merged_prs).sum::<i64>(),
        },
        "implementation": {
            "plans": planned,
            "re_blueprinted": re_blueprinted,
            "changed_after_close": changed_after_close,
            "execute_before_blueprint_end": exec_before,
            "stale_plan_helps": helps_total,
        },
        "timing": timing_block(&rows),
    });
    PlanReport {
        state: "ok",
        since_days,
        coverage: coverage_block(&rows),
        questions,
        plans: rows,
    }
}
