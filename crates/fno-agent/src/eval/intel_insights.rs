//! The insights layer over the fold's rows: the two drops, the substantive
//! gate, the populations block, the per-day and activity series, the
//! idle-gated blake3 sample, and the categories post-process. Pure functions
//! over [`crate::intel::SessionRow`] (at fold time) and over the saved fold
//! JSON (post-process). No transcript is read here, and no model runs here.

use crate::intel::SessionRow;
use chrono::{TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A session is idle when its transcript has been untouched this long.
pub(crate) const IDLE_SECS: u64 = 1800;

/// True when the only turns a session saw are keepalive pings and harness
/// machinery: the cache warmer and nothing else.
pub(crate) fn is_keepalive_only(counters: &BTreeMap<&'static str, u64>) -> bool {
    if counters.get("keepalive").copied().unwrap_or(0) == 0 {
        return false;
    }
    counters
        .iter()
        .all(|(label, count)| *label == "keepalive" || label.starts_with("harness_") || *count == 0)
}

/// The rows the fold read but does not report: keepalive-only sessions and
/// the intel run's own session.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Dropped {
    pub(crate) keepalive_only: usize,
    pub(crate) self_dropped: usize,
}

pub(crate) fn drop_rows(rows: Vec<SessionRow>, own: Option<&str>) -> (Vec<SessionRow>, Dropped) {
    let mut dropped = Dropped::default();
    let kept = rows
        .into_iter()
        .filter(|row| {
            if is_keepalive_only(&row.counters) {
                dropped.keepalive_only += 1;
                return false;
            }
            if let Some(own) = own {
                if crate::claims::same_session_id(own, &row.session) {
                    dropped.self_dropped += 1;
                    return false;
                }
            }
            true
        })
        .collect();
    (kept, dropped)
}

/// The substantive gate: `operator + unknown` turns of 2 or more and a
/// duration of 60 s or more. Turn counts include `unknown` because history
/// from before the mux witness has no witnessed turns at all; every
/// per-person measure elsewhere uses witnessed turns only.
pub(crate) fn is_substantive(operator_plus_unknown: u64, duration_s: Option<i64>) -> bool {
    operator_plus_unknown >= 2 && duration_s.is_some_and(|d| d >= 60)
}

pub(crate) fn populations(
    transcripts: usize,
    dropped: &Dropped,
    rows: &[SessionRow],
    eligible: Option<usize>,
    sampled: Option<usize>,
) -> Value {
    json!({
        "transcripts": transcripts,
        "dropped": {
            "keepalive_only": dropped.keepalive_only,
            "self": dropped.self_dropped,
        },
        "scanned": rows.len(),
        "attended": rows.iter().filter(|r| r.kind == "attended").count(),
        "substantive": rows.iter().filter(|r| r.substantive).count(),
        "eligible": eligible,
        "sampled": sampled,
        "judged": Value::Null,
    })
}

/// Summed activity over the scanned rows. A harness whose rows carry null
/// activity (no parser) is named under `unmeasured`, never folded in as 0.
pub(crate) fn activity_totals(rows: &[SessionRow]) -> Value {
    let mut tokens = crate::session_activity::Tokens::default();
    let mut lines = (0u64, 0u64);
    let mut tool_errors: BTreeMap<String, u64> = BTreeMap::new();
    let mut languages: BTreeMap<String, u64> = BTreeMap::new();
    let mut interruptions = 0u64;
    let mut unmeasured: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows {
        match (&row.tokens, &row.tool_errors, &row.languages) {
            (Some(t), Some(errs), Some(langs)) => {
                tokens.input += t.input;
                tokens.output += t.output;
                tokens.cache_read += t.cache_read;
                tokens.cache_write += t.cache_write;
                for (class, n) in errs {
                    *tool_errors.entry((*class).to_string()).or_insert(0) += n;
                }
                for (ext, n) in langs {
                    *languages.entry(ext.clone()).or_insert(0) += n;
                }
            }
            _ => {
                *unmeasured.entry(row.harness.to_string()).or_insert(0) += 1;
            }
        }
        if let Some(l) = &row.lines {
            lines.0 += l.added;
            lines.1 += l.removed;
        }
        interruptions += row.interruptions;
    }
    json!({
        "tokens": {
            "input": tokens.input,
            "output": tokens.output,
            "cache_read": tokens.cache_read,
            "cache_write": tokens.cache_write,
        },
        "lines": {"added": lines.0, "removed": lines.1},
        "tool_errors": tool_errors,
        "interruptions": interruptions,
        "languages": languages,
        "unmeasured": unmeasured,
    })
}

fn turn_epoch(raw: &str) -> Option<i64> {
    // One stamp parser for every series: the fold's ts_secs, so a naive
    // stamp counts in hours and daily exactly where it counts in response
    // time.
    crate::intel::ts_secs(raw).map(|s| s as i64)
}

/// The local hour of every witnessed operator turn, computed fresh each run
/// so a move across time zones cannot freeze an old bucket.
pub(crate) fn hours(rows: &[SessionRow]) -> Value {
    let mut buckets = [0u64; 24];
    for row in rows {
        for ts in &row.operator_turns {
            if let Some(secs) = turn_epoch(ts) {
                if let Some(dt) = chrono::Local.timestamp_opt(secs, 0).single() {
                    buckets[dt.hour() as usize] += 1;
                }
            }
        }
    }
    json!({
        "utc_offset": chrono::Local::now().offset().to_string(),
        "operator_turns": buckets,
    })
}

/// Response time over every kept gap: count, median, p90, and the seven
/// named buckets.
pub(crate) fn response_time(rows: &[SessionRow]) -> Value {
    let mut gaps: Vec<u64> = rows
        .iter()
        .flat_map(|r| r.response_s.iter().copied())
        .collect();
    gaps.sort();
    let pick = |frac: f64| -> Option<u64> {
        let n = gaps.len();
        if n == 0 {
            return None;
        }
        let idx = ((frac * (n - 1) as f64).round()) as usize;
        Some(gaps[idx])
    };
    let mut buckets: BTreeMap<&str, u64> = BTreeMap::new();
    let names = [
        ("2-10s", 2, 10),
        ("10-30s", 10, 30),
        ("30-60s", 30, 60),
        ("1-2m", 60, 120),
        ("2-5m", 120, 300),
        ("5-15m", 300, 900),
        ("15-60m", 900, 3600),
    ];
    for (name, lo, hi) in names {
        let n = gaps.iter().filter(|g| **g >= lo && **g < hi).count() as u64;
        buckets.insert(name, n);
    }
    // response_s only holds 2..=3600, but a defensive tail keeps the bucket
    // sum equal to n if the bounds ever widen.
    let tail = gaps.iter().filter(|g| **g >= 3600).count() as u64;
    *buckets.get_mut("15-60m").unwrap() += tail;
    json!({
        "n": gaps.len(),
        "median_s": pick(0.5),
        "p90_s": pick(0.9),
        "buckets": buckets,
    })
}

/// Sessions a person drove in parallel: when two of one session's witnessed
/// turns land within the window and a second session's turn falls between
/// them, the pair overlaps once.
pub(crate) fn parallel(rows: &[SessionRow]) -> Value {
    const WINDOW_S: i64 = 1800;
    let mut stream: Vec<(i64, &str)> = Vec::new();
    for row in rows {
        for ts in &row.operator_turns {
            if let Some(secs) = turn_epoch(ts) {
                stream.push((secs, row.session.as_str()));
            }
        }
    }
    stream.sort();
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    let mut by_session: HashMap<&str, Vec<i64>> = HashMap::new();
    for (secs, sid) in &stream {
        by_session.entry(sid).or_default().push(*secs);
    }
    for (sid, stamps) in &by_session {
        for pair in stamps.windows(2) {
            if pair[1] - pair[0] > WINDOW_S {
                continue;
            }
            let start = stream.partition_point(|(ts, _)| *ts <= pair[0]);
            let end = stream.partition_point(|(ts, _)| *ts < pair[1]);
            // Two turns in one epoch second invert the range; an empty gap
            // overlaps nothing.
            if start >= end {
                continue;
            }
            for (ts, other) in &stream[start..end] {
                if *other != *sid {
                    let key = if sid < other {
                        (sid.to_string(), other.to_string())
                    } else {
                        (other.to_string(), sid.to_string())
                    };
                    pairs.insert(key);
                    let _ = ts;
                }
            }
        }
    }
    let mut sessions: HashSet<&str> = HashSet::new();
    for (a, b) in &pairs {
        sessions.insert(a.as_str());
        sessions.insert(b.as_str());
    }
    json!({
        "window_s": WINDOW_S,
        "overlap_pairs": pairs.len(),
        "sessions": sessions.len(),
    })
}

/// Scanned sessions per local date and harness, plus the count of rows with
/// no `started` stamp, which land in no cell.
pub(crate) fn daily(rows: &[SessionRow]) -> (Vec<Value>, usize) {
    // output_tokens sums the present values; None means every row of the
    // cell was unmeasured, and the entry reads null.
    #[derive(Default)]
    struct Cell {
        sessions: u64,
        operator_turns: u64,
        tool_use: u64,
        output_tokens: Option<u64>,
    }
    let mut cells: BTreeMap<(String, String), Cell> = BTreeMap::new();
    let mut undated = 0usize;
    for row in rows {
        let Some(started) = &row.started else {
            undated += 1;
            continue;
        };
        let Some(secs) = turn_epoch(started) else {
            undated += 1;
            continue;
        };
        let Some(dt) = chrono::Local.timestamp_opt(secs, 0).single() else {
            undated += 1;
            continue;
        };
        let entry = cells
            .entry((dt.format("%Y-%m-%d").to_string(), row.harness.to_string()))
            .or_default();
        entry.sessions += 1;
        entry.operator_turns += row.operator_turns.len() as u64;
        entry.tool_use += row.tool_use as u64;
        if let Some(v) = row.tokens.as_ref().map(|t| t.output) {
            *entry.output_tokens.get_or_insert(0) += v;
        }
    }
    let series = cells
        .into_iter()
        .map(|((date, harness), cell)| {
            json!({
                "date": date,
                "harness": harness,
                "sessions": cell.sessions,
                "operator_turns": cell.operator_turns,
                "tool_use": cell.tool_use,
                "output_tokens": cell.output_tokens,
            })
        })
        .collect();
    (series, undated)
}

/// The blake3 rank: the same eligible set picks the same sample every run,
/// with no seed flag and no newest-day bias.
pub(crate) fn sample_rank(session: &str) -> [u8; 32] {
    *blake3::hash(session.as_bytes()).as_bytes()
}

pub(crate) fn pick_sample(eligible: &[&str], n: Option<usize>) -> HashSet<String> {
    let mut ranked: Vec<&str> = eligible.to_vec();
    ranked.sort_by(|a, b| sample_rank(a).cmp(&sample_rank(b)).then_with(|| a.cmp(b)));
    let keep = n.unwrap_or(ranked.len()).min(ranked.len());
    ranked.into_iter().take(keep).map(str::to_string).collect()
}

/// The `--sample` flag as parsed: nothing requested, N sessions, or all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleRequest {
    None,
    N(usize),
    All,
}

/// The idle, substantive, attended rows, sampled with witnessed-turn
/// sessions first and the rest by blake3 rank, marked on the rows. Returns
/// the `(eligible, sampled)` counts for the populations block; both `None`
/// when nothing was requested.
pub(crate) fn mark_sampled(
    rows: &mut [SessionRow],
    request: SampleRequest,
) -> (Option<usize>, Option<usize>) {
    let mut eligible_ids: Vec<&str> = rows
        .iter()
        .filter(|r| r.kind == "attended" && r.idle && r.substantive)
        .map(|r| r.session.as_str())
        .collect();
    // A codex resume writes several rollout files under one thread id; the
    // sample ranks sessions, not files.
    eligible_ids.sort_unstable();
    eligible_ids.dedup();
    let eligible = eligible_ids.len();
    // A hash rank over a population where most sessions hold no user speech
    // spends the sample on silent rows. Witnessed-turn sessions jump the
    // rank; the hash fills what is left.
    let witnessed: HashSet<&str> = rows
        .iter()
        .filter(|r| !r.operator_turns.is_empty())
        .map(|r| r.session.as_str())
        .collect();
    let (witnessed_ids, silent): (Vec<&str>, Vec<&str>) = eligible_ids
        .into_iter()
        .partition(|id| witnessed.contains(id));
    let mut picked: HashSet<String> = HashSet::new();
    match request {
        SampleRequest::None => (None, None),
        SampleRequest::All => {
            picked.extend(pick_sample(&witnessed_ids, None));
            picked.extend(pick_sample(&silent, None));
            let n = picked.len();
            for r in rows.iter_mut() {
                r.sampled |= picked.contains(&r.session);
            }
            (Some(eligible), Some(n))
        }
        SampleRequest::N(n) => {
            // Witnessed sessions jump the rank, but the cap binds them too:
            // a fold where 125 eligible sessions carry witnessed turns still
            // samples N, ranked, and the silent pool fills what is left.
            let want_witnessed = n.min(witnessed_ids.len());
            picked.extend(pick_sample(&witnessed_ids, Some(want_witnessed)));
            let fill = n.saturating_sub(picked.len());
            picked.extend(pick_sample(&silent, Some(fill)));
            let taken = picked.len();
            for r in rows.iter_mut() {
                r.sampled |= picked.contains(&r.session);
            }
            (Some(eligible), Some(taken))
        }
    }
}

/// Live sessions with witnessed operator turns the idle rule held out of
/// the sample: what judging could not see. One entry per session, the max
/// witnessed-turn count across a session's rollout files.
pub(crate) fn held_out_live(rows: &[SessionRow]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for r in rows
        .iter()
        .filter(|r| !r.idle && !r.operator_turns.is_empty())
    {
        match out.iter_mut().find(|(s, _)| s == &r.session) {
            Some((_, n)) => *n = (*n).max(r.operator_turns.len()),
            None => out.push((r.session.clone(), r.operator_turns.len())),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// The gap from each witnessed operator turn back to the last assistant
/// timestamp before it, kept when 2 to 3600 s: the floor drops tool-result
/// turns, the ceiling drops overnight gaps.
pub(crate) fn response_gaps(operator_epochs: &[i64], assistant_ts: &[f64]) -> Vec<u64> {
    operator_epochs
        .iter()
        .filter_map(|op| {
            let before = assistant_ts.partition_point(|a| *a <= *op as f64);
            if before == 0 {
                return None;
            }
            let gap = *op as f64 - assistant_ts[before - 1];
            ((2.0..=3600.0).contains(&gap)).then(|| gap as u64)
        })
        .collect()
}

// --- The categories post-process: the saved fold JSON plus the skill's run
// file become per-category metrics. Nothing here reads a transcript.

#[derive(Deserialize)]
pub(crate) struct FacetKey {
    mtime: u64,
    size: u64,
}

#[derive(Deserialize)]
pub(crate) struct Facet {
    key: FacetKey,
    /// The question_key the judgment answered. A facet judged under one
    /// question must not judge a session under another: the friction
    /// categories are per-question, so the fold rejects the carry-over.
    #[serde(default)]
    question_key: Option<String>,
    friction: String,
}

#[derive(Deserialize, Debug)]
pub(crate) struct RunCategory {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    description: String,
    sessions: Vec<String>,
    #[serde(default)]
    subcategories: Vec<RunSubcategory>,
}

#[derive(Deserialize, Debug)]
pub(crate) struct RunSubcategory {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    description: String,
    sessions: Vec<String>,
}

#[derive(Deserialize, Debug)]
pub(crate) struct Run {
    schema: u64,
    #[serde(default)]
    #[allow(dead_code)]
    question: String,
    #[serde(default)]
    #[allow(dead_code)]
    question_key: String,
    categories: Vec<RunCategory>,
    #[serde(default)]
    suggestions: Vec<SuggestionIn>,
}

/// One proposed fix: what the friction is, where it showed, and the open
/// node carrying the fix. The post-process validates it and stamps the
/// scored metric's baseline; the next run's `--score-prior` reads that back.
#[derive(Deserialize, Debug)]
pub(crate) struct SuggestionIn {
    pub(crate) friction: String,
    pub(crate) cause: String,
    pub(crate) example_sessions: Vec<String>,
    #[serde(default)]
    pub(crate) evidence: String,
    /// Event types that prove the friction (hook_blocked, spawn_refused,
    /// help_emitted, ...). Each must exist in the fold's events block; the
    /// stamped copy carries that block's counts.
    #[serde(default)]
    pub(crate) events: Vec<String>,
    pub(crate) fix: FixIn,
    /// The open backlog node the fix is filed or matched to.
    pub(crate) node: String,
    /// The scored metric: `friction:<word>`, `tool_errors`, `interruptions`,
    /// `unanswered`, `undelivered`, or `unjudged`. Counts: lower is better.
    pub(crate) metric: String,
}

#[derive(Deserialize, Debug)]
pub(crate) struct FixIn {
    /// law | hook | config | node
    pub(crate) kind: String,
    pub(crate) target: String,
    /// The copy-ready artifact: the law text, the hook row, the config
    /// line, or the node title with its one-line ask.
    pub(crate) text: String,
}

#[derive(Deserialize)]
pub(crate) struct FoldRow {
    pub(crate) session: String,
    #[serde(default)]
    pub(crate) sampled: bool,
    pub(crate) tool_use: usize,
    #[serde(default)]
    pub(crate) commits: usize,
    pub(crate) duration_s: Option<i64>,
    pub(crate) tokens: Option<crate::session_activity::Tokens>,
    pub(crate) tool_errors: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub(crate) interruptions: u64,
    pub(crate) pr_number: Option<u64>,
    pub(crate) node: Option<String>,
    pub(crate) mtime: u64,
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) relay: Vec<RelayIn>,
}

#[derive(Deserialize)]
pub(crate) struct RelayIn {
    pub(crate) within_contract: bool,
}

/// The facets of the sampled rows, keyed by session id, plus every session
/// that cannot be judged with its reason. A facet counts only when its
/// mtime+size key matches the fold row AND it was judged under this run's
/// question_key: cached facets must not carry a judgment across questions.
/// Files are parsed whole and never
/// deleted: a bad file stays on disk for its author to fix.
pub(crate) fn load_facets(
    facets_dir: &std::path::Path,
    sampled: &[FoldRow],
    question_key: &str,
) -> (HashMap<String, Facet>, Vec<Value>) {
    // One verdict per session: a resumed codex thread leaves several rollout
    // rows under one id, and a session judged through any one of them is
    // judged, never also stranded.
    let mut judged: HashMap<String, Facet> = HashMap::new();
    let mut reasons: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for row in sampled {
        let path = facets_dir.join(format!("{}.json", row.session));
        let reason = match std::fs::read_to_string(&path) {
            Err(_) => "missing".to_string(),
            Ok(raw) => match serde_json::from_str::<Facet>(&raw) {
                Err(err) => format!("invalid: {err}"),
                Ok(facet) => {
                    if facet.key.mtime == row.mtime
                        && facet.key.size == row.size
                        && facet.question_key.as_deref() == Some(question_key)
                    {
                        judged.insert(row.session.clone(), facet);
                        continue;
                    }
                    if facet.question_key.as_deref() != Some(question_key) {
                        "stale question".to_string()
                    } else {
                        "stale key".to_string()
                    }
                }
            },
        };
        if !reasons.contains_key(&row.session) {
            order.push(row.session.clone());
        }
        reasons.entry(row.session.clone()).or_insert(reason);
    }
    let unjudged = order
        .into_iter()
        .filter(|session| !judged.contains_key(session))
        .map(|session| json!({"session": session, "reason": reasons[&session]}))
        .collect();
    (judged, unjudged)
}

/// Read and parse the run file, with the schema check. Session coverage is
/// [`validate_run`]'s job, once the question key is known. One refusal,
/// with the session id or field named: nothing partial ever reaches the
/// metrics.
fn parse_run(path: &std::path::Path) -> Result<Run, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let run: Run = serde_json::from_str(&raw).map_err(|e| format!("invalid JSON: {e}"))?;
    if run.schema != 1 {
        return Err(format!("unsupported schema {}", run.schema));
    }
    Ok(run)
}

/// The session-coverage checks over a parsed run: every categorized
/// session is judged, every judged session is categorized, no session in
/// two categories.
fn validate_run(run: &Run, judged: &HashMap<String, Facet>) -> Result<(), String> {
    let mut seen_top: HashMap<&str, &str> = HashMap::new();
    let mut categorized: HashSet<&str> = HashSet::new();
    for category in &run.categories {
        for id in &category.sessions {
            if !judged.contains_key(id) {
                return Err(format!("session {id} has no current facet"));
            }
            if let Some(_first) = seen_top.insert(id.as_str(), category.name.as_str()) {
                return Err(format!("session {id} is in two categories"));
            }
            categorized.insert(id.as_str());
        }
        let mut seen_sub: HashMap<&str, &str> = HashMap::new();
        for sub in &category.subcategories {
            for id in &sub.sessions {
                if !judged.contains_key(id) {
                    return Err(format!("session {id} has no current facet"));
                }
                if !category.sessions.contains(id) {
                    return Err(format!(
                        "session {id} is in subcategory {} but not in its parent {}",
                        sub.name, category.name
                    ));
                }
                if let Some(_first) = seen_sub.insert(id.as_str(), sub.name.as_str()) {
                    return Err(format!("session {id} is in two categories"));
                }
                categorized.insert(id.as_str());
            }
        }
    }
    for id in judged.keys() {
        if !categorized.contains(id.as_str()) {
            return Err(format!("session {id} is judged but in no category"));
        }
    }
    Ok(())
}

fn median_of(mut values: Vec<u64>) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort();
    Some(values[values.len() / 2])
}

/// Per-category and per-subcategory metrics over the sampled rows. Every
/// number traces to the saved fold JSON or the facets; the fold's friction
/// string is counted as written, with no copy of the six words here.
pub(crate) fn category_metrics(
    run: &Run,
    rows: &[FoldRow],
    facets: &HashMap<String, Facet>,
    merged_nodes: &HashMap<String, bool>,
) -> Vec<Value> {
    let by_id: HashMap<&str, &FoldRow> = rows.iter().map(|r| (r.session.as_str(), r)).collect();
    let judged = by_id.len();
    let share = |count: usize, base: usize| -> Value {
        if base == 0 {
            json!(0.0)
        } else {
            json!((count as f64 * 1000.0 / base as f64).round() / 10.0)
        }
    };
    let metrics = |ids: &[String], base: usize| -> Value {
        let members: Vec<&FoldRow> = ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .collect();
        let tool_counts: Vec<u64> = members.iter().map(|r| r.tool_use as u64).collect();
        let tokens_output: Option<u64> = {
            let outs: Vec<u64> = members
                .iter()
                .filter_map(|r| r.tokens.as_ref().map(|t| t.output))
                .collect();
            if outs.len() == members.len() && !members.is_empty() {
                Some(outs.iter().sum())
            } else {
                None
            }
        };
        let with_pr = members.iter().filter(|r| r.pr_number.is_some()).count();
        let merged = members
            .iter()
            .filter(|r| {
                r.node
                    .as_deref()
                    .and_then(|n| merged_nodes.get(n))
                    .copied()
                    .unwrap_or(false)
            })
            .count();
        let mut friction: BTreeMap<String, u64> = BTreeMap::new();
        let mut tool_errors_total = 0u64;
        let mut interruptions_total = 0u64;
        let mut relay_breaches = 0u64;
        for r in &members {
            if let Some(f) = facets.get(&r.session) {
                *friction.entry(f.friction.clone()).or_insert(0) += 1;
            }
            if let Some(errs) = &r.tool_errors {
                tool_errors_total += errs.values().sum::<u64>();
            }
            interruptions_total += r.interruptions;
            relay_breaches += r.relay.iter().filter(|f| !f.within_contract).count() as u64;
        }
        let durations: Vec<u64> = members
            .iter()
            .filter_map(|r| r.duration_s.map(|d| d.max(0) as u64))
            .collect();
        json!({
            "sessions": members.len(),
            "share_pct": share(members.len(), base),
            "tool_use": {"total": tool_counts.iter().sum::<u64>(),
                         "median": median_of(tool_counts)},
            "commits": members.iter().map(|r| r.commits as u64).sum::<u64>(),
            "duration_s": {"median": median_of(durations)},
            "tokens": {"output": tokens_output},
            "tool_errors": tool_errors_total,
            "interruptions": interruptions_total,
            "prs": {"with_pr": with_pr, "merged": merged},
            "relay_breaches": relay_breaches,
            "friction": friction,
        })
    };
    let mut items = Vec::new();
    for category in &run.categories {
        let base = category.sessions.len();
        let subs: Vec<Value> = category
            .subcategories
            .iter()
            .map(|sub| {
                json!({
                    "name": sub.name,
                    "description": sub.description,
                    "sessions": sub.sessions.len(),
                    "share_pct": share(sub.sessions.len(), base),
                    "metrics": metrics(&sub.sessions, base),
                })
            })
            .collect();
        items.push(json!({
            "name": category.name,
            "description": category.description,
            "metrics": metrics(&category.sessions, judged),
            "subcategories": subs,
        }));
    }
    items.sort_by(|a, b| {
        let count = |v: &Value| v["metrics"]["sessions"].as_u64().unwrap_or(0);
        count(b).cmp(&count(a)).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        })
    });
    items
}

/// Merge state and status for the post-process: node id -> merged, node id
/// -> status. A read error leaves both maps empty and names itself in the
/// returned error.
pub(crate) fn graph_maps() -> (
    HashMap<String, bool>,
    HashMap<String, String>,
    Option<String>,
) {
    match crate::graph_store::read_rows_where(
        &crate::graph_get::default_graph_path(),
        &crate::backlog::RowQuery {
            fields: Some(
                ["id", "status", "merge_status"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    ) {
        Ok(rows) => {
            let mut merged = HashMap::new();
            let mut statuses = HashMap::new();
            for row in rows {
                let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                merged.insert(
                    id.to_string(),
                    row.get("merge_status").and_then(|v| v.as_str()) == Some("merged"),
                );
                if let Some(status) = row.get("status").and_then(|v| v.as_str()) {
                    statuses.insert(id.to_string(), status.to_string());
                }
            }
            (merged, statuses, None)
        }
        Err(err) => (
            HashMap::new(),
            HashMap::new(),
            Some(format!("unavailable: {err}")),
        ),
    }
}

/// Resolve one metric name against the post-processed fold document.
/// Closed namespace; every name is a count where lower is better.
pub(crate) fn resolve_metric(name: &str, doc: &Value) -> Option<u64> {
    if let Some(word) = name.strip_prefix("friction:") {
        return doc["categories"]["items"].as_array().map(|items| {
            items
                .iter()
                .filter_map(|it| it["metrics"]["friction"][word].as_u64())
                .sum()
        });
    }
    match name {
        "tool_errors" => doc["activity"]["tool_errors"]
            .as_object()
            .map(|m| m.values().filter_map(|v| v.as_u64()).sum()),
        "interruptions" => doc["activity"]["interruptions"].as_u64(),
        "unanswered" => doc["totals"]["unanswered"].as_u64(),
        "undelivered" => doc["totals"]["undelivered"].as_u64(),
        "unjudged" => doc["categories"]["unjudged"]
            .as_array()
            .map(|a| a.len() as u64),
        _ => None,
    }
}

/// Validate the run file's suggestions against the judged facets and the
/// graph's open nodes, and stamp each with its metric baseline. The refusal
/// names the suggestion, the session, the fix kind, or the node. A graph
/// read error skips the node checks and names itself in `node_state`.
pub(crate) fn stamp_suggestions(
    run: &Run,
    facets: &HashMap<String, Facet>,
    statuses: &HashMap<String, String>,
    status_err: &Option<String>,
    doc: &Value,
) -> Result<Vec<Value>, String> {
    const FIX_KINDS: [&str; 4] = ["law", "hook", "config", "node"];
    const CLOSED: [&str; 2] = ["done", "superseded"];
    let mut out = Vec::new();
    for (i, s) in run.suggestions.iter().enumerate() {
        let label = format!("suggestion {} ({})", i + 1, s.friction);
        if s.example_sessions.is_empty() {
            return Err(format!("{label}: no example session named"));
        }
        for example in &s.example_sessions {
            let facet = facets
                .get(example)
                .ok_or_else(|| format!("{label}: example session {example} is not judged"))?;
            if facet.friction != s.friction {
                return Err(format!(
                    "{label}: example session {example} is judged {}, not {}",
                    facet.friction, s.friction
                ));
            }
        }
        if !FIX_KINDS.contains(&s.fix.kind.as_str()) {
            return Err(format!(
                "{label}: fix kind {} (known: law, hook, config, node)",
                s.fix.kind
            ));
        }
        let node_state = match status_err {
            Some(err) => err.clone(),
            None => match statuses.get(&s.node) {
                None => {
                    return Err(format!(
                        "{label}: node {} is not in the graph; file it (fno backlog idea) or name an open node",
                        s.node
                    ))
                }
                Some(status) if CLOSED.contains(&status.as_str()) => {
                    return Err(format!(
                        "{label}: node {} is {}, not open; file or match an open node",
                        s.node, status
                    ))
                }
                Some(status) => status.clone(),
            },
        };
        let Some(baseline) = resolve_metric(&s.metric, doc) else {
            return Err(format!(
                "{label}: metric {} does not resolve (known: friction:<word>, tool_errors, interruptions, unanswered, undelivered, unjudged)",
                s.metric
            ));
        };
        let mut event_counts = serde_json::Map::new();
        for ev in &s.events {
            let count = doc["events"]
                .get(ev)
                .and_then(|c| c.as_u64())
                .ok_or_else(|| format!("{label}: event {ev} is not in the fold's events block"))?;
            event_counts.insert(ev.clone(), json!(count));
        }
        // Events carry no project or session selector: whatever the fold's
        // scope, the counts are machine-global, so the stamp names it.
        let events_scope = doc["events_scope"].as_str().unwrap_or("machine-global");
        out.push(json!({
            "friction": s.friction,
            "cause": s.cause,
            "example_sessions": s.example_sessions,
            "evidence": s.evidence,
            "events": event_counts,
            "events_scope": events_scope,
            "fix": {"kind": s.fix.kind, "target": s.fix.target, "text": s.fix.text},
            "node": s.node,
            "node_state": node_state,
            "metric": s.metric,
            "baseline": baseline,
        }));
    }
    Ok(out)
}

/// Whether the prior report describes the same population as the current
/// document: same window, scope, sample request, and question. A changed
/// period, project set, sample size, or question makes the raw counts
/// incomparable, and every verdict would lie.
pub(crate) fn populations_comparable(prior: &Value, doc: &Value) -> bool {
    prior["days"].as_u64() == doc["days"].as_u64()
        && prior["scope"] == doc["scope"]
        && prior["sample"]["requested"] == doc["sample"]["requested"]
        && prior["categories"]["question_key"] == doc["categories"]["question_key"]
}

/// The judged population a fold document carries, from the categories
/// block the post-process stamped. None on a doc that predates the stamp.
fn judged_of(doc: &Value) -> Option<u64> {
    doc["categories"]["judged"].as_u64()
}

/// The count over its judged sessions, in percent at one decimal: the
/// shape `share_pct` prints, so both reads round the same way.
fn rate_pct(count: u64, judged: u64) -> Option<f64> {
    if judged == 0 {
        return None;
    }
    Some((count as f64 * 1000.0 / judged as f64).round() / 10.0)
}

/// The next run's verdicts over the prior report's stamped suggestions:
/// per suggestion, the prior baseline against the current value of the
/// same metric. A `friction:<word>` metric judges per judged session -
/// samples of different sizes make raw counts incomparable (measured
/// 2026-10-31: 53/125 to 24/50 read "moved" at 42.4% to 48.0%) - so its
/// verdict compares rates and the row prints both populations. A prior or
/// current doc without a judged population falls back to the raw counts.
/// Counts read lower is better. An incompatible prior population (scope,
/// period, sample, or question changed) reads unmeasured, never moved.
pub(crate) fn scorecard(prior: &Value, doc: &Value) -> Vec<Value> {
    let Some(sugs) = prior.get("suggestions").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let comparable = populations_comparable(prior, doc);
    sugs.iter()
        .map(|s| {
            let metric = s["metric"].as_str().unwrap_or("");
            let current = if comparable {
                resolve_metric(metric, doc)
            } else {
                None
            };
            let baseline = s["baseline"].as_u64();
            let rates = match metric.strip_prefix("friction:") {
                Some(_) => baseline
                    .zip(current)
                    .zip(judged_of(prior))
                    .zip(judged_of(doc))
                    .and_then(|(((p, c), pj), cj)| {
                        Some((rate_pct(p, pj)?, rate_pct(c, cj)?, pj, cj))
                    }),
                None => None,
            };
            let verdict = match rates {
                Some((pr, cr, _, _)) if cr < pr => "moved",
                Some((pr, cr, _, _)) if cr > pr => "worse",
                Some(_) => "unchanged",
                None => match (baseline, current) {
                    (Some(p), Some(c)) if c < p => "moved",
                    (Some(p), Some(c)) if c > p => "worse",
                    (Some(_), Some(_)) => "unchanged",
                    _ => "unmeasured",
                },
            };
            let mut row = json!({
                "friction": s["friction"],
                "node": s["node"],
                "metric": s["metric"],
                "prior": s["baseline"],
                "current": current,
                "verdict": verdict,
            });
            if let Some((pr, cr, pj, cj)) = rates {
                row["prior_judged"] = json!(pj);
                row["current_judged"] = json!(cj);
                row["prior_rate_pct"] = json!(pr);
                row["current_rate_pct"] = json!(cr);
            }
            if !comparable {
                row["reason"] =
                    json!("prior report population differs (scope, period, sample, or question)");
            }
            row
        })
        .collect()
}

/// The categories block the post-process appends to the saved fold JSON.
pub(crate) fn categories_block(
    question_key: &str,
    judged: usize,
    unjudged: Vec<Value>,
    items: Vec<Value>,
    merge_state: Option<String>,
) -> Value {
    let mut block = json!({
        "question_key": question_key,
        "judged": judged,
        "unjudged": unjudged,
        "items": items,
    });
    if let Some(state) = merge_state {
        block["merge_state"] = json!(state);
    }
    block
}

/// The `--categories <run> --fold <saved fold JSON>` post-process: reads no
/// transcript, prints the input fold JSON unchanged with a `categories`
/// block added, the run file's suggestions validated and baseline-stamped,
/// and `populations.judged` set. `--score-prior` adds a `scorecard` block
/// over the prior report's suggestions. Refusals exit 2 and name the
/// session id or field.
pub(crate) fn run_categories(
    run_path: &str,
    fold_path: &str,
    facets_dir: &std::path::Path,
    score_prior: Option<&str>,
) -> i32 {
    let raw = match std::fs::read_to_string(fold_path) {
        Ok(raw) => raw,
        Err(err) => {
            eprintln!("fno-agent intel: --fold {fold_path}: unreadable: {err}");
            return 2;
        }
    };
    let mut doc: Value = match serde_json::from_str(&raw) {
        Ok(doc) => doc,
        Err(err) => {
            eprintln!("fno-agent intel: --fold {fold_path}: invalid JSON: {err}");
            return 2;
        }
    };
    if !doc.get("sample").is_some_and(|f| f.is_object()) {
        eprintln!("fno-agent intel: --fold {fold_path} was folded without --sample");
        return 2;
    }
    let Some(sessions) = doc.get("sessions").and_then(|s| s.as_array()) else {
        eprintln!("fno-agent intel: --fold {fold_path}: no sessions array");
        return 2;
    };
    let rows: Vec<FoldRow> = sessions
        .iter()
        .filter_map(|s| serde_json::from_value(s.clone()).ok())
        .collect();
    let sampled: Vec<FoldRow> = rows.into_iter().filter(|r| r.sampled).collect();
    let run = match parse_run(std::path::Path::new(run_path)) {
        Ok(run) => run,
        Err(reason) => {
            eprintln!("fno-agent intel: --categories {run_path}: {reason}");
            return 2;
        }
    };
    let (facets, unjudged) = load_facets(facets_dir, &sampled, &run.question_key);
    if let Err(reason) = validate_run(&run, &facets) {
        eprintln!("fno-agent intel: --categories {run_path}: {reason}");
        return 2;
    }
    let (merged, statuses, graph_err) = graph_maps();
    let items = category_metrics(&run, &sampled, &facets, &merged);
    let judged = facets.len();
    doc["categories"] = categories_block(
        &run.question_key,
        judged,
        unjudged,
        items,
        graph_err.clone(),
    );
    doc["populations"]["judged"] = json!(judged);
    // Baselines resolve against the fully stamped document, so the
    // suggestions block lands after categories and before the scorecard
    // resolves the same names against it.
    let stamped = match stamp_suggestions(&run, &facets, &statuses, &graph_err, &doc) {
        Ok(stamped) => stamped,
        Err(reason) => {
            eprintln!("fno-agent intel: --categories {run_path}: {reason}");
            return 2;
        }
    };
    doc["suggestions"] = json!(stamped);
    if let Some(prior_path) = score_prior {
        let prior_raw = match std::fs::read_to_string(prior_path) {
            Ok(raw) => raw,
            Err(err) => {
                eprintln!("fno-agent intel: --score-prior {prior_path}: unreadable: {err}");
                return 2;
            }
        };
        let prior: Value = match serde_json::from_str(&prior_raw) {
            Ok(prior) => prior,
            Err(err) => {
                eprintln!("fno-agent intel: --score-prior {prior_path}: invalid JSON: {err}");
                return 2;
            }
        };
        doc["scorecard"] = json!({"prior": prior_path, "verdicts": scorecard(&prior, &doc)});
    }
    // The judgment summary: every aggregate the report and the renderer
    // read, minus the per-session bulk. The `nodes` mail graph stays (it is
    // small and the Relay section reads it); the per-session rows stay in
    // the sidecar (.fold.json) beside the report.
    if let Some(obj) = doc.as_object_mut() {
        obj.remove("sessions");
    }
    println!(
        "{}",
        serde_json::to_string(&doc).unwrap_or_else(|_| "{}".to_string())
    );
    0
}

#[cfg(test)]
#[path = "intel_insights_tests.rs"]
mod tests;
