//! The stop hook's lead-turn gate: two checks on the turn a lead ends.
//!
//! 1. A waiting-on-you line goes back to the lead when this turn read no
//!    live state behind it. An ask is said once and re-raised only on a
//!    state change, and only a fresh read tells the two apart (a lead once
//!    re-sent "the rc waits for your approval" hours after the user approved
//!    it and the run published).
//! 2. A waiting-on-you line that two earlier replies already carried goes
//!    back to be filed on the question board once. The board renders the
//!    footer; a typed one repeats the ask until the user stops reading it.
//! 3. A node the lead filed from a user request goes back when it
//!    leaves the turn as a bare idea: neither dispatched (a claim on it, or a
//!    status past the idea rungs) nor parked with a named reason (a deferral,
//!    which always carries one, or a blocker).
//!
//! A turn is every row after the previous end-of-turn reply, so a beat woken
//! by a loop, mail or hook row is its own turn whatever shape the wake takes.
//! Claude transcripts only: a codex rollout carries no claude assistant row,
//! so the gate passes it.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

use serde::Deserialize;

use crate::repeated_asks::{same_ask, waiting_asks_in};

/// The transcript tail the gate reads. A lead transcript grows for days; the
/// current turn sits at the end.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;
/// How far back the filing check reaches past the turn start (an SQLite
/// date modifier), so a node filed before a blocked stop is still read on
/// the next one.
const FILING_LOOKBACK: &str = "-2 hours";
/// Shell commands that read live state an ask can rest on. The check-in is
/// not one: a lead runs it every beat, so it would clear every stale ask.
const LIVE_READS: &[&str] = &[
    "gh run ",
    "gh pr ",
    "gh api ",
    "gh release ",
    "fno inbox ",
    "fno do pr ",
    "fno backlog get ",
];
/// How many earlier replies must already carry an ask before the same line
/// in this reply counts as a repeat to file: the third statement, so an ask
/// said twice never reaches a fourth.
const REPEAT_PRIOR: usize = 2;
/// How many earlier end-of-turn replies the repeat check reads.
const PRIOR_WINDOW: usize = 20;
/// The door that files an ask on the question board.
const FILING_DOOR: &str = "fno inbox outstanding ask";
/// The statuses a bare filing holds: nothing has picked the node up.
const UNDISPATCHED: &[&str] = &["idea", "intake", "triage", "design"];

#[derive(Debug, Default)]
pub(super) struct Turn {
    /// The timestamp of the first row after the previous end-of-turn reply.
    started_at: Option<String>,
    /// Every shell command the lead ran in this turn.
    commands: Vec<String>,
    /// The text of the last end-of-turn replies before this turn, oldest first.
    prior_replies: Vec<String>,
}

/// Some block reason when the ending lead turn fails either check.
pub(super) fn gate(transcript: &Path, session_ids: &[&str], message: &str) -> Option<String> {
    let turn = parse_turn(&read_tail(transcript)?, message)?;
    if let Some(reason) = unread_ask(message, &turn) {
        return Some(reason);
    }
    if let Some(reason) = repeated_ask(message, &turn) {
        return Some(reason);
    }
    let since = turn.started_at.as_deref()?;
    let graph = crate::backlog::database_path(&crate::graph_get::default_graph_path());
    let nodes = undispatched_operator_nodes(&graph, session_ids, since, FILING_LOOKBACK);
    (!nodes.is_empty()).then(|| undispatched_reason(&nodes, lead_level(session_ids)))
}

/// The role level the registry holds for the first of these sessions that
/// carries one. An unreadable registry or an unpromoted session reads as
/// none, which keeps the dispatch wording.
fn lead_level(session_ids: &[&str]) -> Option<i64> {
    let registry =
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json()).ok()?;
    registry
        .entries
        .iter()
        .filter(|row| {
            row.harness_session_id
                .as_deref()
                .is_some_and(|id| !id.is_empty() && session_ids.contains(&id))
        })
        .find_map(|row| row.role_level.map(i64::from))
}

fn read_tail(transcript: &Path) -> Option<String> {
    let mut file = std::fs::File::open(transcript).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // A cut first line is half a row; drop it.
    Some(if start > 0 {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_string())
            .unwrap_or_default()
    } else {
        text
    })
}

/// One transcript row, parsed once. Only the fields the gate reads.
#[derive(Deserialize)]
struct Row {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "isSidechain", default)]
    is_sidechain: bool,
    timestamp: Option<String>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    stop_reason: Option<String>,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type", default)]
    kind: String,
    name: Option<String>,
    text: Option<String>,
    input: Option<BlockInput>,
}

#[derive(Deserialize)]
struct BlockInput {
    // Another tool's input can carry a non-string `command`; that must not
    // drop the row and the Bash calls beside it.
    command: Option<serde_json::Value>,
}

impl Row {
    fn is_assistant(&self) -> bool {
        self.kind == "assistant"
    }

    fn is_end_turn_reply(&self) -> bool {
        self.is_assistant()
            && self.message.as_ref().and_then(|m| m.stop_reason.as_deref()) == Some("end_turn")
    }

    fn blocks(&self) -> &[Block] {
        match self.message.as_ref().and_then(|m| m.content.as_ref()) {
            Some(Content::Blocks(blocks)) => blocks,
            _ => &[],
        }
    }

    /// The reply text, joined the way the loop-check reader joins it.
    fn text(&self) -> String {
        match self.message.as_ref().and_then(|m| m.content.as_ref()) {
            Some(Content::Text(text)) => text.clone(),
            Some(Content::Blocks(blocks)) => blocks
                .iter()
                .filter(|b| b.kind == "text")
                .filter_map(|b| b.text.as_deref())
                .collect::<Vec<_>>()
                .join(" "),
            None => String::new(),
        }
    }
}

/// The turn that `message` ends. When the harness already wrote `message`
/// as the newest end-of-turn row, the boundary is the end-of-turn row of the
/// reply before it. One reply can land as several rows, its thinking and then
/// its text, each stamped `end_turn` under one message id. None for a
/// transcript with no claude assistant row, such as a codex rollout, whose
/// commands this parser cannot see.
fn parse_turn(raw: &str, message: &str) -> Option<Turn> {
    let rows: Vec<Row> = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Row>(line).ok())
        .filter(|row| !row.is_sidechain)
        .collect();
    if !rows.iter().any(Row::is_assistant) {
        return None;
    }
    let mut ends = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.is_end_turn_reply())
        .map(|(i, _)| i)
        .rev();
    let last = ends.next();
    let written = last.is_some_and(|i| {
        rows.get(i)
            .is_some_and(|row| row.text().trim() == message.trim())
            && !rows.iter().skip(i + 1).any(Row::is_assistant)
    });
    let reply_id = |i: usize| {
        rows.get(i)
            .and_then(|row| row.message.as_ref()?.id.as_deref())
    };
    let boundary = match last {
        Some(i) if written => {
            ends.find(|&end| reply_id(end).is_none() || reply_id(end) != reply_id(i))
        }
        _ => last,
    };
    let current: Vec<&Row> = rows.iter().skip(boundary.map_or(0, |i| i + 1)).collect();
    let commands = current
        .iter()
        .filter(|row| row.is_assistant())
        .flat_map(|row| row.blocks())
        .filter(|b| b.kind == "tool_use" && b.name.as_deref() == Some("Bash"))
        .filter_map(|b| {
            b.input
                .as_ref()
                .and_then(|i| i.command.as_ref()?.as_str().map(str::to_string))
        })
        .collect();
    let mut prior_replies: Vec<String> = rows
        .iter()
        .take(boundary.map_or(0, |i| i + 1))
        .filter(|row| row.is_end_turn_reply())
        .map(Row::text)
        .filter(|text| !text.trim().is_empty())
        .collect();
    let excess = prior_replies.len().saturating_sub(PRIOR_WINDOW);
    prior_replies.drain(..excess);
    Some(Turn {
        started_at: current.iter().find_map(|row| row.timestamp.clone()),
        commands,
        prior_replies,
    })
}

fn unread_ask(message: &str, turn: &Turn) -> Option<String> {
    if turn
        .commands
        .iter()
        .any(|command| LIVE_READS.iter().any(|read| command.contains(read)))
    {
        return None;
    }
    let ask = waiting_asks_in(message).into_iter().next()?;
    Some(format!(
        "This report says work waits on the user (\"{ask}\"), and this turn read no live state \
behind it. Re-read that state now (gh run view, gh pr view, fno do pr status, fno inbox \
outstanding). If it has not changed since you last said it, drop the line: an ask is said once \
and re-raised only when its state changes. If it changed, say what changed."
    ))
}

/// Some block reason when `message` states a waiting-on-you ask that at least
/// [`REPEAT_PRIOR`] earlier replies already stated, and this turn filed
/// nothing. The board holds one copy of a decision with what each option
/// does; the reply footer is read from it, never typed again.
fn repeated_ask(message: &str, turn: &Turn) -> Option<String> {
    if turn
        .commands
        .iter()
        .any(|command| command.contains(FILING_DOOR))
    {
        return None;
    }
    let prior: Vec<Vec<String>> = turn
        .prior_replies
        .iter()
        .map(|reply| waiting_asks_in(reply))
        .collect();
    let ask = waiting_asks_in(message).into_iter().find(|ask| {
        prior
            .iter()
            .filter(|asks| asks.iter().any(|seen| same_ask(ask, seen)))
            .count()
            >= REPEAT_PRIOR
    })?;
    Some(format!(
        "This report repeats an ask that {REPEAT_PRIOR} earlier replies already carried \
(\"{ask}\"). A decision lives on the question board once. File it now with what each option \
does: {FILING_DOOR} --question-file q.md --node <node>. Then drop the line from this reply: \
`fno inbox outstanding` renders the open asks, so paste its output and never retype it. If the \
decision is reversible and you hold a recommendation, decide it and tell the user it is reversible."
    ))
}

/// The `operator_request` nodes these sessions filed since the earlier of
/// `since` and now shifted by `lookback`, that still sit undispatched and
/// unparked. An unreadable graph reads as none: the gate never holds a stop
/// on its own read failure.
fn undispatched_operator_nodes(
    graph: &Path,
    session_ids: &[&str],
    since: &str,
    lookback: &str,
) -> Vec<(String, String)> {
    let Ok(connection) = crate::store_conn::open_read(graph) else {
        return Vec::new();
    };
    let statuses = UNDISPATCHED
        .iter()
        .map(|status| format!("'{status}'"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT n.id, n.title FROM node_provenance p JOIN nodes n ON n.id = p.node_id \
         WHERE p.source_session_id = ?1 \
           AND (p.source_kind = 'operator_request' OR p.request_origin = 'operator_request') \
           AND julianday(n.created_at) >= min(julianday(?2), julianday('now', ?3)) \
           AND n.archived_at IS NULL \
           AND n.status IN ({statuses}) \
           AND NOT EXISTS (SELECT 1 FROM claims c WHERE c.key = 'node:' || n.id) \
           AND NOT EXISTS (SELECT 1 FROM relations r \
                           WHERE r.type = 'blocks' AND r.related_node_id = n.id) \
         ORDER BY n.created_at"
    );
    let Ok(mut statement) = connection.prepare(&sql) else {
        return Vec::new();
    };
    let mut nodes: Vec<(String, String)> = Vec::new();
    for session in session_ids.iter().filter(|id| !id.is_empty()) {
        let Ok(rows) = statement.query_map([*session, since, lookback], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            continue;
        };
        for row in rows.flatten() {
            if !nodes.iter().any(|(id, _)| *id == row.0) {
                nodes.push(row);
            }
        }
    }
    nodes
}

/// A level 0 or 1 lead's org is its direct reports (project or epic leads), so
/// it never dispatches a node itself: it routes the node to the lead that owns
/// its epic, or seats one. Any other lead, or an unresolved level, dispatches.
fn undispatched_reason(nodes: &[(String, String)], level: Option<i64>) -> String {
    let list = nodes
        .iter()
        .map(|(id, title)| format!("{id} ({title})"))
        .collect::<Vec<_>>()
        .join(", ");
    let first = nodes.first().map_or("<id>", |(id, _)| id.as_str());
    if level.is_some_and(|l| l <= 1) {
        return format!(
            "This lead filed {list} from a user request (`operator_request`) and left it a bare idea. \
Your org is lead reports, so route it to the lead that owns its epic: fno agent mail send \
<epic-lead> \"{first} is yours to dispatch\". If the epic has no live lead, seat one: \
fno agent spawn --as thread --promote <epic> \"/fno:lead\". Or park it: fno backlog defer {first} \
-K later -R \"<why it waits>\", or name its blocker: fno backlog update {first} blocked_by+=<id>."
        );
    }
    format!(
        "This lead filed {list} from a user request (`operator_request`) and left it a bare idea. \
A node filed from a user request leaves the turn dispatched or parked with a named reason. \
Dispatch it: fno agent spawn \"/fno:target {first}\". A high, size L or premise-question node owes a plan first, so run /fno:blueprint subagent {first} instead. Or park it: fno backlog defer {first} \
-K later -R \"<why it waits>\", or name its blocker: fno backlog update {first} blocked_by+=<id>."
    )
}

#[cfg(test)]
#[path = "lead_turn_tests.rs"]
mod tests;
