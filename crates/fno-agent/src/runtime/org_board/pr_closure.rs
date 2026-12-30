//! The one parser and renderer for the PR-body closure line.
//!
//! The line format lives here and nowhere else:
//! readers forward to this module through `fno-agent pr closure parse|render`,
//! so Python and Rust can never disagree about what a body claims. Writers
//! emit only the `Fixes` spelling; readers also accept the retired
//! `Backlog-Closure:` spelling until no open PR carries it.
//!
//! Grammar, one rule for both spellings: the keyword sits at the START of a
//! line and matches case-insensitively, with or without a colon. Every token
//! after it is a well-formed node id, split by commas and/or spaces. If any
//! token is not a node id, the line is prose and claims nothing. A number's
//! annotation tail, `(<hash>)`, is skipped rather than poisoning the line:
//! render writes `Fixes x-5555 (x-aaaa)`, and the number token resolves to
//! the same hash the tail names. A short number (`x-2`) is not an id shape, so
//! it claims its tail's hash, or with no tail the node the resolver maps it
//! to. The LAST matching line wins; a prose line
//! is not a match and never erases an earlier good one.
//!
//! A body may also carry ONE approval hand-off line, `Retarget <from> <to>
//! <approval>` (same keyword rule), whose grammar lives in `retarget` below.

use super::queues::NODE_ID_BODY;
use serde_json::{json, Value};

/// The keywords a closure line may start with. `Fixes` is the only spelling
/// writers render; `Backlog-Closure` is read for PRs opened before the rename.
const KEYWORDS: [&str; 2] = ["fixes", "backlog-closure"];

/// The well-formed, deduplicated ids ONE line claims; empty when the line is
/// prose (no keyword, or any malformed token).
pub(crate) fn line_ids(line: &str) -> Vec<String> {
    line_ids_with(line, &crate::numbers::resolve_node_ref)
}

/// `line_ids` over an injected resolver, the test seam. Production passes
/// `numbers::resolve_node_ref`; a stub keeps unit tests off the machine's
/// store.
pub(crate) fn line_ids_with(line: &str, resolve: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let Some(rest) = closure_line_rest(line) else {
        return Vec::new();
    };
    parse_line_tokens_with(rest, resolve).unwrap_or_default()
}

/// The rest of `line` after a closure keyword, when the line opens with one.
/// `None` on any line whose head is not keyword + (colon or whitespace).
fn closure_line_rest(line: &str) -> Option<&str> {
    for kw in KEYWORDS {
        // get(), never [..len]: a line opening with a multibyte character
        // makes the keyword length a non-boundary, and a bare slice panics.
        if line.len() >= kw.len()
            && line
                .get(..kw.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(kw))
        {
            let rest = &line[kw.len()..];
            return match rest.chars().next() {
                Some(':') => Some(&rest[1..]),
                Some(c) if c.is_whitespace() => Some(rest),
                None => Some(rest),
                // Glued text ("fixated") is a word, not the keyword.
                Some(_) => None,
            };
        }
    }
    None
}

/// The well-formed, deduplicated ids in the token soup after the keyword.
/// `None` when any token is malformed: the line is prose and claims nothing.
fn parse_line_tokens_with(
    rest: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<Vec<String>> {
    let id_re = regex::Regex::new(&format!("^{NODE_ID_BODY}$")).expect("static regex");
    let mut ids: Vec<String> = Vec::new();
    let mut tokens = rest
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .peekable();
    while let Some(token) = tokens.next() {
        // The number's annotation tail, `(<hash>)`: a reader of the number
        // form skips it instead of poisoning the line as prose. The number
        // token beside it names the same node, so the pair reads as one
        // claim.
        if let Some(inner) = tail_inner(token) {
            if !id_re.is_match(inner) {
                return None;
            }
            continue;
        }
        // A short number's own tail is the durable key: it reads the same on
        // a machine whose board numbers differ, or that holds no store.
        let tail = tokens
            .peek()
            .copied()
            .and_then(tail_inner)
            .filter(|t| !id_re.is_match(token) && id_re.is_match(t));
        let id = match tail {
            Some(hash) if crate::numbers::reads_as_node_number(token) => hash.to_string(),
            _ => node_token(token, &id_re, resolve)?,
        };
        if !ids.iter().any(|i| i == &id) {
            ids.push(id);
        }
    }
    Some(ids)
}

/// The inside of a `(...)` annotation tail.
fn tail_inner(token: &str) -> Option<&str> {
    token.strip_prefix('(')?.strip_suffix(')')
}

/// The node one typed token names. An id keeps its raw text when the resolver
/// does not know it. A short number counts only when the resolver maps it.
fn node_token(
    token: &str,
    id_re: &regex::Regex,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if id_re.is_match(token) {
        Some(resolve(token).unwrap_or_else(|| token.to_string()))
    } else if crate::numbers::reads_as_node_number(token) {
        resolve(token)
    } else {
        None
    }
}

/// Well-formed node ids claimed by the LAST well-formed closure line of
/// `body`, order-preserved, deduplicated. A candidate line carrying any
/// malformed token is prose: it claims nothing and does not win.
pub(crate) fn parse(body: &str) -> Vec<String> {
    parse_with(body, &crate::numbers::resolve_node_ref)
}

/// `parse` over an injected resolver, the test seam beside `line_ids_with`.
pub(crate) fn parse_with(body: &str, resolve: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut last: Option<Vec<String>> = None;
    for line in body.lines() {
        let Some(rest) = closure_line_rest(line) else {
            continue;
        };
        if let Some(ids) = parse_line_tokens_with(rest, resolve) {
            last = Some(ids);
        }
    }
    last.unwrap_or_default()
}

/// One approved hand-off of a PR from the branch's node to the right one:
/// `Retarget <from> <to> <approval>` on its own line, where approval is a
/// mail id (`fmail-...`, or the older `msg-...`) or a ruling id (`d-...`).
pub(crate) struct Retarget {
    pub from: String,
    pub to: String,
    pub approval: String,
}

/// The rest of `line` after a `retarget` keyword, mirroring
/// `closure_line_rest`: keyword + colon or whitespace, glued text is prose.
/// The style checker reads the same grammar to leave a well-formed line
/// alone.
pub(crate) fn retarget_line_rest(line: &str) -> Option<&str> {
    let kw = "retarget";
    if line.len() >= kw.len()
        && line
            .get(..kw.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(kw))
    {
        let rest = &line[kw.len()..];
        return match rest.chars().next() {
            Some(':') => Some(&rest[1..]),
            Some(c) if c.is_whitespace() => Some(rest),
            None => Some(rest),
            Some(_) => None,
        };
    }
    None
}

/// The LAST well-formed Retarget line of `body`. Any other shape is prose
/// and never erases an earlier good line, as in `parse`.
pub(crate) fn retarget(body: &str) -> Option<Retarget> {
    retarget_with(body, &crate::numbers::resolve_node_ref)
}

/// `retarget` over an injected resolver, the test seam beside `parse_with`.
/// A number token in the from or to slot resolves to the hash it names, so
/// a number-form Retarget line binds the same node its hash spells.
pub(crate) fn retarget_with(
    body: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<Retarget> {
    let id_re = regex::Regex::new(&format!("^{NODE_ID_BODY}$")).expect("static regex");
    let approval_re = regex::Regex::new(r"^((fmail|msg)-[0-9a-f]{6,}|d-[0-9a-f]{8}|D[0-9]{1,7})$")
        .expect("static regex");
    let mut last: Option<Retarget> = None;
    for line in body.lines() {
        let Some(rest) = retarget_line_rest(line) else {
            continue;
        };
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let (Some(from), Some(&to), Some(approval)) = (
            tokens.first().copied(),
            tokens.get(1),
            tokens.get(2).copied(),
        ) else {
            continue;
        };
        if tokens.len() != 3 || !approval_re.is_match(approval) {
            continue;
        }
        let (Some(from), Some(to)) = (
            node_token(from, &id_re, resolve),
            node_token(to, &id_re, resolve),
        ) else {
            continue;
        };
        if from == to {
            continue;
        }
        last = Some(Retarget {
            from,
            to,
            approval: approval.to_string(),
        });
    }
    last
}

/// The branch node id a body's approved Retarget line hands away: `[from]`
/// only when the line is well formed, the closure line claims `to`, and it
/// does not claim `from`. Otherwise the line claims nothing.
pub(crate) fn retargeted_from(body: &str) -> Vec<String> {
    retargeted_from_with(body, &crate::numbers::resolve_node_ref)
}

/// `retargeted_from` over an injected resolver, the test seam.
pub(crate) fn retargeted_from_with(
    body: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let Some(r) = retarget_with(body, resolve) else {
        return Vec::new();
    };
    let ids = parse_with(body, resolve);
    if ids.contains(&r.to) && !ids.contains(&r.from) {
        vec![r.from]
    } else {
        Vec::new()
    }
}

/// The one spelling writers emit: `Fixes <ids>`, deduplicated, well-formed
/// ids only; empty when nothing well-formed remains, so a caller can append
/// the result to a body unconditionally. An id whose number exists reads as
/// `x-5555 (x-aaaa)`: the number leads, the hash stays beside it as the
/// durable key. A qualified (`@store`) or missing label falls back to the
/// hash alone.
pub(crate) fn render<I, S>(node_ids: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    render_with(node_ids, &crate::numbers::label)
}

/// `render` over an injected label fn, the test seam beside `parse_with`.
pub(crate) fn render_with<I, S>(node_ids: I, label: &dyn Fn(&str) -> Option<String>) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let id_re = regex::Regex::new(&format!("^{NODE_ID_BODY}$")).expect("static regex");
    let mut ids: Vec<String> = Vec::new();
    for id in node_ids {
        let id = id.as_ref();
        if id_re.is_match(id) && !ids.iter().any(|i| i == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        String::new()
    } else {
        let tokens: Vec<String> = ids
            .iter()
            .map(|id| match label(id) {
                // A qualified (@store) or missing label falls back to the
                // hash: only an unqualified number rides the line, so a
                // reader on another machine never sees a token the grammar
                // refuses.
                Some(number) if !number.contains('@') && number != *id => {
                    format!("{number} ({id})")
                }
                _ => id.clone(),
            })
            .collect();
        format!("Fixes {}", tokens.join(" "))
    }
}

/// `fno-agent pr-closure-parse|pr-closure-render`: the Python forwarders'
/// door. One JSON payload on stdin, one JSON answer on stdout (the house
/// transport `fno.rust_binary.command_call` speaks). Parse reads `{"body": s}`
/// and answers `{"ids": [...]}`; render reads `{"ids": [...]}` and answers
/// `{"line": s}` (empty when nothing well-formed remains).
pub fn run(args: &[String]) -> i32 {
    use std::io::Read;

    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        eprint!("pr-closure: cannot read stdin\n");
        return 2;
    }
    let parsed: Value = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(e) => {
            eprint!("pr-closure: bad payload: {e}\n");
            return 2;
        }
    };
    match args.first().map(String::as_str) {
        Some("pr-closure-parse") => {
            let body = parsed.get("body").and_then(Value::as_str).unwrap_or("");
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "ids": parse(body),
                    "retargeted_from": retargeted_from(body),
                }))
                .unwrap_or_else(|_| "{\"ids\":[]}".into())
            );
            0
        }
        Some("pr-closure-render") => {
            let ids: Vec<String> = parsed
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            println!(
                "{}",
                serde_json::to_string(&json!({ "line": render(ids) }))
                    .unwrap_or_else(|_| "{\"line\":\"\"}".into())
            );
            0
        }
        _ => {
            eprint!(
                "usage: fno-agent pr-closure-parse   (JSON {{body}} in; {{ids, retargeted_from}} out)\n       fno-agent pr-closure-render  (JSON {{ids}} in; {{line}} out)\n"
            );
            2
        }
    }
}

/// The whole `pr-closure-*` command door. parse/render stay on the JSON
/// forwarder transport above; the produce commands (branch-ids, ensure,
/// trailer, bind-created, context) live in [`super::pr_closure_produce`].
/// The trailer leg is argv-driven and must never block on stdin.
pub fn run_command(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("pr-closure-parse" | "pr-closure-render") => run(args),
        _ => super::pr_closure_produce::run(args),
    }
}

#[cfg(test)]
#[path = "pr_closure_tests.rs"]
mod tests;
