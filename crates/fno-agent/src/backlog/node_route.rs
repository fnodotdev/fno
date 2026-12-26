//! The one owner of "which backlog node does this registry row work"
//! (law d-bbcd48b5).
//!
//! The retirement sweep used to key provenance on ONE route, the reverse
//! join from `node.sessions[]`. When the forward write into
//! `sessions[]` was missed, nothing else was consulted, and 26 of 44 live
//! rows kept for `no provenance`. The law withdrew that: provenance is
//! RECOVERED from any declared source, the sources cross-check rather than
//! merely substitute, and the retirement records WHICH source answered.
//!
//! The declared cascade has a strong tier of dispatch records - `Sessions`
//! (the reverse join), `Registry` (the stored `node` field), and `Name` (the
//! node id embedded in the row name) - followed by a weak tier of transcript
//! mentions - `TranscriptFirst` (the first user message, which carries the
//! dispatch brief - the launch prompt itself) and `TranscriptLast`. The first
//! source that answers owns the verdict; strong-tier sources disagree with
//! each other. A weak source never vetoes a strong record.
//!
//! Within the weak tier, `TranscriptLast` reads only a REAL user turn -
//! typed text or delivered mail, never a tool result or a loaded skill body
//! riding the same harness "user" role, and never assistant text: a worker
//! launched on a done node, then handed an open one by mail, must not
//! retire while it still works on it, and ONLY a turn a person or a peer
//! actually sent may say so. The newest such turn that names a node
//! decides. It AGREES with `TranscriptFirst`'s launch node when it names
//! that node or the launch node's own parent epic - the same
//! work seen one level up. It CONFLICTS, and holds the row, when it names a
//! different node that is itself unfinished (or unreadable - an unknown
//! node is never read as done): a genuine retask onto open work the launch
//! prompt never saw. A different node that is ALSO done carries no retask
//! risk and is silently dropped, never contested. With no launch node at
//! all, the newest real turn's node stands in by itself - it is real
//! information, not a stray mention - and with neither, nothing resolves.
//!
//! There is deliberately no mux-pane source: measured on the live registry,
//! the transcript route already resolves every row a name cannot, and the
//! rows nothing resolves genuinely work no node. The enum is an ordered
//! declared list, so adding `MuxPane` is one variant and one arm.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::gc_sweep::GraphRead;
use crate::graph_store::WorkState;
use crate::state::RegistryEntry;

/// Which provenance source answered. The tier order is the declared cascade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeSource {
    Sessions,
    Registry,
    Name,
    TranscriptFirst,
    TranscriptLast,
}

impl NodeSource {
    /// The token the retire basis prints, so a wrong retirement is auditable
    /// by reading one line.
    pub fn as_str(&self) -> &'static str {
        match self {
            NodeSource::Sessions => "sessions",
            NodeSource::Registry => "registry",
            NodeSource::Name => "name",
            NodeSource::TranscriptFirst => "transcript-first",
            NodeSource::TranscriptLast => "transcript-last",
        }
    }

    /// True when the source is a weak transcript witness: a mention,
    /// never ownership. The dead-work gate keeps only on a strong source.
    pub fn is_transcript(self) -> bool {
        matches!(
            self,
            NodeSource::TranscriptFirst | NodeSource::TranscriptLast
        )
    }
}

/// The cascade verdict for one row: the node, which source answered, every
/// source that agreed, and the first conflict that holds the row.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NodeRoute {
    pub node: Option<String>,
    pub source: Option<NodeSource>,
    pub agreeing: Vec<NodeSource>,
    pub conflict: Option<(NodeSource, String)>,
}

/// Read the transcript bounds the same way `gc::transcript_age_s` picks the
/// freshest match: a session can leave stubs in other project dirs, and a
/// stub must not read as the transcript.
fn newest<'a>(paths: &'a [PathBuf]) -> Option<&'a Path> {
    paths
        .iter()
        .max_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0)
        })
        .map(|p| p.as_path())
}

const SCAN_LIMIT_BYTES: u64 = 8 * 1024 * 1024;
const BACKWARD_CHUNK_BYTES: u64 = 1024 * 1024;

/// The first witness reads forward from the head: the dispatch brief lives
/// in the first user message, so the walk stops at the first naming line
/// and `limit` only bounds pathological files.
fn head_lines(path: &Path, limit: u64) -> Vec<String> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let read_len = len.min(limit);
    let mut raw: Vec<u8> = Vec::with_capacity(read_len as usize);
    if file.take(read_len).read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    String::from_utf8_lossy(&raw)
        .split('\n')
        .map(str::to_string)
        .collect()
}

/// Walk a transcript's lines backward from EOF in chunks, newest first,
/// handing each complete line to `hit` until it answers true. The chunk
/// boundary never drops a line: the fragment straddling it is carried and
/// reassembled with the next chunk's head, so the line a fixed window
/// would discard still answers. The walk stops at the first `true`, at
/// file start, or once `limit` bytes have passed without an answer - the
/// cap is the valve for a transcript that names nothing, not a window
/// over the evidence.
pub(crate) fn walk_lines_backward(
    path: &Path,
    limit: u64,
    mut hit: impl FnMut(&str) -> bool,
) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut pos = len;
    let mut scanned = 0u64;
    let mut carry = String::new();
    while pos > 0 {
        if scanned >= limit {
            return false;
        }
        let start = pos.saturating_sub(BACKWARD_CHUNK_BYTES);
        let read_len = pos - start;
        if file.seek(SeekFrom::Start(start)).is_err() {
            return false;
        }
        let mut raw = vec![0u8; read_len as usize];
        if file.read_exact(&mut raw).is_err() {
            return false;
        }
        scanned += read_len;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let mut segments: Vec<&str> = text.split('\n').collect();
        let head = segments.pop().unwrap_or_default();
        if segments.is_empty() {
            if start > 0 {
                // one giant line spans the whole chunk: keep accumulating
                carry = format!("{head}{carry}");
                pos = start;
                continue;
            }
            return hit(head);
        }
        let mut crossing = String::with_capacity(head.len() + carry.len());
        crossing.push_str(head);
        crossing.push_str(&carry);
        if hit(&crossing) {
            return true;
        }
        let complete = segments.split_off(if start > 0 { 1 } else { 0 });
        for line in complete.iter().rev() {
            if hit(line) {
                return true;
            }
        }
        carry = segments.into_iter().next().unwrap_or_default().to_string();
        pos = start;
    }
    false
}

/// The first token shaped `[a-z][a-z0-9]*-[0-9a-f]{4,}` that names a graph
/// id. The id-set check is the guard: slug words that only look like ids
/// never answer.
fn first_node_token(text: &str, ids: &HashSet<String>) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_lowercase() {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        while j < bytes.len() && (bytes[j].is_ascii_lowercase() || bytes[j].is_ascii_digit()) {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'-' {
            let mut k = j + 1;
            while k < bytes.len() && bytes[k].is_ascii_hexdigit() {
                k += 1;
            }
            if k - (j + 1) >= 4 {
                let candidate = &text[start..k];
                if ids.contains(candidate) {
                    return Some(candidate.to_string());
                }
            }
        }
        i = j.max(i + 1);
    }
    None
}

/// The first user message names the node: the dispatch brief travels in it.
fn transcript_first(paths: Option<&[PathBuf]>, ids: &HashSet<String>) -> Option<String> {
    let path = newest(paths?)?;
    // Forward scan with early exit: the dispatch brief lives in the first
    // user message, and the scan stops at the first one carrying a node.
    // The 8 MiB cap bounds pathological files; short of those the witness
    // covers the whole transcript.
    for line in head_lines(path, SCAN_LIMIT_BYTES) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(serde_json::Value::as_str) != Some("user") {
            continue;
        }
        if let Some(node) = first_node_token(&line, ids) {
            return Some(node);
        }
    }
    None
}

/// Markers naming a turn this graph never wrote: injected framing, never a
/// person's own words, however the turn is otherwise shaped.
const RETASK_NOISE_MARKERS: [&str; 4] = [
    "Base directory for this skill:",
    "<system-reminder>",
    "<task-notification>",
    "<local-command-",
];

#[derive(serde::Deserialize, Default)]
struct TranscriptTurn {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default, rename = "isMeta")]
    is_meta: bool,
    message: Option<TurnMessage>,
}

#[derive(serde::Deserialize)]
struct TurnMessage {
    content: Option<serde_json::Value>,
}

#[derive(serde::Deserialize, Default)]
struct TurnContentItem {
    #[serde(default, rename = "type")]
    kind: String,
    text: Option<String>,
}

/// A `TranscriptLast`-only reading of a `user`-role turn, deliberately
/// wider than `transcript_turns::turn_text` (left unchanged for its other
/// callers): a retask can arrive wrapped in a `<command-args>` or
/// `<pasted_content>` tag, or past `turn_text`'s length cut, and missing
/// it retires a worker still mid-retask - the unsafe direction. Only
/// genuine noise is excluded: a meta turn, a tool result, or one of
/// [`RETASK_NOISE_MARKERS`]. Everything else counts whole, with no
/// leading-`<` exclusion and no length cut. A content shape this cannot
/// name still counts, rendered as its own JSON text: dropping an unknown
/// shape risks the same wrong retirement the filter exists to prevent.
fn transcript_last_turn_text(value: &serde_json::Value) -> Option<String> {
    let turn: TranscriptTurn = serde_json::from_value(value.clone()).ok()?;
    if turn.kind != "user" || turn.is_meta {
        return None;
    }
    let content = turn.message?.content?;
    let text = match content {
        serde_json::Value::String(s) => s,
        serde_json::Value::Array(raw_items) => {
            let items: Vec<TurnContentItem> = raw_items
                .iter()
                .map(|i| serde_json::from_value(i.clone()).unwrap_or_default())
                .collect();
            if items.iter().any(|i| i.kind == "tool_result") {
                return None;
            }
            let joined = items
                .iter()
                .filter_map(|i| i.text.clone())
                .collect::<Vec<_>>()
                .join("\n");
            if joined.is_empty() {
                serde_json::Value::Array(raw_items).to_string()
            } else {
                joined
            }
        }
        other => other.to_string(),
    };
    RETASK_NOISE_MARKERS
        .iter()
        .all(|marker| !text.contains(marker))
        .then_some(text)
}

/// The last node-naming REAL user turn, wherever it sits, is the second
/// witness. A mid-transcript retask (head names a done node, a real user
/// turn in the middle names an open one, tail goes quiet) must answer from
/// the retask, not the head, so this walks backward from EOF and stops at
/// the first turn [`transcript_last_turn_text`] reads. The 8 MiB cap is
/// the valve for a transcript that names nothing, not a window over the
/// evidence.
fn transcript_last(paths: Option<&[PathBuf]>, ids: &HashSet<String>) -> Option<String> {
    let path = newest(paths?)?;
    let mut answer = None;
    walk_lines_backward(path, SCAN_LIMIT_BYTES, |line| {
        if line.trim().is_empty() {
            return false;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return false;
        };
        let Some(text) = transcript_last_turn_text(&value) else {
            return false;
        };
        match first_node_token(&text, ids) {
            Some(node) => {
                answer = Some(node);
                true
            }
            None => false,
        }
    });
    answer
}

/// name route, ported verbatim from
/// `git show 76144e5c1:cli/src/fno/agents/retirement.py`, widened in
/// to scan for the node token instead of hard-indexing position 1, so a
/// wrapper prefix (`k-t-c08a-...`) does not shift it out of view. Pass one
/// walks adjacent token pairs and returns the first pair naming a full id.
/// Pass two walks tokens from index 1 and returns the first unambiguous
/// bare hex, but only while every token before it is shorter than 4
/// characters, the minimum hex width of a node id - a hex-looking slug
/// word behind real words (`feed` in `k-t-lane-feed-timeout`) is never
/// read as an id. The rule tests length, not value: no prefix list, any
/// wrapper depth resolves. A bare hex matching two graph ids is ambiguous
/// and answers nothing.
/// `pub(crate)`: the merge reaper's row join reads the same vocabulary,
/// not a second prefix parser.
pub(crate) fn name_route(name: &str, ids: &HashSet<String>) -> Option<String> {
    let tokens: Vec<&str> = name.split('-').collect();
    if tokens.len() < 2 {
        return None;
    }
    for pair in tokens.windows(2) {
        let joined = format!("{}-{}", pair[0], pair[1]);
        if ids.contains(&joined) {
            return Some(joined);
        }
    }
    // Compact tokens: a live worker name carries the id's
    // dash-less spelling (`t-xbbbb-w6` names x-bbbb). The backlog
    // resolver's dash variants are the one vocabulary: token -> dash
    // variants of known ids, matched exactly. Same guard as the bare-hex
    // pass: every token before it must be shorter than 4 characters, so a
    // hex-looking slug word never reads as an id. Two matching ids answer
    // nothing, like an ambiguous bare hex.
    for (n, token) in tokens.iter().enumerate().skip(1) {
        let matches: Vec<&String> = ids
            .iter()
            .filter(|id| crate::backlog::node_ref::dash_variants(id).contains(&token.to_string()))
            .collect();
        if matches.len() > 1 {
            return None;
        }
        if let Some(id) = matches.first() {
            if tokens[1..n].iter().all(|t| t.len() < 4) {
                return Some((*id).clone());
            }
        }
    }
    let mut hex_index: HashMap<&str, &str> = HashMap::new();
    let mut ambiguous: HashSet<&str> = HashSet::new();
    for id in ids {
        let hex_part = id.rsplit('-').next().unwrap_or(id);
        if let Some(prev) = hex_index.get(hex_part) {
            if *prev != id.as_str() {
                ambiguous.insert(hex_part);
            }
        }
        hex_index.insert(hex_part, id);
    }
    for (n, bare) in tokens.iter().enumerate().skip(1) {
        if ambiguous.contains(bare) {
            return None;
        }
        if let Some(id) = hex_index.get(bare) {
            if tokens[1..n].iter().all(|t| t.len() < 4) {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Run the cascade for one row. `graph` supplies every graph-side source;
/// `transcripts` is the store's matches for the row, newest-read.
pub fn resolve(
    e: &RegistryEntry,
    sid: &str,
    graph: &GraphRead,
    transcripts: Option<&[PathBuf]>,
) -> NodeRoute {
    let ids: HashSet<String> = graph.statuses.keys().cloned().collect();
    let key = crate::graph_store::work_state_key(sid);
    let mut route = NodeRoute::default();
    // The sessions witness is the whole set: a session dispatched
    // under several nodes carries one sessions[] row per node, so a later
    // source answering ANY of them agrees with the witness - only an answer
    // outside the set is a conflict. `graph_store::work_state` already reads
    // the set the same way; this comparison was the one row left behind.
    let sessions_set: HashSet<String> = graph
        .index
        .get(&key)
        .map(|rows| rows.iter().map(|(node, _)| node.clone()).collect())
        .unwrap_or_default();
    // The strong tier: dispatch records, all in-memory reads.
    let strong = [
        (
            NodeSource::Sessions,
            graph
                .index
                .get(&key)
                .and_then(|rows| rows.first())
                .map(|(node, _)| node.clone()),
        ),
        (NodeSource::Registry, e.node.clone()),
        (NodeSource::Name, name_route(&e.name, &ids)),
    ];
    for (source, answer) in strong {
        if source != NodeSource::Sessions && route.node.is_some() {
            if let Some(node) = &answer {
                // The parent epic of a node the sessions name is the same
                // work seen one level up: a worker named after its epic.
                if sessions_set.contains(node)
                    || sessions_set
                        .iter()
                        .any(|own| graph.parents.get(own) == Some(node))
                {
                    route.agreeing.push(source);
                    continue;
                }
            }
        }
        if !merge(&mut route, source, answer) {
            return route;
        }
    }
    if route.node.is_some() {
        return route;
    }

    // The weak tier: transcript mentions. TranscriptFirst carries the
    // dispatch brief - the launch prompt itself - so it alone may settle
    // the route here (route.node is None on entry, so it can only set,
    // never conflict).
    if let Some(node) = transcript_first(transcripts, &ids) {
        route.node = Some(node);
        route.source = Some(NodeSource::TranscriptFirst);
    }
    // TranscriptLast reads only a real user turn (see transcript_last):
    // a tool result or a loaded skill body never retasks a session, and
    // neither does assistant text. With no launch node, the newest such
    // turn's node is real information and stands in by itself. With one,
    // the turn agrees when it names the launch node or that node's own
    // parent epic (the same work, one level up); it conflicts, and holds
    // the row, when it names a different node this graph does not read as
    // done - an unknown node included, which fails OPEN rather than
    // answering done on an unreadable record. A different node that is
    // itself done carries no retask risk and is silently dropped.
    if let Some(turn_node) = transcript_last(transcripts, &ids) {
        match &route.node {
            None => {
                route.node = Some(turn_node);
                route.source = Some(NodeSource::TranscriptLast);
            }
            Some(launch_node)
                if *launch_node == turn_node
                    || graph.parents.get(launch_node) == Some(&turn_node) =>
            {
                route.agreeing.push(NodeSource::TranscriptLast);
            }
            Some(_) => {
                let done = graph.statuses.get(&turn_node).map(String::as_str) == Some("done");
                if !done {
                    route.conflict = Some((NodeSource::TranscriptLast, turn_node));
                }
            }
        }
    }
    route
}

/// Fold one source's answer into the route. False means the row is held:
/// two witnesses in the same tier that disagree are not evidence.
fn merge(route: &mut NodeRoute, source: NodeSource, answer: Option<String>) -> bool {
    let Some(node) = answer else {
        return true;
    };
    match &route.node {
        None => {
            route.node = Some(node);
            route.source = Some(source);
            true
        }
        Some(same) if *same == node => {
            route.agreeing.push(source);
            true
        }
        Some(_) => {
            route.conflict = Some((source, node));
            false
        }
    }
}

impl NodeRoute {
    /// The work verdict the resolved node's stored status gives. A resolved
    /// node missing from the statuses map fails OPEN: an unreadable node is
    /// never a done one.
    pub fn work_state(&self, statuses: &HashMap<String, String>) -> WorkState {
        let Some(node) = &self.node else {
            return WorkState::NoProvenance;
        };
        match statuses.get(node).map(String::as_str) {
            Some("done") => WorkState::AllDone {
                nodes: vec![node.clone()],
            },
            Some(status) => WorkState::Open {
                node: node.clone(),
                status: status.to_string(),
            },
            None => WorkState::Open {
                node: node.clone(),
                status: "unknown".to_string(),
            },
        }
    }
}

#[cfg(test)]
#[path = "node_route_tests.rs"]
mod tests;
