//! The merge-hold writer behind the `authorized-merge` command's `op` field.
//!
//! A team or worker pipes `{"op": "hold-set"|"hold-release", ...}` straight
//! into `fno-agent authorized-merge` (taught in the lead and blueprint
//! skills). The block it writes is the same
//! `dispatch_hold` frontmatter every merge path already reads; the write is
//! proven by the same reader ready selection uses, and a failed readback
//! restores the original bytes. A release of a hold the user set, or of one
//! naming a question, must cite a live superuser-lane ruling at the held
//! node or at the question it names. Rides an existing command rather than a
//! new top-level root, and keeps the writer out of the Python tree the file
//! budget caps.

use crate::authorized_merge::ProbeOutcome;
use crate::backlog::row_facts::RowFacts;
use crate::backlog_ready::{
    dispatch_hold, dispatch_hold_verdict, read_frontmatter, resolve_plan_probe, HoldState,
};
use crate::decision_index;
use crate::graph_get::{default_graph_path, find_entry};
use crate::graph_store;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The one lift door a hold refusal teaches. One string, three refusal
/// sites: when the payload shape changes, every refusal changes with it.
pub fn release_hint(node_id: &str) -> String {
    format!("fno do pr hold-release {node_id} --evidence <decision-id>")
}

/// Run one hold op from an `authorized-merge` payload. Always answers with a
/// JSON receipt (`outcome`, `exit_code` inside); the command's exit status
/// answers only whether the op RAN.
pub fn run(op: &str, payload: &Value) -> String {
    let node = payload.get("node").and_then(Value::as_str).unwrap_or("");
    if node.is_empty() {
        return receipt("refused", 2, "payload needs a node id or slug").to_string();
    }
    // The verdict answers from payload rows when they ride the ask (the
    // tests' in-memory graphs): no graph read at all on that path.
    if op.strip_prefix("hold-").unwrap_or(op) == "verdict" {
        if let Some(rows) = payload.get("entries").and_then(Value::as_array) {
            return verdict_receipt_rows(node, rows);
        }
    }
    let graph = payload
        .get("graph")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(default_graph_path);
    let entries = match crate::graph_store::read_rows_where(
        &graph,
        &crate::backlog::RowQuery {
            fields: Some(
                crate::graph_store::SLIM_FIELDS
                    .iter()
                    .copied()
                    .chain([
                        "contained_in",
                        "dispatch_hold",
                        "superseded_by",
                        "deferred_at",
                    ])
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    ) {
        Ok(e) => e,
        Err(e) => {
            return receipt("refused", 5, format!("graph read failed: {e}")).to_string();
        }
    };
    let entry = match find_entry(&entries, node) {
        Some(e) => e.clone(),
        None => {
            return receipt("refused", 2, format!("no node resolves to '{node}'")).to_string();
        }
    };
    let by_id: BTreeMap<String, Value> = entries
        .iter()
        .filter_map(|e| RowFacts::id_of(e).map(|id| (id.to_string(), e.clone())))
        .collect();
    let node_id = entry
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(node)
        .to_string();
    match op.strip_prefix("hold-").unwrap_or(op) {
        "set" => {
            let out = set_hold(&entry, &node_id, payload, &graph);
            with_merge_visibility_on_receipt(out, &node_id, &graph)
        }
        "release" => {
            let decisions = crate::decision_index::default_state_path("decisions.jsonl");
            release_hold(&entry, &node_id, payload, &entries, &graph, &decisions)
        }
        // The one hold verdict the merge and dispatch gates ask for: the
        // reader walks the bounded ancestry and answers with the first
        // hold, fields flattened for the receipt.
        "verdict" => {
            let Some(v) = crate::backlog_ready::hold_verdict_receipt(&entry, &by_id) else {
                return receipt("absent", 0, "").to_string();
            };
            verdict_receipt(&v)
        }
        other => receipt("refused", 2, format!("unknown hold op: {other}")).to_string(),
    }
}

/// The verdict receipt body shared by the disk and payload-row paths.
fn verdict_receipt(v: &crate::backlog_ready::HoldVerdictReceipt) -> String {
    let mut out = receipt(if v.held { "held" } else { "invalid" }, 0, "");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("exempt".into(), Value::String(v.exempt.clone()));
        obj.insert("owner".into(), Value::String(v.owner.clone()));
        obj.insert("guard_reason".into(), Value::String(v.guard_reason.clone()));
        obj.insert("reason".into(), Value::String(v.reason.clone()));
        obj.insert("release_when".into(), Value::String(v.release_when.clone()));
        obj.insert("review_on".into(), Value::String(v.review_on.clone()));
        obj.insert("set_by".into(), Value::String(v.set_by.clone()));
        obj.insert("detail".into(), Value::String(v.detail.clone()));
    }
    out.to_string()
}

/// The verdict answered from the ask's own rows: the tests' in-memory
/// graphs, no graph read at all.
fn verdict_receipt_rows(node: &str, rows: &[Value]) -> String {
    let by_id: BTreeMap<String, Value> = rows
        .iter()
        .filter_map(|e| RowFacts::id_of(e).map(|id| (id.to_string(), e.clone())))
        .collect();
    let entry = by_id.get(node).cloned().unwrap_or(Value::Null);
    match crate::backlog_ready::hold_verdict_receipt(&entry, &by_id) {
        Some(v) => verdict_receipt(&v),
        None => receipt("absent", 0, "").to_string(),
    }
}

/// One hold receipt: `outcome` + `exit_code` (0 done, 2 bad input, 3 state
/// refusal, 1 write/readback failure, 5 graph read failed) + `detail` on a
/// refusal.
fn receipt(outcome: &str, code: i32, detail: impl Into<String>) -> Value {
    json!({"outcome": outcome, "exit_code": code, "detail": detail.into()})
}

/// How long a hold op waits for another hold op on the same plan.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Exclusive flock serializing concurrent hold ops on one plan: the
/// read-modify-write is not atomic as a whole, and a team setting while a
/// worker releases would silently drop one ruling.
struct PlanLock {
    /// Held for the lock's lifetime; the flock dies with this handle.
    _file: File,
}

impl PlanLock {
    fn acquire(plan: &Path) -> Result<PlanLock, Value> {
        let lock_path = PathBuf::from(format!("{}.lock", plan.display()));
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| receipt("error", 2, format!("hold lock open failed: {e}")))?;
        let deadline = std::time::Instant::now() + LOCK_TIMEOUT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(PlanLock { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(receipt(
                            "error",
                            2,
                            format!("hold lock timeout after 10s at {}", lock_path.display()),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(receipt("error", 2, format!("hold lock failed: {e}"))),
            }
        }
    }
}

fn resolve_plan(entry: &Value, node_id: &str) -> Result<std::path::PathBuf, Value> {
    match resolve_plan_probe(entry) {
        Some(probe) if probe.exists() => Ok(probe),
        probe => Err(receipt(
            "refused",
            2,
            format!(
                "node {node_id} has no usable plan file{}; a merge hold lives in plan frontmatter, so the node needs a blueprint first",
                probe
                    .map(|p| format!(" ({})", p.display()))
                    .unwrap_or_default()
            ),
        )),
    }
}

/// Atomic write: temp file in the plan's own directory, then rename.
fn atomic_write(probe: &Path, text: &str) -> Result<(), String> {
    let dir = probe.parent().unwrap_or_else(|| Path::new("."));
    let name = probe
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "plan".to_string());
    let tmp = dir.join(format!(".{name}.hold.tmp"));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, probe)
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e
        })
        .map_err(|e| e.to_string())
}

/// Write, then prove with the reader the merge gate uses; a miss restores.
fn write_proven(
    probe: &Path,
    entry: &Value,
    new_text: &str,
    original: &str,
    want: HoldState,
) -> Option<Value> {
    if let Err(e) = atomic_write(probe, new_text) {
        return Some(receipt("error", 2, format!("plan write failed: {e}")));
    }
    let state = dispatch_hold(entry);
    if std::mem::discriminant(&state) == std::mem::discriminant(&want) {
        return None;
    }
    let restored = atomic_write(probe, original).is_ok();
    let word = |s: &HoldState| match s {
        HoldState::Absent => "ABSENT",
        HoldState::Held => "HELD",
        HoldState::Invalid => "INVALID",
    };
    Some(receipt(
        "error",
        1,
        format!(
            "readback answered {} where {} was required; {}",
            word(&state),
            word(&want),
            if restored {
                "original bytes restored"
            } else {
                "RESTORE FAILED - inspect the plan by hand"
            }
        ),
    ))
}

fn insert_before_closing_fence(text: &str, block: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.first().copied() != Some("---") {
        return None;
    }
    let close = (1..lines.len()).find(|&i| lines[i] == "---")?;
    let mut out = String::with_capacity(text.len() + block.len());
    for line in &lines[..close] {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(block.trim_end_matches('\n'));
    out.push('\n');
    out.push_str(&lines[close..].join("\n"));
    Some(out)
}

/// Remove the `dispatch_hold:` line and its indented/blank run.
fn remove_hold_block(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.first().copied() != Some("---") {
        return None;
    }
    let close = (1..lines.len()).find(|&i| lines[i] == "---")?;
    let start = (1..close).find(|&i| lines[i].starts_with("dispatch_hold:"))?;
    let mut end = start + 1;
    while end < close && (lines[end].is_empty() || lines[end].starts_with([' ', '\t'])) {
        end += 1;
    }
    let mut out = String::with_capacity(text.len());
    for (i, line) in lines.iter().enumerate() {
        if i < start || i >= end {
            out.push_str(line);
            if i + 1 < lines.len() {
                out.push('\n');
            }
        }
    }
    Some(out)
}

fn existing_hold(probe: &Path) -> (String, String) {
    let (r, w, _) = existing_hold_fields(probe);
    (r, w)
}

/// The plan hold's string fields by name ("" when a field is missing). The
/// release guard reads `set_by` and the free text its ruling must govern.
fn existing_hold_fields(probe: &Path) -> (String, String, String) {
    let Some(fm) = read_frontmatter(probe) else {
        return (String::new(), String::new(), String::new());
    };
    let Some(block) = fm.get("dispatch_hold").and_then(Value::as_object) else {
        return (String::new(), String::new(), String::new());
    };
    let field = |k: &str| {
        block
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (field("reason"), field("release_when"), field("set_by"))
}

fn pr_number(entry: &Value) -> Option<u64> {
    match entry.get("pr_number") {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// Best-effort `gh pr merge --disable-auto`: a queue armed before the hold
/// would otherwise merge server-side with no re-check. Deliberately NOT
/// budget-admitted: the disarm is the emergency stop, and refusing it under
/// a fleet hold leaves GitHub's own queue free to merge the held PR
/// server-side, the exact outcome the hold exists to prevent.
fn disarm_command(cwd: &Path, pr: u64, repo: &str) -> std::process::Command {
    let mut command = std::process::Command::new("gh");
    command
        .args([
            "pr",
            "merge",
            &pr.to_string(),
            "--repo",
            repo,
            "--disable-auto",
        ])
        .current_dir(cwd);
    command
}

pub(crate) fn disarm_automerge(cwd: &Path, pr: u64, repo: &str) -> String {
    if crate::finalize::repo_identity_from_remote_url(repo).is_none() {
        return "not issued: repository is unreadable".into();
    }
    issue_disarm(disarm_command(cwd, pr, repo))
}

fn issue_disarm(command: std::process::Command) -> String {
    // A unit test's fixture PR number is a real PR in the repo the test runs in.
    if cfg!(test) {
        return "skipped: unit test".into();
    }
    let Some(cwd) = command.get_current_dir() else {
        return "not issued: checkout is unreadable".into();
    };
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_str().expect("disarm arguments are UTF-8"))
        .collect();
    match crate::loopcheck::bounded_read_unadmitted(
        command.get_program(),
        &args,
        cwd,
        "auto-merge disarm",
        Duration::from_secs(15),
    ) {
        Ok(output) if output.status.success() => "issued".into(),
        Ok(output) => format!("failed: gh exited {}", output.status.code().unwrap_or(-1)),
        Err(error) => format!(
            "failed: {}",
            crate::loopcheck::bounded_read_diagnostic("auto-merge disarm", &error)
        ),
    }
}

fn node_disarm_command(entry: &Value, pr: u64) -> Result<std::process::Command, String> {
    let cwd = entry
        .get("cwd")
        .and_then(Value::as_str)
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or("not issued: checkout is unreadable")?;
    let explicit = match entry.get("pr_url") {
        None | Some(Value::Null) => None,
        Some(Value::String(url)) if url.trim().is_empty() => None,
        Some(Value::String(url)) => {
            let identity = crate::merge_grant::pr_identity_from_url(url)
                .ok_or("not issued: PR URL is malformed")?;
            if u64::try_from(identity.number).ok() != Some(pr) {
                return Err("not issued: PR URL conflicts with number".into());
            }
            Some(
                identity
                    .qualified
                    .ok_or("not issued: PR URL host is unresolved")?,
            )
        }
        _ => return Err("not issued: PR URL is malformed".into()),
    };
    // An explicit PR binding can deliberately name a different repository.
    let repo = explicit
        .or_else(|| crate::finalize::repo_identity_from_git_remote(cwd))
        .ok_or("not issued: repository is unreadable")?;
    Ok(disarm_command(cwd, pr, &repo))
}

fn disarm_node(entry: &Value, pr: u64) -> String {
    match node_disarm_command(entry, pr) {
        Ok(command) => issue_disarm(command),
        Err(error) => error,
    }
}

/// A hold on CI that has not run yet waits on nothing a hold can release:
/// queued runs are the fleet's queue, not a fault (D3173,
/// docs/architecture/pr-status-verdict.md). The refusal fires only on a
/// readable listing whose every run is still queued; a node with no PR, an
/// unreadable listing, or no runs at all never refuses. `ci_runs` and
/// `ci_head` in the payload stand in for the live read.
fn queued_ci_refusal(entry: &Value, payload: &Value) -> Option<Value> {
    let pr = pr_number(entry)?;
    let (head, runs) = match payload.pointer("/ci_runs") {
        Some(runs) => (
            payload_str(payload, "ci_head").unwrap_or("").to_string(),
            runs.clone(),
        ),
        None if cfg!(test) => return None,
        None => {
            let cwd = entry["cwd"]
                .as_str()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())?;
            let (head, runs) = crate::ci_front::pr_head_runs(&cwd, pr)?;
            (head, Value::Array(runs))
        }
    };
    if runs.as_array().is_none_or(|r| r.is_empty()) {
        return None;
    }
    let reason = crate::pr_status_facts::ci_unmeasured_reason(&runs, &head)?;
    Some(receipt(
        "refused",
        3,
        format!(
            "PR {pr} {reason}: queued CI is the fleet queue, not a fault (D3173, docs/architecture/pr-status-verdict.md); wait with `fno do pr wait {pr} --until settled` instead of a hold"
        ),
    ))
}

/// Whether the merge read of each PR the node binds would see its hold. A
/// ref with a full url is read as the weakest PR a node can have: its number
/// and url only, no branch and no closure line, so a hold seen here is seen by
/// every richer read, and `false` can over-warn but never under-warn. The url
/// backref ignores the root, so the node's cwd matters only for rows the
/// probe scopes by checkout. A node with no absolute cwd answers `None` with
/// a warning, never a read rooted at a guess. A ref with no url is never
/// `true`: the merge runs in the PR's own repo, which hold-set cannot see, so
/// it answers `None` and names `pr_url`. An `additional_prs` entry given as a bare number or a url
/// string reads `false`, because the binding index skips that shape. A node
/// with no PR ref answers `None`: its target branch will name it.
fn merge_visibility(entry: &Value, rows: &[Value]) -> Option<(Option<bool>, Option<String>)> {
    let refs = crate::merge_gates::pr_refs_of(entry);
    if refs.is_empty() {
        return None;
    }
    let Some(root) = entry
        .pointer("/cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return Some((
            None,
            Some("merge visibility unknown: the node has no absolute cwd to root the read".into()),
        ));
    };
    let mut visible = Some(true);
    let mut warning: Option<String> = None;
    for pr in refs {
        let url = pr.url.clone().unwrap_or_default();
        if url.is_empty() {
            if visible == Some(true) {
                visible = None;
            }
            warning.get_or_insert_with(|| {
                format!(
                    "PR {} has no pr_url, so the merge read cannot be shown to see this hold; set pr_url",
                    pr.number
                )
            });
            continue;
        }
        let facts = crate::authorized_merge::PrFacts {
            number: pr.number,
            head_ref: String::new(),
            url,
            body: Some(String::new()),
            ..Default::default()
        };
        match crate::gate_probes::dispatch_hold_rows_read(&root, &facts, rows) {
            ProbeOutcome::Refused(_) => {}
            ProbeOutcome::Clear => {
                visible = Some(false);
                warning.get_or_insert_with(|| {
                    format!(
                        "merge read of PR {} would not see this hold; set pr_url or put a Fixes line in the PR body",
                        pr.number
                    )
                });
            }
            ProbeOutcome::Inconclusive(text) => {
                if visible == Some(true) {
                    visible = None;
                }
                warning.get_or_insert(text);
            }
        }
    }
    Some((visible, warning))
}

/// The refusal of a hold-set on a node that already holds, with the
/// structured `already_held` field the visibility wrapper reads.
fn already_held_refusal(detail: String) -> String {
    let mut refusal = receipt("refused", 3, detail);
    if let Some(obj) = refusal.as_object_mut() {
        obj.insert("already_held".into(), Value::Bool(true));
    }
    refusal.to_string()
}

/// Adds `merge_visible` (and a `warning` when the hold may go unseen) to a
/// `held` or already-held hold-set receipt, the warning also on stderr. The
/// rows are read after the write, so the node's own hold is in them. A read
/// that fails after the write answers `merge_visible` null with the cause.
/// Changes no exit code, and any other receipt passes through unchanged.
fn with_merge_visibility_on_receipt(out: String, node_id: &str, graph: &Path) -> String {
    let Ok(mut receipt) = serde_json::from_str::<Value>(&out) else {
        return out;
    };
    let held = receipt.pointer("/outcome").and_then(Value::as_str) == Some("held")
        || receipt.pointer("/already_held") == Some(&Value::Bool(true));
    if !held {
        return out;
    }
    let answer = match graph_store::read_rows(graph) {
        Err(e) => Some((
            None,
            Some(format!(
                "merge visibility unknown: the graph read after the write failed: {e}"
            )),
        )),
        Ok(rows) => match find_entry(&rows, node_id) {
            None => Some((
                None,
                Some(format!(
                    "merge visibility unknown: node {node_id} is missing from the graph after the write"
                )),
            )),
            Some(entry) => merge_visibility(entry, &rows),
        },
    };
    let Some((visible, warning)) = answer else {
        return out;
    };
    if let Some(obj) = receipt.as_object_mut() {
        obj.insert(
            "merge_visible".into(),
            visible.map(Value::Bool).unwrap_or(Value::Null),
        );
        if let Some(text) = warning {
            eprintln!("hold-set: {text}");
            obj.insert("warning".into(), Value::String(text));
        }
    }
    receipt.to_string()
}

fn set_hold(entry: &Value, node_id: &str, payload: &Value, graph: &Path) -> String {
    let reason = payload_str(payload, "reason").unwrap_or("");
    let release_when = payload_str(payload, "release_when").unwrap_or("");
    let set_by = payload_str(payload, "set_by").unwrap_or("");
    for (name, value) in [
        ("reason", reason),
        ("release-when", release_when),
        ("set-by", set_by),
    ] {
        if value.trim().is_empty() {
            return receipt("refused", 2, format!("set needs a non-blank --{name}")).to_string();
        }
    }
    let review_on = match payload_str(payload, "review_on") {
        Some(s) => s.to_string(),
        None => (chrono::Utc::now().date_naive() + chrono::Duration::days(7))
            .format("%Y-%m-%d")
            .to_string(),
    };
    if chrono::NaiveDate::parse_from_str(review_on.trim(), "%Y-%m-%d").is_err() {
        return receipt(
            "refused",
            2,
            format!("--review-on must parse as YYYY-MM-DD, got: {review_on}"),
        )
        .to_string();
    }
    let exempt = match payload_exempt(payload) {
        Ok(ids) => ids,
        Err(err) => return err.to_string(),
    };
    if exempt.iter().any(|x| x.eq_ignore_ascii_case(node_id)) {
        return receipt(
            "refused",
            2,
            "exempt frees a child of the hold, never the held node itself",
        )
        .to_string();
    }
    if let Some(refusal) = queued_ci_refusal(entry, payload) {
        return refusal.to_string();
    }
    let probe = match resolve_plan(entry, node_id) {
        Ok(p) => p,
        // A hold no longer needs a plan file. The node row carries
        // the same block, written through the store's locked mutation.
        Err(_) => {
            return set_node_hold(
                entry,
                node_id,
                graph,
                &reason,
                &release_when,
                &set_by,
                &review_on,
                &exempt,
            )
        }
    };
    let _lock = match PlanLock::acquire(&probe) {
        Ok(l) => l,
        Err(err) => return err.to_string(),
    };
    if !matches!(dispatch_hold(entry), HoldState::Absent) {
        let (r, w) = existing_hold(&probe);
        return already_held_refusal(format!(
            "node {node_id} is already held: reason={r} release_when={w}; lift it with `{}`",
            release_hint(node_id)
        ));
    }
    let mut hold = Map::new();
    hold.insert("reason".into(), Value::String(reason.to_string()));
    hold.insert(
        "release_when".into(),
        Value::String(release_when.to_string()),
    );
    hold.insert("review_on".into(), Value::String(review_on.clone()));
    hold.insert("set_by".into(), Value::String(set_by.to_string()));
    if !exempt.is_empty() {
        hold.insert("exempt".into(), Value::from(exempt.clone()));
    }
    let mut top = Map::new();
    top.insert("dispatch_hold".into(), Value::Object(hold.clone()));
    let block = match serde_yaml_ng::to_string(&Value::Object(top)) {
        Ok(b) => b,
        Err(e) => {
            return receipt("error", 2, format!("block serialization failed: {e}")).to_string()
        }
    };
    let original = match std::fs::read_to_string(&probe) {
        Ok(t) => t,
        Err(e) => return receipt("error", 2, format!("plan read failed: {e}")).to_string(),
    };
    let Some(new_text) = insert_before_closing_fence(&original, &block) else {
        return receipt(
            "error",
            1,
            format!(
                "plan {} has no closing --- fence; refusing to edit",
                probe.display()
            ),
        )
        .to_string();
    };
    if let Some(err) = write_proven(&probe, entry, &new_text, original.as_str(), HoldState::Held) {
        return err.to_string();
    }
    let pr = pr_number(entry);
    let disarm = pr
        .map(|pr| disarm_node(entry, pr))
        .unwrap_or_else(|| "skipped".to_string());
    let mut out = receipt("held", 0, "");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("node".into(), Value::String(node_id.to_string()));
        obj.insert("action".into(), Value::String("set".to_string()));
        obj.insert("plan".into(), Value::String(probe.display().to_string()));
        obj.insert("hold".into(), Value::Object(hold));
        obj.insert("pr".into(), pr.map(Value::from).unwrap_or(Value::Null));
        obj.insert("disarm".into(), Value::String(disarm.clone()));
    }
    out.to_string()
}

/// The plan-less hold home: the node row's own `dispatch_hold`
/// field, written through the store's locked read-modify-write and proven by
/// the same reader the merge gate uses. Restores (clears the field) when the
/// readback disagrees, the way `write_proven` restores the plan bytes.
fn set_node_hold(
    entry: &Value,
    node_id: &str,
    graph: &Path,
    reason: &str,
    release_when: &str,
    set_by: &str,
    review_on: &str,
    exempt: &[String],
) -> String {
    if exempt.iter().any(|x| x.eq_ignore_ascii_case(node_id)) {
        return receipt(
            "refused",
            2,
            "exempt frees a child of the hold, never the held node itself",
        )
        .to_string();
    }
    if !matches!(dispatch_hold(entry), HoldState::Absent) {
        let obj = entry.get("dispatch_hold").and_then(Value::as_object);
        let say = |k: &str| {
            obj.and_then(|o| o.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
        };
        return already_held_refusal(format!(
            "node {node_id} is already held: reason={} release_when={}; \
             lift it with `{}`",
            say("reason"),
            say("release_when"),
            release_hint(node_id)
        ));
    }
    let mut hold = Map::new();
    hold.insert("reason".into(), Value::String(reason.to_string()));
    hold.insert(
        "release_when".into(),
        Value::String(release_when.to_string()),
    );
    hold.insert("review_on".into(), Value::String(review_on.to_string()));
    hold.insert("set_by".into(), Value::String(set_by.to_string()));
    if !exempt.is_empty() {
        hold.insert("exempt".into(), Value::from(exempt.to_vec()));
    }
    let rows = match mutate_node_hold(graph, node_id, Some(Value::Object(hold.clone()))) {
        Ok(rows) => rows,
        Err(err) => return err.to_string(),
    };
    let fresh = find_entry(&rows, node_id)
        .cloned()
        .unwrap_or_else(|| entry.clone());
    if !matches!(dispatch_hold(&fresh), HoldState::Held) {
        let _ = mutate_node_hold(graph, node_id, None);
        return receipt(
            "error",
            1,
            format!("node {node_id} hold readback missed Held; the field was cleared"),
        )
        .to_string();
    }
    let pr = pr_number(entry);
    let disarm = pr
        .map(|pr| disarm_node(entry, pr))
        .unwrap_or_else(|| "skipped".to_string());
    let mut out = receipt("held", 0, "");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("node".into(), Value::String(node_id.to_string()));
        obj.insert("action".into(), Value::String("set".to_string()));
        obj.insert("plan".into(), Value::Null);
        obj.insert("hold".into(), Value::Object(hold));
        obj.insert("pr".into(), pr.map(Value::from).unwrap_or(Value::Null));
        obj.insert("disarm".into(), Value::String(disarm.clone()));
    }
    out.to_string()
}

/// Locked read-modify-write of the node row's `dispatch_hold` field
/// (`Some` sets it, `None` clears it), with the patch door's contention
/// retry. Returns the committed rows for the readback.
fn mutate_node_hold(graph: &Path, node_id: &str, hold: Option<Value>) -> Result<Vec<Value>, Value> {
    const ATTEMPTS: usize = 3;
    for attempt in 0..ATTEMPTS {
        let version = graph_store::base_version(graph)
            .map_err(|e| receipt("error", 5, format!("graph read failed: {e}")))?;
        let mut rows = graph_store::read_rows(graph)
            .map_err(|e| receipt("error", 5, format!("graph read failed: {e}")))?;
        let idx = rows
            .iter()
            .position(|e| RowFacts::id_of(e) == Some(node_id))
            .ok_or_else(|| receipt("refused", 2, format!("no node resolves to '{node_id}'")))?;
        {
            let obj = rows[idx].as_object_mut().unwrap();
            match &hold {
                Some(h) => {
                    obj.insert("dispatch_hold".to_string(), h.clone());
                }
                None => {
                    obj.shift_remove("dispatch_hold");
                }
            }
        }
        let rungs: BTreeMap<String, String> = rows
            .iter()
            .filter_map(|e| {
                RowFacts::id_of(e).map(|id| {
                    (
                        id.to_string(),
                        crate::backlog_ready::plan_rung(e).to_string(),
                    )
                })
            })
            .collect();
        match graph_store::locked_mutate(
            graph,
            graph_store::MutateInput {
                entries: rows,
                canonical_path: None,
                base_version: version,
                plan_rungs: Some(rungs),
            },
            graph_store::DEFAULT_LOCK_TIMEOUT,
        ) {
            Ok(outcome) => return Ok(outcome.entries),
            Err(graph_store::StoreError::Conflict | graph_store::StoreError::LockTimeout(..))
                if attempt + 1 < ATTEMPTS =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(graph_store::StoreError::Conflict) => {
                return Err(receipt(
                    "error",
                    1,
                    format!("graph changed under the hold write after {ATTEMPTS} attempts"),
                ));
            }
            Err(graph_store::StoreError::LockTimeout(..)) => {
                return Err(receipt(
                    "error",
                    1,
                    format!("the graph lock stayed busy across {ATTEMPTS} attempts"),
                ));
            }
            Err(e) => return Err(receipt("error", 5, format!("graph write failed: {e}"))),
        }
    }
    unreachable!("every loop arm returns")
}

fn payload_str<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// The optional per-child exemption list a set payload may carry: absent or
/// null is none, an array of non-blank node ids is the list (deduped, in
/// order), anything else refuses the op.
fn payload_exempt(payload: &Value) -> Result<Vec<String>, Value> {
    match payload.get("exempt") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut ids: Vec<String> = Vec::new();
            for item in items {
                match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(id) => {
                        let id = id.to_string();
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    None => return Err(receipt("refused", 2, "exempt must be a list of node ids")),
                }
            }
            Ok(ids)
        }
        Some(_) => Err(receipt("refused", 2, "exempt must be a list of node ids")),
    }
}

fn release_hold(
    entry: &Value,
    node_id: &str,
    payload: &Value,
    entries: &[Value],
    graph: &Path,
    decisions_jsonl: &Path,
) -> String {
    let evidence = payload_str(payload, "evidence").unwrap_or("");
    if evidence.trim().is_empty() {
        return receipt("refused", 2, "release needs a non-blank --evidence").to_string();
    }
    let probe = match resolve_plan(entry, node_id) {
        Ok(p) => p,
        Err(_) => {
            return release_node_hold(entry, node_id, graph, evidence, decisions_jsonl);
        }
    };
    let _lock = match PlanLock::acquire(&probe) {
        Ok(l) => l,
        Err(err) => return err.to_string(),
    };
    if matches!(dispatch_hold(entry), HoldState::Absent) {
        return receipt(
            "refused",
            3,
            format!("node {node_id} carries no merge hold; nothing to release"),
        )
        .to_string();
    }
    // A readable plan with no dispatch_hold key keeps its hold on the node
    // row: release there, the way hold_read falls through to the node field.
    // The node arm checks evidence against the node's own hold fields. An
    // unreadable plan skips this: its INVALID hold read parks the node
    // either way, so the plan arm's error below stands.
    if read_frontmatter(&probe).is_some_and(|fm| !fm.contains_key("dispatch_hold")) {
        return release_node_hold(entry, node_id, graph, evidence, decisions_jsonl);
    }
    let (hold_reason, hold_when, hold_set_by) = existing_hold_fields(&probe);
    if let Some(refusal) = release_evidence_refusal(
        node_id,
        &hold_set_by,
        &format!("{hold_reason}\n{hold_when}"),
        evidence,
        graph,
        decisions_jsonl,
    ) {
        return refusal.to_string();
    }
    // A row that carries its own hold beside the plan block parks the node
    // after the plan block goes, so the release must lift both homes.
    let node_hold = node_hold_fields(entry);
    if let Some((set_by, text)) = &node_hold {
        if let Some(refusal) =
            release_evidence_refusal(node_id, set_by, text, evidence, graph, decisions_jsonl)
        {
            return refusal.to_string();
        }
    }
    let original = match std::fs::read_to_string(&probe) {
        Ok(t) => t,
        Err(e) => return receipt("error", 2, format!("plan read failed: {e}")).to_string(),
    };
    let Some(new_text) = remove_hold_block(&original) else {
        return receipt(
            "error",
            3,
            format!(
                "plan {} carries no dispatch_hold block to remove",
                probe.display()
            ),
        )
        .to_string();
    };
    // The node field clears first: the plan write's readback reads both
    // homes, so it can only answer Absent once the node field is gone.
    let cleared_rows = if node_hold.is_some() {
        match mutate_node_hold(graph, node_id, None) {
            Ok(rows) => Some(rows),
            Err(err) => return err.to_string(),
        }
    } else {
        None
    };
    let rows = cleared_rows.as_deref().unwrap_or(entries);
    let fresh = find_entry(rows, node_id)
        .cloned()
        .unwrap_or_else(|| entry.clone());
    if let Some(err) = write_proven(&probe, &fresh, &new_text, &original, HoldState::Absent) {
        if let Some(hold) = entry.pointer("/dispatch_hold").filter(|h| !h.is_null()) {
            mutate_node_hold(graph, node_id, Some(hold.clone())).ok();
        }
        return err.to_string();
    }
    let by_id: BTreeMap<String, Value> = rows
        .iter()
        .filter_map(|e| {
            e.get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), e.clone()))
        })
        .collect();
    let still_held_by = dispatch_hold_verdict(&fresh, &by_id).map(|v| v.guard_reason);
    let mut out = receipt("released", 0, "");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("node".into(), Value::String(node_id.to_string()));
        obj.insert("action".into(), Value::String("release".into()));
        obj.insert("plan".into(), Value::String(probe.display().to_string()));
        obj.insert(
            "hold".into(),
            json!({"evidence": evidence, "still_held_by": still_held_by}),
        );
        obj.insert("disarm".into(), Value::String("skipped".into()));
    }
    out.to_string()
}

/// The node row's own hold fields the release guard reads: `set_by`, and
/// the `reason` + `release_when` text that may name a question. `None` when
/// the row carries no hold of its own.
fn node_hold_fields(entry: &Value) -> Option<(String, String)> {
    let hold = entry.get("dispatch_hold").filter(|h| !h.is_null());
    let field = |k: &str| {
        hold.and_then(|h| h.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    hold.map(|_| {
        (
            field("set_by").to_string(),
            format!("{}\n{}", field("reason"), field("release_when")),
        )
    })
}

/// Release the node row's own hold field (the plan-less arm). The
/// verdict reads the FRESH row - the stale `entry` still carries the field
/// this op just cleared.
fn release_node_hold(
    entry: &Value,
    node_id: &str,
    graph: &Path,
    evidence: &str,
    decisions_jsonl: &Path,
) -> String {
    match entry.get("dispatch_hold") {
        None | Some(Value::Null) => {
            return receipt(
                "refused",
                3,
                format!("node {node_id} carries no merge hold; nothing to release"),
            )
            .to_string();
        }
        _ => {}
    }
    let (set_by, text) = node_hold_fields(entry).unwrap_or_default();
    if let Some(refusal) =
        release_evidence_refusal(node_id, &set_by, &text, evidence, graph, decisions_jsonl)
    {
        return refusal.to_string();
    }
    let fresh_rows = match mutate_node_hold(graph, node_id, None) {
        Ok(rows) => rows,
        Err(err) => return err.to_string(),
    };
    let fresh = find_entry(&fresh_rows, node_id)
        .cloned()
        .unwrap_or_else(|| entry.clone());
    let by_id: BTreeMap<String, Value> = fresh_rows
        .iter()
        .filter_map(|e| {
            e.get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), e.clone()))
        })
        .collect();
    let still_held_by = dispatch_hold_verdict(&fresh, &by_id).map(|v| v.guard_reason);
    let mut out = receipt("released", 0, "");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("node".into(), Value::String(node_id.to_string()));
        obj.insert("action".into(), Value::String("release".into()));
        obj.insert("plan".into(), Value::Null);
        obj.insert(
            "hold".into(),
            json!({"evidence": evidence, "still_held_by": still_held_by}),
        );
        obj.insert("disarm".into(), Value::String("skipped".into()));
    }
    out.to_string()
}

/// The question ids a hold's free text names (`q-xc129`), lowercased, in
/// order. A hold names a question by writing its id in `reason` or
/// `release_when`; the ruling that lifts it may sit at
/// `question:<qid>` instead of at the node.
fn named_question_ids(hold_text: &str) -> Vec<String> {
    static QID: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = QID.get_or_init(|| {
        regex::Regex::new(r"(?i:\bq-[0-9a-z]{1,}\b)|\b[DQ][0-9]{1,7}\b").expect("static")
    });
    let mut ids: Vec<String> = Vec::new();
    for cap in re.captures_iter(hold_text) {
        let found = &cap[0];
        let id = if crate::numbers::is_label_key(found) {
            found.to_string()
        } else {
            found.to_lowercase()
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The release guard: a hold the user set, or one naming a question, lifts
/// only on a live superuser-lane ruling (operator or chat_attested, the
/// `decision_index::is_law` test) at the held node or at the question it
/// names. Measured 2026-09-30: any non-blank text released a user's hold,
/// and a ruling recorded at a different subject was read as lifting it
/// (2026-10-09 live case). An operator ruling lifts only a hold it governs; a
/// team hold naming no question releases as before. The decisions path is a
/// parameter, never a payload key: the caller must not name the store that
/// proves the release. `Some` carries the refusal receipt.
fn release_evidence_refusal(
    node_id: &str,
    set_by: &str,
    hold_text: &str,
    evidence: &str,
    graph: &Path,
    decisions_jsonl: &Path,
) -> Option<Value> {
    let mut qids = named_question_ids(hold_text);
    // A number can cite a decision ("per D12") or be plain words ("Q3").
    qids.retain(|id| crate::numbers::mint::names_question(graph, id));
    if !set_by.eq_ignore_ascii_case("user") && qids.is_empty() {
        return None;
    }
    let where_a_ruling_lifts = if qids.is_empty() {
        format!("node {node_id}")
    } else {
        let named: Vec<String> = qids
            .iter()
            .map(|q| format!("question:{}", crate::numbers::display(q)))
            .collect();
        format!("node {node_id} or {}", named.join(" or "))
    };
    let index = match decision_index::read_store_live(graph, decisions_jsonl) {
        Ok(i) => i,
        Err(e) => {
            return Some(receipt(
                "refused",
                5,
                format!(
                    "the decision store is unreadable ({e}); refusing to assume \
                     the release is lawful; a live ruling at {where_a_ruling_lifts} lifts this hold"
                ),
            ))
        }
    };
    let wanted = evidence.trim().to_lowercase();
    let row = index.rows.iter().find(|r| {
        r.get("decision_id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.to_lowercase() == wanted)
    });
    let Some(row) = row else {
        return Some(receipt(
            "refused",
            3,
            format!(
                "no live decision '{evidence}': this hold was set by {set_by}, so the \
                 release evidence must be a live superuser-lane ruling at {where_a_ruling_lifts}"
            ),
        ));
    };
    if !decision_index::is_law(row) {
        let authority = row
            .get("authority_source")
            .and_then(Value::as_str)
            .unwrap_or("");
        return Some(receipt(
            "refused",
            3,
            format!(
                "decision {evidence} is not superuser lane (authority_source={authority}): \
                 only an operator or chat_attested ruling at {where_a_ruling_lifts} lifts this hold"
            ),
        ));
    }
    if decision_index::from_device(row) {
        return Some(receipt(
            "refused",
            3,
            format!(
                "decision {evidence} was given on a paired device, which lifts no hold: ask again \
                 and have the user answer on the board, then cite that ruling"
            ),
        ));
    }
    let subject = row.get("subject").and_then(Value::as_str).unwrap_or("");
    let at_named_question = qids
        .iter()
        .any(|q| subject.eq_ignore_ascii_case(&format!("question:{q}")));
    if !subject.eq_ignore_ascii_case(node_id) && !at_named_question {
        return Some(receipt(
            "refused",
            3,
            format!(
                "decision {evidence} sits at subject '{subject}', which governs nothing \
                 here: an operator ruling lifts only a hold at {where_a_ruling_lifts}"
            ),
        ));
    }
    None
}

#[cfg(test)]
#[path = "merge_hold_tests.rs"]
mod tests;
