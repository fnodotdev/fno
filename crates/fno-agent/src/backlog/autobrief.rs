//! The dispatch brief resolver: the auto-brief rung chain the advance-layer
//! dispatch call sites read in place of a bare dispatch_brief field.
//!
//! Ports `fno/provenance/autobrief.py` and the transcript-store resolution
//! its tail rung reads (`fno/provenance/resolver.py`):
//!
//! 1. `node.dispatch_brief` - superuser-authored, verbatim (the over-budget
//!    refusal is the resolver's downstream, so unclamped here);
//! 2. the sidecar brief (`has_brief` + `briefs/{id}.md`), clamped;
//! 3. mechanical synthesis - an `<fno_spawn>` envelope + node details +,
//!    when details are thin, the tail of the source conversation near the
//!    node's creation. Assembled, never summarized: no LLM at dispatch;
//! 4. nothing - the spawn proceeds brief-less, the tag makes it visible.
//!
//! The whole feature is best-effort: every failure degrades DOWN the chain.

use crate::harness::{AsHarness, Harness};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Auto rungs clamp to the env budget on a UTF-8 byte boundary; the explicit
/// rung is left to the resolver's fail-closed gate.
const BRIEF_MAX_BYTES: usize = 8192;
/// Details get first claim on the budget; the transcript tail fills the rest.
const DETAILS_MAX_BYTES: usize = 6144;
/// Rough envelope-header reservation when estimating tail headroom.
const HEADER_ALLOWANCE_BYTES: usize = 512;
/// Below this headroom a tail fragment is not worth shipping.
const MIN_TAIL_HEADROOM: usize = 512;
/// Details shorter than this pull the transcript tail.
const THIN_DETAILS_BYTES: usize = 400;
/// The conversation that birthed the node sits at-or-before created_at + this.
const CREATED_AT_WINDOW_SECS: f64 = 120.0;
/// Records read off the tail of a transcript / rows off the opencode store.
const TAIL_RECORDS_READ: usize = 200;
/// Conversational turns kept after windowing.
const TAIL_PAIRS_KEEP: usize = 12;
/// Per-turn clamp: one huge message cannot swallow the tail budget.
const PER_LINE_MAX_BYTES: usize = 600;
const TRUNC_MARKER: &str = "\n[truncated]";

/// The resolved brief: the text (None = proceed brief-less) and the source
/// tag (`explicit | sidecar | synth-details | synth-details+tail |
/// synth-tail | none`).
#[derive(Debug, Clone)]
pub struct DispatchBrief {
    pub text: Option<String>,
    pub tag: String,
}

/// Clamp to `limit` UTF-8 bytes on a codepoint boundary, appending the
/// truncation marker. A multibyte char is never split.
fn clamp_bytes(s: &str, limit: usize) -> String {
    let b = s.as_bytes();
    if b.len() <= limit {
        return s.to_string();
    }
    let marker = TRUNC_MARKER.as_bytes().len();
    let keep = limit.saturating_sub(marker);
    let mut end = keep.min(b.len());
    while end > 0 && std::str::from_utf8(&b[..end]).is_err() {
        end -= 1;
    }
    format!("{}{TRUNC_MARKER}", String::from_utf8_lossy(&b[..end]))
}

fn text_field(node: &Value, key: &str) -> Option<String> {
    node.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The briefs dir: the config override, else the `briefs` folder the layout
/// table places under the state root (`db/briefs/`).
pub(crate) fn briefs_dir() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    if let Some(over) = crate::agents_config::config_lookup(&cwd, &["paths", "briefs_dir"])
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
    {
        return Some(PathBuf::from(over));
    }
    crate::backlog::settings::state_dir().map(|d| crate::state_layout::place(&d, "briefs"))
}

/// The sidecar brief: `briefs/{id}.md` when `has_brief`.
fn read_sidecar(node: &Value) -> Option<String> {
    if !node
        .get("has_brief")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let nid = node.get("id").and_then(Value::as_str)?;
    let path = briefs_dir()?.join(format!("{nid}.md"));
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn details_text(node: &Value) -> String {
    for key in ["details", "description"] {
        if let Some(v) = text_field(node, key) {
            return v;
        }
    }
    String::new()
}

/// Keep an attribute value on one line and inside its quotes.
fn attr(v: &str) -> String {
    v.replace('"', "'")
        .replace('\n', " ")
        .replace('\r', " ")
        .trim()
        .to_string()
}

fn node_label(node: &Value) -> String {
    let Some(nid) = text_field(node, "id") else {
        return String::new();
    };
    match text_field(node, "slug") {
        Some(slug) => format!("{nid} {slug}"),
        None => nid,
    }
}

/// The reply-to handle: the live dispatching session (a team lead dispatching
/// its wave outranks the historical filer), else the node's provenance.
fn initiator_handle(node: &Value) -> Option<String> {
    if let Some(live) = std::env::var("FNO_AGENT_SELF")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        return Some(live);
    }
    text_field(node, "source_session_id")
}

/// Whether the registry names this handle: a session id, a short id, a
/// worker name or an fno id.
fn handle_known(rows: &[crate::state::RegistryEntry], handle: &str) -> bool {
    crate::lead_state::find_by_session(rows, handle, None).is_some()
        || rows.iter().any(|r| {
            r.name == handle
                || (!r.short_id.is_empty() && r.short_id == handle)
                || r.fno_id.as_deref() == Some(handle)
        })
}

/// The live lead of the node's own project or epic, as `(session, scope)`.
/// Only the node-lead rung answers: a climb to the higher-up is the head
/// lead, the very seat this reroute exists to avoid.
pub(crate) fn node_lead_session(node_id: &str, w: &crate::owner_ladder::World) -> Option<(String, String)> {
    use crate::owner_ladder::{resolve, Ask, Rung};
    let owner = resolve(
        &Ask {
            node: Some(node_id),
            from_session: None,
            start: Rung::NodeLead,
        },
        w,
    );
    if owner.rung != Rung::NodeLead {
        return None;
    }
    Some((
        owner.session.filter(|s| !s.trim().is_empty())?,
        owner.scope?,
    ))
}

/// The live lead of a node's project or epic, read from the registry and the
/// ladder world for `cwd`. Any unreadable step answers None.
pub(crate) fn live_node_lead(node_id: &str, cwd: &std::path::Path) -> Option<(String, String)> {
    let home = crate::paths::AgentsHome::from_env();
    let world = crate::owner_ladder::world(&home, cwd).ok()?;
    node_lead_session(node_id, &world)
}

/// A reply handle the registry does not know routes to the node's lead, and
/// the envelope says so. Any unreadable step keeps the handle as given.
fn route_handle(node: &Value, handle: Option<String>) -> (Option<String>, Option<String>) {
    let Some(h) = handle else {
        return (None, None);
    };
    let Some(node_id) = text_field(node, "id") else {
        return (Some(h), None);
    };
    let home = crate::paths::AgentsHome::from_env();
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return (Some(h), None);
    };
    if handle_known(&registry.entries, &h) {
        return (Some(h), None);
    }
    let cwd = text_field(node, "cwd")
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let Ok(world) = crate::owner_ladder::world(&home, &cwd) else {
        return (Some(h), None);
    };
    match node_lead_session(&node_id, &world) {
        Some((session, scope)) => {
            let note = format!(
                "route: dispatch handle {h} is not in the registry; routed to the live lead of {scope}"
            );
            (Some(session), Some(note))
        }
        None => (Some(h), None),
    }
}

/// The `<fno_spawn>` envelope header + body. Attributes degrade by omission
/// when provenance is missing; they are never fabricated.
fn envelope(node: &Value, tag: &str, details_block: &str, tail_block: &str) -> String {
    let mut attrs: Vec<String> = Vec::new();
    let (handle, route_note) = route_handle(node, initiator_handle(node));
    if let Some(h) = &handle {
        attrs.push(format!("from=\"{}\"", attr(h)));
    }
    if let Some(harness) = text_field(node, "source_harness") {
        attrs.push(format!("harness=\"{}\"", attr(&harness)));
    }
    let label = node_label(node);
    if !label.is_empty() {
        attrs.push(format!("node=\"{}\"", attr(&label)));
    }
    attrs.push(format!("source=\"{tag}\""));

    let mut body = vec![format!("<fno_spawn {}>", attrs.join(" "))];
    if let Some(h) = &handle {
        body.push(format!("reply: fno agent mail send {h}"));
    }
    if let Some(note) = route_note {
        body.push(note);
    }
    if let Some(title) = text_field(node, "title") {
        body.push(format!("title: {title}"));
    }
    if let Some(reading) = node.get("_reading").and_then(Value::as_str) {
        if !reading.is_empty() {
            body.push(reading.to_string());
        }
    }
    if !details_block.is_empty() {
        body.push("details:".to_string());
        body.push(details_block.to_string());
    }
    if !tail_block.is_empty() {
        body.push(tail_block.to_string());
    }
    body.push("</fno_spawn>".to_string());
    body.join("\n")
}

/// Mechanical synthesis: details first, the transcript tail when they are
/// thin enough to leave headroom.
fn synthesize(node: &Value) -> (Option<String>, String) {
    let details = details_text(node);
    // The Serves line leads the synthesized brief: a spawned worker names
    // who the node serves before it reads anything else.
    let serves = crate::backlog::question_intake::str_field(node, "audience")
        .filter(|s| !s.trim().is_empty())
        .map(|scope| {
            let why = crate::backlog::question_intake::str_field(node, "why").unwrap_or_default();
            let done =
                crate::backlog::question_intake::str_field(node, "done_means").unwrap_or_default();
            format!("Serves: {scope} / {why} / done-means: {done}")
        });
    let details_block = if details.is_empty() {
        String::new()
    } else {
        clamp_bytes(&details, DETAILS_MAX_BYTES)
    };

    let mut tail_block = String::new();
    if details.as_bytes().len() < THIN_DETAILS_BYTES {
        let used = details_block.as_bytes().len() + HEADER_ALLOWANCE_BYTES;
        let headroom = BRIEF_MAX_BYTES.saturating_sub(used);
        if headroom >= MIN_TAIL_HEADROOM {
            tail_block = transcript_tail_text(node, headroom);
        }
    }

    let have_details = !details_block.is_empty();
    let have_tail = !tail_block.is_empty();
    let tag = match (have_details, have_tail) {
        (true, true) => "synth-details+tail",
        (true, false) => "synth-details",
        (false, true) => "synth-tail",
        (false, false) => return (None, "none".to_string()),
    };
    (
        Some(clamp_bytes(
            &match &serves {
                Some(line) => format!(
                    "{line}\n\n{}",
                    envelope(node, tag, &details_block, &tail_block)
                ),
                None => envelope(node, tag, &details_block, &tail_block),
            },
            BRIEF_MAX_BYTES,
        )),
        tag.to_string(),
    )
}

/// Resolve the dispatch brief for the node: the first non-empty rung wins.
/// Never fails the caller: every read failure degrades down the chain.
pub fn resolve_dispatch_brief(node: &Value) -> DispatchBrief {
    // Rung 1: explicit dispatch_brief, verbatim (unclamped: the over-budget
    // error is the resolver gate's, not ours).
    if let Some(explicit) = text_field(node, "dispatch_brief") {
        return DispatchBrief {
            text: Some(explicit),
            tag: "explicit".to_string(),
        };
    }
    // Rung 2: the sidecar brief.
    if let Some(sidecar) = read_sidecar(node) {
        return DispatchBrief {
            text: Some(clamp_bytes(&sidecar, BRIEF_MAX_BYTES)),
            tag: "sidecar".to_string(),
        };
    }
    // Rung 3: mechanical synthesis; Rung 4: nothing.
    let (brief, tag) = synthesize(node);
    DispatchBrief { text: brief, tag }
}

// ---------------------------------------------------------------------------
// The tail rung
// ---------------------------------------------------------------------------

type Pair = (String, String, Option<f64>);

/// The formatted transcript tail, byte-clamped to the headroom. Ambiguous
/// resolution and unreadable stores are a miss: wrong-session context is
/// worse than none.
fn transcript_tail_text(node: &Value, headroom: usize) -> String {
    let Some(harness) = text_field(node, "source_harness") else {
        return String::new();
    };
    let Some(sid) = text_field(node, "source_session_id") else {
        return String::new();
    };
    let cwd = text_field(node, "source_cwd").unwrap_or_default();
    let rt = crate::transcript_resolve::resolve_transcript(
        &harness,
        &sid,
        &cwd,
        &crate::transcript_resolve::Roots::default(),
    );
    if !rt.resolved || rt.ambiguous {
        return String::new();
    }
    let Some(path) = rt.path else {
        return String::new();
    };
    let mut pairs = match rt.kind {
        "opencode-db" => opencode_pairs(&path, &sid),
        _ => {
            if harness.as_harness() == Harness::Codex {
                codex_pairs(&path)
            } else {
                claude_pairs(&path)
            }
        }
    };
    if pairs.is_empty() {
        return String::new();
    }
    // One batched classify per read: delivered mail never counts as a pair.
    pairs.retain(|(_, text, _)| {
        matches!(
            crate::mail_header::classify(text),
            crate::mail_header::Framing::Bare
        )
    });
    let cutoff = node
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(parse_ts);
    if let Some(cutoff) = cutoff {
        if pairs.iter().any(|(_, _, ts)| ts.is_some()) {
            // Timestamped records but every one after the cutoff: the tail is
            // OMITTED rather than injecting a later conversation.
            let cutoff = cutoff + CREATED_AT_WINDOW_SECS;
            pairs.retain(|(_, _, ts)| ts.is_some_and(|t| t <= cutoff));
        }
    }
    if pairs.len() > TAIL_PAIRS_KEEP {
        pairs = pairs.split_off(pairs.len() - TAIL_PAIRS_KEEP);
    }
    if pairs.is_empty() {
        return String::new();
    }
    let short: String = sid.chars().take(8).collect();
    let mut lines = vec![format!(
        "--- source-transcript tail ({harness} {short}, near created_at) ---"
    )];
    for (role, text, _) in &pairs {
        let one = text.split_whitespace().collect::<Vec<&str>>().join(" ");
        lines.push(format!("{role}: {}", clamp_bytes(&one, PER_LINE_MAX_BYTES)));
    }
    clamp_bytes(&lines.join("\n"), headroom)
}

fn last_lines(path: &Path, count: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].iter().map(|s| s.to_string()).collect()
}

fn text_from_content(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
        if !btype.ends_with("text") {
            // text / input_text / output_text; tool_use, reasoning and the
            // rest are not conversational.
            continue;
        }
        if let Some(t) = block.get("text").and_then(Value::as_str) {
            let t = t.trim();
            if !t.is_empty() {
                parts.push(t.to_string());
            }
        }
    }
    parts.join("\n")
}

fn claude_pairs(path: &Path) -> Vec<Pair> {
    let mut pairs: Vec<Pair> = Vec::new();
    for line in last_lines(path, TAIL_RECORDS_READ) {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if !matches!(
            rec.get("type").and_then(Value::as_str),
            Some("user") | Some("assistant")
        ) {
            continue;
        }
        let Some(msg) = rec.get("message") else {
            continue;
        };
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = text_from_content(msg.get("content"));
        if !text.is_empty() {
            let ts = rec
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_ts);
            pairs.push((role.to_string(), text, ts));
        }
    }
    pairs
}

fn codex_pairs(path: &Path) -> Vec<Pair> {
    let mut pairs: Vec<Pair> = Vec::new();
    for line in last_lines(path, TAIL_RECORDS_READ) {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if rec.get("type").and_then(Value::as_str) != Some("response_item") {
            continue;
        }
        let Some(payload) = rec.get("payload") else {
            continue;
        };
        if payload.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = text_from_content(payload.get("content"));
        if !text.is_empty() {
            let ts = rec
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_ts);
            pairs.push((role.to_string(), text, ts));
        }
    }
    pairs
}

fn opencode_pairs(db_path: &Path, session_id: &str) -> Vec<Pair> {
    let Some(conn) = crate::graph_store::open_read_only_wal_safe(db_path) else {
        return Vec::new();
    };
    if crate::opencode_transcript::store_family(&conn) == Some(true) {
        return opencode_pairs_v2(&conn, session_id);
    }
    let mut stmt = match conn.prepare(
        "SELECT m.time_created, json_extract(m.data, '$.role'), \
         json_extract(p.data, '$.text') FROM message m \
         JOIN part p ON p.message_id = m.id \
         WHERE m.session_id = ?1 AND json_extract(p.data, '$.type') = 'text' \
         ORDER BY m.time_created DESC, p.time_created DESC LIMIT ?2",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([session_id, &format!("{TAIL_RECORDS_READ}")], |row| {
        Ok((
            row.get::<_, Option<rusqlite::types::Value>>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    });
    let mut pairs: Vec<Pair> = Vec::new();
    if let Ok(rows) = rows {
        for row in rows.flatten() {
            let (ts_raw, role, text) = row;
            let Some(role) = role else { continue };
            if role != "user" && role != "assistant" {
                continue;
            }
            let Some(text) = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else {
                continue;
            };
            let ts = match ts_raw {
                Some(rusqlite::types::Value::Integer(n)) => Some(n as f64 / 1000.0),
                Some(rusqlite::types::Value::Real(f)) => Some(f / 1000.0),
                _ => None,
            };
            pairs.push((role, text, ts));
        }
    }
    // The store returns newest-first; restore chronological order.
    pairs.reverse();
    pairs
}

/// The 2.x pair message: user text rides the row, an assistant message's
/// text rides its inline content list.
#[derive(serde::Deserialize)]
struct V2PairMsg {
    #[serde(default)]
    text: String,
    #[serde(default)]
    content: Vec<Value>,
}

/// The 2.x pairs: walk the message rows newest-first, cap at the same
/// record budget, then restore chronological order like the 1.x query.
fn opencode_pairs_v2(conn: &rusqlite::Connection, session_id: &str) -> Vec<Pair> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT m.time_created, m.type, m.data FROM session_message m \
         WHERE m.session_id = ?1 ORDER BY m.seq DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([session_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    }) else {
        return Vec::new();
    };
    let mut pairs: Vec<Pair> = Vec::new();
    for row in rows.flatten() {
        let (created, mtype, mdata) = row;
        if mtype != "user" && mtype != "assistant" {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<V2PairMsg>(&mdata) else {
            continue;
        };
        let text = if mtype == "user" {
            msg.text
        } else {
            let mut items: Vec<String> = Vec::new();
            for item in &msg.content {
                if let Ok(crate::session_truth::V2AssistantPart::Text { text }) =
                    serde_json::from_value::<crate::session_truth::V2AssistantPart>(item.clone())
                {
                    items.push(text);
                }
            }
            items.join(" ")
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        pairs.push((mtype, text, Some(created as f64 / 1000.0)));
        if pairs.len() >= TAIL_RECORDS_READ {
            break;
        }
    }
    pairs.reverse();
    pairs
}

/// Epoch seconds from an ISO-8601 stamp or a numeric epoch; None otherwise.
fn parse_ts(value: &str) -> Option<f64> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    if let Ok(n) = v.parse::<f64>() {
        return Some(n);
    }
    crate::event_store::parse_rfc3339_ms(v).map(|ms| ms as f64 / 1000.0)
}

#[cfg(test)]
#[path = "autobrief_tests.rs"]
mod tests;
