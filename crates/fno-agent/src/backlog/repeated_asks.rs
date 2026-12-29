//! Reads the lead's last 20 end-of-turn replies and names asks repeated there.
//! An ask belongs on a question page, never in chat.

use std::{
    collections::{HashSet, VecDeque},
    sync::OnceLock,
};

use regex::Regex;
use serde_json::{json, Value};

use crate::lead_checkin::OwnTranscript::*;

const REPLY_WINDOW: usize = 20;
const REPEAT_FLOOR: usize = 3;
const SAME_ASK: f64 = 0.6;
const PRINT_CHARS: usize = 100;
const ASK: &[&str] = &[
    "waiting on you",
    "waiting on your",
    "your call",
    "your pick",
    "your decision",
    "your approval",
    "your go",
    "needs you",
    "need you",
    "needs your",
    "need your",
    // A bare "reply " matched every sentence that mentions a reply ("the
    // reply from codex"), so a reply ask counts only as an imperative.
    "please reply",
    "or reply ",
    "just reply",
    "say so",
    "say yes",
    "tell me",
    "let me know",
    "want me to",
    "should i ",
    "shall i ",
    "may i ",
    "please run",
    "please confirm",
    "can you ",
    "parked on your",
    "your decisions are still",
];
const WAITING: &[&str] = &[
    "waiting on you",
    "waiting on your",
    "waits on you",
    "waits on your",
    "waits for your",
    "waiting for your",
    "your call",
    "your pick",
    "your decision",
    "your approval",
    "your go",
    "needs you",
    "need you",
    "needs your",
    "need your",
    "parked on your",
    "your decisions are still",
];
/// After "nothing" or "none", these say the user is free: "nothing here needs
/// you". "Nothing merges without your approval" holds none, so it is an ask.
const NEEDS: &[&str] = &[
    "waiting on you",
    "waiting on your",
    "waits on you",
    "waits on your",
    "waits for your",
    "waiting for your",
    "needs you",
    "needs your",
];
/// A line that is only one of these heads a list of open asks.
const ASK_TITLES: &[&str] = &["your decisions", "your calls"];
const START: &[&str] = &[
    "answer ", "approve ", "confirm ", "pick ", "choose ", "reply ",
];
const NOT_ASK: &[&str] = &[
    "nothing needs you",
    "nothing needs your",
    "nothing needed",
    "no decision needed",
    "nothing from you",
    "you ruled",
    "you already ruled",
    "you decided",
    "was your call",
];

pub(crate) fn reading() -> Result<Value, String> {
    match crate::lead_checkin::own_transcript() {
        Ok(Text {
            harness: "claude",
            text,
            ..
        }) => Ok(fold(&claude_last_replies(&text)?)),
        Ok(Text {
            harness: "codex",
            text,
            ..
        }) => Ok(fold(&codex_last_replies(&text))),
        Ok(Text { harness, .. }) => Ok(unmeasured(&format!(
            "the {harness} transcript carries no end-of-turn assistant rows"
        ))),
        Ok(Unmeasured { reason, .. }) => Ok(unmeasured(&reason)),
        Err(e) => Err(e),
    }
}

/// The reading shape for a reader that cannot run on this harness: an
/// explicit unmeasured value, never a silent zero.
pub(crate) fn unmeasured(reason: &str) -> Value {
    json!({ "unmeasured": reason })
}
fn claude_last_replies(raw: &str) -> Result<Vec<String>, String> {
    // ponytail: reads the whole transcript each beat, as refusal_rate does; seek to a tail window if the check-in's reader time matters.
    let mut replies = VecDeque::with_capacity(REPLY_WINDOW);
    for line in raw.lines() {
        if !line.contains("\"end_turn\"") {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let message = row.get("message").unwrap_or(&Value::Null);
        if row.get("type").and_then(Value::as_str) != Some("assistant")
            || row.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || message.get("stop_reason").and_then(Value::as_str) != Some("end_turn")
        {
            continue;
        }
        let text = crate::loopcheck::extract_assistant_text(&row);
        if !text.trim().is_empty() {
            replies.push_back(text);
            if replies.len() > REPLY_WINDOW {
                replies.pop_front();
            }
        }
    }
    Ok(replies.into_iter().collect())
}
/// The codex rollout: an end-of-turn reply is the last assistant message
/// before the next user turn (rollouts carry no end_turn marker).
fn codex_last_replies(raw: &str) -> Vec<String> {
    let mut replies = VecDeque::with_capacity(REPLY_WINDOW);
    let mut pending: Vec<String> = Vec::new();
    for line in raw.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if crate::provenance::is_user_turn(&row) && !pending.is_empty() {
            if let Some(reply) = pending.pop() {
                if !reply.trim().is_empty() {
                    replies.push_back(reply);
                    if replies.len() > REPLY_WINDOW {
                        replies.pop_front();
                    }
                }
            }
            pending.clear();
        }
        if let Some(text) = codex_assistant_text(&row) {
            pending.push(text);
        }
    }
    // The session's final turn never sees a following user row.
    if let Some(reply) = pending.pop() {
        if !reply.trim().is_empty() {
            replies.push_back(reply);
        }
    }
    replies.into_iter().collect()
}

/// The text of one codex assistant message row, None for every other row.
fn codex_assistant_text(row: &Value) -> Option<String> {
    let payload = row.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    if payload.get("role").and_then(Value::as_str) == Some("assistant") {
        let text =
            crate::lead_hygiene::message_text(payload.get("content").unwrap_or(&Value::Null));
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

/// The asks in `reply` that put the user on the hook: an approval, a call
/// or a go the work waits on. A narrower class than `asks_in`, so the stop
/// gate never reads a rhetorical question as a held ask.
pub(crate) fn waiting_asks_in(reply: &str) -> Vec<String> {
    let asks = waiting_asks(reply);
    asks.into_iter().map(|waiting| waiting.ask).collect()
}

/// One ask of [`waiting_asks_in`] with the words around it, as written.
pub(crate) struct WaitingAsk<'a> {
    pub(crate) ask: String,
    pub(crate) sentence: &'a str,
    /// The sentence before it on the same line, or nothing.
    pub(crate) before: &'a str,
    pub(crate) line: &'a str,
    /// The list lines under it, when the ask heads a list.
    pub(crate) items: Vec<&'a str>,
}

pub(crate) fn waiting_asks(reply: &str) -> Vec<WaitingAsk<'_>> {
    let mut out = Vec::new();
    for (at, line) in reply.lines().enumerate() {
        let mut before = "";
        for sentence in sentences(line) {
            let ask = normalize(sentence);
            if !sentence.contains('|') && waits_on_user(&ask) {
                let heads = is_ask_title(&ask) || line.trim_end_matches(['*', ' ']).ends_with(':');
                let items = reply
                    .lines()
                    .skip(at + 1)
                    .skip_while(|l| l.trim().is_empty());
                out.push(WaitingAsk {
                    ask,
                    sentence,
                    before,
                    line,
                    items: items.take_while(|l| heads && is_list_item(l)).collect(),
                });
            }
            before = sentence;
        }
    }
    out
}

fn is_list_item(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("* ") || strip_list_marker(line) != line
}

fn waits_on_user(ask: &str) -> bool {
    !NOT_ASK.iter().any(|marker| ask.contains(marker))
        && (is_ask_title(ask) || clause_regex().split(ask).any(clause_waits_on_user))
}

/// Whether one clause puts the user on the hook. "If another mac needs your
/// approval" describes a case, but "if you give your go" asks for one.
fn clause_waits_on_user(clause: &str) -> bool {
    let clause = clause.trim();
    let hypothetical = clause.starts_with("if ") && !clause.starts_with("if you ");
    let negated = ["nothing ", "none "].iter().any(|word| {
        clause
            .split_once(*word)
            .is_some_and(|(_, rest)| carries(rest, NEEDS))
    });
    !hypothetical && !negated && carries(clause, WAITING)
}

/// Whether `text` holds one of `markers` as whole words, so "your go" never
/// matches "your goals". A marker that ends in a space carries its own bound.
fn carries(text: &str, markers: &[&str]) -> bool {
    let padded = format!("{text} ");
    markers.iter().any(|marker| {
        padded.match_indices(*marker).any(|(at, found)| {
            marker.ends_with(' ') || !padded[at + found.len()..].starts_with(char::is_alphanumeric)
        })
    })
}

fn is_ask_title(ask: &str) -> bool {
    ASK_TITLES.iter().any(|title| {
        ask.strip_prefix(*title)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
    })
}

pub(crate) fn asks_in(reply: &str) -> Vec<String> {
    let mut asks = Vec::new();
    for sentence in sentences(reply) {
        // A table cell is a reading, never an ask, even with a `?` value.
        if sentence.contains('|') {
            continue;
        }
        let normalized = normalize(sentence);
        if normalized.chars().count() < 8
            || NOT_ASK.iter().any(|marker| normalized.contains(marker))
        {
            continue;
        }
        if normalized.ends_with('?')
            || START.iter().any(|marker| normalized.starts_with(marker))
            || is_ask_title(&normalized)
            || carries(&normalized, ASK)
        {
            asks.push(normalized);
        }
    }
    asks
}

fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (index, (byte, ch)) in chars.iter().copied().enumerate() {
        let end = byte + ch.len_utf8();
        let next = chars.get(index + 1).map(|(_, c)| *c);
        if ch == '\n' || (matches!(ch, '.' | '?' | '!') && next.is_some_and(char::is_whitespace)) {
            if start < end {
                out.push(&text[start..end]);
            }
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn normalize(sentence: &str) -> String {
    let mut text: String = sentence
        .to_lowercase()
        .chars()
        .filter(|ch| !matches!(ch, '*' | '`' | '"' | '“' | '”' | '>' | '#'))
        .collect();
    text = strip_list_marker(&text).to_string();
    let trimmed = text.trim_start();
    for prefix in ["next:", "also:"] {
        if trimmed.starts_with(prefix) {
            text = trimmed[prefix.len()..].to_string();
            break;
        }
    }
    text = clock_regex().replace_all(&text, "").into_owned();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .trim_end_matches(['.', '!', ':', ';', ','])
        .to_string()
}

fn strip_list_marker(text: &str) -> &str {
    let text = text.trim_start();
    for marker in ["- ", "+ "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return rest;
        }
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && text.as_bytes().get(digits) == Some(&b'.') {
        let after = digits + 1;
        if text
            .as_bytes()
            .get(after)
            .is_some_and(u8::is_ascii_whitespace)
        {
            return &text[after + 1..];
        }
    }
    text
}

fn clock_regex() -> &'static Regex {
    static CLOCK: OnceLock<Regex> = OnceLock::new();
    CLOCK.get_or_init(|| Regex::new(r"\b\d{1,2}:\d{2}z?\b").expect("clock regex is valid"))
}

/// Where one clause of a normalized sentence ends and the next begins.
/// Splitting too often is the safe side: it keeps an ask, never drops one.
fn clause_regex() -> &'static Regex {
    static CLAUSE: OnceLock<Regex> = OnceLock::new();
    CLAUSE.get_or_init(|| {
        Regex::new(
            r"[,;:()–—]| - | (?:and|but|so|except|until|unless|before|while|because|since|as|when|if) ",
        )
        .expect("clause regex is valid")
    })
}

/// The ask's word set. The pattern reads lowercase only, so a caller with
/// mixed-case text lowercases first.
pub(crate) fn tokens(text: &str) -> HashSet<String> {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let regex =
        TOKEN.get_or_init(|| Regex::new(r"[a-z0-9][a-z0-9_.'-]*").expect("token regex is valid"));
    regex
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

pub(crate) fn same_ask(a: &str, b: &str) -> bool {
    same_tokens(&tokens(a), &tokens(b))
}

/// [`same_ask`] over word sets already tokenized, for a caller that scores
/// every pair of a long list.
pub(crate) fn same_tokens(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let union = a.union(b).count();
    a.intersection(b).count() as f64 / union.max(1) as f64 >= SAME_ASK
}

fn fold(replies: &[String]) -> Value {
    let mut clusters: Vec<(String, String, usize)> = Vec::new();
    for reply in replies {
        let mut counted = HashSet::new();
        for ask in asks_in(reply) {
            if let Some((index, cluster)) = clusters
                .iter_mut()
                .enumerate()
                .find(|(_, cluster)| same_ask(&ask, &cluster.0))
            {
                if counted.insert(index) {
                    cluster.2 += 1;
                }
                cluster.1 = ask;
            } else {
                let index = clusters.len();
                clusters.push((ask.clone(), ask, 1));
                counted.insert(index);
            }
        }
    }
    let mut repeated: Vec<_> = clusters
        .into_iter()
        .filter(|cluster| cluster.2 >= REPEAT_FLOOR)
        .collect();
    repeated.sort_by(|a, b| b.2.cmp(&a.2));
    json!({
        "replies": replies.len(),
        "asks": repeated.into_iter().map(|(_, text, count)| {
            json!({"text": text.chars().take(PRINT_CHARS).collect::<String>(), "count": count})
        }).collect::<Vec<_>>(),
    })
}

pub(crate) fn lines(readings: &[crate::lead_checkin::Reading]) -> Vec<String> {
    let Some(reading) = readings
        .iter()
        .find(|reading| reading.name == "repeated_asks")
    else {
        return Vec::new();
    };
    if !reading.ok {
        return vec![format!("READER FAILED repeated_asks: {}", reading.error)];
    }
    if let Some(reason) = reading.value.get("unmeasured").and_then(Value::as_str) {
        return vec![format!("repeated asks: unmeasured ({reason})")];
    }
    let asks = reading
        .value
        .get("asks")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if asks.is_empty() {
        let replies = reading
            .value
            .get("replies")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return vec![format!("repeated asks: none in the last {replies} replies")];
    }
    let mut lines: Vec<String> = asks
        .iter()
        .map(|ask| {
            let text = ask.get("text").and_then(Value::as_str).unwrap_or("");
            let count = ask.get("count").and_then(Value::as_u64).unwrap_or(0);
            format!("repeated ask: {text} x{count}")
        })
        .collect();
    lines.push("  remedy: file it as a question page: fno inbox outstanding ask --question-file <file> --node <id>".into());
    lines.push("  remedy: or decide it yourself under decision d-1726ee1c (reversible, with a recommendation) and tell the user it is reversible".into());
    lines
}

#[cfg(test)]
#[path = "repeated_asks_tests.rs"]
mod tests;
