//! Run-row helpers shared by the run writers and readers: the UTC stamp, the
//! session-list shape, and the PR -> sessions join over the event store's run
//! rows. The ledger file and its writers are gone; the event store holds the
//! history.

use serde_json::{json, Value};
use std::path::Path;

const UNRESOLVED: &str = "unresolved:no-harness-session";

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
