//! The plan-promise gate: did the plan's declared work all ship? The
//! resolve_promise_evidence twin, refusal texts intact, so the native close
//! cannot bypass the gates the Python close ran. Fails closed (Unmet) on an
//! unreadable or unparseable plan: unreadable promise data cannot clear a
//! gate, and the fail-open here is what let a node whose frontmatter the
//! parser rejected close with its promise gate skipped. Fails open only on
//! an absent plan_path (no promise declared), so a plan-less node closes
//! normally - unless it records a split (condition S): numbered
//! additional_prs hold the node open until every listed PR merges, so the
//! first merge of a split closes nothing. `--force --reason` is the
//! operator override.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::merge_evidence::{
    fill_ref_urls, node_pr_refs, query_pr_state, repo_slug_from_url, PrReadError,
};
use crate::acceptance_evidence::decide_probe_run;
use crate::prove_it_verdicts::{prove_it_verdict_rows, SharedVerdicts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromiseOutcome {
    Ok,
    Unmet,
    Unknown,
}

pub(crate) struct PromiseVerdict {
    pub outcome: PromiseOutcome,
    /// The multi-line refusal text on Unmet/Unknown.
    pub reason: Option<String>,
    /// Why a fail-open happened (unreadable plan, unparseable frontmatter),
    /// naming the path. Emitted on stderr by the caller.
    pub warning: Option<String>,
}

impl PromiseVerdict {
    /// True only on positive evidence; every close boundary reads THIS.
    pub fn satisfied(&self) -> bool {
        self.outcome == PromiseOutcome::Ok
    }

    /// 6 promise unmet / 4 unknown: the outage slot, so one number means
    /// "the reader was down, retry" across both gates.
    pub fn exit_code(&self) -> i32 {
        match self.outcome {
            PromiseOutcome::Ok => 0,
            PromiseOutcome::Unmet => 6,
            PromiseOutcome::Unknown => 4,
        }
    }
}

fn ok_verdict(warning: Option<String>) -> PromiseVerdict {
    PromiseVerdict {
        outcome: PromiseOutcome::Ok,
        reason: None,
        warning,
    }
}

/// The main checkout whose `.fno/carveouts.jsonl` owns the node's work, else
/// the cwd itself.
fn carveout_ledger_root(cwd: Option<&str>) -> PathBuf {
    let Some(cwd) = cwd.map(Path::new) else {
        return PathBuf::from(".");
    };
    crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

/// Unharvested `deferred` carve-outs on the node's project ledger. A missing
/// or unreadable ledger reads as none: the close never wedges on the gate's
/// own read.
pub(crate) fn unharvested_deferred_carveouts(cwd: Option<&str>) -> Vec<Value> {
    let path = carveout_ledger_root(cwd)
        .join(".fno")
        .join("carveouts.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|r| r.is_object())
        .filter(|r| r.get("kind").and_then(Value::as_str) == Some("deferred"))
        .collect()
}

/// Name each unharvested deferred carve-out by id + need (or description),
/// capped at 5 so a flooded ledger stays readable. The _promise_refusal_d twin.
fn promise_refusal_d(node_id: &str, deferred: &[Value]) -> String {
    let cap = 5usize;
    let mut rows: Vec<String> = Vec::new();
    for rec in deferred.iter().take(cap) {
        let need = rec.get("need").and_then(Value::as_str).unwrap_or("");
        let label = if !need.is_empty() {
            need.to_string()
        } else {
            rec.get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(80)
                .collect()
        };
        let id = rec.get("id").and_then(Value::as_str).unwrap_or("?");
        rows.push(format!("    {id}: {label}"));
    }
    let more = if deferred.len() > cap {
        format!("\n    ...and {} more", deferred.len() - cap)
    } else {
        String::new()
    };
    format!(
        "Refused: {node_id} would close with {len} unharvested deferred \
         carve-out(s) filed by this node's session.\n\
         \x20 A `deferred` carve-out is declared scope that did not ship.\n\
         \x20 carve-outs:\n{rows}{more}\n\n\
         \x20 Two legal exits:\n\
         \x20   harvest them into nodes (`fno backlog retro sweep-carveouts` previews;\n\
         \x20     `--apply` files and consumes each), then close; or\n\
         \x20   close with --force --reason \"deferred carve-out <id> filed as <node>\"",
        len = deferred.len(),
        rows = rows.join("\n"),
    )
}

/// The resolve_promise_evidence twin: decide whether a node's plan promised
/// work that has not all shipped, and whether a recorded split still waits
/// on an unmerged PR. `repo` is the caller's named repo (the done door's
/// --repo): it fills a url-less ref so the state reads land there.
pub(crate) fn resolve_promise_evidence(
    node: &Value,
    cwd: Option<&str>,
    extra_refs: &[(i64, Option<String>)],
    repo: Option<&str>,
) -> PromiseVerdict {
    let verdicts = SharedVerdicts::new(&prove_it_verdict_rows);
    resolve_promise_evidence_with(node, cwd, extra_refs, repo, &verdicts, &query_pr_state)
}

/// The same decision for one node of a sweep, over the sweep's one verdict
/// read.
pub(crate) fn resolve_promise_in_sweep(
    node: &Value,
    cwd: Option<&str>,
    verdicts: &SharedVerdicts,
) -> PromiseVerdict {
    resolve_promise_evidence_with(node, cwd, &[], None, verdicts, &query_pr_state)
}

/// The seam variant: the same decision with the PR-state read injectable.
/// The split hold fires on every multi-PR node, so tests drive this form
/// with a stub instead of gh.
pub(crate) fn resolve_promise_evidence_with<Q>(
    node: &Value,
    cwd: Option<&str>,
    extra_refs: &[(i64, Option<String>)],
    repo: Option<&str>,
    verdicts: &SharedVerdicts,
    query: &Q,
) -> PromiseVerdict
where
    Q: Fn(i64, Option<&str>, Option<&str>) -> Result<(String, Option<String>), PrReadError>,
{
    let node_id = node.get("id").and_then(Value::as_str).unwrap_or("");
    // Condition D (checked first; independent of the plan): an unharvested
    // `deferred` carve-out is declared scope that did not ship, and it
    // blocks the close until it becomes a node or is force-overridden. Only
    // the closing node's OWN rows (the `node` field) block.
    let deferred: Vec<Value> = unharvested_deferred_carveouts(cwd)
        .into_iter()
        .filter(|r| r.get("node").and_then(Value::as_str) == Some(node_id))
        .collect();
    if !deferred.is_empty() {
        return PromiseVerdict {
            outcome: PromiseOutcome::Unmet,
            reason: Some(promise_refusal_d(node_id, &deferred)),
            warning: None,
        };
    }

    // The deduplicated ref set: primary first, then additional_prs, then
    // any explicit ref the caller is binding at close time. One union so
    // the split hold and the promise count cannot disagree about what the
    // node's PR set even is.
    let mut refs = node_pr_refs(node);
    let mut seen: Vec<i64> = refs.iter().map(|(n, _)| *n).collect();
    for (num, url) in extra_refs {
        if !seen.contains(num) {
            refs.push((*num, url.clone()));
            seen.push(*num);
        }
    }
    // --repo (the done door's named repo) fills a url-less ref, so the
    // split hold and the ship count read the named repo, not the checkout's.
    let refs = fill_ref_urls(refs, repo);

    // Condition S (checked before the plan read; independent of the plan):
    // numbered additional_prs entries record a split - the node ships
    // across several PRs. The first merge closes nothing: every listed ref
    // merges before the node does. A plan-less split row is held exactly
    // like a plan-bound one.
    if refs.len() >= 2 {
        let (unmerged, failure) = split_unmerged_refs(&refs, cwd.as_deref(), query);
        if !unmerged.is_empty() {
            return PromiseVerdict {
                outcome: PromiseOutcome::Unmet,
                reason: Some(promise_refusal_s(node_id, refs.len(), &unmerged)),
                warning: None,
            };
        }
        if let Some(f) = &failure {
            if f.retryable() {
                return PromiseVerdict {
                    outcome: PromiseOutcome::Unknown,
                    reason: Some(format!(
                        "Unknown: {node_id} is split across {n} PRs and the \
                         state read for one of them failed: {msg}\n\
                         \x20 The read failed retryably; the node stays open. \
                         Retry with `fno backlog reconcile --node {node_id}` \
                         once GitHub answers.",
                        n = refs.len(),
                        msg = f.message,
                    )),
                    warning: None,
                };
            }
            return PromiseVerdict {
                outcome: PromiseOutcome::Unmet,
                reason: Some(format!(
                    "Refused: {node_id} could not verify its split ships: {}\n  {}",
                    f.message,
                    f.remedy_for(0, None)
                )),
                warning: None,
            };
        }
    }

    let plan_path = node.get("plan_path").and_then(Value::as_str).unwrap_or("");
    if plan_path.is_empty() {
        return ok_verdict(None);
    }
    // The readers strip a `#wave-1` fragment; reading the literal name
    // would fail and silently drop the gate.
    let plan_clean = plan_path.split('#').next().unwrap_or(plan_path);
    let mut plan_file = PathBuf::from(plan_clean);
    if !plan_file.is_absolute() {
        if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
            plan_file = Path::new(cwd).join(plan_file);
        }
    }
    // The literal path first (through a plan directory's `00-INDEX.md`
    // entry point too), else the same name in this machine's own plans
    // folder - the one lookup `merge_architect`'s architect gate shares
    // (a node bound on another machine names a path only that machine
    // has, but every plan lands under one `plans/` folder). `resolved`
    // is the file actually read, for Condition B's probe runner below -
    // never the literal `plan_clean`, which a fallback match proves
    // unreadable right here.
    let (text, resolved) = match crate::plans_path::read_plan_entry(&plan_file) {
        Some((t, used)) => (t, used),
        None => {
            // `cwd` is the node's RECORDED cwd, the writing machine's own
            // path on a node bound elsewhere - exactly the string this
            // fallback exists to work around, so anchoring the plans-folder
            // lookup at it directly would ask a foreign path for a local
            // answer. `gate_cwd_for` maps that recorded cwd (plus the
            // node's `project`) to a directory that actually exists here.
            let anchor = gate_cwd_for(node)
                .map(PathBuf::from)
                .or_else(|| cwd.map(PathBuf::from).filter(|p| p.is_dir()))
                .unwrap_or_else(|| PathBuf::from("."));
            match crate::plans_path::resolve_plan_fallback(plan_path, &plan_file, &anchor) {
                Some((t, used)) => {
                    eprintln!(
                        "fno backlog done: {node_id}'s bound plan unreadable at {}; using \
                         {} found by name in the project's plans folder",
                        plan_file.display(),
                        used.display()
                    );
                    (t, used)
                }
                // Fail closed: an unreadable plan cannot prove its promises,
                // and the old skip read as a clean pass on the daemon close
                // path.
                None => {
                    return PromiseVerdict {
                        outcome: PromiseOutcome::Unmet,
                        reason: Some(format!(
                            "{node_id}: promise gate cannot read plan {plan_clean}, and \
                             the project's plans folder has no {} by that name; the \
                             plan's promises are unverified. Restore the plan or close \
                             with --force --reason.",
                            Path::new(plan_clean)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        )),
                        warning: None,
                    };
                }
            }
        }
    };

    let frontmatter = match crate::plan_doc::codec::parse_frontmatter(&text) {
        Ok(parsed) => parsed,
        // Fail closed: a rejected frontmatter must block the close, not
        // skip the gate, whatever line of the plan the parser chokes on.
        Err(e) => {
            return PromiseVerdict {
                outcome: PromiseOutcome::Unmet,
                reason: Some(format!(
                    "{node_id}: promise gate cannot parse plan {plan_clean} ({e}); \
                     the plan's promises are unverified. Fix the frontmatter or close \
                     with --force --reason."
                )),
                warning: None,
            };
        }
    };

    // The codec's frontmatter scalars are its own Value: a List, a Raw
    // block, or a Scalar string. `expected_url_count` parses from the
    // scalar; `close_probes` is truthy when present and non-empty.
    let close_probes = frontmatter
        .fields
        .get("close_probes")
        .map(|v| match v {
            crate::plan_doc::codec::Value::List(items) => !items.is_empty(),
            crate::plan_doc::codec::Value::BlockList(items) => !items.is_empty(),
            crate::plan_doc::codec::Value::Raw(raw) => !raw.trim().is_empty(),
            crate::plan_doc::codec::Value::Scalar(s) => !s.trim().is_empty(),
        })
        .unwrap_or(false);
    let expected = frontmatter
        .fields
        .get("expected_url_count")
        .and_then(|v| match v {
            crate::plan_doc::codec::Value::Scalar(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        });

    let plan_display = plan_path;

    // Condition E: an open prove-it FAIL on this node's own plan artifacts
    // is claimed work whose outcome did not hold; it needs no declaration.
    // A failed reader is a warning, never a block.
    if !node_id.is_empty() {
        match verdicts.rows() {
            Err(e) => {
                return ok_verdict(Some(format!(
                    "prove-it verdict read failed ({e}); gate skipped for this close"
                )))
            }
            Ok(rows) => {
                let fail_row = rows.iter().find(|r| {
                    r.get("node").and_then(Value::as_str) == Some(node_id)
                        && r.get("open")
                            .map(|v| !v.is_null() && v.as_bool() != Some(false))
                            .unwrap_or(false)
                });
                if let Some(row) = fail_row {
                    let report = row.get("report").and_then(Value::as_str).unwrap_or("");
                    let claim = row.get("claim").and_then(Value::as_str).unwrap_or("");
                    return PromiseVerdict {
                        outcome: PromiseOutcome::Unmet,
                        reason: Some(format!(
                            "{node_id}: prove-it FAIL on its own plan artifacts \
                             ({report}): {claim}. Fix and re-run prove-it, rule with \
                             fno inbox decide, or close with --force --reason."
                        )),
                        warning: None,
                    };
                }
            }
        }
    }

    // Condition B: run the declared outcome probes. Opt-in by construction
    // (only fires when the plan declared the field).
    if close_probes {
        let mut args: Vec<String> = vec![
            "--plan".into(),
            resolved.to_string_lossy().into_owned(),
            "--key".into(),
            "close_probes".into(),
        ];
        if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
            args.push("--cwd".into());
            args.push(cwd.to_string());
        }
        let (rc, payload) = decide_probe_run(&args);
        if rc != 0 {
            let detail = serde_json::from_str::<Value>(payload.trim())
                .ok()
                .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| {
                    format!(
                        "close_probes declared but the probe runner did not \
                         evaluate them (rc={rc}): {}",
                        payload.trim().chars().take(200).collect::<String>()
                    )
                });
            return PromiseVerdict {
                outcome: PromiseOutcome::Unmet,
                reason: Some(promise_refusal_b(node_id, plan_display, &detail)),
                warning: None,
            };
        }
    }

    // Condition C: the promised ship count vs. merged refs. Only the rare
    // multi-ship plan pays for gh I/O here; a 1-PR plan never reaches it.
    if let Some(expected) = expected.filter(|e| *e >= 2) {
        let (mut merged, mut failure) = count_merged_refs(&refs, expected, cwd, query);
        if merged < expected {
            // A plan delivered through child nodes (an umbrella) ships under
            // the children's PRs: count those toward the promise too.
            let kids = child_pr_refs(node_id, &refs);
            if !kids.is_empty() {
                let mut all = refs.clone();
                all.extend(kids);
                (merged, failure) = count_merged_refs(&all, expected, cwd, query);
            }
        }
        if merged < expected {
            let retryable = failure.as_ref().map(|f| f.retryable()).unwrap_or(false);
            if retryable {
                let retry = if !extra_refs.is_empty() {
                    "Re-run the same close command once GitHub answers; it \
                     records the explicit --pr ref, which this refusal exited \
                     before writing."
                        .to_string()
                } else {
                    format!(
                        "Retry with `fno backlog reconcile --node {node_id}` \
                         once GitHub answers."
                    )
                };
                let failure_text = failure
                    .as_ref()
                    .map(|f| f.message.clone())
                    .unwrap_or_default();
                return PromiseVerdict {
                    outcome: PromiseOutcome::Unknown,
                    reason: Some(format!(
                        "Unknown: {node_id} could not confirm {expected} ships \
                         ({merged} confirmed MERGED): {failure_text}\n\
                         \x20 The read failed retryably; the node stays open. {retry}"
                    )),
                    warning: None,
                };
            }
            if let Some(f) = &failure {
                return PromiseVerdict {
                    outcome: PromiseOutcome::Unmet,
                    reason: Some(format!(
                        "Refused: {node_id} could not verify promised ships: {}\n  {}",
                        f.message,
                        f.remedy_for(0, None)
                    )),
                    warning: None,
                };
            }
            return PromiseVerdict {
                outcome: PromiseOutcome::Unmet,
                reason: Some(promise_refusal_c(node_id, plan_display, expected, merged)),
                warning: None,
            };
        }
    }

    ok_verdict(None)
}

/// PR refs recorded on the direct children of `parent_id`, minus numbers the
/// parent already lists. An unreadable graph yields none: the gate then
/// judges the parent's own refs alone.
fn child_pr_refs(parent_id: &str, own: &[(i64, Option<String>)]) -> Vec<(i64, Option<String>)> {
    if parent_id.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = crate::backlog::decisions_cli::read_graph_entries() else {
        return Vec::new();
    };
    child_refs_in(&entries, parent_id, own)
}

fn child_refs_in(
    entries: &[Value],
    parent_id: &str,
    own: &[(i64, Option<String>)],
) -> Vec<(i64, Option<String>)> {
    let mut seen: Vec<i64> = own.iter().map(|(n, _)| *n).collect();
    let mut out = Vec::new();
    for child in entries
        .iter()
        .filter(|e| super::workflows::text_at(e, "parent") == Some(parent_id))
    {
        for (num, url) in node_pr_refs(child) {
            if !seen.contains(&num) {
                seen.push(num);
                out.push((num, url));
            }
        }
    }
    out
}

fn promise_refusal_b(node_id: &str, plan_display: &str, detail: &str) -> String {
    format!(
        "Refused: {node_id} declared close_probes and at least one failed.\n\
         \x20 plan: {plan_display}\n\
         \x20 {detail}\n\
         \n\
         \x20 Two legal exits:\n\
         \x20   make every close_probe pass, then close; or\n\
         \x20   close with --force --reason \"<why the unmet probe is acceptable>\""
    )
}

fn promise_refusal_c(node_id: &str, plan_display: &str, expected: i64, merged: i64) -> String {
    format!(
        "Refused: {node_id} promised {expected} ships; only {merged} merged.\n\
         \x20 plan: {plan_display}\n\
         \x20 expected_url_count: {expected}    merged refs: {merged}\n\
         \n\
         \x20 Two legal exits:\n\
         \x20   ship the rest, then close; or\n\
         \x20   file the remainder (`fno backlog idea`) and close with\n\
         \x20     --force --reason \"remaining ships filed as <id>\""
    )
}

fn promise_refusal_s(node_id: &str, total: usize, unmerged: &[i64]) -> String {
    let named = unmerged
        .iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Refused: {node_id} is split across {total} PRs; still unmerged: {named}.\n\
         \x20 additional_prs records the split; the node stays open until every \
         listed PR merges - the first merge closes nothing.\n\
         \n\
         \x20 Two legal exits:\n\
         \x20   wait for the rest to merge (reconcile closes the node then); or\n\
         \x20   close with --force --reason \"remaining split PRs filed as <id>\""
    )
}

/// The rollup close paths' promise hold: candidate id -> the gate verdict.
/// The epic rollup and the parent cascade run inside the store mutation,
/// where gh I/O must not, so the caller judges its rollup candidates
/// BEFORE the lock and passes the verdicts in. Absent = held (fail
/// closed): a plan-having parent the pre-lock warm never judged stays
/// open rather than closing on an unseen promise. A candidate with no
/// plan_path holds nothing here: `has_own_plan_work` already keeps a
/// plan-holding parent open on every rollup path, and this fold exists
/// for its blind spot - a plan plus a merged PR of its own clears that
/// hold while the plan's `expected_url_count` stays unmet - the
/// multi-slice shape this fold exists to hold.
pub(crate) type RollupVerdicts = BTreeMap<String, PromiseVerdict>;

/// True when the row carries a plan binding: the rollup gate's candidate
/// test, shared by the fold and the hold check.
pub(crate) fn rollup_holds_plan(row: &Value) -> bool {
    row.get("plan_path")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.trim().is_empty())
}

pub(crate) fn rollup_hold_set(
    candidates: &[Value],
    gate: &mut dyn FnMut(&Value) -> PromiseVerdict,
) -> RollupVerdicts {
    let mut held = RollupVerdicts::new();
    for node in candidates.iter().filter(|n| rollup_holds_plan(n)) {
        let Some(id) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        held.entry(id.to_string()).or_insert_with(|| gate(node));
    }
    held
}

/// The rollup hold verdict for one parent row under the fail-closed rule:
/// a plan-having parent with no warm verdict holds.
pub(crate) fn rollup_holds(parent: &Value, warm: &RollupVerdicts) -> bool {
    if !rollup_holds_plan(parent) {
        return false;
    }
    let Some(id) = parent.get("id").and_then(Value::as_str) else {
        return true;
    };
    warm.get(id).is_none_or(|v| !v.satisfied())
}

/// The gate cwd for one node row: the project-resolved cwd when it is a
/// live directory, else None (the plan resolves repo-relative from the
/// caller's cwd). Shared by the closeable gate, the rollup warm, and the
/// done command's parent warm, so one node reads one verdict everywhere.
pub(crate) fn gate_cwd_for(node: &Value) -> Option<String> {
    let resolved = crate::backlog::drift_scan::effective_reconcile_cwd(
        node.get("cwd").and_then(Value::as_str).unwrap_or(""),
        node.get("project").and_then(Value::as_str),
    );
    if Path::new(&resolved).is_dir() {
        Some(resolved)
    } else {
        None
    }
}

/// Count MERGED refs; return (merged, first typed failure). Stops early at
/// the ceiling: once enough ships are confirmed, the remaining refs cannot
/// change the verdict. An unreachable ref is reported separately from a
/// genuinely unmerged one.
fn count_merged_refs<Q>(
    refs: &[(i64, Option<String>)],
    ceiling: i64,
    cwd: Option<&str>,
    query: &Q,
) -> (i64, Option<PrReadError>)
where
    Q: Fn(i64, Option<&str>, Option<&str>) -> Result<(String, Option<String>), PrReadError>,
{
    let mut merged = 0i64;
    let mut failure: Option<PrReadError> = None;
    let mut repo: Option<String> = None;
    for (pr_number, pr_url) in refs {
        let pr_repo = repo_slug_from_url(pr_url.as_deref()).or_else(|| repo.clone());
        if repo.is_none() {
            repo = pr_repo.clone();
        }
        let pr_cwd = if pr_repo.is_none() { cwd } else { None };
        match query(*pr_number, pr_repo.as_deref(), pr_cwd) {
            Err(exc) => {
                let replaces = failure
                    .as_ref()
                    .map(|f| f.retryable() && !exc.retryable())
                    .unwrap_or(true);
                if replaces {
                    failure = Some(PrReadError::new(
                        format!("PR #{pr_number}: {}", exc.message),
                        &exc.kind,
                    ));
                }
            }
            Ok((state, _url)) => {
                if state == "MERGED" {
                    merged += 1;
                    if merged >= ceiling {
                        return (merged, None);
                    }
                } else if state == "UNKNOWN" {
                    failure = Some(PrReadError::new(
                        "REST reader returned UNKNOWN state",
                        "malformed",
                    ));
                }
            }
        }
    }
    (merged, failure)
}

/// The split hold's read: every numbered ref's state, the not-yet-merged
/// ones named. Like count_merged_refs but collects the unmerged set
/// instead of counting to a ceiling - the hold names the PRs it waits on,
/// so it reads every ref: the last one decides. An unreachable ref is
/// reported separately from a genuinely unmerged one.
fn split_unmerged_refs<Q>(
    refs: &[(i64, Option<String>)],
    cwd: Option<&str>,
    query: &Q,
) -> (Vec<i64>, Option<PrReadError>)
where
    Q: Fn(i64, Option<&str>, Option<&str>) -> Result<(String, Option<String>), PrReadError>,
{
    let mut unmerged: Vec<i64> = Vec::new();
    let mut closed: Vec<i64> = Vec::new();
    let mut any_merged = false;
    let mut failure: Option<PrReadError> = None;
    let mut repo: Option<String> = None;
    for (pr_number, pr_url) in refs {
        let pr_repo = repo_slug_from_url(pr_url.as_deref()).or_else(|| repo.clone());
        if repo.is_none() {
            repo = pr_repo.clone();
        }
        let pr_cwd = if pr_repo.is_none() { cwd } else { None };
        match query(*pr_number, pr_repo.as_deref(), pr_cwd) {
            Err(exc) => {
                let replaces = failure
                    .as_ref()
                    .map(|f| f.retryable() && !exc.retryable())
                    .unwrap_or(true);
                if replaces {
                    failure = Some(PrReadError::new(
                        format!("PR #{pr_number}: {}", exc.message),
                        &exc.kind,
                    ));
                }
            }
            Ok((state, _url)) if state == "UNKNOWN" => {
                failure = Some(PrReadError::new(
                    "REST reader returned UNKNOWN state",
                    "malformed",
                ));
            }
            Ok((state, _url)) => match state.as_str() {
                "MERGED" => any_merged = true,
                "CLOSED" => closed.push(*pr_number),
                _ => unmerged.push(*pr_number),
            },
        }
    }
    // A PR closed unmerged is superseded once a sibling merged (a stack
    // collapsed into one PR closes the rest). With nothing merged it still
    // holds: the split is not delivered.
    if !any_merged {
        unmerged.extend(closed);
        unmerged.sort_unstable();
    }
    (unmerged, failure)
}

/// The plan's declared ship count, tri-state: `Absent` (single-ship by
/// default), `Count(n)`, or `Unreadable` (present but not an integer).
/// The reaper's delivery predicate needs the third state - a declared
/// count that cannot be read is unknown, never one ship.
pub(crate) enum DeclaredShips {
    Absent,
    Count(i64),
    Unreadable,
}

pub(crate) fn declared_ships(fields: &crate::plan_doc::codec::Fields) -> DeclaredShips {
    match fields.get("expected_url_count") {
        None => DeclaredShips::Absent,
        Some(crate::plan_doc::codec::Value::Scalar(s)) => match s.trim().parse::<i64>() {
            Ok(n) => DeclaredShips::Count(n),
            Err(_) => DeclaredShips::Unreadable,
        },
        Some(_) => DeclaredShips::Unreadable,
    }
}

/// The deduplicated MERGED ref count one graph row carries: the primary
/// when its merge_status reads merged, plus every numbered additional_prs
/// entry recorded merged. A duplicate recording of the primary, or of an
/// already-counted extra, never counts twice, an unrecorded extra never
/// inflates the count, and a ref with no number is unverifiable evidence
/// that never counts - this is the local confirmed-merged evidence the
/// merged-lag delivery predicate reads, never a promise count.
pub(crate) fn delivery_merged_refs(entry: &Value) -> usize {
    let primary_merged = entry.get("merge_status").and_then(Value::as_str) == Some("merged");
    let primary_number = entry.get("pr_number").and_then(Value::as_i64);
    let mut merged = usize::from(primary_merged);
    let mut seen: Vec<i64> = Vec::new();
    for extra in entry
        .get("additional_prs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if extra.get("merge_status").and_then(Value::as_str) != Some("merged") {
            continue;
        }
        // A ref with no number cannot be told apart from any other ref, so
        // it is unverifiable evidence and never counts.
        let Some(number) = extra.get("number").and_then(Value::as_i64) else {
            continue;
        };
        if primary_merged && Some(number) == primary_number {
            continue;
        }
        if seen.contains(&number) {
            continue;
        }
        seen.push(number);
        merged += 1;
    }
    merged
}

/// The one plan-path resolver: a `#wave-1` fragment is stripped first (the
/// module's reader convention), `~/` expands against `$HOME`, a relative
/// path joins the close or sweep cwd, and an unresolvable path is None -
/// the caller decides what None reads as. One resolver so two readers can
/// never resolve the same plan_path to two different files.
pub(crate) fn resolve_plan_path(plan_path: &str, cwd: Option<&str>) -> Option<std::path::PathBuf> {
    let plan_path = plan_path.split('#').next().unwrap_or(plan_path);
    let path = match plan_path.strip_prefix("~/") {
        Some(rest) => std::path::PathBuf::from(std::env::var("HOME").ok()?).join(rest),
        None => PathBuf::from(plan_path),
    };
    if path.is_relative() {
        Some(Path::new(cwd?).join(path))
    } else {
        Some(path)
    }
}

/// The reaper side of the same delivery rule the close gate runs: a
/// recorded merge_status is the LAST ship, never the whole delivery. The
/// plan completion stamp decides: no plan, or a single-ship promise,
/// settles with the recorded merge; a multi-ship plan keeps its worker
/// until MERGED refs cover the promise; an unreadable or unparseable plan
/// reads as unknown, and unknown keeps the row - unknown is never done.
/// No network: the count arrives deduplicated from the graph's recorded
/// merge evidence, so a promise it cannot cover is unmet by construction.
/// The close gate itself is [`resolve_promise_evidence`].
pub(crate) fn merged_delivery_settled(
    merged_refs: usize,
    plan_path: Option<&str>,
    cwd: Option<&str>,
) -> bool {
    let Some(plan_path) = plan_path.filter(|p| !p.is_empty()) else {
        return true;
    };
    let Some(literal) = resolve_plan_path(plan_path, cwd) else {
        return false;
    };
    // The same shared lookup the close gate and the architect gate use: a
    // node merged on another machine still names that machine's path here.
    let text = match crate::plans_path::read_plan_entry(&literal) {
        Some((t, _)) => t,
        None => {
            let anchor = cwd.map(Path::new).unwrap_or_else(|| Path::new("."));
            match crate::plans_path::resolve_plan_fallback(plan_path, &literal, anchor) {
                Some((t, _)) => t,
                None => return false,
            }
        }
    };
    let Ok(frontmatter) = crate::plan_doc::codec::parse_frontmatter(&text) else {
        return false;
    };
    match declared_ships(&frontmatter.fields) {
        DeclaredShips::Absent => true,
        DeclaredShips::Count(n) if n < 2 => true,
        DeclaredShips::Count(n) => merged_refs >= n as usize,
        DeclaredShips::Unreadable => false,
    }
}

#[cfg(test)]
#[path = "promise_tests.rs"]
mod tests;
