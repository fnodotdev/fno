//! `POST /hq/answer/{id}`: the pure half of the question drawer's answer.
//! The route in `web.rs` orders the checks; this module holds the parts that
//! need no listener. The write itself is the answer door
//! (`fno-agent needs --answer ... --sink command_page`), spawned through
//! `needs_overlay::answer_as`, so the page never records a decision itself.

use axum::http::{header, HeaderMap};
use serde::Deserialize;

use crate::needs_overlay::AnswerPick;

/// Longest free-text answer the page may send.
const WORDS_CAP: usize = 4000;
/// Most parents the scope walk follows: a cycle in the rows ends here.
const CHAIN_CAP: usize = 16;

/// The page's body: one pick, where notes may ride beside `option`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnswerBody {
    #[serde(default)]
    option: Option<u32>,
    #[serde(default)]
    words: Option<String>,
    #[serde(default)]
    done: Option<bool>,
}

/// The one pick the body names. `option` may carry `words` as notes; `done`
/// never pairs with anything, and a page cannot delegate: the key is unknown.
pub(crate) fn pick_of(body: AnswerBody) -> Result<AnswerPick, &'static str> {
    let named = [
        body.option.is_some(),
        body.words.is_some(),
        body.done.is_some(),
    ];
    if named.iter().all(|n| !*n)
        || (body.done.is_some() && (body.option.is_some() || body.words.is_some()))
    {
        return Err("name one pick: option (with optional words), words, or done");
    }
    if let Some(n) = body.option {
        if n == 0 {
            return Err("option is a number from 1");
        }
        let notes = match body.words.as_deref().map(str::trim) {
            Some("") => None,
            Some(w) if w.chars().count() > WORDS_CAP => return Err("words is too long"),
            Some(w) => Some(w.to_string()),
            None => None,
        };
        return Ok(AnswerPick::Option(n, notes));
    }
    if let Some(words) = body.words {
        let words = words.trim();
        return if words.is_empty() {
            Err("words is empty")
        } else if words.chars().count() > WORDS_CAP {
            Err("words is too long")
        } else {
            Ok(AnswerPick::Words(words.to_string()))
        };
    }
    if body.done == Some(true) {
        Ok(AnswerPick::Done)
    } else {
        Err("done must be true")
    }
}

/// A browser sends Origin on a cross-origin POST. The request passes when
/// Origin is absent (a script, not a page) or names the same authority as
/// Host. The `null` origin never matches.
pub(crate) fn same_origin(headers: &HeaderMap) -> Result<(), &'static str> {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) else {
        return Ok(());
    };
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    match (authority, host) {
        (Some(a), Some(h)) if a.eq_ignore_ascii_case(h) => Ok(()),
        _ => Err("write refused: Origin does not match Host"),
    }
}

/// The door's refusal line in plain words for the page. The door speaks to a
/// terminal ("fno-agent: not open: q-1 (state answered)"); the drawer speaks
/// to a person. An unknown line keeps its text without the program prefix.
pub(crate) fn plain_refusal(line: &str) -> String {
    let body = line.trim().trim_start_matches("fno-agent:").trim();
    if body.starts_with("not open:") {
        return if body.contains("(state answered)") {
            "This question already has an answer."
        } else {
            "This question is closed."
        }
        .to_string();
    }
    if body.starts_with("not found:") {
        return "This question no longer exists.".to_string();
    }
    if body.contains("is outside 1..=") {
        return "That option does not exist for this question.".to_string();
    }
    if body.contains("was asked on ") {
        return "This question was asked on another machine. Answer it there.".to_string();
    }
    body.to_string()
}

/// A question id the door can look up: the ledger's own alphabet, bounded.
pub(crate) fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The node and its ancestors, nearest first. A scope on an epic covers the
/// epic's children, so the invite check walks the `parent` links.
pub(crate) fn chain_of(rows: &[crate::node_row::NodeRow], node: Option<&str>) -> Vec<String> {
    let mut chain = Vec::new();
    let mut next = node.map(str::to_string);
    while let Some(id) = next.take() {
        if chain.len() >= CHAIN_CAP || chain.contains(&id) {
            break;
        }
        next = rows
            .iter()
            .find(|r| r.id() == Some(id.as_str()))
            .and_then(|r| r.parent.clone());
        chain.push(id);
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn body(json: &str) -> Result<AnswerBody, serde_json::Error> {
        serde_json::from_str(json)
    }

    fn web_answer_pick_names_one_pick_notes_ride_with_option() {
        let pick = |j: &str| pick_of(body(j).unwrap());
        assert_eq!(pick(r#"{"option":2}"#), Ok(AnswerPick::Option(2, None)));
        assert_eq!(
            pick(r#"{"option":2,"words":"check legal first"}"#),
            Ok(AnswerPick::Option(2, Some("check legal first".into())))
        );
        // Whitespace-only notes ride as no notes.
        assert_eq!(
            pick(r#"{"option":1,"words":"   "}"#),
            Ok(AnswerPick::Option(1, None))
        );
        assert_eq!(
            pick(r#"{"words":"  ship it "}"#),
            Ok(AnswerPick::Words("ship it".into()))
        );
        assert_eq!(pick(r#"{"done":true}"#), Ok(AnswerPick::Done));
        for bad in [
            r#"{}"#,
            r#"{"option":0}"#,
            r#"{"option":1,"words":"x","done":true}"#,
            r#"{"words":"x","done":true}"#,
            r#"{"words":"   "}"#,
            r#"{"done":false}"#,
        ] {
            assert!(pick(bad).is_err(), "{bad}");
        }
        // A page cannot delegate: the key is not in the body.
        assert!(body(r#"{"delegate":true}"#).is_err());
        let long = format!(r#"{{"words":"{}"}}"#, "a".repeat(WORDS_CAP + 1));
        assert!(pick(&long).is_err());
        let long_notes = format!(r#"{{"option":1,"words":"{}"}}"#, "a".repeat(WORDS_CAP + 1));
        assert!(pick(&long_notes).is_err());
    }

    fn web_answer_origin_must_match_host_when_sent() {
        let with = |origin: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(
                header::HOST,
                HeaderValue::from_static("machine.tail1.ts.net"),
            );
            if let Some(o) = origin {
                h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
            }
            same_origin(&h)
        };
        assert!(with(None).is_ok());
        assert!(with(Some("https://machine.tail1.ts.net")).is_ok());
        assert!(with(Some("https://evil.example")).is_err());
        assert!(with(Some("null")).is_err());
    }

    fn web_answer_ids_and_scope_chain() {
        assert_eq!(
            plain_refusal("fno-agent: not open: q-1 (state answered)"),
            "This question already has an answer."
        );
        assert_eq!(
            plain_refusal("fno-agent: not open: q-1 (state closed)"),
            "This question is closed."
        );
        assert_eq!(
            plain_refusal("fno-agent: not found: q-1"),
            "This question no longer exists."
        );
        assert_eq!(plain_refusal("fno-agent: something new"), "something new");
        assert!(valid_id("q-door"));
        assert!(!valid_id(""));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(&"a".repeat(129)));
        let rows: Vec<crate::node_row::NodeRow> = serde_json::from_str(
            r#"[{"id":"x-3","parent":"x-2"},{"id":"x-2","parent":"x-1"},
                {"id":"x-1"},{"id":"loop-a","parent":"loop-b"},{"id":"loop-b","parent":"loop-a"}]"#,
        )
        .unwrap();
        assert_eq!(chain_of(&rows, Some("x-3")), ["x-3", "x-2", "x-1"]);
        assert_eq!(chain_of(&rows, Some("x-9")), ["x-9"]);
        assert_eq!(chain_of(&rows, Some("loop-a")), ["loop-a", "loop-b"]);
        assert!(chain_of(&rows, None).is_empty());
    }

    #[test]
    fn web_answer_pure_checks() {
        web_answer_pick_names_one_pick_notes_ride_with_option();
        web_answer_origin_must_match_host_when_sent();
        web_answer_ids_and_scope_chain();
    }
}
