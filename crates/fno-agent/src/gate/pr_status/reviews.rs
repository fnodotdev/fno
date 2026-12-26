//! The review-side seams the composer composes: optional reviews (the review
//! list over REST through the conditional door; review threads stay on
//! GraphQL because REST carries no resolved or outdated state), the
//! review-coverage row (journal reads plus at one recompute through the
//! producer command), the review-lane predicate, and review activity (the
//! claims hold plus the worktree probe). The optional-review aggregation
//! lives here now, and the module serves the merge and review commands that
//! import its survivors.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::loopcheck::{resolve_review_inputs, ReviewInputs};
use crate::merge_grant::{parse_worktree_list, read_bound_manifest, BoundRead, WorktreeEntry};
use crate::pr_status_facts::GhProbe;
use serde_json::{json, Value};
use std::path::Path;

/// One GraphQL page of review threads (byte-identical to `_reviews.py`).
const THREADS_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!,$cursor:String){\
repository(owner:$owner,name:$name){pullRequest(number:$number){\
reviewThreads(first:100,after:$cursor){\
pageInfo{hasNextPage endCursor}\
nodes{isResolved isOutdated comments(first:1){nodes{author{login}}}}\
}}}}";

/// The read-failure sentinel: distinct from an empty list, so "read failed"
/// never reads as "nothing posted" (US4).
fn reviews_unknown() -> Value {
    json!({
        "optional_reviews": "unknown",
        "optional_reviews_unresolved": Value::Null,
        "optional_reviews_resolved_unchanged": Value::Null,
    })
}

/// One `fno do pr graphql-exec` run; stdout on exit 0, else None. The lane is
/// the quota broker's own door, so reserve accounting stays the one law.
fn graphql_exec(cwd: &Path, args: &[String]) -> Option<String> {
    let mut argv = vec![
        "do".to_string(),
        "pr".to_string(),
        "graphql-exec".to_string(),
        "--purpose".to_string(),
        "discretionary".to_string(),
        "--".to_string(),
    ];
    argv.extend_from_slice(args);
    let out = std::process::Command::new(crate::scrape::fno_bin())
        .args(&argv)
        .current_dir(cwd)
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        return None;
    }
    Some(text)
}

/// Drop a trailing `[bot]` for display; GitHub appends it to app logins.
fn strip_bot(login: &str) -> String {
    if login.len() >= 5 && login[login.len() - 5..].eq_ignore_ascii_case("[bot]") {
        login[..login.len() - 5].to_string()
    } else {
        login.to_string()
    }
}

/// Case-insensitive substring match after dropping a `[bot]` suffix: the
/// `_reviewer_matches` rule.
pub(crate) fn reviewer_matches(login: &str, names: &[String]) -> bool {
    if login.is_empty() {
        return false;
    }
    let mut stripped = login.to_lowercase();
    if stripped.ends_with("[bot]") {
        stripped.truncate(stripped.len() - 5);
    }
    names
        .iter()
        .any(|n| !n.is_empty() && stripped.contains(&n.to_lowercase()))
}

/// Optional-review presence and thread counts for one PR. Any read failure
/// answers the unknown sentinel and never touches the CI verdict.
pub(crate) fn optional_reviews<P: GhProbe>(probe: &P, cwd: &Path, pr: u64, slug: &str) -> Value {
    let inputs = resolve_review_inputs(cwd, None, None, None, None, None);
    let names = inputs.optional_reviewer_names.clone();
    let Some(reviews) = fetch_reviews(probe, cwd, slug, pr) else {
        return reviews_unknown();
    };
    // A thread starts with a review comment, and GitHub lists the review that
    // holds it. No review by an optional reviewer means no thread to count.
    let reviewed = reviews.iter().any(|review| {
        let login = review.pointer("/user/login").and_then(Value::as_str);
        reviewer_matches(login.unwrap_or(""), &names)
    });
    if !reviewed {
        return compose_reviews(&reviews, &names, &[]);
    }
    let Some(threads) = fetch_threads(cwd, pr, slug) else {
        return reviews_unknown();
    };
    compose_reviews(&reviews, &names, &threads)
}

/// The PR's review list over REST, paged; None on any failed read, a non-zero
/// `ok`, or a body that is not a JSON array. Page 1 rides the conditional
/// door (a stored ETag answers 304 at no point cost); later pages are plain
/// reads, which the door's eligibility already decides. A page shorter than
/// 100 ends the walk, capped at 20 pages like the PR lister.
pub(crate) fn fetch_reviews<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
) -> Option<Vec<Value>> {
    let mut reviews: Vec<Value> = Vec::new();
    for page in 1..=20 {
        let args = vec![
            "api".to_string(),
            format!("repos/{slug}/pulls/{pr}/reviews?per_page=100&page={page}"),
        ];
        let (ok, stdout, _stderr) = probe.run_gh(cwd, &args).ok()?;
        if !ok {
            return None;
        }
        let rows: Value = serde_json::from_str(&stdout).ok()?;
        let Some(rows) = rows.as_array() else {
            return None;
        };
        let full = rows.len() >= 100;
        reviews.extend(rows.iter().cloned());
        if !full {
            break;
        }
    }
    Some(reviews)
}

/// Review-level presence plus thread counts, composed from the two reads.
/// REST rows key the author at `/user/login`; `state` values match the
/// GraphQL enum, and REST returns reviews oldest first like gh did, so the
/// last non-empty state still wins.
pub(crate) fn compose_reviews(
    reviews: &[Value],
    names: &[String],
    threads: &[(String, bool, bool)],
) -> Value {
    let mut by_author: std::collections::BTreeMap<String, Value> =
        std::collections::BTreeMap::new();
    for review in reviews {
        let login = review
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !reviewer_matches(login, names) {
            continue;
        }
        let key = strip_bot(login).to_lowercase();
        let row = by_author.entry(key).or_insert_with(
            || json!({"author": strip_bot(login), "state": Value::Null, "inline_count": 0}),
        );
        if let Some(state) = review.get("state").and_then(Value::as_str) {
            if !state.is_empty() {
                row["state"] = json!(state);
            }
        }
    }
    let mut unresolved = 0i64;
    let mut resolved_unchanged = 0i64;
    for (author, resolved, outdated) in threads {
        if !reviewer_matches(author, names) {
            continue;
        }
        let key = strip_bot(author).to_lowercase();
        let row = by_author.entry(key).or_insert_with(
            || json!({"author": strip_bot(author), "state": Value::Null, "inline_count": 0}),
        );
        row["inline_count"] = json!(row["inline_count"].as_i64().unwrap_or(0) + 1);
        if !*resolved {
            unresolved += 1;
        } else if !*outdated {
            resolved_unchanged += 1;
        }
    }
    let mut list: Vec<Value> = by_author.into_values().collect();
    list.sort_by(|a, b| {
        a.get("author")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("author").and_then(Value::as_str).unwrap_or(""))
    });
    json!({
        "optional_reviews": list,
        "optional_reviews_unresolved": unresolved,
        "optional_reviews_resolved_unchanged": resolved_unchanged,
    })
}

type Thread = (String, bool, bool);

/// The PR's review threads, paged; None on any failure. `gh api graphql`
/// exits 0 on a GraphQL-level error too, so the body is checked as well.
fn fetch_threads(cwd: &Path, pr: u64, slug: &str) -> Option<Vec<Thread>> {
    let (owner, name) = slug.split_once('/')?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    let mut threads: Vec<Thread> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let mut args = vec![
            "api".to_string(),
            "graphql".to_string(),
            "-f".to_string(),
            format!("query={THREADS_QUERY}"),
            "-f".to_string(),
            format!("owner={owner}"),
            "-f".to_string(),
            format!("name={name}"),
            "-F".to_string(),
            format!("number={pr}"),
        ];
        if let Some(c) = &cursor {
            args.push("-f".into());
            args.push(format!("cursor={c}"));
        }
        let raw = graphql_exec(cwd, &args)?;
        let data: Value = serde_json::from_str(&raw).ok()?;
        if !data.is_object() {
            return None;
        }
        let pr_node = data
            .pointer("/data/repository/pullRequest")
            .cloned()
            .unwrap_or(Value::Null);
        if data.get("errors").is_some_and(|e| !e.is_null()) || pr_node.is_null() {
            return None;
        }
        for node in pr_node
            .pointer("/reviewThreads/nodes")
            .and_then(Value::as_array)
            .map(|a| a.as_slice())
            .unwrap_or_default()
        {
            let resolved = node.get("isResolved").and_then(Value::as_bool);
            let outdated = node.get("isOutdated").and_then(Value::as_bool);
            let (Some(resolved), Some(outdated)) = (resolved, outdated) else {
                return None;
            };
            let author = node
                .pointer("/comments/nodes/0/author/login")
                .and_then(Value::as_str)
                .unwrap_or("");
            threads.push((author.to_string(), resolved, outdated));
        }
        let more = pr_node
            .pointer("/reviewThreads/pageInfo/hasNextPage")
            .and_then(Value::as_bool);
        let end = pr_node
            .pointer("/reviewThreads/pageInfo/endCursor")
            .and_then(Value::as_str);
        match (more, end) {
            (Some(true), Some(c)) if !c.is_empty() => cursor = Some(c.to_string()),
            _ => break,
        }
    }
    Some(threads)
}

// ---------------------------------------------------------------------------
// The review-coverage row
// ---------------------------------------------------------------------------

/// Freshness labels that count toward coverage; `carried_interdiff(n=...)` is
/// membership by prefix.
fn counted_freshness(label: &Value) -> bool {
    let Some(s) = label.as_str() else {
        return false;
    };
    matches!(
        s,
        "fresh" | "carried_base_sync" | "carried_docs_only" | "carried_subset"
    ) || (s.starts_with("carried_interdiff(") && s.ends_with(')'))
}

fn verdict_row_ok(v: &Value) -> bool {
    v.is_object()
        && matches!(
            v.get("verdict").and_then(Value::as_str),
            Some("reviewed" | "stale" | "refused" | "errored" | "absent")
        )
        && matches!(
            v.get("producer").and_then(Value::as_str),
            Some("github_app" | "local_attestation")
        )
        && v.get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| !n.is_empty())
}

fn verdicts_as_stored(data: &Value) -> Vec<Value> {
    let Some(verdicts) = data.get("verdicts").and_then(Value::as_array) else {
        return Vec::new();
    };
    verdicts
        .iter()
        .filter(|v| v.is_object())
        .map(|v| {
            let mut row = v.clone();
            if !matches!(
                row.get("verdict").and_then(Value::as_str),
                Some("reviewed" | "stale")
            ) {
                if let Some(obj) = row.as_object_mut() {
                    obj.remove("freshness");
                }
            }
            row
        })
        .collect()
}

fn stale_verdicts(verdicts: &[Value]) -> Vec<Value> {
    verdicts
        .iter()
        .filter(|v| {
            matches!(
                v.get("verdict").and_then(Value::as_str),
                Some("reviewed" | "stale")
            ) && v.get("freshness").and_then(Value::as_str) == Some("stale")
        })
        .map(|v| {
            json!({
                "name": v.get("name").cloned().unwrap_or(Value::Null),
                "producer": v.get("producer").cloned().unwrap_or(Value::Null),
                "reviewed_sha": v.get("reviewed_sha").cloned().unwrap_or(Value::Null),
                "freshness": v.get("freshness").cloned().unwrap_or(Value::Null),
            })
        })
        .collect()
}

fn tiling_chain(data: &Value) -> Vec<String> {
    match data.get("range_tiling") {
        Some(t) if t.get("tiled").and_then(Value::as_bool) == Some(true) => t
            .get("chain_heads")
            .and_then(Value::as_array)
            .map(|heads| {
                heads
                    .iter()
                    .filter_map(|h| h.as_str())
                    .filter(|h| !h.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// One known outcome from validated per-reviewer verdicts; None fails closed.
fn derive_review_state(
    coverage: &str,
    verdicts: &[Value],
    chain: &[String],
    approval_satisfies: bool,
    rounds_exhausted: bool,
    fail_at_head: bool,
) -> Option<&'static str> {
    if coverage == "unknown" {
        return None;
    }
    // A fail with open findings stores no verdict, so only its flag can vouch
    // for an empty list. Any other empty list names no state.
    if (verdicts.is_empty() && !fail_at_head) || verdicts.iter().any(|v| !verdict_row_ok(v)) {
        return None;
    }
    if rounds_exhausted && coverage == "covered" {
        return Some("reviewed");
    }
    // A human GitHub approval counts only when the flag is on AND the
    // approver is provably not the PR author; `author_approval` absent reads
    // as the exclude side, the fail-closed direction.
    let human_counts = |v: &Value| {
        v.get("human_approval").and_then(Value::as_bool) != Some(true)
            || (approval_satisfies
                && v.get("author_approval").and_then(Value::as_bool) == Some(false))
    };
    let reviewed = verdicts.iter().any(|v| {
        v.get("verdict").and_then(Value::as_str) == Some("reviewed")
            && human_counts(v)
            && (counted_freshness(v.get("freshness").unwrap_or(&Value::Null))
                || v.get("reviewed_sha")
                    .and_then(Value::as_str)
                    .is_some_and(|sha| chain.iter().any(|c| c.as_str() == sha)))
    });
    let refusal_owed = verdicts.iter().any(|v| {
        v.get("verdict").and_then(Value::as_str) == Some("refused")
            && v.get("required").and_then(Value::as_bool) != Some(false)
    });
    Some(crate::loopcheck::ReviewState::from_evidence(reviewed, refusal_owed, fail_at_head).word())
}

/// Shape one event and invalidate any unproven covered verdict.
fn shape_review_coverage(data: &Value, head: Option<&str>, approval_satisfies: bool) -> Value {
    let mut shaped = data.clone();
    let verdicts = verdicts_as_stored(data);
    let stale = stale_verdicts(&verdicts);
    let chain = tiling_chain(data);
    let spent = data.get("rounds_exhausted").and_then(Value::as_bool) == Some(true);
    let coverage_word = data.get("coverage").and_then(Value::as_str).unwrap_or("");
    let fail_at_head = data.get("fail_at_head").and_then(Value::as_bool) == Some(true);
    let state = derive_review_state(
        coverage_word,
        &verdicts,
        &chain,
        approval_satisfies,
        spent,
        fail_at_head,
    );
    let obj = shaped.as_object_mut().expect("row is an object");
    obj.insert("verdicts".into(), Value::Array(verdicts.clone()));
    obj.insert("stale_verdicts".into(), Value::Array(stale));
    match state {
        Some(s) => {
            obj.insert("review_state".into(), json!(s));
        }
        None => {
            obj.remove("review_state");
        }
    }
    if coverage_word != "covered" || spent {
        return shaped;
    }
    let raw = data.get("verdicts").and_then(Value::as_array);
    let malformed =
        raw.is_none_or(|r| r.is_empty() || r.iter().any(|v| !v.is_object() || !verdict_row_ok(v)));
    let reviewed: Vec<&Value> = verdicts
        .iter()
        .filter(|v| v.get("verdict").and_then(Value::as_str) == Some("reviewed"))
        .collect();
    let valid = reviewed
        .iter()
        .filter(|v| {
            counted_freshness(v.get("freshness").unwrap_or(&Value::Null))
                || v.get("reviewed_sha")
                    .and_then(Value::as_str)
                    .is_some_and(|sha| chain.iter().any(|c| c.as_str() == sha))
        })
        .count();
    if malformed || reviewed.is_empty() || valid != reviewed.len() {
        shaped["coverage"] = json!("uncovered");
    }
    let _ = head;
    shaped
}

/// Latest `review_coverage` data for a PR across both journals: the project
/// and global logs scoped by the repo slug. Newest ts wins; a
/// same-ts tie takes the SAFER word (the uncovered one).
fn latest_coverage_row(cwd: &Path, inputs: &ReviewInputs, pr: u64) -> (Option<Value>, String) {
    // A row for this PR carries its number's digits; the substring test
    // skips the JSON parse of every other PR's rows on each status read.
    let pr_digits = pr.to_string();
    let aliases = crate::backlog::pr_link::repo_alias_map(Some(cwd));
    let scan = |journal: &Path, repo_scope: Option<&str>| -> (Option<Value>, String) {
        let query = crate::event_store::EventQuery {
            pr_number: i64::try_from(pr).ok(),
            ..crate::event_store::EventQuery::of_types(&["review_coverage"])
        };
        let text = crate::event_store::journal_text_matching(journal, &query);
        let mut latest: Option<Value> = None;
        let mut latest_ts = String::new();
        for line in text.lines() {
            if !line.contains("review_coverage") || !line.contains(pr_digits.as_str()) {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if ev.get("type").and_then(Value::as_str) != Some("review_coverage") {
                continue;
            }
            let data = ev.get("data").cloned().unwrap_or(Value::Null);
            if !data.is_object() {
                continue;
            }
            if data.get("pr").and_then(Value::as_i64) != Some(pr as i64) {
                continue;
            }
            if let Some(slug) = repo_scope {
                if let Some(recorded) = data.pointer("/repo").and_then(Value::as_str) {
                    if !crate::backlog::pr_link::same_repo_slug(
                        recorded.trim_start_matches("github.com/"),
                        slug.trim_start_matches("github.com/"),
                        &aliases,
                    ) {
                        continue;
                    }
                } else if journal == inputs.global_events {
                    continue;
                }
            }
            latest = Some(data);
            latest_ts = ev
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        (latest, latest_ts)
    };
    let (mut best, mut best_ts) = scan(&inputs.project_events, Some(inputs.repo_slug.as_str()));
    let (other, other_ts) = scan(&inputs.global_events, Some(inputs.repo_slug.as_str()));
    let covered = |v: &Option<Value>| {
        v.as_ref()
            .and_then(|d| d.get("coverage"))
            .and_then(Value::as_str)
            == Some("covered")
    };
    if other.is_some()
        && (best.is_none()
            || other_ts > best_ts
            || (other_ts == best_ts && !covered(&other) && covered(&best)))
    {
        best = other;
        best_ts = other_ts;
    }
    (best, best_ts)
}

/// The overtaken read on timestamps: parse both sides, and when either
/// fails to parse, fall back to the raw strings - a malformed line fails
/// quiet, never panics, and the lexical order still decides.
fn ts_after(ts: &str, row_ts: &str, row_at: Option<i64>) -> bool {
    match (row_at, crate::event_store::parse_rfc3339_ms(ts)) {
        (Some(base), Some(other)) => other > base,
        _ => ts > row_ts,
    }
}

/// Whether a head-matching stored NO row was overtaken by a later in-scope
/// attestation at the same head. Any verdict overtakes: a later fail moved
/// the round and the count the row reports.
fn uncovered_row_overtaken(data: &Value, row_ts: &str, inputs: &ReviewInputs, head: &str) -> bool {
    if head.is_empty() || row_ts.is_empty() {
        return false;
    }
    let word = data.get("coverage").and_then(Value::as_str).unwrap_or("");
    let posture_satisfied = data
        .pointer("/review_posture/posture_satisfied")
        .and_then(Value::as_bool);
    let stored_no = word == "uncovered" || (word == "covered" && posture_satisfied == Some(false));
    if !stored_no || data.get("head_sha").and_then(Value::as_str) != Some(head) {
        return false;
    }
    let row_at = crate::event_store::parse_rfc3339_ms(row_ts);
    let later = |journal: &Path, repo_scope: Option<&str>| -> bool {
        let query = crate::event_store::EventQuery {
            head_sha: Some(head.to_string()),
            ..crate::event_store::EventQuery::of_types(&["review_attestation"])
        };
        let text = crate::event_store::journal_text_matching(journal, &query);
        for line in text.lines() {
            let Ok(ev) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let data = ev.get("data").cloned().unwrap_or(Value::Null);
            if data.get("head_sha").and_then(Value::as_str) != Some(head) {
                continue;
            }
            if let Some(slug) = repo_scope {
                if data.get("repo").and_then(Value::as_str) != Some(slug) {
                    continue;
                }
            }
            let ts = ev
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let after = ts_after(&ts, row_ts, row_at);
            if after {
                return true;
            }
        }
        false
    };
    later(&inputs.project_events, None)
        || later(&inputs.global_events, Some(inputs.repo_slug.as_str()))
}

const PIN_PREFIX: &str = "coverage row pinned to ";

fn pinned_note(row: &Value, ts: &str) -> String {
    let word = row.get("coverage").and_then(Value::as_str).unwrap_or("");
    if !matches!(word, "uncovered" | "unknown") {
        return String::new();
    }
    let Some(sha) = row
        .get("head_sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return String::new();
    };
    let when = if ts.is_empty() {
        String::new()
    } else {
        format!(" at {ts}")
    };
    format!("{PIN_PREFIX}{}{}", &sha[..sha.len().min(9)], when)
}

fn split_pin_note(note: &str) -> (String, String) {
    let parts: Vec<&str> = note
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let pins: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| p.starts_with(PIN_PREFIX))
        .collect();
    let rest: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| !p.starts_with(PIN_PREFIX))
        .collect();
    (rest.join("; "), pins.join("; "))
}

/// Whether a shaped row's stored `review_posture.posture` names a rung
/// other than the one `review.posture` currently resolves to - raised or
/// lowered, either direction stales the row's `posture_satisfied`. A row
/// with no `review_posture` object answers false: that gap is
/// `recompute_postureless`'s question, not this one.
pub(crate) fn posture_rung_changed(data: Option<&Value>, current: &str) -> bool {
    data.and_then(|d| d.pointer("/review_posture/posture"))
        .and_then(Value::as_str)
        .is_some_and(|stored| stored != current)
}

/// The `review_coverage` verdict for a PR: the latest event row, shaped
/// against the head, recomputed at most ONCE through the producer command when
/// `recompute` is set and the row is absent, head-mismatched, unknown,
/// stamped under a since-changed review.posture, or overtaken. Event-read
/// failures degrade to the unknown sentinel.
pub(crate) fn read_review_coverage(
    cwd: &Path,
    pr: u64,
    head: Option<&str>,
    recompute: bool,
    recompute_postureless: bool,
) -> Value {
    let inputs = resolve_review_inputs(cwd, None, None, None, None, None);
    let approval_satisfies = inputs.approval_satisfies;
    let (raw, raw_ts) = latest_coverage_row(cwd, &inputs, pr);
    let mut note = String::new();
    let mut data = raw
        .as_ref()
        .map(|d| shape_review_coverage(d, head, approval_satisfies));
    if recompute {
        let ev_head = raw
            .as_ref()
            .and_then(|d| d.get("head_sha"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mismatch =
            head.is_some() && raw.is_some() && !ev_head.is_empty() && head != Some(ev_head);
        let unusable = data.as_ref().is_some_and(|d| {
            d.get("coverage").and_then(Value::as_str) == Some("unknown")
                || (d.get("coverage").and_then(Value::as_str) == Some("covered")
                    && !d
                        .as_object()
                        .is_some_and(|o| o.contains_key("review_posture"))
                    && recompute_postureless)
        });
        // A row stamped under an earlier review.posture carries that rung's
        // own `posture_satisfied`, which an operator changing the rung never
        // retouches on its own. The live rung is cheap (no gh read), so
        // every recompute attempt checks it.
        let current_posture =
            crate::loopcheck::posture::resolve_posture_config(&inputs.settings).value;
        let posture_stale = posture_rung_changed(data.as_ref(), &current_posture);
        let overtaken = raw
            .as_ref()
            .map(|d| uncovered_row_overtaken(d, &raw_ts, &inputs, head.unwrap_or("")))
            .unwrap_or(false);
        if raw.is_none() || mismatch || unusable || posture_stale || overtaken {
            let mut args = vec![
                "--cwd".to_string(),
                cwd.display().to_string(),
                "--pr".to_string(),
                pr.to_string(),
            ];
            if let Some(h) = head.filter(|h| !h.is_empty()) {
                args.push("--head".into());
                args.push(h.to_string());
            }
            let (code, stdout) = crate::loopcheck::run_review_coverage_capture(&args);
            if matches!(code, 0 | 3 | 4) {
                let (fresh, fresh_ts) = latest_coverage_row(cwd, &inputs, pr);
                if let Some(f) = fresh.as_ref() {
                    data = Some(shape_review_coverage(f, head, approval_satisfies));
                    note = "recomputed".to_string();
                    if code == 4 {
                        let why = serde_json::from_str::<Value>(&stdout)
                            .ok()
                            .and_then(|p| {
                                p.get("reason").and_then(Value::as_str).map(str::to_string)
                            })
                            .unwrap_or_else(|| "gh read failed (exit 4)".into());
                        note = format!("recompute degraded to unknown: {why}");
                    }
                    let pin = data
                        .as_ref()
                        .map(|d| pinned_note(d, &fresh_ts))
                        .unwrap_or_default();
                    return finish(data, &note, &pin);
                }
                note = "recompute produced no row".to_string();
                // GitHub answered and no row is on record: that is no review,
                // not a failed read. Exit 4 is the failed read.
                let absent = (code != 4).then(|| {
                    json!({
                        "coverage": "uncovered",
                        "reviewed_count": 0,
                        "stale_verdicts": [],
                        "verdicts": [],
                        "reason": note,
                    })
                });
                return finish(absent, &note, "");
            }
            let why = stdout
                .trim()
                .lines()
                .last()
                .unwrap_or("recompute failed")
                .to_string();
            note = format!("recompute unavailable: {why}");
            if data.is_none() {
                data = Some(json!({
                    "coverage": "unknown",
                    "reviewed_count": 0,
                    "stale_verdicts": [],
                    "verdicts": [],
                    "reason": why,
                }));
            }
        }
    }
    let pin = data
        .as_ref()
        .map(|d| pinned_note(d, &raw_ts))
        .unwrap_or_default();
    finish(data, &note, &pin)
}

/// The answer for a coverage probe that never returned a row.
pub(crate) fn coverage_unknown() -> Value {
    finish(None, "", "")
}

/// The shaped dict `run_status` reads: the producer's counts, the round
/// budget keys verbatim, and the recompute/pin notes split onto their own
/// keys. `latest` may be None: the read failed, and the answer is the
/// unknown sentinel with its own note, never a synthesized row.
fn finish(data: Option<Value>, note: &str, pin: &str) -> Value {
    let Some(latest) = data else {
        return json!({
            "coverage": "unknown",
            "reviewed_count": Value::Null,
            "self_attested_count": Value::Null,
            "head_sha": Value::Null,
            "stale_verdicts": [],
            "note": "coverage probe failed",
        });
    };
    let mut shaped = json!({
        "coverage": latest.get("coverage").cloned().unwrap_or(json!("unknown")),
        "reviewed_count": latest.get("reviewed_count").cloned().unwrap_or(Value::Null),
        "passed_count": latest.get("passed_count").cloned().unwrap_or(Value::Null),
        "self_attested_count": latest.get("self_attested_count").cloned().unwrap_or(Value::Null),
        "head_sha": latest.get("head_sha").cloned().unwrap_or(Value::Null),
        "stale_verdicts": latest.get("stale_verdicts").cloned().unwrap_or(json!([])),
    });
    let obj = shaped.as_object_mut().unwrap();
    for key in ["rounds_used", "rounds_max", "rounds_exhausted"] {
        if latest.get(key).is_some_and(|v| !v.is_null()) {
            obj.insert(key.into(), latest.get(key).cloned().unwrap());
        }
    }
    if let Some(reason) = latest
        .get("reason")
        .filter(|r| !r.is_null() && r.as_str() != Some(""))
    {
        obj.insert("reason".into(), reason.clone());
    }
    if let Some(state) = latest.get("review_state").filter(|s| {
        matches!(
            s.as_str(),
            Some("reviewed" | "unreviewed" | "reviewer_refused" | "findings_open")
        )
    }) {
        obj.insert("review_state".into(), state.clone());
    }
    if let Some(verdicts) = latest.get("verdicts") {
        obj.insert("verdicts".into(), verdicts.clone());
    }
    // The coverage gate's posture ladder reads the producer's verdict off
    // this row; dropping it here would read every stored row as legacy.
    if let Some(posture) = latest.get("review_posture").filter(|p| !p.is_null()) {
        obj.insert("review_posture".into(), posture.clone());
    }
    let joined = format!("{note}; {pin}");
    let (recompute_note, pin_note) = split_pin_note(&joined);
    let recompute_note = recompute_note.trim();
    let pin_note = pin_note.trim();
    if !recompute_note.is_empty() {
        obj.insert("recompute".into(), json!(recompute_note));
    }
    if !pin_note.is_empty() {
        obj.insert("coverage_pin".into(), json!(pin_note));
    }
    shaped
}

// ---------------------------------------------------------------------------
// The review-lane predicate
// ---------------------------------------------------------------------------

/// Whether review is required for this PR: a configured lane, OR the
/// person gate (review.human = always owes an approval whatever else is
/// configured), OR the self-review floor for a code payload on a stock
/// install. Fail-closed. `head` keys the payload memo. None accepts a memo
/// kept for any head.
pub(crate) fn review_lane(cwd: &Path, pr: u64, head: Option<&str>) -> bool {
    let inputs = resolve_review_inputs(cwd, None, None, None, None, None);
    match lane_start(&inputs) {
        LaneStart::Required => true,
        LaneStart::Off => false,
        LaneStart::PayloadDecides => payload_is_code(cwd, pr, head),
    }
}

/// The config half of the lane predicate: what local inputs settle before any
/// PR read. `PayloadDecides` is the self-review floor, the one arm that needs
/// the PR's diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneStart {
    Required,
    Off,
    PayloadDecides,
}

pub(crate) fn lane_start(inputs: &ReviewInputs) -> LaneStart {
    if inputs.lane_configured || inputs.code_review_configured || inputs.human_required {
        return LaneStart::Required;
    }
    let floor_applies = crate::loopcheck::self_review_floor_applies(
        inputs.author_harness.as_deref(),
        inputs.author_harness_pinned_none,
    );
    if inputs.self_review_floor_on && floor_applies {
        LaneStart::PayloadDecides
    } else {
        LaneStart::Off
    }
}

/// The lane answer for the `lane` op. With `code_payload` set it answers for
/// a HYPOTHETICAL code payload and probes no PR: the config half and the
/// floor engagement only, which is what a caller that has no PR to classify
/// (the doctor pair check) needs.
pub(crate) fn lane_answer(cwd: &Path, code_payload: bool) -> bool {
    if !code_payload {
        return review_lane(cwd, 0, None);
    }
    let inputs = resolve_review_inputs(cwd, None, None, None, None, None);
    if inputs.lane_configured || inputs.code_review_configured || inputs.human_required {
        return true;
    }
    let floor_applies = crate::loopcheck::self_review_floor_applies(
        inputs.author_harness.as_deref(),
        inputs.author_harness_pinned_none,
    );
    inputs.self_review_floor_on && floor_applies
}

/// Whether the PR's diff carries a code payload: CODE iff any changed file
/// is not documentation. Fails closed: a failed read classifies as code, so
/// a degraded probe cannot bypass the floor. An empty surfaced diff is not
/// code: nothing to review, no gate.
///
/// The read stops at the first page that names a code file. With `head`
/// set, a CODE answer is kept per head, so the next refresh at that head
/// spends nothing. A docs answer is never kept: a push between the head read
/// and the file read could file docs under a code head and lift the floor.
pub(crate) fn payload_is_code(cwd: &Path, pr: u64, head: Option<&str>) -> bool {
    payload_read(cwd, pr, head).unwrap_or(true)
}

/// [`payload_is_code`] with the failed read kept apart: None means the file
/// list did not answer, so a caller can say so instead of naming a code
/// payload nobody saw.
pub(crate) fn payload_read(cwd: &Path, pr: u64, head: Option<&str>) -> Option<bool> {
    let url = git_origin_url(cwd)?;
    let slug = crate::merge_gates::repo_slug_from_origin(&url)?;
    // `@` cannot occur in a GitHub owner or repo name, so PR 7 of `o/r`
    // never shares a prefix with PR 1 of `o/r-7`.
    let prefix = super::memo::memo_prefix(&slug, pr);
    let memo = head
        .filter(|h| !h.is_empty())
        .map(|h| format!("{prefix}{h}"));
    // With no head, a code answer kept for any head of this PR serves. It can
    // only err toward code (a push that removed every code file), which
    // fails closed, the same way a failed read does.
    let kept = match &memo {
        Some(name) => super::memo::read(cwd, PAYLOAD_MEMO, name) == Some(Value::Bool(true)),
        None => super::memo::any_true(cwd, PAYLOAD_MEMO, &prefix),
    };
    if kept {
        return Some(true);
    }
    for page in 1..=10 {
        let path = format!("repos/{slug}/pulls/{pr}/files?per_page=100&page={page}");
        let args = ["api", path.as_str()];
        let bound = std::time::Duration::from_secs(crate::bounded_cmd::NET_SECS);
        let body = match crate::gate::gh_curl::get(cwd, &args, bound) {
            Some((_, body, _)) => body,
            None => {
                let mut cmd = std::process::Command::new("gh");
                cmd.args(args).current_dir(cwd);
                let out = crate::gh_budget::output(cmd).ok()?;
                if !out.status.success() {
                    return None;
                }
                String::from_utf8_lossy(&out.stdout).into_owned()
            }
        };
        let rows = serde_json::from_str::<Value>(&body).ok()?;
        let list = rows.as_array()?;
        let code = list
            .iter()
            .filter_map(|r| r.get("filename").and_then(Value::as_str))
            .any(|p| !crate::loopcheck::is_documentation_path(p));
        if code {
            if let Some(name) = &memo {
                super::memo::write(cwd, PAYLOAD_MEMO, name, &Value::Bool(true), Some(&prefix));
            }
            return Some(true);
        }
        if list.len() < 100 {
            break;
        }
    }
    Some(false)
}

const PAYLOAD_MEMO: &str = super::memo::PAYLOAD_CODE;

pub(crate) fn git_origin_url(cwd: &Path) -> Option<String> {
    if let Some(url) = crate::paths::configured_origin_url(cwd) {
        return Some(url);
    }
    let out = fno_proto::git::git_in(cwd)
        .args(["remote", "get-url", "origin"])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

// ---------------------------------------------------------------------------
// Review activity: the registered hold, then the worktree probe
// ---------------------------------------------------------------------------

const REVIEW_IN_FLIGHT: &str = "review_in_flight";
const REVIEW_HOLD_UNREADABLE: &str = "review_hold_unreadable";

/// Does this `review_hold` reason say a review of `head` is running? A hold
/// on an older head, a dirty worktree and an unreadable hold all answer false.
pub(crate) fn review_runs_at(reason: &str, head: &str) -> bool {
    !head.is_empty()
        && reason.starts_with(REVIEW_IN_FLIGHT)
        && reason.contains(&format!(" at {head}. "))
}

/// Did the hold record itself fail to read?
pub(crate) fn review_hold_unread(reason: &str) -> bool {
    reason.starts_with(REVIEW_HOLD_UNREADABLE)
}
const WORKTREE_DIRTY: &str = "worktree_dirty";
const WORKTREE_HEAD_MISMATCH: &str = "worktree_head_mismatch";
const WORKTREE_PROBE_FAILED: &str = "worktree_probe_failed";

fn not_reached(note: &str) -> Value {
    json!({"probed": false, "path": null, "dirty": null, "head": null, "note": note})
}

/// Is a review of `branch` in flight? The TTL claim first, then the derived
/// worktree probe. A dead instrument blocks; absence after a run probe clears.
pub(crate) fn review_activity(cwd: &Path, branch: &str, pr_head: &str) -> Value {
    let activity = |blocker: &str, detail: &str, hold: Value, worktree: Value| {
        json!({
            "blocker": blocker,
            "detail": detail,
            "hold": hold,
            "worktree": worktree,
        })
    };
    if branch.is_empty() {
        return activity(
            "",
            "",
            Value::Null,
            not_reached("no head branch on the PR read"),
        );
    }
    let key = format!("review:branch:{branch}");
    // A direct store read, not `claims::status`: the wrapper eprints the
    // claim-status command's diagnostic on a failed read, and this probe stays
    // silent, the way the Python claim_status never printed on the way to
    // Corrupted (the review_hold check_corrupted_hold golden is one line).
    let (state, record) = match crate::claim_store::read(&key, None) {
        Ok(Some(record)) => (
            crate::claim_commands::status_verdict(&record).0,
            Some(record),
        ),
        Ok(None) => (crate::claims::ClaimState::Free, None),
        Err(_) => (crate::claims::ClaimState::Corrupted, None),
    };
    let hold_json = || -> Value {
        record
            .as_ref()
            .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
            .unwrap_or(Value::Null)
    };
    match state {
        crate::claims::ClaimState::Corrupted => {
            return activity(
                REVIEW_HOLD_UNREADABLE,
                // Python read `status.get('error', 'unknown error')`; the
                // corrupted status never carried the key, so the fallback is
                // the constant the parity golden pins.
                &format!(
                    "review hold on {branch} could not be parsed (unknown error); \
                     refusing to assume unheld"
                ),
                hold_json(),
                not_reached("not reached"),
            );
        }
        crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect => {
            let holder = record
                .as_ref()
                .map(|r| r.holder.clone())
                .unwrap_or_default();
            let head = record
                .as_ref()
                .map(|r| &r.metadata)
                .and_then(|m| m.get("head_sha"))
                .and_then(Value::as_str)
                .unwrap_or("an unrecorded head")
                .to_string();
            return activity(
                REVIEW_IN_FLIGHT,
                &format!(
                    "a review is in flight on {branch}: held by {holder} at {head}. Merging \
now ships the code the review is still fixing. Clear it with `fno do pr review-hold release --branch {branch}` once the review has landed its findings. A clean re-review clears it on its own, through the attestation."
                ),
                hold_json(),
                not_reached("not reached"),
            );
        }
        crate::claims::ClaimState::Stale => {
            let holder = record
                .as_ref()
                .map(|r| r.holder.clone())
                .unwrap_or_else(|| "unknown".into());
            eprintln!(
                "note: review hold on {branch} expired (holder {holder}, expires_at {}); it no longer blocks. \
A review hold is a lease: it lapses on its TTL whether or not the holder session still runs.",
                record.as_ref().and_then(|r| r.expires_at).map(|v| v.to_string()).unwrap_or_else(|| "null".into())
            );
            // Ages out, but never silently: a lane that clears with no
            // receipt is indistinguishable from one that was never held.
            // Same envelope the Python `_emit_expired` writes, through the
            // claims audit writer (Branch-A parity, claims.rs:782).
            crate::claims::emit_audit_event(
                None,
                "review_hold_expired",
                serde_json::Map::from_iter([
                    ("key".to_string(), json!(key)),
                    ("holder".to_string(), json!(holder)),
                    (
                        "head_sha".to_string(),
                        json!(record
                            .as_ref()
                            .and_then(|r| r.metadata.get("head_sha"))
                            .and_then(Value::as_str)
                            .unwrap_or("")),
                    ),
                    (
                        "expires_at".to_string(),
                        json!(record.as_ref().and_then(|r| r.expires_at)),
                    ),
                ]),
            );
            let _ = crate::claims::release(
                &key,
                record.as_ref().map(|r| r.holder.as_str()).unwrap_or(""),
                None,
                None,
            );
        }
        crate::claims::ClaimState::Free => {}
    }
    let (blocker, detail, reading) = worktree_probe(cwd, branch, pr_head);
    let hold = if state == crate::claims::ClaimState::Stale {
        hold_json()
    } else {
        Value::Null
    };
    activity(blocker.as_deref().unwrap_or(""), &detail, hold, reading)
}

/// Why the checkouts could not be read, for the probe's note.
struct NotListed(String);

/// The checkout on `branch` and its commit: from git's own files, else from
/// `git worktree list`.
fn local_checkout(cwd: &Path, branch: &str) -> Result<Option<WorktreeEntry>, NotListed> {
    match crate::pr_worktree::resolve_from_files(cwd, branch) {
        Some(None) => return Ok(None),
        Some(Some(path)) => {
            let name = format!("refs/heads/{branch}");
            if let Some(head) = crate::pr_worktree::ref_from_files(cwd, &name) {
                return Ok(Some(WorktreeEntry {
                    path: path.to_string_lossy().into_owned(),
                    head: Some(head),
                    branch: Some(branch.to_string()),
                }));
            }
        }
        None => {}
    }
    let listed = fno_proto::git::git_in(cwd)
        .args(["worktree", "list", "--porcelain"])
        .output_bounded(LOCAL_SECS)
        .map_err(|_| NotListed("git worktree list could not run".into()))?;
    if !listed.status.success() {
        let err = String::from_utf8_lossy(&listed.stderr);
        let note = err.trim().lines().next();
        return Err(NotListed(
            note.unwrap_or("git worktree list failed").to_string(),
        ));
    }
    Ok(
        parse_worktree_list(&String::from_utf8_lossy(&listed.stdout))
            .into_iter()
            .find(|e| e.branch.as_deref() == Some(branch) && Path::new(&e.path).is_dir()),
    )
}

/// The derived layer: `(blocker, detail, reading)`. A failed enumeration
/// blocks; a run that matches no worktree clears.
fn worktree_probe(
    cwd: &Path,
    branch: &str,
    pr_head: &str,
) -> (Option<&'static str>, String, Value) {
    let mut reading =
        json!({"probed": false, "path": null, "dirty": null, "head": null, "note": ""});
    let matched = match local_checkout(cwd, branch) {
        Ok(matched) => matched,
        Err(NotListed(note)) => {
            let detail = format!(
                "worktree probe could not run: {note}; refusing to assume nothing is in flight"
            );
            reading["note"] = json!(note);
            return (Some(WORKTREE_PROBE_FAILED), detail, reading);
        }
    };
    reading["probed"] = json!(true);
    let Some(matched) = matched else {
        reading["note"] = json!("no local worktree on this branch");
        return (None, String::new(), reading);
    };
    reading["path"] = json!(matched.path);
    reading["head"] = json!(matched.head.clone().unwrap_or_default());
    if let Some(fields) = bound_manifest_reading(&matched.path).as_object() {
        for (key, value) in fields {
            reading[key.as_str()] = value.clone();
        }
    }
    let Ok(status) = fno_proto::git::git_at(&matched.path)
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(cwd)
        .output_bounded(LOCAL_SECS)
    else {
        reading["probed"] = json!(false);
        reading["note"] = json!("git status could not run");
        return (
            Some(WORKTREE_PROBE_FAILED),
            "worktree probe could not run: git status could not run".into(),
            reading,
        );
    };
    if !status.status.success() {
        reading["probed"] = json!(false);
        let note = String::from_utf8_lossy(&status.stderr);
        let note = note.trim().lines().next().unwrap_or("git status failed");
        reading["note"] = json!(note);
        return (
            Some(WORKTREE_PROBE_FAILED),
            format!("worktree probe could not read {}: {note}", matched.path),
            reading,
        );
    }
    let dirty = !String::from_utf8_lossy(&status.stdout).trim().is_empty();
    reading["dirty"] = json!(dirty);
    if dirty {
        return (
            Some(WORKTREE_DIRTY),
            format!(
                "{} carries uncommitted changes to tracked files; merging would ship the code without them",
                matched.path
            ),
            reading,
        );
    }
    let local_head = matched.head.clone().unwrap_or_default();
    if !pr_head.is_empty() && !local_head.is_empty() && local_head != pr_head {
        // A clean worktree whose HEAD is an ancestor of the PR head ships
        // nothing less than the PR: the merge lands what the branch already
        // contains. Only a commit the merge would drop stays a mismatch, and
        // a missing object is a probe failure, never a pass.
        match local_head_is_ancestor(&matched.path, &local_head, pr_head) {
            Ok(true) => reading["behind_pr_head"] = json!(true),
            Ok(false) => {
                return (
                    Some(WORKTREE_HEAD_MISMATCH),
                    format!(
                        "{} is at {local_head} but the PR would merge {pr_head}; the local branch is not what this merge lands",
                        matched.path
                    ),
                    reading,
                )
            }
            Err(note) => {
                return (
                    Some(WORKTREE_PROBE_FAILED),
                    format!("worktree probe could not read {}: {note}", matched.path),
                    reading,
                )
            }
        }
    }
    (None, String::new(), reading)
}

/// `Ok(true)` when `local_head` is an ancestor of `pr_head`: git's own
/// merge-base answer, exit 0. Exit 1 reads `Ok(false)`; any other exit is
/// `Err` with git's first stderr line, which the probe reports as a probe
/// failure.
fn local_head_is_ancestor(path: &str, local_head: &str, pr_head: &str) -> Result<bool, String> {
    let out = fno_proto::git::git_at(path)
        .args(["merge-base", "--is-ancestor", local_head, pr_head])
        .output_bounded(LOCAL_SECS)
        .map_err(|e| format!("git merge-base could not run: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => {
            let note = String::from_utf8_lossy(&out.stderr);
            let note = note
                .trim()
                .lines()
                .next()
                .unwrap_or("git merge-base failed");
            Err(note.to_string())
        }
    }
}

/// The matched worktree's bound target manifest, through the shared reader:
/// canonical state-path resolution plus the hardened finalize parse, with
/// the trusted merge posture as additive provenance.
fn bound_manifest_reading(matched_path: &str) -> Value {
    let mut reading = json!({
        "manifest_path": Value::Null,
        "harness_session_id": Value::Null,
        "authority_note": json!("matched worktree; no readable target manifest"),
        "auto_merge_approved": Value::Null,
        "auto_merge_source": Value::Null,
    });
    match read_bound_manifest(Path::new(matched_path)) {
        BoundRead::None => {}
        BoundRead::Unreadable(why) => {
            reading["authority_note"] = json!(format!("bound target manifest unreadable: {why}"));
        }
        BoundRead::Read(bound) => {
            reading["manifest_path"] = json!(bound.manifest_path.display().to_string());
            reading["harness_session_id"] = bound
                .session
                .clone()
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            reading["authority_note"] = json!(if bound.live {
                "live target manifest"
            } else {
                "newest archived target manifest"
            });
            reading["auto_merge_approved"] =
                bound.approved.map(|b| json!(b)).unwrap_or(Value::Null);
            reading["auto_merge_source"] = bound
                .source
                .clone()
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
        }
    }
    reading
}

#[cfg(test)]
#[path = "shape_review_coverage_tests.rs"]
mod shape_review_coverage_tests;

#[cfg(test)]
#[path = "overtaken_ts_tests.rs"]
mod overtaken_ts_tests;

/// The worktree probe's ancestor rule, on a real git repo: an ancestor
/// worktree reads clear with `behind_pr_head`, an ahead worktree still
/// mismatches, and a missing PR head object is a probe failure.
#[cfg(test)]
#[path = "worktree_probe_tests.rs"]
mod worktree_probe_tests;
