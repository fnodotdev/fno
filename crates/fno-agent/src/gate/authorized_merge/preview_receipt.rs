//! The preview receipt: one request in, the structured verdict out. Split
//! from authorized_merge.rs by the file-budget gate; the parent re-exports
//! the entry points, so every caller path is unchanged.

use std::path::PathBuf;

use serde_json::Value;

use crate::gate_probes::RefReads;

use super::{
    facts_from_pulls, is_terminal_state, merge_result_with, preview_walk, preview_walk_with,
    Effect, EvalsGateRead, GitLane, GitReads, PrFacts, PreviewVerdict, ProbeOutcome, Probes,
    RealProbes, Request,
};

/// The preview receipt for one request, in process. The status composer and
/// the command share this one arm, so a status read pays no subprocess to its
/// own owner, and both surfaces can never render two different ready
/// verdicts.
pub(crate) fn preview_receipt(request: &Request) -> Value {
    let cwd = request.cwd.as_path();
    // Supplied facts win (preview-only): the status read's own projection
    // parses in process, and a payload too old to carry the fields falls back
    // to the guarded spawn so the walk never rides half a fact.
    let facts = request
        .supplied_facts
        .as_ref()
        .and_then(|p| facts_from_pulls(p, request.pr).ok());
    match match facts {
        Some(facts) => Ok(facts),
        None => RealProbes.pr_facts(cwd, request.pr),
    } {
        Err(reason) => serde_json::json!({ "outcome": "unknown", "reason": reason }),
        Ok(facts) => walk_with_git_lane(request, &facts).to_json(&facts.head_sha),
    }
}

/// The walk, with the lineage and merge-result reads started beside it. Both
/// are git spawns (a base fetch, a merge-base, a pull-head fetch, the merge
/// script) that wait on nothing the gh reads produce, and they were the
/// longest unbroken run of the cold read. A terminal PR returns before the
/// walk reaches them, so it starts no lane. A panic on the lane reads as an
/// inconclusive merge result, never as a proof.
fn walk_with_git_lane(request: &Request, facts: &PrFacts) -> PreviewVerdict {
    if is_terminal_state(&facts.state) {
        return preview_walk(&RealProbes, request, facts);
    }
    let cwd = request.cwd.as_path();
    let _window = crate::gate::gh_files_cache::Window::open(facts.number);
    std::thread::scope(|scope| {
        // The changed-files and labels views also wait on no earlier read.
        // The plan-fidelity gate and the coverage override valve ask for them
        // in series, so they start here and the walk finds the answers
        // memoized. Each starts only when its gate will ask: a view is a
        // GraphQL read, and a PR with no ledger plan or no review lane never
        // pays it. A failed prefetch stores nothing and the walk reads again.
        let wanted = [
            (
                "files",
                crate::merge_gates::plan_fidelity_reads_files(cwd, facts.number),
            ),
            (
                "labels",
                crate::pr_status::reviews::review_lane(cwd, facts.number, None),
            ),
        ];
        for (field, wanted) in wanted {
            if !wanted {
                continue;
            }
            scope.spawn(crate::runtime::arm_pass::inherit_work(move || {
                let args = crate::gate::gh_files_cache::pr_view_args(facts.number, field);
                RealProbes.run_gh(cwd, &args).ok();
            }));
        }
        let lane = scope.spawn(crate::runtime::arm_pass::inherit_work(|| GitReads {
            lineage: RealProbes.base_lineage(cwd, facts),
            merge_result: merge_result_with(cwd, facts, RefReads::Reuse),
        }));
        let join: GitLane<'_> = Box::new(move || {
            lane.join().unwrap_or_else(|_| GitReads {
                lineage: ProbeOutcome::Inconclusive("the lineage read panicked".into()),
                merge_result: ProbeOutcome::Inconclusive("the merge-result read panicked".into()),
            })
        });
        preview_walk_with(&RealProbes, request, facts, Some(join))
    })
}

/// The preview receipt for a raw payload: parse, then the same in-process
/// receipt the command answers. An unusable payload reads `unknown` with the
/// parse error named, never a guessed verdict.
pub(crate) fn preview_receipt_payload(payload: &Value) -> Value {
    match parse_request(payload) {
        Ok(request) => preview_receipt(&request),
        Err(message) => serde_json::json!({ "outcome": "unknown", "detail": message }),
    }
}

pub(crate) fn read_payload(args: &[String]) -> Result<Value, String> {
    let text = match args.first() {
        // An inline JSON payload is the thin-forwarder form: a CLI command with
        // no temp file. A path that names a payload file still works.
        Some(path) if path.trim_start().starts_with('{') => path.clone(),
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| format!("authorized-merge: cannot read payload {path}: {e}\n"))?,
        None => {
            let mut buf = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                .map_err(|e| format!("authorized-merge: stdin read failed: {e}\n"))?;
            buf
        }
    };
    serde_json::from_str(&text).map_err(|e| format!("authorized-merge: bad payload: {e}\n"))
}

pub(crate) fn parse_request(payload: &Value) -> Result<Request, String> {
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| "payload needs a cwd".to_string())?;
    let effect = payload
        .get("effect")
        .and_then(Value::as_str)
        .and_then(Effect::parse)
        .ok_or_else(|| "payload needs effect merge|arm|preview".to_string())?;
    Ok(Request {
        cwd,
        pr: payload.get("pr").and_then(Value::as_u64),
        effect,
        approved: payload.get("approved").and_then(Value::as_bool),
        auto_merge_source: payload
            .get("auto_merge_source")
            .and_then(Value::as_str)
            .map(str::to_owned),
        // Preview defaults its CI gate ON: the question is "may this head
        // merge NOW", and a merge ask carries its own posture. A payload can
        // still pass require_checks: false to ask the gates without CI.
        require_checks: payload
            .get("require_checks")
            .and_then(Value::as_bool)
            .unwrap_or(effect == Effect::Preview),
        accept_flake: payload
            .get("accept_flake")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        covered_head: payload
            .get("covered_head")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        decide_only: payload
            .get("decide_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        authority: payload
            .get("authority")
            .and_then(Value::as_str)
            .map(str::to_owned),
        supplied_verdict: payload
            .get("verdict")
            .and_then(Value::as_str)
            .map(str::to_owned),
        supplied_counts: payload.get("counts").cloned(),
        supplied_rerun_recovered: payload.get("rerun_recovered").and_then(Value::as_bool),
        supplied_optional_unresolved: payload.get("optional_reviews_unresolved").map(|v| {
            if let Some(n) = v.as_i64() {
                Some(n)
            } else {
                None
            }
        }),
        supplied_github_blockers: payload
            .get("github_blockers")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            }),
        // The unmeasured reason the caller already computed: absent
        // or null = no fact, the walk probes or adds nothing.
        supplied_unmeasured: payload
            .pointer("/ci_unmeasured")
            .and_then(Value::as_str)
            .map(str::to_owned),
        // Present-but-null is a probed CLEAR, so a held answer must stay a
        // string and an unprobed or malformed ask omits the key entirely.
        supplied_dispatch_hold: payload.get("dispatch_hold_reason").map(|v| match v {
            Value::String(reason) => Some(reason.to_owned()),
            Value::Null => None,
            other => Some(other.to_string()),
        }),
        // Same tri-state as the dispatch-hold answer above.
        supplied_review_hold: payload.get("review_hold_reason").map(|v| match v {
            Value::String(reason) => Some(reason.to_owned()),
            Value::Null => None,
            other => Some(other.to_string()),
        }),
        supplied_facts: payload.get("facts").filter(|v| v.is_object()).cloned(),
        // Present-but-null is a probed "no row at this head", so a row must
        // stay an object and an unprobed ask omits the key entirely (same
        // tri-state as the hold answers above).
        supplied_evals_gate: payload.get("evals_gate").map(|v| {
            if v.is_null() {
                None
            } else {
                Some(EvalsGateRead {
                    state: v
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    description: v
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
            }
        }),
    })
}
