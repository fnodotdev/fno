//! The requests read model behind `fno inbox user requests`: each of the
//! operator's asks across sessions, merged when repeated, with a count, its
//! node, the node's state and a rank.
//!
//! The fold reads the asks the You walk already split (mail and machine
//! rows never reach it, so it adds no classifier) and links each to a node
//! in order: the ack ledger's `node:<id>` outcome, then a node id typed in
//! the ask. Text similarity to node titles is deliberately not a link:
//! measured 2026-11-21 over 48 ack-linked asks against 7053 nodes, the acked
//! node scored highest for only 4 of them. Asks then merge by node, by a
//! normalized text key, and by the repeated-asks word overlap, whose 0.6
//! floor sat in an empty gap between true repeats (0.63 and up) and the
//! nearest false pair (0.46) over 1477 asks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::you_threads::AskTurn;

/// An open node with no movement for this long reads `stalled`.
const STALLED_DAYS: i64 = 3;
/// An ask with no node this long after its newest repeat reads `no_node`.
const NO_NODE_DAYS: i64 = 1;
/// The default reach when `--since` is absent.
pub(crate) const WINDOW_DAYS: i64 = 30;
/// Under this many content words an unlinked ask is a reply ("yes",
/// "continue"), and under the second count when the agent's reply before
/// it ended on a question.
const MIN_WORDS: usize = 4;
const MIN_WORDS_AFTER_QUESTION: usize = 12;
const KEY_CHARS: usize = 200;
const TEXT_CHARS: usize = 200;
const DAY: i64 = 86_400;

/// One ack ledger line; only a `node:<id>` outcome links.
#[derive(Debug, Deserialize)]
struct AckRow {
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
}

/// The node fields the fold reads, parsed once from a graph row.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct NodeFacts {
    pub id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub touched_at: Option<String>,
    #[serde(default)]
    pub sessions: Vec<SessionSpan>,
    #[serde(default)]
    pub progress_notes: Vec<NoteStamp>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct SessionSpan {
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct NoteStamp {
    #[serde(default)]
    pub ts: Option<String>,
}

/// What the fold left out, by reason. `cross_node` counts node pairs whose
/// asks read alike but stay apart because each has its own node.
#[derive(Debug, Default, Serialize, PartialEq)]
pub(crate) struct Skipped {
    pub reply: u64,
    pub cross_node: u64,
}

/// One agent response inside an ask group: the session that answered,
/// when, the reply excerpt, and the transcript that carries it. The
/// evidence chain a reader walks to check the row's judged outcome.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct ResponseRef {
    pub session: String,
    pub name: String,
    pub ts: String,
    pub reply: String,
    pub transcript: String,
}

/// One merged ask. `key` is `node:<id>` once linked, else `ask:<earliest
/// turn id>`; `aliases` keeps every turn id, so a reader that stored an
/// `ask:` key finds the row after it links.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct RequestRow {
    pub key: String,
    pub aliases: Vec<String>,
    pub text: String,
    /// Distinct sessions the ask was typed in; `turn_count` counts turns.
    pub ask_count: usize,
    pub turn_count: usize,
    pub first_ts: String,
    pub last_ts: String,
    pub sessions: Vec<String>,
    pub node: Option<String>,
    pub node_link: Option<&'static str>,
    pub node_status: Option<String>,
    pub node_completed_at: Option<String>,
    pub reply_excerpt: String,
    /// Every agent response across the group's asks, oldest first.
    pub responses: Vec<ResponseRef>,
    /// `solved`, `lost`, `forgotten` or `open`: the judged outcome.
    pub outcome: &'static str,
    /// The observed facts the judgment rests on.
    pub outcome_why: String,
    /// `new`, `no_node`, `linked`, `stalled`, `done` or `regression`.
    pub state: &'static str,
    pub days_unaddressed: i64,
    /// `ask_count` x `days_unaddressed`.
    pub rank_score: i64,
}

/// How many replied responses a board row carries: the web row lists the
/// newest four.
const BOARD_RESPONSES: usize = 4;

/// What the boards show of one row: the fields they render, the newest
/// replied responses, and how many responses replied in all.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct BoardRow<'a> {
    pub text: &'a str,
    pub ask_count: usize,
    pub first_ts: &'a str,
    pub last_ts: &'a str,
    pub node: Option<&'a str>,
    pub node_status: Option<&'a str>,
    pub state: &'static str,
    pub days_unaddressed: i64,
    pub reply_excerpt: &'a str,
    pub outcome: &'static str,
    pub outcome_why: &'a str,
    pub replied: usize,
    pub responses: Vec<&'a ResponseRef>,
}

impl RequestRow {
    pub(crate) fn board(&self) -> BoardRow<'_> {
        let replied: Vec<&ResponseRef> = self
            .responses
            .iter()
            .filter(|r| !r.reply.trim().is_empty())
            .collect();
        let skip = replied.len().saturating_sub(BOARD_RESPONSES);
        BoardRow {
            text: &self.text,
            ask_count: self.ask_count,
            first_ts: &self.first_ts,
            last_ts: &self.last_ts,
            node: self.node.as_deref(),
            node_status: self.node_status.as_deref(),
            state: self.state,
            days_unaddressed: self.days_unaddressed,
            reply_excerpt: &self.reply_excerpt,
            outcome: self.outcome,
            outcome_why: &self.outcome_why,
            replied: replied.len(),
            responses: replied.into_iter().skip(skip).collect(),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Fold {
    pub rows: Vec<RequestRow>,
    pub skipped: Skipped,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestsError {
    #[error("no operator capture directory could be resolved")]
    NoCaptureDir,
    #[error("the backlog graph could not be read: {0}")]
    Graph(String),
}

fn epoch(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|t| t.timestamp())
}

fn content_words(text: &str) -> usize {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3 && !w.bytes().all(|b| b.is_ascii_digit()))
        .count()
}

fn is_reply(turn: &AskTurn) -> bool {
    let words = content_words(&turn.typed_text);
    words < MIN_WORDS || (turn.after_question && words < MIN_WORDS_AFTER_QUESTION)
}

/// Every node-id-shaped word typed in the ask, in order.
fn typed_ids(text: &str) -> Vec<String> {
    static ID: OnceLock<regex::Regex> = OnceLock::new();
    let re = ID.get_or_init(|| {
        regex::Regex::new(r"\b[a-z][a-z0-9]{0,7}-[0-9a-f]{4,12}\b").expect("valid pattern")
    });
    re.find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// The first node id typed in the ask that names a node in the graph.
fn mentioned(text: &str, nodes: &HashMap<&str, &NodeFacts>) -> Option<String> {
    typed_ids(text)
        .into_iter()
        .find(|id| nodes.contains_key(id.as_str()))
}

fn flat(text: &str, chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(chars).collect();
    if flat.chars().count() > chars {
        out.push('\u{2026}');
    }
    out
}

/// The node's newest movement: `touched_at` moves only on curation fields,
/// so a session span or a progress note counts too.
fn movement(node: &NodeFacts) -> Option<i64> {
    let spans = node
        .sessions
        .iter()
        .flat_map(|s| [s.started_at.as_deref(), s.ended_at.as_deref()]);
    let notes = node.progress_notes.iter().map(|n| n.ts.as_deref());
    std::iter::once(node.touched_at.as_deref())
        .chain(spans)
        .chain(notes)
        .flatten()
        .filter_map(epoch)
        .max()
}

/// Union-find over asks; a group holds at most one node.
struct Groups {
    parent: Vec<usize>,
    node: Vec<Option<String>>,
    refused: BTreeSet<(String, String)>,
}

// Every index is a member id in 0..n, the length both vecs are built with.
#[allow(clippy::indexing_slicing)]
impl Groups {
    fn new(nodes: Vec<Option<String>>) -> Self {
        Groups {
            parent: (0..nodes.len()).collect(),
            node: nodes,
            refused: BTreeSet::new(),
        }
    }

    fn node_of(&self, root: usize) -> Option<String> {
        self.node[root].clone()
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    /// Join two groups unless each carries a different node; a refusal
    /// records the node pair once.
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        if let (Some(x), Some(y)) = (&self.node[ra], &self.node[rb]) {
            if x != y {
                let pair = if x < y {
                    (x.clone(), y.clone())
                } else {
                    (y.clone(), x.clone())
                };
                self.refused.insert(pair);
                return;
            }
        }
        let node = self.node[ra].take().or_else(|| self.node[rb].take());
        self.parent[rb] = ra;
        self.node[ra] = node;
    }
}

/// An ask kept for the fold with its node link (`ack` or `mention`).
type Kept<'a> = (&'a AskTurn, Option<(String, &'static str)>);

/// Link each turn to a node and drop the replies: an ack outcome first,
/// then a node id typed in the ask. A linked turn is kept however short.
fn link_turns<'a>(
    turns: &'a [AskTurn],
    acks: &HashMap<String, String>,
    by_id: &HashMap<&str, &NodeFacts>,
    skipped: &mut Skipped,
) -> Vec<Kept<'a>> {
    let mut kept = Vec::new();
    for turn in turns {
        let link = acks
            .get(&turn.turn_id)
            .map(|id| (id.clone(), "ack"))
            .or_else(|| mentioned(&turn.typed_text, by_id).map(|id| (id, "mention")));
        if link.is_none() && is_reply(turn) {
            skipped.reply += 1;
            continue;
        }
        kept.push((turn, link));
    }
    kept
}

/// Merge the kept asks: same node first, then the same normalized text,
/// then word overlap at the repeated-asks floor.
fn merge(kept: &[Kept<'_>]) -> Groups {
    let mut groups = Groups::new(
        kept.iter()
            .map(|(_, l)| l.as_ref().map(|(id, _)| id.clone()))
            .collect(),
    );
    let mut by_node: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, (turn, link)) in kept.iter().enumerate() {
        if let Some((id, _)) = link {
            by_node.entry(id.as_str()).or_default().push(i);
        }
        by_key
            .entry(flat(&turn.typed_text.to_lowercase(), KEY_CHARS))
            .or_default()
            .push(i);
    }
    for members in by_node.values().chain(by_key.values()) {
        if let Some((&head, rest)) = members.split_first() {
            for &m in rest {
                groups.union(head, m);
            }
        }
    }
    let words: Vec<HashSet<String>> = kept
        .iter()
        .map(|(t, _)| crate::repeated_asks::tokens(&t.typed_text.to_lowercase()))
        .collect();
    for (i, a) in words.iter().enumerate() {
        for (j, b) in words.iter().enumerate().skip(i + 1) {
            // An overlap of 0.6 needs the smaller set at 0.6 of the larger.
            let (small, large) = (a.len().min(b.len()), a.len().max(b.len()));
            if small * 5 < large * 3 || groups.find(i) == groups.find(j) {
                continue;
            }
            if crate::repeated_asks::same_tokens(a, b) {
                groups.union(i, j);
            }
        }
    }
    groups
}

/// Fold ask turns into merged request rows, highest rank first. `acks` maps
/// a turn id to its acked node id; `now` is epoch seconds.
pub(crate) fn fold(
    turns: &[AskTurn],
    acks: &HashMap<String, String>,
    nodes: &[NodeFacts],
    now: i64,
) -> Fold {
    let by_id: HashMap<&str, &NodeFacts> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut skipped = Skipped::default();
    let kept = link_turns(turns, acks, &by_id, &mut skipped);
    let mut groups = merge(&kept);
    let mut members: BTreeMap<usize, Vec<(&AskTurn, Option<&'static str>)>> = BTreeMap::new();
    for (i, (turn, link)) in kept.iter().enumerate() {
        let root = groups.find(i);
        members
            .entry(root)
            .or_default()
            .push((*turn, link.as_ref().map(|(_, how)| *how)));
    }
    let mut rows: Vec<RequestRow> = members
        .into_iter()
        .map(|(root, group)| row_for(&group, groups.node_of(root), &by_id, now))
        .collect();
    rows.sort_by(|a, b| {
        b.rank_score
            .cmp(&a.rank_score)
            .then_with(|| b.last_ts.cmp(&a.last_ts))
    });
    skipped.cross_node = groups.refused.len() as u64;
    Fold { rows, skipped }
}

/// The judged outcome and the facts behind it, from what the row already
/// observed. A closed node reads solved unless the ask came back after the
/// close, or the node went quiet: both read forgotten. A reply the operator
/// asked again past reads forgotten too. Silence with no node reads lost.
/// Everything still in flight reads open. `turns` is oldest first.
fn judge(
    state: &str,
    node: Option<&str>,
    node_status: Option<&str>,
    completed: Option<&str>,
    turns: &[&AskTurn],
    ask_count: usize,
) -> (&'static str, String) {
    let date = |ts: &str| ts.get(0..10).unwrap_or(ts).to_string();
    let id = node.unwrap_or("?");
    let status = node_status.unwrap_or("open");
    let newest = turns.last().copied();
    match state {
        "done" => (
            "solved",
            format!(
                "node {id} closed {}",
                completed
                    .map(|c| date(c))
                    .unwrap_or_else(|| "without a close date".into()),
            ),
        ),
        "regression" => (
            "forgotten",
            format!(
                "node {id} closed {}, asked again {}",
                completed.map(|c| date(c)).unwrap_or_else(|| "?".into()),
                newest.map(|t| date(&t.ts)).unwrap_or_else(|| "?".into()),
            ),
        ),
        "stalled" => (
            "forgotten",
            format!("node {id} {status} took the ask and has not moved since"),
        ),
        "linked" => ("open", format!("node {id} {status} holds the ask")),
        "no_node" => {
            // The reply a repeat forgot is one that came before the newest
            // ask: a reply on the newest turn itself is still fresh, not
            // forgotten evidence, so it reads open.
            let answered = turns
                .split_last()
                .and_then(|(_newest, earlier)| {
                    earlier
                        .iter()
                        .rev()
                        .find(|t| !t.reply_excerpt.is_empty())
                        .map(|t| (t, true))
                })
                .or_else(|| {
                    turns
                        .iter()
                        .rev()
                        .find(|t| !t.reply_excerpt.is_empty())
                        .map(|t| (t, false))
                });
            match answered {
                Some((t, true)) if ask_count > 1 => (
                    "forgotten",
                    format!(
                        "reply {} in {}, asked again {}",
                        date(&t.ts),
                        t.session_id,
                        newest.map(|t| date(&t.ts)).unwrap_or_else(|| "?".into()),
                    ),
                ),
                Some((t, _)) => ("open", format!("reply {} in {}", date(&t.ts), t.session_id)),
                None => (
                    "lost",
                    format!(
                        "no reply and no node since {}",
                        newest.map(|t| date(&t.ts)).unwrap_or_else(|| "?".into()),
                    ),
                ),
            }
        }
        _ => ("open", format!("asked {ask_count}x, awaiting a reply")),
    }
}

/// The session name a response line shows: the registry name, or none. A
/// name that is empty or echoes the session id is the enumerator's fallback,
/// not a name, so it clears and the boards show their unnamed-session label
/// while the id stays in the web title for provenance.
fn display_name(session: &str, name: &str) -> String {
    let id_short = session.get(0..8).unwrap_or(session);
    if name.is_empty() || name == session || name == id_short {
        String::new()
    } else {
        name.to_string()
    }
}

/// One group's row. `group` holds the turns oldest first (the walk sorts
/// them) with each turn's own link kind.
fn row_for(
    group: &[(&AskTurn, Option<&'static str>)],
    node: Option<String>,
    by_id: &HashMap<&str, &NodeFacts>,
    now: i64,
) -> RequestRow {
    let mut turns: Vec<&AskTurn> = group.iter().map(|(t, _)| *t).collect();
    turns.sort_by(|a, b| a.ts.cmp(&b.ts));
    let first = turns.first().copied();
    let newest = turns.last().copied();
    let mut sessions: Vec<String> = Vec::new();
    for t in &turns {
        if !sessions.contains(&t.session_id) {
            sessions.push(t.session_id.clone());
        }
    }
    let node_link = node.as_ref().and(
        group
            .iter()
            .filter_map(|(_, how)| *how)
            .min_by_key(|how| *how != "ack"),
    );
    let facts = node.as_deref().and_then(|id| by_id.get(id).copied());
    let first_epoch = first.and_then(|t| epoch(&t.ts)).unwrap_or(now);
    let last_epoch = newest.and_then(|t| epoch(&t.ts)).unwrap_or(now);
    let since = |from: i64| (now - from).max(0) / DAY;
    let (state, days) = match facts {
        Some(n) if matches!(n.status.as_deref(), Some("done") | Some("superseded")) => {
            let closed = n
                .completed_at
                .as_deref()
                .or(n.touched_at.as_deref())
                .and_then(epoch);
            let reask =
                closed.and_then(|c| turns.iter().filter_map(|t| epoch(&t.ts)).find(|&ts| ts > c));
            match reask {
                Some(ts) => ("regression", since(ts)),
                None => ("done", 0),
            }
        }
        Some(n) => {
            let still = movement(n).is_none_or(|m| now - m > STALLED_DAYS * DAY);
            (if still { "stalled" } else { "linked" }, since(first_epoch))
        }
        None if now - last_epoch > NO_NODE_DAYS * DAY => ("no_node", since(first_epoch)),
        None => ("new", since(first_epoch)),
    };
    let key = match (&node, first) {
        (Some(id), _) => format!("node:{id}"),
        (None, Some(t)) => format!("ask:{}", t.turn_id),
        (None, None) => String::new(),
    };
    let ask_count = sessions.len();
    let responses: Vec<ResponseRef> = turns
        .iter()
        .map(|t| ResponseRef {
            session: t.session_id.clone(),
            name: display_name(&t.session_id, &t.name),
            ts: t.ts.clone(),
            reply: t.reply_excerpt.clone(),
            transcript: t.transcript.clone(),
        })
        .collect();
    let (outcome, outcome_why) = judge(
        state,
        node.as_deref(),
        facts.and_then(|n| n.status.as_deref()),
        facts.and_then(|n| n.completed_at.as_deref()),
        &turns,
        ask_count,
    );
    RequestRow {
        key,
        aliases: turns.iter().map(|t| t.turn_id.clone()).collect(),
        text: newest
            .map(|t| flat(&t.typed_text, TEXT_CHARS))
            .unwrap_or_default(),
        ask_count,
        turn_count: turns.len(),
        first_ts: first.map(|t| t.ts.clone()).unwrap_or_default(),
        last_ts: newest.map(|t| t.ts.clone()).unwrap_or_default(),
        sessions,
        node_status: facts.and_then(|n| n.status.clone()),
        node_completed_at: facts.and_then(|n| n.completed_at.clone()),
        node,
        node_link,
        reply_excerpt: newest.map(|t| t.reply_excerpt.clone()).unwrap_or_default(),
        responses,
        outcome,
        outcome_why,
        state,
        days_unaddressed: days,
        rank_score: days * ask_count as i64,
    }
}

/// One session's ack ledger as turn id -> node id. A missing or unreadable
/// ledger links nothing; a malformed line is skipped.
pub(crate) fn read_ack_links(path: &Path) -> HashMap<String, String> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<AckRow>(line).ok())
        .filter_map(|row| {
            let node = row.outcome?.strip_prefix("node:")?.trim().to_string();
            (!node.is_empty()).then_some((row.turn_id?, node))
        })
        .collect()
}

/// Every read the fold needs, once: the cached reach since `since`, each
/// asking session's ack ledger, and the graph.
pub(crate) fn load(
    home: &crate::paths::AgentsHome,
    since: &str,
    since_epoch: u64,
) -> Result<Fold, RequestsError> {
    let registry = crate::mail_threads::registry_rows();
    let inputs = crate::operator_turns::all_asks_inputs(home, &registry)
        .ok_or(RequestsError::NoCaptureDir)?;
    let turns = crate::you_threads::ask_turns_since(
        &inputs,
        &crate::operator_turns::codex_sessions_dir(),
        &crate::operator_turns::reach_cache_path(home),
        since,
        since_epoch,
    );
    let mut acks: HashMap<String, String> = HashMap::new();
    let asking: BTreeSet<&str> = turns.iter().map(|t| t.session_id.as_str()).collect();
    for sid in asking {
        acks.extend(read_ack_links(&crate::operator_turns::ledger_path(
            &inputs.capture_dir,
            sid,
        )));
    }
    let mut ids: BTreeSet<String> = acks.values().cloned().collect();
    ids.extend(turns.iter().flat_map(|t| typed_ids(&t.typed_text)));
    let nodes = read_nodes(&ids)?;
    Ok(fold(&turns, &acks, &nodes, chrono::Utc::now().timestamp()))
}

/// The graph rows the fold can link: only the ids an ack or an ask names.
/// The whole graph (7,000 nodes) cost 1.5 s of a 2 s warm read, measured
/// 2026-12-27.
fn read_nodes(ids: &BTreeSet<String>) -> Result<Vec<NodeFacts>, RequestsError> {
    const ID_BATCH: usize = 400;
    let graph = crate::graph_get::default_graph_path();
    let ids: Vec<String> = ids.iter().cloned().collect();
    let mut nodes = Vec::new();
    for batch in ids.chunks(ID_BATCH) {
        let query = crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(batch.to_vec()),
                ..Default::default()
            },
            ..Default::default()
        };
        let rows = crate::graph_store::read_rows_where(&graph, &query)
            .map_err(|e| RequestsError::Graph(e.to_string()))?;
        nodes.extend(
            crate::backlog::api::rows_in(&rows)
                .iter()
                .filter_map(|row| NodeFacts::deserialize(row).ok()),
        );
    }
    Ok(nodes)
}

#[cfg(test)]
#[path = "requests_fold_tests.rs"]
mod tests;
