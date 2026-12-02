//! Refusal rate over the trailing N tool calls: the cheapest available proxy
//! for context degradation, no model introspection needed. Feeds the
//! `refusal_rate` reading in `lead_checkin.rs`.
//!
//! The bucket set is the union of the 7 patterns proven against a live
//! lead transcript (gate
//! refusals, usage errors, style-lint refusals, fno guard refusals,
//! timeouts, parse errors, operator rejections). The reading reports one
//! rate, not a per-bucket breakdown.
//!
//! Reads claude-shaped and codex rollout texts. While machine_watch reads
//! hot, `discount_load` drops the two load-caused buckets - `timeout` and
//! `gate_refusal` - from the numerator: they rise with machine load, not
//! lead quality (a 14.5 to 18 percent rise measured under load 100 to 200).
//!
//! A result marked `is_error: true` is always refused. Anything else -
//! `is_error: false`, or no flag at all (codex has none) - still has to
//! pass a text check, because a clean exit is not proof of a clean answer:
//! `spawn-gate` exits 0 even when its own answer IS a refusal ("a refusal
//! is data now, not a process exit", `spawn_gate_command.rs`), so the words
//! are the whole, short output. What a `false`/absent flag DOES rule out
//! is matching those same words buried deep in an unrelated, multi-line
//! successful read (the lead check-in's own capacity line, which quotes a
//! past gate verdict such as "gate refused on provider_cap") - so the text
//! check only looks at a short HEADER lead, not the whole thing. One
//! function, `is_refused`, makes this call for both this reading and
//! `lead_eval.rs`'s identical one, so the two cannot drift apart.

use crate::harness::{AsHarness, Harness};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub(crate) const REFUSAL_BUCKETS: [(&str, &str); 7] = [
    ("style_lint", r"style-exception|rule \d+ \("),
    ("fno_guard", r"guard\]|lead-delegation-guard"),
    (
        "gate_refusal",
        r#""status": "refused"|spawn-gate:|provider_cap|gate_mutex|cpu_share_undecidable|registry_schema|refused:"#,
    ),
    (
        "usage_error",
        r"No such option|Usage:|command not found|Error: No such|validation error|is required",
    ),
    (
        "timeout",
        r"timed out|did not complete within|Command timed out",
    ),
    (
        "parse_error",
        r"Traceback|JSONDecodeError|SyntaxError|KeyError|zsh:",
    ),
    ("user_reject", r"doesn't want to proceed"),
];

/// The first N chars of a tool_result's content text that the regex reads.
/// Matches the 4000-char lead the lead-control retro measured against.
/// `buckets_of` uses this WIDE lead to CATEGORIZE a call already known to
/// be refused; `is_refused` below uses the much narrower `HEADER_LEAD_CHARS`
/// to decide refused-or-not in the first place.
const CONTENT_LEAD_CHARS: usize = 4000;

/// The lead checked to decide whether an `is_error: false` (or absent)
/// result is itself a refusal. A genuine refusal answer fronts its marker
/// at the very start - `spawn-gate:`, a guard tag, `"status": "refused"` -
/// because the marker-bearing line IS the whole short answer. A successful
/// multi-line read that merely reports on a past gate event (the check-in's
/// capacity line) buries the same words well past this lead, which is what
/// tells the two apart.
const HEADER_LEAD_CHARS: usize = 100;

static BUCKET_SET: OnceLock<regex::RegexSet> = OnceLock::new();

fn bucket_set() -> &'static regex::RegexSet {
    BUCKET_SET.get_or_init(|| {
        regex::RegexSet::new(REFUSAL_BUCKETS.map(|(_, pattern)| pattern))
            .expect("refusal bucket patterns are valid")
    })
}

pub(crate) fn buckets_of(text: &str) -> impl Iterator<Item = &'static str> + '_ {
    let matches = bucket_set().matches(lead(text, CONTENT_LEAD_CHARS));
    REFUSAL_BUCKETS
        .iter()
        .enumerate()
        .filter_map(move |(idx, (bucket, _))| matches.matched(idx).then_some(*bucket))
}

/// The first line inside the wide lead that matches ANY bucket pattern,
/// else the first line. The refusal signature normalizes this line, so one
/// gate's varied reasons collapse into one key.
pub(crate) fn signature_line(output: &str) -> &str {
    let lead = lead(output, CONTENT_LEAD_CHARS);
    lead.lines()
        .find(|line| bucket_set().is_match(line))
        .unwrap_or_else(|| lead.lines().next().unwrap_or(""))
}

/// The first line inside the wide lead that matches `bucket`'s own pattern,
/// else the first line. A row's quote and reason read this line, so an
/// exit-code refusal shows its own words, not `Exit code N`.
pub(crate) fn bucket_line(output: &str, bucket: &str) -> String {
    let idx = REFUSAL_BUCKETS.iter().position(|(name, _)| *name == bucket);
    let lead = lead(output, CONTENT_LEAD_CHARS);
    let first = lead.lines().next().unwrap_or("");
    let Some(idx) = idx else {
        return first.to_string();
    };
    lead.lines()
        .find(|line| bucket_set().matches(line).matched(idx))
        .unwrap_or(first)
        .to_string()
}

/// The fold's grouping signature of one refusal: the `[fno <tag>]` hook tag
/// when the first line carries one, else the first bucket-bearing line, else
/// the first line. Normalized: backtick spans become <q>, hex runs of 8+
/// become H, digit runs become N, lowercased, cut at 120 chars.
pub(crate) fn refusal_signature(output: &str) -> String {
    let first = output.lines().next().unwrap_or("");
    let base = match hook_tag(first) {
        Some(tag) => format!("hook:{tag}"),
        None => signature_line(output).to_string(),
    };
    normalize_signature(&base)
}

/// The `[fno <tag>]` content of a guard's first line, trimmed.
fn hook_tag(line: &str) -> Option<&str> {
    let start = line.find("[fno ")?;
    let rest = &line[start + 5..];
    let end = rest.find(']')?;
    let tag = rest[..end].trim();
    (!tag.is_empty()).then_some(tag)
}

/// Backtick spans become <q>, hex runs of 8+ become H, digit runs become N,
/// lowercased, cut at 120 chars. Hex runs read before digit runs, so an
/// 8+-char hex id normalizes whole.
pub(crate) fn normalize_signature(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(&c) = cs.get(i) {
        if c == '`' {
            match cs.iter().skip(i + 1).position(|&x| x == '`') {
                Some(close) => {
                    i += close + 2;
                    out.push_str("<q>");
                    continue;
                }
                None => {
                    out.push(c);
                    i += 1;
                    continue;
                }
            }
        }
        if c.is_ascii_hexdigit() {
            let run = cs
                .iter()
                .skip(i)
                .take_while(|x| x.is_ascii_hexdigit())
                .count();
            if run >= 8 {
                out.push('H');
                i += run;
                continue;
            }
        }
        if c.is_ascii_digit() {
            let run = cs.iter().skip(i).take_while(|x| x.is_ascii_digit()).count();
            out.push('N');
            i += run;
            continue;
        }
        out.push(c.to_ascii_lowercase());
        i += 1;
    }
    out.chars().take(120).collect()
}

/// `is_error: true` is always refused, whatever the text says. Everything
/// else - `false`, or no flag at all - still runs the HEADER check: a clean
/// exit is not proof of a clean answer (`spawn-gate` exits 0 even when its
/// own answer is a refusal), but it DOES rule out a match that only shows
/// up once the header lead is behind it.
pub(crate) fn is_refused(text: &str, is_error: Option<bool>) -> bool {
    is_error == Some(true) || bucket_set().is_match(lead(text, HEADER_LEAD_CHARS))
}

/// The first `max_chars` characters of `text`, split on a char boundary.
/// A byte-offset slice (`&text[..N]`) panics when `N` lands inside a
/// multi-byte UTF-8 character - real tool output routinely carries one
/// (an em dash, a checkmark, a box-drawing glyph), so this reader must
/// never assume ASCII.
fn lead(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &text[..byte_idx],
        None => text,
    }
}

/// Each trailing call paired with its result text and, when the transcript
/// shape carries one, the result's structural `is_error` flag.
fn trailing_calls(harness: &str, text: &str, window: usize) -> Vec<Option<(String, Option<bool>)>> {
    if harness.as_harness() == Harness::Codex {
        codex_trailing_calls(text, window)
            .into_iter()
            .map(|call| call.map(|text| (text, None)))
            .collect()
    } else {
        claude_trailing_calls(text, window)
    }
}

/// The claude-shaped pairing: calls join to results by tool_use id, and a
/// result may land rows after its call.
fn claude_trailing_calls(text: &str, window: usize) -> Vec<Option<(String, Option<bool>)>> {
    let mut order: Vec<String> = Vec::new();
    let mut results: std::collections::HashMap<String, (String, Option<bool>)> =
        std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let mut entries = Vec::new();
        crate::lead_hygiene::claude_row_entries(&value, &mut entries);
        order.extend(
            entries
                .iter()
                .filter(|entry| entry.kind == "tool_use")
                .filter_map(|entry| entry.tool_use_id.clone()),
        );
        if let Some(content) = value.pointer("/message/content").and_then(Value::as_array) {
            for block in content {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let text = match block.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(""),
                    _ => String::new(),
                };
                let is_error = block.get("is_error").and_then(Value::as_bool);
                results.insert(id.to_string(), (text, is_error));
            }
        }
    }
    let start = order.len().saturating_sub(window);
    order
        .into_iter()
        .skip(start)
        .map(|id| results.remove(&id))
        .collect()
}

/// The codex rollout pairing: call and output rows share a `call_id`, so
/// each output row answers the call carrying its id; rows without one (the
/// legacy shapes, `local_shell_call`) fall back to answering the newest
/// call still missing a result.
fn codex_trailing_calls(text: &str, window: usize) -> Vec<Option<String>> {
    let mut calls: Vec<Option<String>> = Vec::new();
    let mut call_ids: Vec<Option<String>> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(payload) = value.get("payload") else {
            continue;
        };
        match payload.get("type").and_then(Value::as_str).unwrap_or("") {
            "function_call" | "custom_tool_call" | "local_shell_call" => {
                calls.push(None);
                call_ids.push(
                    payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                );
            }
            "custom_tool_call_output" | "function_call_output" => {
                let out = crate::session_activity::codex_output_text(payload).into_owned();
                let call_id = payload.get("call_id").and_then(Value::as_str);
                let slot = match call_id {
                    Some(id) => call_ids
                        .iter()
                        .position(|slot_id| slot_id.as_deref() == Some(id))
                        .and_then(|idx| calls.get_mut(idx)),
                    None => calls.iter_mut().rev().find(|slot| slot.is_none()),
                };
                if let Some(slot) = slot {
                    *slot = Some(out);
                }
            }
            _ => {}
        }
    }
    let start = calls.len().saturating_sub(window);
    calls.into_iter().skip(start).collect()
}

/// Refusal rate over the trailing `window` tool calls in one transcript
/// text of `harness` ("claude" or "codex").
///
/// Never errors on a transcript that merely has fewer than `window` calls -
/// it reports against however many exist, and `"window"` in the return
/// value is that ACTUAL count, so the printed line never claims a
/// denominator it did not have.
///
/// `discount_load` (machine_watch reads hot) makes the headline `rate` the
/// load-free one: the `timeout` and `gate_refusal` buckets leave the
/// numerator, and `rate_full` keeps the raw rate so a reader can see both.
pub fn rate_from_text(
    harness: &str,
    text: &str,
    window: usize,
    discount_load: bool,
) -> Result<Value, String> {
    let trailing = trailing_calls(harness, text, window);
    let total = trailing.len();
    // `refused` decides per-call via `is_refused` (the structural flag when
    // there is one); `buckets_of` is also collected per call to CATEGORIZE
    // an already-refused call for the load discount below, but on its own
    // it never decides refused-or-not, so a successful read's buried gate
    // words can no longer flip a call that carries `is_error: false`.
    let calls: Vec<(bool, Vec<&'static str>)> = trailing
        .iter()
        .map(|call| match call {
            None => (false, Vec::new()),
            Some((text, is_error)) => (is_refused(text, *is_error), buckets_of(text).collect()),
        })
        .collect();
    let refused_full = calls.iter().filter(|(refused, _)| *refused).count();
    let (refused, discounted) = if discount_load {
        (
            calls
                .iter()
                .filter(|(refused, buckets)| {
                    *refused
                        && (buckets.is_empty()
                            || buckets
                                .iter()
                                .any(|bucket| *bucket != "timeout" && *bucket != "gate_refusal"))
                })
                .count(),
            true,
        )
    } else {
        (refused_full, false)
    };
    let ratio = |refused: usize| {
        if total == 0 {
            0.0
        } else {
            refused as f64 / total as f64
        }
    };
    Ok(json!({
        "rate": ratio(refused),
        "rate_full": ratio(refused_full),
        "refused": refused,
        "total": total,
        "window": total,
        "load_discounted": discounted,
    }))
}

#[cfg(test)]
#[path = "refusal_rate_tests.rs"]
mod tests;
