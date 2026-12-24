//! The board snapshot: the web backlog page with the data embedded. One
//! page, two modes; the Python HTML renderer this replaces was a second
//! board that drifted from the served one.
//!
//! The writer gathers once through the same read model the bridge serves
//! (`backlog_model`), computes every card's node view, and injects the
//! payload into the vendored page as one `application/json` script tag. The
//! page detects the tag and runs entirely client-side: filters and lane
//! regrouping recompute from the embedded cards, the panel reads the embedded
//! node views, and no write control renders.

use crate::backlog_model::{self, Query};
use crate::backlog_view;
use crate::node_row::{KanbanColumn, NodeRow, Status};
use serde::ser::{Error as _, SerializeMap, Serializer};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The `fno board-render` command: read the request from stdin
/// (`{"targets": [{"path", "scope"}], "vault"}`), gather once, write every
/// target, print a JSON receipt. Exit 0 only when every target wrote; a
/// failed target exits 1 so the keeper's render pass withholds its
/// rendered_version stamp and retries, the same contract the Python
/// `render-views` had.
pub fn run(_rest: &[String]) -> i32 {
    let mut text = String::new();
    if std::io::stdin().read_to_string(&mut text).is_err() {
        eprintln!("board-render: the request on stdin was unreadable");
        return 2;
    }
    let request: Request = match serde_json::from_str(&text) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("board-render: bad request JSON: {e}");
            return 2;
        }
    };
    let receipt = render_request(&request);
    let exit = i32::from(!receipt.failed.is_empty());
    match serde_json::to_string(&receipt) {
        Ok(line) => println!("{line}"),
        Err(e) => {
            eprintln!("board-render: receipt serialization failed: {e}");
            return 1;
        }
    }
    exit
}

/// One render target row: where to write and the project scope (`None` or
/// `"all"` reads as every project).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Target {
    pub path: String,
    #[serde(default)]
    pub scope: Option<String>,
}

/// The request the Python caller writes to stdin: the configured local
/// targets plus the Obsidian vault name for the deep links.
///
/// `deny_unknown_fields` is the version-skew guard: an installed binary
/// predating the `public` field must refuse the request, never silently fall
/// back to rendering the private graph onto a public path.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub targets: Vec<Target>,
    #[serde(default)]
    vault: Option<String>,
    /// The public open-work projection: selection (`public_backlog_entries`
    /// semantics) and the title gate run here in Rust beside the output
    /// allowlist, so the private graph never leaves the process unfiltered.
    #[serde(default)]
    public: Option<PublicRequest>,
}

/// The public projection's request row: one named project scope.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PublicRequest {
    pub project: String,
    /// The board-request links the page renders when the publisher opted
    /// in: the GitHub repo the prefilled issues file against, and the
    /// request label the issue form applies. The approval label is never
    /// carried here: the page never names it.
    #[serde(default)]
    pub requests: Option<PublicRequests>,
}

/// The board-request links block, validated before any page renders.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct PublicRequests {
    pub repo: String,
    pub label: String,
}

impl PublicRequests {
    fn validated(self) -> Result<Self, String> {
        static REPO: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let repo_re =
            REPO.get_or_init(|| regex::Regex::new(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$").unwrap());
        static LABEL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let label_re = LABEL.get_or_init(|| regex::Regex::new(r"^[A-Za-z0-9._ -]{1,50}$").unwrap());
        if !repo_re.is_match(&self.repo) {
            return Err(format!(
                "requests.repo {:?} is not an owner/repo pair; the render refused",
                self.repo
            ));
        }
        if !label_re.is_match(&self.label) {
            return Err(format!(
                "requests.label {:?} is not a usable label; the render refused",
                self.label
            ));
        }
        Ok(self)
    }
}

/// The receipt: one row per target under `written` or `failed`, so the
/// caller's warning names the path.
#[derive(Debug, Serialize)]
struct Receipt {
    written: Vec<Value>,
    failed: Vec<Value>,
}

/// The gather deadline for one `fno board-render` run. The callers' 600s
/// bound (roadmap_public.py) now arrives at a receipt long before it: a
/// gather still riding at 120s is wedged, not slow, and the page it owes is
/// never written half-fresh.
pub const RENDER_DEADLINE: Duration = std::time::Duration::from_secs(120);

fn render_request(request: &Request) -> Receipt {
    render_request_within(request, RENDER_DEADLINE)
}

fn render_request_within(request: &Request, deadline: Duration) -> Receipt {
    render_request_within_locks(request, deadline, RENDER_LOCK_WAIT)
}

/// The single-flight gate on one board snapshot render per store. The
/// keeper's settled trigger and the daemon's board_render arm can each fire
/// a pass, and on the iMac two fired 90 s apart, so two renders burned a
/// full core each on the same store. A second run waits here for the first,
/// then renders its own (fresher) copy. The bound stops short of the arm's
/// 300 s command deadline so a waiter that acquires can still finish its
/// render inside it; an expired waiter fails every target with the holder
/// named, the same receipt shape the gather deadline returns.
const RENDER_LOCK_WAIT: Duration = Duration::from_secs(240);
const RENDER_LOCK_POLL: Duration = Duration::from_millis(50);

/// The advisory gate file, beside the graph so a sandboxed store locks its
/// own.
fn render_lock_path(graph: &Path) -> PathBuf {
    PathBuf::from(format!("{}.board-render.lock", graph.display()))
}

/// Poll [`crate::chokepoint::try_take`] to the wait bound. A lock file that
/// cannot even open never blocks the render it guards: the gate fails open
/// with a stderr note and the caller renders ungated.
fn acquire_render_lock(
    graph: &Path,
    lock_wait: Duration,
) -> Result<Option<crate::chokepoint::Held>, crate::chokepoint::Refused> {
    let lock_path = render_lock_path(graph);
    let deadline = Instant::now() + lock_wait;
    loop {
        match crate::chokepoint::try_take(
            &crate::chokepoint::BOARD_RENDER,
            &lock_path,
            "backlog publish --local-snapshot",
        ) {
            Ok(Some(held)) => return Ok(Some(held)),
            Ok(None) if Instant::now() >= deadline => {
                return Err(crate::chokepoint::report_expiry(
                    &crate::chokepoint::BOARD_RENDER,
                    &lock_path,
                    lock_wait,
                ));
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!(
                    "board-render: render lock {} unreadable ({e}); rendering ungated",
                    lock_path.display()
                );
                return Ok(None);
            }
        }
        std::thread::sleep(RENDER_LOCK_POLL);
    }
}

/// One error on every target: the receipt the lock expiry and the gather
/// deadline return (nothing written, every path failed, exit 1).
fn all_failed(request: &Request, error: String) -> Receipt {
    Receipt {
        written: Vec::new(),
        failed: request
            .targets
            .iter()
            .map(|t| json!({ "path": t.path, "error": error }))
            .collect(),
    }
}

fn render_request_within_locks(
    request: &Request,
    deadline: Duration,
    lock_wait: Duration,
) -> Receipt {
    // Leads are read once at render time from the agent registry and
    // stamped: the page header says when the leads were read, and a lead
    // change alone does not re-render the page. A public render drops the
    // roster here: inputs_from_rows rebuilds the inputs without one, and
    // the payload allowlist strips `leads_at`.
    let now = now_secs();
    let agents = crate::registry_read::registry_text(&crate::agents_view::registry_path())
        .map(|raw| agents_from_registry(&raw, now))
        .unwrap_or_default();
    let graph = backlog_view::graph_path();
    // One render at a time per store. Held through the gather and the page
    // writes; the guard releases on every return path.
    let _render_gate = match acquire_render_lock(&graph, lock_wait) {
        Ok(gate) => gate,
        Err(refused) => return all_failed(request, refused.to_string()),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return all_failed(request, format!("cannot start the async runtime: {e}")),
    };
    let leads_at = (!agents.is_empty()).then_some(now);
    // The deadline arms the gather alone: it is the leg that hung (four
    // sequential store reads). Target writes after it stay unbounded - each
    // is one atomic file write. `shutdown_background` lets the drop skip the
    // stuck blocking reads, which finish or die on their own deadlines. The
    // timeout arms inside the async block: the timer registration belongs to
    // the runtime block_on is about to enter.
    let gathered = match runtime.block_on(async {
        tokio::time::timeout(deadline, backlog_model::gather(&graph, agents)).await
    }) {
        Ok(gathered) => gathered,
        Err(_elapsed) => {
            runtime.shutdown_background();
            let error = format!(
                "board render deadline: the store gather did not finish in {}s",
                deadline.as_secs()
            );
            return all_failed(request, error);
        }
    };
    let public = request.public.is_some();
    // The board-request links validate before any page renders, so a bad
    // repo or label fails the run and writes nothing.
    let requests = match request.public.as_ref().and_then(|p| p.requests.as_ref()) {
        Some(r) => match r.clone().validated() {
            Ok(validated) => Some(validated),
            Err(e) => return all_failed(request, e),
        },
        None => None,
    };
    let mut inputs = match &request.public {
        Some(spec) => match select_public_rows(&gathered.rows, &spec.project) {
            Ok(rows) => inputs_from_rows(rows),
            Err(e) => return all_failed(request, e),
        },
        None => gathered,
    };
    // The render already pays the graph read; one registry + question read
    // here freezes the session-derived keys and `has:question` into the
    // page. A public projection drops the roster and the search maps with
    // it, so it reads neither.
    if !public {
        backlog_model::read_search_sources(&mut inputs, true);
    }
    let mut receipt = Receipt {
        written: Vec::new(),
        failed: Vec::new(),
    };
    let source = PageSource {
        inputs: &inputs,
        node_index: backlog_model::NodeIndex::new(&inputs),
        by_ref: backlog_model::board_refs(&inputs),
        vault: request.vault.as_deref(),
        leads_at,
        public,
        requests: requests.as_ref(),
    };
    for target in &request.targets {
        let scope = target
            .scope
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "all");
        // A refused scope answers here, before a file is staged.
        let written = source.board(scope).and_then(|board| {
            atomic_write(Path::new(&target.path), |out| {
                source.write_page(&board, out)
            })
        });
        match written {
            Ok(cards) => receipt
                .written
                .push(json!({ "path": target.path, "cards": cards })),
            Err(e) => receipt
                .failed
                .push(json!({ "path": target.path, "error": e.to_string() })),
        }
    }
    receipt
}

/// The selected row set as read-model inputs: no claims, no roster, flow
/// marked unavailable. `select_public_rows` produced the rows; the render
/// allowlists what the page embeds.
fn inputs_from_rows(rows: Vec<NodeRow>) -> backlog_model::Inputs {
    backlog_model::Inputs {
        backend: "graph".into(),
        order: rows.iter().filter_map(|r| r.id.clone()).collect(),
        rows,
        flow: json!({"available": false, "reason": "public projection"}),
        ..Default::default()
    }
}

/// Session records a snapshot node view keeps: the newest few. The full
/// history rides the live bridge; the static page embeds one copy per node,
/// which dominated its size.
const SNAPSHOT_SESSION_CAP: usize = 5;

fn cap_sessions<T>(sessions: &mut Vec<T>) {
    let drop = sessions.len().saturating_sub(SNAPSHOT_SESSION_CAP);
    sessions.drain(..drop);
}

/// One gathered read, ready to write a page per scope. A page is written as
/// it is built, one node view and one search map at a time, because the
/// largest page alone is over 50 MB.
struct PageSource<'a> {
    inputs: &'a backlog_model::Inputs,
    node_index: backlog_model::NodeIndex<'a>,
    by_ref: HashMap<&'a str, &'a NodeRow>,
    vault: Option<&'a str>,
    leads_at: Option<u64>,
    public: bool,
    requests: Option<&'a PublicRequests>,
}

impl PageSource<'_> {
    /// The scope's whole board. A failed source read refuses the target (the
    /// caller leaves the last good page byte-unchanged, the Python renderer's
    /// rule).
    fn board(&self, scope: Option<&str>) -> io::Result<backlog_model::Board> {
        if let Some(err) = &self.inputs.rows_error {
            return Err(io::Error::other(err.clone()));
        }
        let mut pairs: Vec<(String, String)> = vec![
            ("view".to_string(), "list".to_string()),
            ("all".to_string(), "1".to_string()),
        ];
        if let Some(scope) = scope {
            pairs.push(("project".to_string(), scope.to_string()));
        }
        let query = Query::from_pairs(&pairs).map_err(io::Error::other)?;
        let board = backlog_model::board(self.inputs, &query);
        // Zero matching rows under a named scope is the typo'd-project
        // signature: leave the operator's last good page byte-unchanged rather
        // than replace it with an empty board.
        match scope {
            Some(scope) if page_cards(&board).next().is_none() => Err(io::Error::other(format!(
                "no graph rows carry project {scope:?}; target left unchanged"
            ))),
            _ => Ok(board),
        }
    }

    /// Write one board's page to `out` and return its card count.
    fn write_page(&self, board: &backlog_model::Board, out: &mut impl Write) -> io::Result<usize> {
        let cards: Vec<&backlog_model::Card> = page_cards(board).collect();
        // Sorted by id, not hashed: a HashMap serializes in its randomized
        // order, so two renders of the same graph would differ and the publish
        // command's unchanged check would never fire. Sorted, unchanged rows
        // give byte-identical pages.
        let by_id: BTreeMap<&str, &backlog_model::Card> =
            cards.iter().map(|card| (card.id.as_str(), *card)).collect();
        let id_mode = crate::backlog::id_mode::facts();
        let payload = Payload {
            schema: 1,
            public: self.public,
            generated_at: now_secs(),
            vault: self.vault,
            backend: &board.backend,
            scope: &board.scope,
            flow: &board.stats.flow,
            facets: &board.facets,
            columns: board.stats.totals.iter().map(|t| t.column).collect(),
            hidden: &board.hidden,
            cards: &cards,
            nodes: NodeViews {
                source: self,
                by_id: &by_id,
            },
            search: SearchMaps {
                source: self,
                by_id: &by_id,
            },
            search_keys: crate::search_query::keys_json(),
            search_as_of: self.inputs.read_at,
            id_sequential: id_mode.sequential,
            id_prefix: &id_mode.prefix,
            search_names: !self
                .inputs
                .errors
                .iter()
                .any(|e| e.contains("names unavailable")),
            leads_at: self.leads_at,
            requests: self.requests,
        };
        let page = crate::web_core::house(crate::web_core::BACKLOG_PAGE);
        if self.public {
            let payload = to_public_payload(serde_json::to_value(&payload)?);
            snapshot_page(&page, &payload, out)?;
        } else {
            snapshot_page(&page, &payload, out)?;
        }
        Ok(cards.len())
    }
}

/// Every card a page embeds. The off-board cards ride the snapshot too: the
/// page's reveal lists them by their sentinel column, and their node views
/// embed like any card's. The board partitions them out of the lanes, so this
/// is the one place a lanes-only walk would silently drop them.
fn page_cards(board: &backlog_model::Board) -> impl Iterator<Item = &backlog_model::Card> {
    let on_board = board.lanes.iter().flat_map(|lane| &lane.cells);
    on_board.flat_map(|cell| &cell.cards).chain(&board.offboard)
}

/// The embedded payload, in the page's field order.
#[derive(Serialize)]
struct Payload<'a> {
    schema: u8,
    public: bool,
    generated_at: u64,
    vault: Option<&'a str>,
    backend: &'a str,
    scope: &'a str,
    flow: &'a Value,
    facets: &'a backlog_model::Facets,
    columns: Vec<KanbanColumn>,
    hidden: &'a backlog_model::Hidden,
    cards: &'a [&'a backlog_model::Card],
    nodes: NodeViews<'a>,
    search: SearchMaps<'a>,
    search_keys: Value,
    search_as_of: i64,
    id_sequential: bool,
    id_prefix: &'a str,
    search_names: bool,
    leads_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requests: Option<&'a PublicRequests>,
}

/// Every card's detail view keyed by id, each built as it is written.
struct NodeViews<'a> {
    source: &'a PageSource<'a>,
    by_id: &'a BTreeMap<&'a str, &'a backlog_model::Card>,
}

impl Serialize for NodeViews<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.by_id.len()))?;
        for id in self.by_id.keys() {
            let mut view = self
                .source
                .node_index
                .node(id)
                .ok_or_else(|| S::Error::custom(format!("node read failed for {id}")))?;
            cap_sessions(&mut view.sessions);
            let obsidian = obsidian_link(self.source.vault, view.plan_path.as_deref());
            map.serialize_entry(id, &EmbeddedNode { view, obsidian })?;
        }
        map.end()
    }
}

/// A node view plus the Obsidian deep link the writer computes from the
/// row's `plan_path`.
#[derive(Serialize)]
struct EmbeddedNode {
    #[serde(flatten)]
    view: backlog_model::NodeView,
    #[serde(skip_serializing_if = "Option::is_none")]
    obsidian: Option<String>,
}

fn obsidian_link(vault: Option<&str>, plan_path: Option<&str>) -> Option<String> {
    let cfg = crate::digest_overlay::ObsidianCfg {
        enabled: true,
        vault: Some(vault?.to_string()),
    };
    match crate::link::plan_link(Some(Path::new(plan_path?)), &cfg) {
        crate::link::PlanLink::Obsidian { uri } => Some(uri),
        _ => None,
    }
}

/// Every card's search field map: one builder (the board's), embedded so the
/// page's grammar filters with no bridge.
struct SearchMaps<'a> {
    source: &'a PageSource<'a>,
    by_id: &'a BTreeMap<&'a str, &'a backlog_model::Card>,
}

impl Serialize for SearchMaps<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let PageSource { inputs, by_ref, .. } = self.source;
        serializer.collect_map(self.by_id.iter().map(|(id, card)| {
            let row = by_ref.get(id).copied();
            (id, backlog_model::search_fields(inputs, by_ref, card, row))
        }))
    }
}

/// The registry rows the snapshot's roster needs: live promoted agents only.
/// Only the role fields copy over, so `live` stays false on the static page
/// (no `harness_session_id` is carried).
fn agents_from_registry(raw: &str, now: u64) -> Vec<crate::proto::AgentRow> {
    crate::agents_view::derive_rows(raw, now)
        .unwrap_or_default()
        .iter()
        .filter(|r| !r.exited && r.role_scope.is_some())
        .map(|r| crate::proto::AgentRow {
            name: r.name.clone(),
            role_level: r.role_level,
            role_scope: r.role_scope.clone(),
            ..Default::default()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The public projection: selection, the title gate, and the output allowlist.
// The private page embeds whole node views and free text; the public page is
// the allowlisted subset, so a future private-payload field (session ids,
// agent names, search maps) can never reach it by being added on the writer
// side alone.
// ---------------------------------------------------------------------------

/// The payload's top-level fields the public page may carry. `vault` is
/// private-mode only, and `generated_at` is dropped so unchanged rows give
/// byte-identical pages (the publish command's unchanged check compares file
/// bytes).
const PUBLIC_PAYLOAD_FIELDS: &[&str] = &[
    "schema", "public", "backend", "scope", "flow", "facets", "columns", "cards", "nodes",
    "requests",
];

/// The card fields the public page may carry: the board facts only. `lead`
/// and `live` are roster facts and stay private.
const PUBLIC_CARD_FIELDS: &[&str] = &[
    "id",
    "slug",
    "title",
    "column",
    "order",
    "rank",
    "priority",
    "size",
    "status",
    "project",
    "parent",
    "kind",
    "tags",
    "blocked",
    "claimed",
    "created_at",
    "completed_at",
    "encounters",
    "encounters_operator",
    "encounters_external",
];

/// The node view's fields the public page may carry. plan_path, cwd,
/// details, current_state, origin evidence, notes, decisions, unavailable
/// and sessions are private; prs and the node links are public, with links
/// filtered to public ids.
const PUBLIC_NODE_FIELDS: &[&str] = &[
    "card",
    "kind",
    "difficulty",
    "created_at",
    "completed_at",
    "prs",
    "children",
    "contained",
    "blocked_by",
    "blocks",
    "related",
    "parent",
];

/// The link lists the public panel renders, filtered to public ids.
const LINK_KEYS: &[&str] = &[
    "children",
    "contained",
    "blocked_by",
    "blocks",
    "related",
    "parent",
];

/// The facet lists the public filter bar may carry. `leads` is a roster
/// fact; `tags` is free text the title gate never sees, so both stay
/// private even though the page could render them.
const PUBLIC_FACET_FIELDS: &[&str] = &[
    "projects",
    "epics",
    "priorities",
    "sizes",
    "statuses",
    "kinds",
];

/// Reduce `value` (an object) to the allowlisted fields. A non-object passes
/// through, so `null` slots ride along.
fn allowlist_copy(value: &Value, fields: &[&str]) -> Value {
    match value {
        Value::Object(map) => map
            .iter()
            .filter(|(k, _)| fields.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<serde_json::Map<String, Value>>()
            .into(),
        other => other.clone(),
    }
}

/// The public payload: the same shape run through the three allowlists, with
/// every node link retargeted to a public id.
fn to_public_payload(payload: Value) -> Value {
    let ids: std::collections::HashSet<&str> = payload["cards"]
        .as_array()
        .map(|cards| {
            cards
                .iter()
                .filter_map(|c| c.get("id").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let mut out = allowlist_copy(&payload, PUBLIC_PAYLOAD_FIELDS);
    if let Some(cards) = out.get_mut("cards").and_then(Value::as_array_mut) {
        for card in cards.iter_mut() {
            *card = allowlist_copy(card, PUBLIC_CARD_FIELDS);
        }
    }
    if let Some(nodes) = out.get_mut("nodes").and_then(Value::as_object_mut) {
        for view in nodes.values_mut() {
            let mut public_view = allowlist_copy(view, PUBLIC_NODE_FIELDS);
            // The node's embedded card gets the same card allowlist the
            // top-level cards got, so a private Card field (session ids)
            // added later cannot leak through this copy.
            if let Some(card) = public_view.get_mut("card") {
                *card = allowlist_copy(card, PUBLIC_CARD_FIELDS);
            }
            for key in LINK_KEYS {
                if let Some(links) = public_view.get_mut(*key).and_then(Value::as_array_mut) {
                    links.retain(|l| {
                        l.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| ids.contains(id))
                    });
                }
            }
            *view = public_view;
        }
    }
    if let Some(facets) = out.get_mut("facets") {
        *facets = allowlist_copy(facets, PUBLIC_FACET_FIELDS);
    }
    // No public row is ever done, so the empty lane header drops.
    if let Some(cols) = out.get_mut("columns").and_then(Value::as_array_mut) {
        cols.retain(|c| c.as_str() != Some("Done"));
    }
    out
}

/// The swimlane project key, ported from `_project_key`: the row's project
/// string, else the unscoped label (which never matches a named scope).
fn project_key(row: &NodeRow) -> &str {
    match row.project.as_deref() {
        Some(p) if !p.trim().is_empty() => p,
        _ => "(unscoped)",
    }
}

/// The public backlog's status membership, ported from
/// `derived_status` + `PUBLIC_BACKLOG_STATUSES`: an open status, unless the
/// row is terminally closed (`superseded_by`, the one closure signal an
/// open raw status can carry) with a `completed_at`.
fn in_public_backlog_set(row: &NodeRow) -> bool {
    if !matches!(
        row.status,
        Some(Status::InProgress | Status::Ready | Status::Blocked | Status::Idea)
    ) {
        return false;
    }
    let superseded = row.superseded_by.as_deref().is_some_and(|s| !s.is_empty());
    !(superseded && row.is_completed())
}

/// The one leak vocabulary, byte-for-byte with `fno-agent`
/// `backlog/title_gate.rs`: node ids and PR numbers are public; home paths
/// and session ids are not.
static LEAK_PATTERNS: std::sync::LazyLock<Vec<(&'static str, regex::Regex)>> =
    std::sync::LazyLock::new(|| {
        vec![
            (
                "home-path",
                regex::Regex::new(r"(?:~/(?:[^\s]+)|/(?:Users|home)/[^\s/]+(?:/[^\s]+)?)")
                    .expect("static regex"),
            ),
            (
                "session-id",
                regex::Regex::new(
                    r"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|ses-[A-Za-z0-9_-]+)\b",
                )
                .expect("static regex"),
            ),
        ]
    });

/// The selection behind `--backlog-html`: `public_backlog_entries` plus the
/// title gate, in the same order the markdown render runs them. A leaking
/// title costs its own row only; the warning names the classes so the
/// operator hears why a row went missing.
fn select_public_rows(rows: &[NodeRow], project: &str) -> Result<Vec<NodeRow>, String> {
    let selected: Vec<&NodeRow> = rows
        .iter()
        .filter(|r| r.public != Some(false))
        .filter(|r| project_key(r) == project)
        .filter(|r| in_public_backlog_set(r))
        // The quarantine default-deny: an imported request row publishes
        // only when the owner flipped it public. projections.rs is_public_in
        // holds the fno-agent twin of this rule.
        .filter(|r| r.source_kind.as_deref() != Some("external_request") || r.public == Some(true))
        .collect();
    let mut out = Vec::new();
    let mut omitted = 0usize;
    let mut classes: Vec<&str> = Vec::new();
    for row in selected {
        let title = row.title.as_deref().unwrap_or("").replace('\n', " ");
        let hits: Vec<&str> = LEAK_PATTERNS
            .iter()
            .filter(|(_, p)| p.is_match(&title))
            .map(|(class, _)| *class)
            .collect();
        if hits.is_empty() {
            out.push(row.clone());
        } else {
            omitted += 1;
            classes.extend(hits);
        }
    }
    if omitted > 0 {
        classes.sort_unstable();
        classes.dedup();
        eprintln!(
            "Warning: omitted {omitted} public row(s) from the {project} backlog render: title matched {}; the rest published.",
            classes.join(", ")
        );
    }
    if out.is_empty() {
        // The typo'd-project signature, same rule the scoped private render
        // runs: refuse rather than publish an empty public board.
        return Err(format!(
            "no public rows carry project {project:?}; nothing rendered"
        ));
    }
    Ok(out)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Write the page with the payload injected: the body gains `data-snapshot`
/// and one JSON script tag ahead of the page's own script, so the page script
/// reads it on first run.
fn snapshot_page(page: &str, payload: &impl Serialize, out: &mut impl Write) -> io::Result<()> {
    let (head, tail) = page
        .split_once(BODY_ANCHOR)
        .ok_or_else(|| io::Error::other("the vendored page lost its <body> anchor"))?;
    out.write_all(head.as_bytes())?;
    out.write_all(b"<body data-snapshot=\"true\">")?;
    out.write_all(b"<script type=\"application/json\" id=\"fno-snapshot\">")?;
    serde_json::to_writer(EscapeTags(&mut *out), payload)?;
    out.write_all(b"</script>")?;
    out.write_all(tail.as_bytes())
}

/// The injection anchor. The page test pins the same anchor.
const BODY_ANCHOR: &str = "<body>";

/// JSON on its way into a script tag. Every `<` escapes to `\u003c`, which
/// JSON parses identically and which can never close the tag early.
struct EscapeTags<W>(W);

impl<W: Write> Write for EscapeTags<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for (i, part) in buf.split(|byte| *byte == b'<').enumerate() {
            if i > 0 {
                self.0.write_all(b"\\u003c")?;
            }
            self.0.write_all(part)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Stage-then-rename write, so a reader never sees a half page. `body` writes
/// the staged file; when it fails the file goes and `out` stays as it was.
fn atomic_write<T>(
    out: &Path,
    body: impl FnOnce(&mut io::BufWriter<std::fs::File>) -> io::Result<T>,
) -> io::Result<T> {
    let step = |name: &str, e: io::Error| io::Error::other(format!("{name}: {e}"));
    let parent = out.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| step("mkdir", e))?;
    let name = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "board".into());
    let tmp = parent.join(format!(".{name}.tmp{}", std::process::id()));
    let staged = std::fs::File::create(&tmp).and_then(|file| {
        let mut file = io::BufWriter::with_capacity(64 * 1024, file);
        let value = body(&mut file)?;
        file.flush()?;
        std::fs::rename(&tmp, out).map_err(|e| step("rename", e))?;
        Ok(value)
    });
    if staged.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    staged
}

/// `fno backlog publish --local-snapshot` claims lexically, before the
/// backlog namespace hands over to the sibling binary: the stdin request
/// protocol is the front binary's, and a sibling that predates the door
/// refuses the flag as unknown.
pub fn classify(args: &[std::ffi::OsString]) -> Option<Vec<String>> {
    let head: Vec<&str> = args.iter().take(3).filter_map(|a| a.to_str()).collect();
    if head != ["backlog", "publish", "--local-snapshot"] {
        return None;
    }
    Some(
        args.iter()
            .skip(3)
            .filter_map(|a| a.to_str().map(str::to_string))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn source(inputs: &backlog_model::Inputs) -> PageSource<'_> {
        PageSource {
            inputs,
            node_index: backlog_model::NodeIndex::new(inputs),
            by_ref: backlog_model::board_refs(inputs),
            vault: None,
            leads_at: None,
            public: false,
            requests: None,
        }
    }

    /// The unscoped page and its card count.
    fn page_of(source: &PageSource<'_>) -> (String, usize) {
        let board = source.board(None).unwrap();
        let mut out = Vec::new();
        let count = source.write_page(&board, &mut out).unwrap();
        (String::from_utf8(out).unwrap(), count)
    }

    fn injected(page: &str, payload: &Value) -> String {
        let mut out = Vec::new();
        snapshot_page(page, payload, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// The gather deadline arms wedged runs and rides healthy ones: a
    /// never-answering store read fails every target inside the caller's
    /// proof bound with the deadline named, and a finishing gather still
    /// writes every target.
    #[test]
    fn the_gather_deadline_fails_wedged_runs_and_rides_healthy_ones() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-board-deadline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let graph = dir.join("graph.json");
        // A keeper socket that accepts and never answers: the gather's store
        // read wedges exactly the way the contended-graph hang did.
        let listener =
            std::os::unix::net::UnixListener::bind(dir.join("graph.json.store.sock")).unwrap();
        std::env::set_var("FNO_GRAPH_JSON", &graph);
        let request = Request {
            targets: vec![Target {
                path: dir.join("board.html").to_string_lossy().into_owned(),
                scope: None,
            }],
            vault: None,
            public: None,
        };
        let started = std::time::Instant::now();
        let receipt = render_request_within(&request, Duration::from_secs(1));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}, the caller's 3s proof bound",
            started.elapsed()
        );
        assert!(receipt.written.is_empty(), "{:?}", receipt.written);
        assert_eq!(receipt.failed.len(), 1, "{:?}", receipt.failed);
        assert!(
            receipt.failed[0]["error"]
                .as_str()
                .unwrap()
                .contains("deadline"),
            "{:?}",
            receipt.failed
        );
        drop(listener);
        // The healthy half: an instant worker stub answers the gather (the
        // refused socket routes to the exec lane) and every target writes.
        let stub = dir.join("worker-instant");
        std::fs::write(
            &stub,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true,\"result\":{\"rows\":[]}}\\n'\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("FNO_AGENT_WORKER", &stub);
        let receipt = render_request_within(&request, Duration::from_secs(10));
        assert!(receipt.failed.is_empty(), "{:?}", receipt.failed);
        assert_eq!(receipt.written.len(), 1, "{:?}", receipt.written);
        assert!(dir.join("board.html").exists());
        std::env::remove_var("FNO_GRAPH_JSON");
        std::env::remove_var("FNO_AGENT_WORKER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The single-flight gate: a held render lock fails every target fast
    /// with the row and holder named, never waiting out its bound and never
    /// reaching the gather (the wedged socket would turn a gate bypass into
    /// the deadline error). A released gate passes, and the same run then
    /// wedges into the gather deadline instead - the lock freed.
    #[test]
    fn the_render_lock_fails_contention_fast_and_frees_on_release() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-board-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let graph = dir.join("graph.json");
        let listener =
            std::os::unix::net::UnixListener::bind(dir.join("graph.json.store.sock")).unwrap();
        std::env::set_var("FNO_GRAPH_JSON", &graph);
        let request = Request {
            targets: vec![Target {
                path: dir.join("board.html").to_string_lossy().into_owned(),
                scope: None,
            }],
            vault: None,
            public: None,
        };
        let holder = crate::chokepoint::try_take(
            &crate::chokepoint::BOARD_RENDER,
            &render_lock_path(&graph),
            "test holder",
        )
        .unwrap()
        .expect("the test's lock file is free");
        let started = std::time::Instant::now();
        let receipt =
            render_request_within_locks(&request, Duration::from_secs(1), Duration::from_secs(1));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}; the waiter fails at its bound, not after a real render wait",
            started.elapsed()
        );
        assert!(receipt.written.is_empty(), "{:?}", receipt.written);
        assert!(
            receipt.failed[0]["error"]
                .as_str()
                .unwrap()
                .contains("board-render"),
            "{:?}",
            receipt.failed
        );
        drop(holder);
        let receipt =
            render_request_within_locks(&request, Duration::from_secs(1), Duration::from_secs(1));
        assert!(
            receipt.failed[0]["error"]
                .as_str()
                .unwrap()
                .contains("deadline"),
            "{:?}",
            receipt.failed
        );
        drop(listener);
        std::env::remove_var("FNO_GRAPH_JSON");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The payload rides BEFORE the page's own script (so it exists when the
    /// script runs), the body gains the snapshot flag, and the page tail
    /// survives byte-identical.
    #[test]
    fn the_payload_rides_ahead_of_the_page_script() {
        let page = "<html><body>\n<script>main();</script></body></html>";
        let out = injected(page, &json!({"cards": []}));
        assert!(out.contains("<body data-snapshot=\"true\">"), "{out}");
        let json_start = out.find("id=\"fno-snapshot\">").unwrap();
        let page_script = out.find("<script>main();").unwrap();
        assert!(
            json_start < page_script,
            "payload must precede the page script"
        );
        assert!(out.ends_with("</script></body></html>"));
        // The render embeds every card's search field map, the grammar's
        // key table, and the as-of stamp.
        let mut rows = vec![
            json!({"id": "x-s1", "slug": "s1", "title": "One <b>", "status": "ready", "priority": "p2"}),
            json!({"id": "x-s2", "slug": "s2", "title": "Two", "status": "idea", "priority": "p2"}),
        ];
        rows.extend((3..10).map(|n| json!({"id": format!("x-s{n}"), "status": "idea"})));
        let inputs = backlog_model::Inputs {
            backend: "graph".into(),
            rows: crate::node_row::rows_from_values(rows),
            order: vec!["x-s1".into(), "x-s2".into()],
            flow: json!({"available": false, "reason": "fixture"}),
            read_at: 1790856000,
            ..Default::default()
        };
        let (page, count) = page_of(&source(&inputs));
        assert_eq!(count, 9);
        let marker = "id=\"fno-snapshot\">";
        let start = page.find(marker).unwrap() + marker.len();
        let end = page[start..].find("</script>").unwrap() + start;
        let payload: Value = serde_json::from_str(&page[start..end]).unwrap();
        let mut legacy_payload = payload.clone();
        for row in &inputs.rows {
            let id = row.id().unwrap();
            legacy_payload
                .as_object_mut()
                .unwrap()
                .get_mut("nodes")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(
                    id.to_owned(),
                    serde_json::to_value(backlog_model::node(&inputs, id).unwrap()).unwrap(),
                );
        }
        assert_eq!(
            page.as_bytes(),
            injected(
                &crate::web_core::house(crate::web_core::BACKLOG_PAGE),
                &legacy_payload
            )
            .as_bytes(),
            "the indexed views must leave the complete page byte-identical"
        );
        let search = payload.get("search").expect("the search maps ride");
        let ids: Vec<&String> = search.as_object().unwrap().keys().collect();
        assert_eq!(ids.len(), 9, "every card's map rides");
        assert!(
            ids.is_sorted(),
            "one order, so an unchanged page stays unchanged"
        );
        assert_eq!(
            payload["search_keys"]["keys"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k["names"][0] == "status"),
            true,
            "the key table rides"
        );
        assert_eq!(payload["search_as_of"], 1790856000);
    }

    /// A `</script>` inside the data must not close the tag early: every `<`
    /// escapes, and the escape parses back to the same string.
    #[test]
    fn a_script_closer_in_the_data_cannot_break_the_tag() {
        let page = "<html><body><script>var p;</script></body></html>";
        let payload = json!({"nodes": {"x-1": {"title": "</script><script>alert(1)</script>"}}});
        let out = injected(page, &payload);
        let marker = "id=\"fno-snapshot\">";
        let start = out.find(marker).unwrap() + marker.len();
        let end = out[start..].find("</script>").unwrap() + start;
        let back: Value = serde_json::from_str(&out[start..end]).unwrap();
        assert_eq!(back, payload);
        // A lone `<` escapes by the same one rule.
        let out = injected("<body>x", &json!({"q": "a<b"}));
        assert!(out.contains("a\\u003cb"), "{out}");
    }

    /// The registry reader keeps exactly the live promoted rows, with their
    /// scope and level; exited and unpromoted rows drop. Only role fields
    /// copy, so the static page's roster stays paneless.
    #[test]
    fn promoted_registry_rows_become_the_snapshot_roster() {
        let raw = r#"{"agents": [
            {"name": "lead-live", "role_level": 1, "role_scope": "x-aaaa"},
            {"name": "lead-exited", "role_level": 2, "role_scope": "x-bbbb", "status": "exited"},
            {"name": "plain", "role_level": null, "role_scope": null}
        ]}"#;
        let roster = agents_from_registry(raw, 1000);
        assert_eq!(roster.len(), 1, "one live promoted row survives");
        assert_eq!(roster[0].name, "lead-live");
        assert_eq!(roster[0].role_scope.as_deref(), Some("x-aaaa"));
        assert_eq!(roster[0].role_level, Some(1));
        assert!(roster[0].harness_session_id.is_none());
        assert!(agents_from_registry("not json at all", 1000).is_empty());
    }
    /// The public projection end to end: the request surface is exact (an
    /// unknown field refuses, so an installed binary predating `public`
    /// never renders the private graph to a public path); selection keeps
    /// only the project's open, public, clean-titled rows; and the rendered
    /// page's embedded payload passes the three allowlists, so any field
    /// outside them fails this test.
    #[test]
    fn the_public_projection_selects_gates_and_sanitizes() {
        assert!(serde_json::from_str::<Request>(
            r#"{"targets":[{"path":"/tmp/b.html"}],"rogue":1}"#
        )
        .is_err());
        let legacy: Request =
            serde_json::from_str(r#"{"targets":[{"path":"/tmp/b.html"}],"vault":"vault"}"#)
                .unwrap();
        assert!(legacy.public.is_none());
        let public: Request = serde_json::from_str(
            r#"{"targets":[{"path":"/tmp/b.html"}],"public":{"project":"fno"}}"#,
        )
        .unwrap();
        assert_eq!(public.public.as_ref().unwrap().project, "fno");

        let rows = vec![
            json!({
                "id": "x-1", "title": "Public thing", "slug": "public-thing",
                "status": "ready", "priority": "p1", "project": "fno",
                "type": "feature", "public": true,
                "cwd": "/Users/someone/secret", "session_id": "ses-leak",
                "details": "secret details",
                "notes": [{"text": "secret note"}],
                "sessions": [{"phase": "execute",
                              "session_id": "9b1c2d3e-0000-4000-8000-00000000leak"}],
                "blocked_by": ["x-2"],
                "plan_path": "/Users/someone/internal/fno/plans/pub.md",
            }),
            json!({"id": "x-2", "title": "Linked private", "slug": "lp",
                   "status": "ready", "project": "fno", "public": false}),
            json!({"id": "x-3", "title": "Ship it at /Users/bb/tmp", "slug": "leak",
                   "status": "ready", "project": "fno"}),
            json!({"id": "x-4", "title": "Wrong project", "slug": "wp",
                   "status": "ready", "project": "other"}),
            json!({"id": "x-5", "title": "Done work", "slug": "dw",
                   "status": "done", "project": "fno",
                   "completed_at": "2026-01-01"}),
            json!({"id": "x-6", "title": "Stale open", "slug": "so",
                   "status": "in_progress", "project": "fno",
                   "superseded_by": "x-1", "completed_at": "2026-01-01"}),
            json!({"id": "x-ext-null", "title": "Visitor request", "slug": "vr",
                   "status": "ready", "project": "fno", "type": "feature",
                   "source_kind": "external_request"}),
            json!({"id": "x-ext-pub", "title": "Visitor request published", "slug": "vrp",
                   "status": "ready", "project": "fno", "type": "feature",
                   "source_kind": "external_request", "public": true}),
        ];
        let rows = crate::node_row::rows_from_values(rows);
        let selected = select_public_rows(&rows, "fno").unwrap();
        let ids: Vec<&str> = selected.iter().filter_map(NodeRow::id).collect();
        assert_eq!(ids, vec!["x-1", "x-ext-pub"]);

        let inputs = inputs_from_rows(selected);
        let (private, _) = page_of(&source(&inputs));
        assert!(
            private.contains("fno agent registry adopt 9b1c2d3e-0000-4000-8000-00000000leak"),
            "the private page carries the recovery command"
        );
        let (page, count) = page_of(&PageSource {
            public: true,
            ..source(&inputs)
        });
        assert_eq!(count, 2, "the published external row renders beside x-1");
        assert!(page.contains("Public thing"), "{page}");
        for secret in [
            "/Users/someone/secret",
            "ses-leak",
            "9b1c2d3e",
            "fno agent",
            "secret details",
            "secret note",
            "Linked private",
            "obsidian://",
        ] {
            assert!(!page.contains(secret), "leaked {secret}");
        }
        // The structural gate: walk the embedded payload and fail on any
        // field the allowlists do not name.
        let marker = "id=\"fno-snapshot\">";
        let start = page.find(marker).unwrap() + marker.len();
        let end = page[start..].find("</script>").unwrap() + start;
        let payload: Value = serde_json::from_str(&page[start..end]).unwrap();
        for key in payload.as_object().unwrap().keys() {
            assert!(
                PUBLIC_PAYLOAD_FIELDS.contains(&key.as_str()),
                "payload field {key} is not allowlisted"
            );
        }
        for card in payload["cards"].as_array().unwrap() {
            for key in card.as_object().unwrap().keys() {
                assert!(
                    PUBLIC_CARD_FIELDS.contains(&key.as_str()),
                    "card field {key} is not allowlisted"
                );
            }
        }
        for view in payload["nodes"].as_object().unwrap().values() {
            for key in view.as_object().unwrap().keys() {
                assert!(
                    PUBLIC_NODE_FIELDS.contains(&key.as_str()),
                    "node field {key} is not allowlisted"
                );
            }
        }
        for key in payload["facets"].as_object().unwrap().keys() {
            assert!(
                PUBLIC_FACET_FIELDS.contains(&key.as_str()),
                "facet field {key} is not allowlisted"
            );
        }
        // A link to a non-public id drops.
        let view = &payload["nodes"]["x-1"];
        assert_eq!(view["blocked_by"].as_array().map(Vec::len), Some(0));

        // The board-request links ride only when the render asked for them.
        assert!(
            payload.get("requests").is_none(),
            "no --requests, no requests block"
        );
        let requests = PublicRequests {
            repo: "o/r".to_string(),
            label: "fno-request".to_string(),
        };
        let (page_with_requests, _) = page_of(&PageSource {
            public: true,
            requests: Some(&requests),
            ..source(&inputs)
        });
        assert!(
            page_with_requests.contains(r#""requests":{"repo":"o/r""#),
            "the asked-for block lands in the payload: {}",
            &page_with_requests[page_with_requests
                .find(r#""requests""#)
                .unwrap_or(0)
                .min(page_with_requests.len() - 1)..]
        );

        // The typo'd-project refusal: nothing public means nothing rendered.
        assert!(select_public_rows(&rows, "nope").is_err());
    }

    #[test]
    fn snapshot_node_view_keeps_only_the_newest_sessions() {
        let mut sessions: Vec<i64> = (0..9).collect();
        cap_sessions(&mut sessions);
        assert_eq!(sessions, vec![4, 5, 6, 7, 8]);
    }
}
