//! The decisions listing, native (`fno inbox decisions`, `fno inbox
//! decisions`): one entry, two fronts. This is the port of the deleted
//! Python command (`cli/src/fno/decide/cli.py::_list_decisions` and the
//! `review_list` half of `fno/decide/__init__.py` that only it read); the
//! library halves other readers still import stay Python. Lifecycle, lane,
//! scope and near-miss rules mirror the deleted reader line for line - the
//! acceptance gate is an old-vs-new JSON diff on the live store, so a
//! "cleaner" rule here is a parity bug.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use super::node_ref::{is_wellformed_node_id, ResolutionIndex};
use super::row_facts::RowFacts;

const LABEL: &str = "inbox decisions";

const USAGE: &str = "usage: fno inbox decisions [subject] [--limit N] [--lane user|agent|grant|unattributed] [--state live|retired|expired|superseded|retracted|unscoped|all] [--review-list] [--log] [--provenance] [--output PATH] [--format markdown|json] [--json|-J]";

/// The state filter's closed set, the deleted Python command's own ValueError
/// text. A bad `--state` rides the read-failure exit (1), not usage (2):
/// the Python command validated inside the read, and the exit ladder is part
/// of the contract.
const STATE_ERROR: &str =
    "state must be live, retired, expired, superseded, retracted, unscoped, or all";

/// The invalid-authority spelling cap: worst offenders first, the rest
/// summarized, so a machine-wide index cannot turn one summary line into
/// kilobytes.
const INVALID_AUTHORITY_SHOWN: usize = 5;

/// The gates whose readers are wired into a decision walk. A registered
/// gate answers, so its `gate:` graduation proves; the registration is the
/// existence fact, checked in code rather than re-run per listing call.
const REGISTERED_GATES: &[&str] = &["gate:merge-freeze", "gate:merge-hold", "gate:naming"];

/// Checked-in graduation retirements (`fno/decide/graduation.py`): a test id
/// needs a runner, so only a registered artifact retires. Keyed by artifact,
/// the write side's own string, not by decision id.
const REGISTERED_TEST_PROBES: &[(&str, &str)] = &[(
    "test:tests/py/integration/test_graph_cli.py::test_new_p0_requires_breaking_acknowledgment",
    "test_passed:tests/py/integration/test_graph_cli.py::test_new_p0_requires_breaking_acknowledgment",
)];

/// `^d-[0-9a-f]{4,32}$`, the Python `looks_like_decision_id` shape. The
/// doors' own `is_decision_id` is the stricter 8-hex write shape; the
/// listing's empty-answer branch must classify exactly what the deleted
/// command classified.
fn looks_like_decision_id(token: &str) -> bool {
    let token = token.trim();
    if crate::numbers::is_label_key(token) {
        return true;
    }
    let Some(rest) = token.strip_prefix("d-") else {
        return false;
    };
    (4..=32).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
}

struct Options {
    subject: Option<String>,
    subject_alias: Option<String>,
    limit: i64,
    lane: Option<String>,
    state: Option<String>,
    review_list: bool,
    log: bool,
    provenance: bool,
    output: Option<String>,
    format: Option<String>,
    json: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            subject: None,
            subject_alias: None,
            limit: 20,
            lane: None,
            state: None,
            review_list: false,
            log: false,
            provenance: false,
            output: None,
            format: None,
            json: false,
        }
    }
}

fn parse_options(argv: &[String]) -> Result<Options, String> {
    let mut opts = Options::default();
    let mut i = 0usize;
    let mut positional: Vec<String> = Vec::new();
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Err("__help__".to_string());
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg, None),
        };
        let mut value = || -> Result<String, String> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            i += 1;
            argv.get(i)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--subject" => opts.subject_alias = Some(value()?),
            "--limit" => {
                let v = value()?;
                opts.limit = v.parse().map_err(|_| format!("invalid --limit '{v}'"))?;
            }
            "--lane" => opts.lane = Some(value()?),
            "--state" => opts.state = Some(value()?),
            "--review-list" => {
                if inline.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                opts.review_list = true;
            }
            "--log" => {
                if inline.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                opts.log = true;
            }
            "--provenance" => {
                if inline.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                opts.provenance = true;
            }
            "--output" => opts.output = Some(value()?),
            "--format" => opts.format = Some(value()?),
            "--json" | "-J" => {
                if inline.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                opts.json = true;
            }
            _ if arg.starts_with('-') && arg != "-" => {
                return Err(format!("no such option: {arg}"));
            }
            _ => positional.push(arg.to_string()),
        }
        i += 1;
    }
    if positional.len() > 1 {
        return Err("at most one subject".to_string());
    }
    opts.subject = positional.into_iter().next();
    Ok(opts)
}

fn rows_str<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn id_of(row: &Value) -> &str {
    rows_str(row, "decision_id")
}

fn subject_of(row: &Value) -> &str {
    rows_str(row, "subject")
}

fn is_retraction_row(row: &Value) -> bool {
    row.get("_event_type").and_then(Value::as_str) == Some("decision_retracted")
}

use crate::decision_index::decision_lane;

#[derive(Debug)]
pub(crate) enum CoreError {
    /// The store could not be read at all: the Python command's
    /// `cannot read the decision index` exit (1).
    Read(String),
    /// The ValueError family: the message rides the same exit-1 text,
    /// because the Python command caught ValueError and OSError into one arm.
    ValueError(String),
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CoreError::Read(s) | CoreError::ValueError(s) => f.write_str(s),
        }
    }
}

pub(crate) struct ListOut {
    pub(crate) label: String,
    pub(crate) rows: Vec<Value>,
    pub(crate) damaged: usize,
}

fn decisions_jsonl() -> PathBuf {
    crate::decision_index::default_state_path("decisions.jsonl")
}

/// The machine-wide graph, archive included: the same read `_graph_entries`
/// served the Python command. An unreadable graph is the caller's degrade, not
/// an error.
pub(crate) fn read_graph_entries() -> Result<Vec<Value>, String> {
    crate::backlog::api::rows(&crate::backlog::api::Store::new(
        &crate::graph_get::default_graph_path(),
    ))
    .map_err(|e| e.0)
}

/// The whole-graph soft read over one store: the full store on success,
/// None (literal matching, the note on stderr) on a failed read. The read
/// every subject query took before the scoped fast path existed.
pub(crate) fn read_entries_soft_at(graph: &Path) -> Option<Vec<Value>> {
    match crate::backlog::api::rows(&crate::backlog::api::Store::new(graph)).map_err(|e| e.0) {
        Ok(rows) if !rows.is_empty() => Some(rows),
        Ok(_) => None,
        Err(e) => {
            note_unread_graph(&e);
            None
        }
    }
}

pub(crate) fn note_unread_graph(reason: &str) {
    eprintln!(
        "decide: the graph could not be read ({reason}), so a subject only \
         matches the exact string it was recorded under."
    );
}

/// The soft graph read a subject query takes up front, exactly once. A
/// lane-filtered read of a wellformed node id cannot consult entries beyond
/// that node's own row: every resolve tier (`node_ref::resolve_tiers`) keys
/// on the node's own id, slug and aliases, and no coord row renders through
/// a lane that excludes coord, so one store row answers what the whole
/// graph would (`graph_store::read_one`, the by-id door). A dead or renamed
/// id keeps the full read: the alias and dash-variant tiers resolve
/// spellings one id lookup cannot. Any other shape (no lane, the coord
/// lane) keeps the full read too: coord lifecycle reads target nodes the
/// subject row cannot answer for. Both legs read the store the caller
/// handed in, so a test seam scopes the whole answer.
fn soft_entries_at(graph: &Path, subject: &str, lane: Option<&str>) -> Option<Vec<Value>> {
    match soft_scope_at(graph, subject, lane) {
        SoftScope::Row(row) => Some(vec![row]),
        SoftScope::Whole => read_entries_soft_at(graph),
        SoftScope::Nothing => None,
    }
}

/// How much of the graph a subject query reads. `Whole` is the only shape a
/// caller may serve from a shared snapshot instead of a fresh read.
pub(crate) enum SoftScope {
    Row(Value),
    Whole,
    Nothing,
}

fn soft_scope_at(graph: &Path, subject: &str, lane: Option<&str>) -> SoftScope {
    let subject = subject.trim();
    if lane.is_some_and(|l| l != "coord" && l != "agent") && is_wellformed_node_id(subject) {
        if let Ok(Some(row)) = crate::graph_store::read_one(graph, subject) {
            return SoftScope::Row(row);
        }
    }
    // A scheme-shaped subject (`pr-hold:`, `merge-grant:`, waiver) is no
    // node spelling: the resolution tiers cannot answer it, so the full
    // graph read below resolves nothing the exact match does not (measured:
    // the full read was most of the subject-query cost).
    if lane.is_some_and(|l| l != "coord" && l != "agent") && subject.contains(':') {
        return SoftScope::Nothing;
    }
    SoftScope::Whole
}

/// `soft_scope_at` over the machine's default store.
pub(crate) fn soft_scope(subject: &str, lane: Option<&str>) -> SoftScope {
    soft_scope_at(&crate::graph_get::default_graph_path(), subject, lane)
}

/// `soft_entries_at` over the machine's default store.
pub(crate) fn soft_entries(subject: &str, lane: Option<&str>) -> Option<Vec<Value>> {
    soft_entries_at(&crate::graph_get::default_graph_path(), subject, lane)
}

/// The Python `_resolved_node`: exact tiers only, a single resolution.
fn resolved_once(entries: &[Value], query: &str) -> Option<String> {
    super::node_ref::resolve_tiers(entries, query)
        .and_then(|e| e.get("id").and_then(Value::as_str))
        .map(str::to_string)
}

/// The matcher's two-call dance: the spelling, then its case-fold.
pub(crate) fn resolved_twice(entries: &[Value], stripped: &str) -> Option<String> {
    resolved_once(entries, stripped)
        .or_else(|| resolved_once(entries, stripped.to_lowercase().as_str()))
}

/// Python str() over a JSON value, for the lifecycle-evidence interpolation.
fn python_str(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The registered name of the session that recorded `row`, when its stamped
/// `decided_by` is a session id the registry knows. A label such as
/// `operator` or an unknown id has no name, and the reader shows it as is.
fn decider_name(row: &Value) -> Option<String> {
    use std::sync::OnceLock;
    static REG: OnceLock<Option<crate::state::Registry>> = OnceLock::new();
    let id = rows_str(row, "decided_by");
    if id.is_empty() {
        return None;
    }
    let reg = REG.get_or_init(|| {
        let home = crate::paths::AgentsHome::from_env_opt()?;
        crate::state::load_registry_with_counts(&home.registry_json())
            .ok()
            .map(|r| r.0)
    });
    // The stamp is the 8-character mail id: the head of the session uuid.
    let held_by = |e: &crate::state::RegistryEntry| {
        [
            &e.session_id,
            &e.claude_session_uuid,
            &e.codex_session_id,
            &e.gemini_session_id,
        ]
        .into_iter()
        .flatten()
        .any(|u| u == id || (id.len() >= 8 && u.starts_with(id)))
            || (!e.short_id.is_empty() && e.short_id == id)
    };
    reg.as_ref()?
        .entries
        .iter()
        .find(|e| held_by(e))
        .map(|e| e.name.clone())
        .filter(|n| !n.is_empty())
}

/// The closure key a row proves: its own stamp, else (for a row whose
/// expiry defaults to its subject) the node the subject resolves to, else a
/// PR subject. A standing row with no stamp has none.
pub(crate) fn derive_expiry_ref(row: &Value, entries: &[Value]) -> Option<Value> {
    derive_expiry_ref_with(row, |subject| resolved_once(entries, subject))
}

/// `derive_expiry_ref` over a resolver: a listing passes its index, so each
/// row costs a lookup, not a walk of the graph.
fn derive_expiry_ref_with(
    row: &Value,
    resolve: impl FnOnce(&str) -> Option<String>,
) -> Option<Value> {
    if let Some(r) = row.get("expiry_ref") {
        if r.is_object() {
            return Some(r.clone());
        }
    }
    if !crate::decision_index::expiry_defaults_to_subject(row) {
        return None;
    }
    let subject = subject_of(row);
    if subject.is_empty() {
        return None;
    }
    if let Some(node_id) = resolve(subject) {
        return Some(json!({"kind": "node", "node_id": node_id}));
    }
    crate::decision_index::pr_expiry_ref(Some(subject))
}

/// The graph rows by id and by PR number, built once per listing. The
/// merge gates list decisions for every open PR, and a walk of every node
/// per decision row was most of a daemon core.
struct ExpiryIndex<'a> {
    by_id: std::collections::HashMap<&'a str, Vec<&'a Value>>,
    by_pr: std::collections::HashMap<i64, Vec<(&'a Value, Option<String>)>>,
}

impl<'a> ExpiryIndex<'a> {
    fn new(entries: &'a [Value]) -> Self {
        let mut index = ExpiryIndex {
            by_id: Default::default(),
            by_pr: Default::default(),
        };
        for entry in entries {
            index
                .by_id
                .entry(rows_str(entry, "id"))
                .or_default()
                .push(entry);
            for (number, url) in super::node_ref::node_pr_refs(entry) {
                index.by_pr.entry(number).or_default().push((entry, url));
            }
        }
        index
    }
}

/// A row's lifecycle and closure evidence from its expiry, in every lane.
fn expiry_lifecycle(expiry: &Value, entries: &ExpiryIndex) -> (String, Option<Value>) {
    if let Some((lc, evidence)) = crate::decision_index::timed_lifecycle(expiry, chrono::Utc::now())
    {
        return (lc.to_string(), evidence.map(|e| json!(e)));
    }
    let kind = rows_str(expiry, "kind");
    if kind == "node" {
        let node_id = rows_str(expiry, "node_id");
        let matches = entries.by_id.get(node_id).map_or(&[][..], Vec::as_slice);
        let [node] = matches else {
            return ("unscoped".to_string(), None);
        };
        return match crate::decision_index::node_closure(node) {
            Some(evidence) => ("expired".to_string(), Some(json!(evidence))),
            None => ("live".to_string(), None),
        };
    }
    if kind == "pr" {
        let repository = rows_str(expiry, "repository").to_lowercase();
        let Some(node) = graph_node_for_pr(&expiry, entries) else {
            return ("unscoped".to_string(), None);
        };
        let number = expiry.get("number").and_then(Value::as_i64).unwrap_or(0);
        if merge_status_for_pr(node, &repository, number).to_lowercase() == "merged" {
            return (
                "expired".to_string(),
                Some(json!(format!(
                    "PR {}#{} merged",
                    rows_str(&expiry, "repository"),
                    number
                ))),
            );
        }
        return ("live".to_string(), None);
    }
    ("unscoped".to_string(), None)
}

/// The `merge_status` recorded for one specific `(repository, number)` PR on
/// a node: the node's own field when that pair is its primary PR, else the
/// matching `additional_prs` entry's own field. A node's top-level
/// `merge_status` tracks only its primary PR, so a node carrying several PRs
/// must not answer an expiry on one of them with another's state. `number`
/// alone is not enough: PR numbers are per-repository, so a node can carry a
/// merged PR and an open PR that happen to share a number across repos.
/// `repository` is already lowercased by the caller.
fn merge_status_for_pr(node: &Value, repository: &str, number: i64) -> String {
    let Some(facts) = RowFacts::of(node) else {
        return String::new();
    };
    let repo_matches = |url: Option<&str>| {
        super::pr_link::repo_slug_from_url(url)
            .is_some_and(|slug| slug.to_lowercase() == repository)
    };
    if facts.pr_number().as_i64() == Some(number) && repo_matches(facts.pr_url().as_str()) {
        return facts
            .merge_status()
            .as_str()
            .unwrap_or_default()
            .to_string();
    }
    facts
        .additional_prs()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(RowFacts::of)
        .find(|extra| extra.number().as_i64() == Some(number) && repo_matches(extra.url().as_str()))
        .and_then(|extra| extra.merge_status().as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The one node whose PR refs carry this expiry's repository and number,
/// when exactly one node does (`_graph_node_for_pr`).
fn graph_node_for_pr<'a>(expiry: &Value, entries: &ExpiryIndex<'a>) -> Option<&'a Value> {
    let repository = rows_str(expiry, "repository").to_lowercase();
    let number = expiry.get("number").and_then(Value::as_i64)?;
    if repository.is_empty() {
        return None;
    }
    let mut matches: Vec<&'a Value> = Vec::new();
    for (entry, url) in entries.by_pr.get(&number).into_iter().flatten() {
        if let Some(slug) = super::pr_link::repo_slug_from_url(url.as_deref()) {
            if slug.to_lowercase() == repository {
                matches.push(*entry);
            }
        }
    }
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

/// What an enforced artifact's probe answered. `Retired` carries the
/// evidence a retired row reports; `Live` carries why the row stays live.
enum ArtifactVerdict {
    Retired(Value),
    Live(String),
}

/// The read side of `law_match::validate_graduation`, which owns the prefix
/// set. A `file:`/`doc:` artifact proves by existing under the caller's cwd;
/// a `test:` artifact by its registered runner; a `gate:` artifact by
/// registration; a `default:` is recorded, never probed.
fn probe_artifact(artifact: &str) -> ArtifactVerdict {
    let (class, rest) = match artifact.split_once(':') {
        Some(pair) => pair,
        None => return ArtifactVerdict::Live(format!("unparseable artifact {artifact:?}")),
    };
    // The write side records `file:<path>=>why` - the pointer names the
    // evidence, never part of the path. Split it before every class check.
    let rest = match rest.split_once("=>") {
        Some((head, _)) => head,
        None => rest,
    };
    match class {
        "file" | "doc" => {
            if Path::new(rest).exists() {
                ArtifactVerdict::Retired(json!({ "artifact": artifact, "exists": true }))
            } else {
                ArtifactVerdict::Live(format!("the path does not exist here: {rest}"))
            }
        }
        "test" => match REGISTERED_TEST_PROBES.iter().find(|(a, _)| *a == artifact) {
            Some((_, marker)) => {
                ArtifactVerdict::Retired(json!({ "artifact": artifact, "marker": marker }))
            }
            None => ArtifactVerdict::Live(format!("no registered runner for {artifact}")),
        },
        "gate" => {
            if REGISTERED_GATES.contains(&artifact) {
                ArtifactVerdict::Retired(json!({ "artifact": artifact, "gate": "answers" }))
            } else {
                ArtifactVerdict::Live(format!("gate {rest:?} is not registered"))
            }
        }
        "default" => ArtifactVerdict::Live(format!("recorded default, not probed: {rest}")),
        other => ArtifactVerdict::Live(format!("unknown artifact class {other:?}")),
    }
}

/// The row's enforced graduation, probed. The tuple is
/// (retire evidence, live reason): exactly one side fills, and only an
/// `enforced` graduation fills either.
fn graduation_probe(row: &Value) -> (Option<Value>, Option<String>) {
    let g = match row.get("graduation") {
        Some(g) => g,
        None => return (None, None),
    };
    if g.get("kind").and_then(Value::as_str) != Some("enforced") {
        return (None, None);
    }
    let artifact = match g.get("artifact").and_then(Value::as_str) {
        Some(a) => a,
        None => return (None, None),
    };
    match probe_artifact(artifact) {
        ArtifactVerdict::Retired(evidence) => (Some(evidence), None),
        ArtifactVerdict::Live(reason) => (None, Some(reason)),
    }
}

/// The subject matcher, `_subject_matcher` over the graph: a resolved node
/// makes every recorded spelling of that node answer; an unresolved subject
/// answers its exact casefolded string alone. `entries` None reads as no
/// graph: literal matching, the soft read's own degrade.
struct Matcher<'a> {
    index: &'a ResolutionIndex<'a>,
    want: String,
    node: Option<String>,
    cache: std::cell::RefCell<std::collections::HashMap<String, Option<String>>>,
}

impl<'a> Matcher<'a> {
    fn new(index: &'a ResolutionIndex<'a>, subject: &str) -> Self {
        let stripped = subject.trim();
        let node = index.resolve_twice(stripped);
        Matcher {
            index,
            want: stripped.to_lowercase(),
            node,
            cache: std::cell::RefCell::new(std::collections::HashMap::new()),
        }
    }

    /// `recorded_at` is the row's own timestamp: a number-spelled subject
    /// never names a node created after the ruling.
    fn matches(&self, recorded: &str, recorded_at: Option<&str>) -> bool {
        if recorded.trim().to_lowercase() == self.want {
            return true;
        }
        let Some(node) = &self.node else {
            return false;
        };
        let mut cache = self.cache.borrow_mut();
        let key = format!("{recorded}\u{0}{}", recorded_at.unwrap_or(""));
        let resolved = cache
            .entry(key)
            .or_insert_with(|| self.index.resolve_stored_id(recorded, recorded_at));
        resolved.as_deref() == Some(node.as_str())
    }
}
/// The listing read, `list_decisions` verbatim: store rows flattened and
/// deduplicated, lane and lifecycle derived (the graph read once, only when
/// a coord row needs it), filtered, newest first, then the law-only scope
/// split the Python command applied through the front door. `entries` carries
/// a caller's already-read graph in and the required read out; `scope_all`
/// is the review read's unfiltered view.
fn list_core(
    subject: Option<&str>,
    lane: Option<&str>,
    state: Option<&str>,
    entries: &mut Option<Vec<Value>>,
    scope_all: bool,
) -> Result<ListOut, CoreError> {
    if let Some(state) = state {
        if !matches!(
            state,
            "live" | "retired" | "expired" | "superseded" | "retracted" | "unscoped" | "all"
        ) {
            return Err(CoreError::ValueError(STATE_ERROR.to_string()));
        }
    }
    let (rows, damaged) = match crate::decision_index::read_store_rows(
        &crate::graph_get::default_graph_path(),
        &decisions_jsonl(),
    ) {
        Ok(pair) => pair,
        // No store on this machine is the honest empty the deleted command
        // answered, not a failed read: its empty-answer branch exists
        // for exactly this machine and names the backfill command.
        Err(reason) if reason.starts_with("no decision store") => (Vec::new(), 0),
        Err(reason) => return Err(CoreError::Read(reason)),
    };
    if damaged > 0 {
        eprintln!(
            "decide: {} damaged row(s) in {} were skipped. Run `fno backlog decide-reindex` to recover them.",
            damaged,
            decisions_jsonl().display()
        );
    }
    let withheld = crate::decision_index::withheld_unproven();
    if withheld > 0 {
        eprintln!(
            "decide: {withheld} wide row(s) recorded since {} were withheld: this machine's \
             user key did not sign them. `fno-agent mail-remote key show` names the key.",
            crate::decision_index::PROOF_CUTOVER
        );
    }
    let unread = fill_graph_entries(entries, &rows, lane);
    Ok(list_core_over(
        &rows,
        damaged,
        GraphEntries {
            graph: entries.as_deref(),
            unread: unread.as_deref(),
        },
        subject,
        lane,
        state,
        scope_all,
    ))
}

/// Every decision row this project reads, all lifecycles, newest first:
/// the decision log's source.
pub(crate) fn all_rows_for_log() -> Result<Vec<Value>, CoreError> {
    list_core(None, None, Some("all"), &mut None, false).map(|out| out.rows)
}

/// Every live row this project reads: the pruning pass's source.
pub(crate) fn live_rows() -> Result<Vec<Value>, CoreError> {
    list_core(None, None, Some("live"), &mut None, false).map(|out| out.rows)
}

/// The `--lane user --state live` listing: the laws the ask gate matches.
pub(crate) fn live_user_rows() -> Result<Vec<Value>, CoreError> {
    list_core(None, Some("user"), Some("live"), &mut None, false).map(|out| out.rows)
}

/// One subject's `--state live` listing over injected store rows: the read
/// the think-inspect receipt grounds its decisions section on.
pub(crate) fn live_rows_over(
    rows: Vec<Value>,
    entries: &mut Option<Vec<Value>>,
    subject: &str,
) -> Vec<Value> {
    let unread = fill_graph_entries(entries, &rows, None);
    list_core_over(
        &rows,
        0,
        GraphEntries {
            graph: entries.as_deref(),
            unread: unread.as_deref(),
        },
        Some(subject),
        None,
        Some("live"),
        false,
    )
    .rows
}

/// The graph side of one listing call: the entries the derivation renders
/// against and the reason the graph was needed but could not be read (the
/// input that marks a coord row unknown). Borrowed, so a cached caller
/// hands over Arc'd rows with no clone.
#[derive(Default, Clone, Copy)]
pub(crate) struct GraphEntries<'a> {
    pub(crate) graph: Option<&'a [Value]>,
    pub(crate) unread: Option<&'a str>,
}

/// A store row that renders as a decision: no envelope type, or the
/// operator_decision type. The derivation and the read-need predicate
/// share it, so the two stay one definition.
pub(crate) fn is_decision_row(r: &Value) -> bool {
    match r.get("_event_type") {
        None | Some(Value::Null) => true,
        Some(t) => t.as_str() == Some("operator_decision"),
    }
}

/// Do any of the decision rows read the graph for expiry: a stated
/// non-date expiry_ref, or an unstated expiry that defaults to the
/// subject (coord lane or a question row). The lane filter bounds it: a
/// lane that keeps such rows out never pays for the read.
pub(crate) fn any_row_reads_graph(
    rows: &[Value],
    subject: Option<&str>,
    lane: Option<&str>,
) -> bool {
    let subject = subject.filter(|subject| subject.contains(':'));
    rows.iter().filter(|r| is_decision_row(r)).any(|r| {
        let lane_ok = lane.map_or(true, |l| l == decision_lane(r));
        let stated = r.get("expiry_ref").filter(|e| e.is_object());
        let timed = stated.is_some_and(|e| matches!(rows_str(e, "kind"), "date" | "never"));
        lane_ok
            && subject.map_or(true, |s| {
                s.trim().to_lowercase() == rows_str(r, "subject").trim().to_lowercase()
            })
            && !timed
            && (stated.is_some() || crate::decision_index::expiry_defaults_to_subject(r))
    })
}

/// Fill the caller's graph entries when the listing needs them and the
/// caller has none: one read, stored for the caller's reuse. The returned
/// Some carries the unread reason (the coord-row degrade's input).
pub(crate) fn fill_graph_entries(
    entries: &mut Option<Vec<Value>>,
    rows: &[Value],
    lane: Option<&str>,
) -> Option<String> {
    if entries.is_some() || !any_row_reads_graph(rows, None, lane) {
        return None;
    }
    match read_graph_entries() {
        Ok(rows) => {
            *entries = Some(rows);
            None
        }
        Err(e) => Some(format!("the graph could not be read ({e})")),
    }
}

/// The pure listing over injected store rows: flatten, derive, filter,
/// sort, scope. The graph rows come in borrowed (the caller's cache or
/// read); the body reads and never owns them.
pub(crate) fn list_core_over(
    rows: &[Value],
    damaged: usize,
    entries: GraphEntries<'_>,
    subject: Option<&str>,
    lane: Option<&str>,
    state: Option<&str>,
    scope_all: bool,
) -> ListOut {
    let all_rows = rows;

    // The retirements, derived across the WHOLE scanned set before any
    // filter: a retraction or superseder the subject does not match still
    // retires a row the subject does.
    let mut latest_retractions: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    for row in all_rows.iter().filter(|r| is_retraction_row(r)) {
        let target = rows_str(row, "target_decision_id").to_lowercase();
        if target.is_empty() {
            continue;
        }
        let rank = (
            rows_str(row, "ts").to_string(),
            rows_str(row, "reason").to_string(),
        );
        match latest_retractions.get(&target) {
            // Newest (ts, reason) wins; an equal rank keeps the first seen.
            Some(prev) if *prev >= rank => {}
            _ => {
                latest_retractions.insert(target, rank);
            }
        }
    }
    let decisions: Vec<&Value> = all_rows.iter().filter(|r| is_decision_row(r)).collect();
    let mut superseded_by: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut superseded_rank: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    for row in &decisions {
        let Some(target) = row.get("supersedes").and_then(Value::as_str) else {
            continue;
        };
        if target.is_empty() {
            continue;
        }
        let target = target.to_lowercase();
        let rank = (rows_str(row, "ts").to_string(), id_of(row).to_string());
        match superseded_rank.get(&target) {
            Some(prev) if *prev >= rank => {}
            _ => {
                superseded_rank.insert(target.clone(), rank.clone());
                superseded_by.insert(target, rank.1);
            }
        }
    }

    let scratch: Vec<Value> = Vec::new();
    let ent: &[Value] = entries.graph.unwrap_or(&scratch);
    let graph_unread = entries.unread;

    let index = ResolutionIndex::new(ent);
    let expiry_index = ExpiryIndex::new(ent);
    let cross = super::decision_subject::CrossFillIndex::new(ent);
    let matcher = subject
        .filter(|s| !s.is_empty())
        .map(|s| Matcher::new(&index, s));
    let want_id = subject
        .and_then(|s| {
            let hash = crate::numbers::resolve('d', s)?;
            looks_like_decision_id(&hash).then_some(hash)
        })
        .unwrap_or_default()
        // The mint stores label keys with an uppercase D; the row side of the
        // comparison below lowercases, so the key side must too.
        .to_lowercase();

    // Read when the first row prints: most gate queries keep no row.
    let numbers = std::cell::LazyCell::new(crate::numbers::labels);
    let mut out: Vec<Value> = Vec::new();
    let mut emitted: std::collections::HashSet<String> = std::collections::HashSet::new();
    for row in &decisions {
        if let Some(_subject) = subject {
            let mut keep = !want_id.is_empty() && id_of(row).to_lowercase() == want_id;
            if !keep {
                keep = matcher
                    .as_ref()
                    .is_some_and(|m| m.matches(subject_of(row), Some(rows_str(row, "ts"))));
            }
            if !keep {
                continue;
            }
        }
        // One id, one row, first occurrence wins: the append-only index and
        // an unlocked backfill can append one ruling twice.
        let did = id_of(row).to_string();
        let key = did.to_lowercase();
        if !emitted.insert(key.clone()) {
            continue;
        }
        let mut row = (*row).clone();
        let winner = superseded_by.get(&key);
        row["superseded_by"] = match winner {
            Some(id) => json!(id),
            None => Value::Null,
        };
        let lane_derived = decision_lane(&row);
        row["lane"] = json!(lane_derived);
        let proof = crate::decision_index::proof_note(&row);
        if let (Some(proof), Some(fields)) = (proof, row.as_object_mut()) {
            fields.insert("proof".into(), json!(proof));
        }
        let (retire_evidence, unproved_reason) = graduation_probe(&row);
        let lifecycle: String = if let Some((_, reason)) = latest_retractions.get(&key) {
            row["lifecycle_reason"] = json!(reason);
            "retracted".to_string()
        } else if winner.is_some() {
            "superseded".to_string()
        } else if let Some(retirement) = retire_evidence {
            row["lifecycle_reason"] = json!("graduated to enforced artifact");
            row["lifecycle_evidence"] = retirement;
            "retired".to_string()
        } else if lane_derived == "agent"
            || crate::decision_index::expiry_defaults_to_subject(&row)
            || row.get("expiry_ref").is_some_and(Value::is_object)
        {
            let expiry = derive_expiry_ref_with(&row, |subject| index.resolve_id(subject));
            let timed = expiry.as_ref().is_some_and(|e| {
                crate::decision_index::timed_lifecycle(e, chrono::Utc::now()).is_some()
            });
            match (&graph_unread, expiry) {
                (Some(reason), _)
                    if !timed
                        && (crate::backlog_ready::truthy(row.get("expiry_ref"))
                            || crate::backlog_ready::truthy(row.get("subject"))) =>
                {
                    row["lifecycle_reason"] = json!(reason);
                    "unknown".to_string()
                }
                (_, Some(expiry)) => {
                    let (expiry_lc, evidence) = expiry_lifecycle(&expiry, &expiry_index);
                    if let Some(evidence) = evidence {
                        row["lifecycle_evidence"] = evidence;
                    }
                    expiry_lc
                }
                // A row that names an audience is scoped by it; with no
                // derivable closure key and no stated expiry it is a standing
                // ruling, so it reads live like the user-lane rows below.
                (_, None)
                    if (lane_derived == "agent" || lane_derived == "unattributed")
                        && rows_str(&row, "audience").is_empty() =>
                {
                    "unscoped".to_string()
                }
                (_, None) => {
                    if let Some(reason) = unproved_reason {
                        row["lifecycle_evidence"] = json!(reason);
                    }
                    "live".to_string()
                }
            }
        } else if lane_derived == "unattributed" {
            "unscoped".to_string()
        } else {
            if let Some(reason) = unproved_reason {
                row["lifecycle_evidence"] = json!(reason);
            }
            "live".to_string()
        };
        row["lifecycle"] = json!(lifecycle);
        super::decision_subject::split_into(&mut row);
        cross.cross_fill(&mut row);
        if let Some(name) = decider_name(&row) {
            row["decided_by_name"] = json!(name);
        }
        if let Some(lane) = lane {
            if lane != lane_derived {
                continue;
            }
        }
        if let Some(state) = state {
            if state != "all" && state != lifecycle && lifecycle != "unknown" {
                continue;
            }
        }
        if let Some(obj) = row.as_object_mut() {
            obj.remove("_event_type");
            let number = numbers.get(&key).cloned();
            obj.insert("number".to_string(), json!(number));
        }
        out.push(row);
    }

    // decision_id breaks the tie; the reverse sort keeps file order from
    // inverting "newest first" for the equal-timestamp backfill rows.
    out.sort_by(|a, b| {
        let ka = (rows_str(a, "ts").to_string(), id_of(a).to_string());
        let kb = (rows_str(b, "ts").to_string(), id_of(b).to_string());
        kb.cmp(&ka)
    });

    // The law-only scope split: out-of-scope law rows hide, everything else
    // stays visible (losing a law is worse than seeing one), and the note
    // rides the label the way the deleted command's front-door call appended it.
    let (rows, note) = if scope_all {
        (out, String::new())
    } else {
        let answer = crate::law_match::scope_split_rows(out);
        let kept = answer
            .get("kept")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let note = rows_str(&answer, "note").to_string();
        (kept, note)
    };
    let label = format!(
        "{}{}",
        subject.filter(|s| !s.is_empty()).unwrap_or("(all)"),
        note
    );
    ListOut {
        label,
        rows,
        damaged,
    }
}

/// The standing-law verdict, `current_law` verbatim: law-lane live rows only,
/// damaged index refuses to guess.
fn current_law_core(subject: &str, entries: &mut Option<Vec<Value>>) -> Result<Value, CoreError> {
    let canonical = subject.trim().to_string();
    let out = list_core(Some(&canonical), Some("user"), Some("live"), entries, false)?;
    current_law_verdict(&out, &canonical)
}

/// The verdict half, pure over a derived answer: a damaged index refuses to
/// guess, one live law is single, two or more conflict.
fn current_law_verdict(out: &ListOut, canonical: &str) -> Result<Value, CoreError> {
    if out.damaged > 0 {
        let noun = if out.damaged == 1 { "row" } else { "rows" };
        return Err(CoreError::ValueError(format!(
            "decision index has {} damaged {}; current decisions are unknown",
            out.damaged, noun
        )));
    }
    let ids: Vec<String> = out.rows.iter().map(|r| id_of(r).to_string()).collect();
    let status = match ids.len() {
        0 => "none",
        1 => "single",
        _ => "conflict",
    };
    let mut verdict = json!({"status": status, "decision_ids": ids});
    if status == "single" {
        if let Some(id) = verdict["decision_ids"].as_array().and_then(|a| a.first()) {
            verdict["decision_id"] = id.clone();
        }
    }
    Ok(json!({"canonical_subject": canonical, "current_law": verdict}))
}

/// One row of a review group: the projection's own key set, nulls dropped.
fn review_row(row: &Value) -> Value {
    let mut m = Map::new();
    for key in [
        "decision_id",
        "lane",
        "ts",
        "decision",
        "rationale",
        "authority_source",
        "proof",
        "lifecycle",
    ] {
        if let Some(v) = row.get(key) {
            if !v.is_null() {
                m.insert(key.to_string(), v.clone());
            }
        }
    }
    Value::Object(m)
}

/// The review read (`review_list`): subjects carrying multiple unrelated
/// live rulings, grouped through the graph when it reads, plus the data
/// quality tally, all without mutating anything.
fn review_list_core() -> Result<Value, CoreError> {
    let mut entries: Option<Vec<Value>> = None;
    let out = list_core(None, None, Some("all"), &mut entries, true)?;
    // The review read always consults the graph for live subjects, the soft
    // way: an unreadable graph degrades to text grouping and says so.
    if entries.is_none() {
        match read_graph_entries() {
            Ok(rows) if !rows.is_empty() => entries = Some(rows),
            Ok(_) => {}
            Err(e) => eprintln!(
                "decide: the graph could not be read ({e}), so a subject only \
                 matches the exact string it was recorded under."
            ),
        }
    }
    let scratch: Vec<Value> = Vec::new();
    let ent: &[Value] = entries.as_deref().unwrap_or(&scratch);

    Ok(review_over_entries(out.rows, out.damaged, ent))
}

/// The review grouping, pure over derived rows: multi-live-ruling subjects
/// group through the graph when it reads, plus the data-quality tally.
fn review_over_entries(rows: Vec<Value>, damaged: usize, ent: &[Value]) -> Value {
    let mut grouped: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    let mut display: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut subjectless_rows: Vec<Value> = Vec::new();
    let mut subjectless = 0usize;
    let mut invalid_authority = 0usize;
    let mut invalid_values: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for row in &rows {
        let subject = subject_of(row).trim().to_string();
        if subject.is_empty() {
            subjectless += 1;
            subjectless_rows.push(review_row(row));
        }
        let authority = rows_str(row, "authority_source");
        if !authority.is_empty() && crate::decision_index::authority_of(row).is_empty() {
            invalid_authority += 1;
            *invalid_values.entry(authority.to_string()).or_default() += 1;
        }
        if rows_str(row, "lifecycle") != "live" || subject.is_empty() {
            continue;
        }
        let key = match resolved_once(ent, &subject) {
            Some(node) => format!("node:{node}"),
            None => format!("text:{}", subject.to_lowercase()),
        };
        display.entry(key.clone()).or_insert(subject);
        grouped.entry(key).or_default().push(review_row(row));
    }
    let mut groups: Vec<Value> = grouped
        .iter()
        .filter(|(_, rows)| rows.len() > 1)
        .map(|(key, rows)| {
            json!({"subject": display.get(key).cloned().unwrap_or_default(), "decisions": rows})
        })
        .collect();
    if !subjectless_rows.is_empty() {
        groups.push(json!({"subject": "(unscoped)", "decisions": subjectless_rows}));
    }
    let mut values: Vec<(String, usize)> = invalid_values.into_iter().collect();
    values.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    json!({
        "groups": groups,
        "data_quality": {
            "subjectless": subjectless,
            "invalid_authority": invalid_authority,
            "invalid_authority_values": values
                .into_iter()
                .map(|(value, count)| json!({"value": value, "count": count}))
                .collect::<Vec<Value>>(),
        },
        "damaged": damaged,
    })
}

/// The near-miss scan, `near_miss_subjects` verbatim: containment in either
/// direction, never a subject the exact matcher answered, counted by
/// distinct decision id, ranked heaviest first, capped at ten.
pub(crate) fn near_miss_subjects(
    subject: &str,
    rows: &[Value],
    entries: Option<&[Value]>,
) -> Vec<(String, usize)> {
    let want = subject.trim().to_lowercase();
    if want.is_empty() {
        return Vec::new();
    }
    let scratch: Vec<Value> = Vec::new();
    let ent: &[Value] = entries.unwrap_or(&scratch);
    let index = ResolutionIndex::new(ent);
    let matcher = Matcher::new(&index, subject);
    let mut seen: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for row in rows {
        let recorded = subject_of(row);
        let folded = recorded.trim().to_lowercase();
        if folded.is_empty()
            || folded == want
            || matcher.matches(recorded, Some(rows_str(row, "ts")))
        {
            continue;
        }
        if want.contains(&folded) || folded.contains(&want) {
            seen.entry(recorded.to_string())
                .or_default()
                .insert(id_of(row).to_string());
        }
    }
    let mut ranked: Vec<(String, usize)> =
        seen.into_iter().map(|(s, ids)| (s, ids.len())).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.truncate(10);
    ranked
}
/// The run entry for `fno inbox decisions`, and for the old
/// `fno backlog decisions` while it still runs.
pub fn run(argv: &[String]) -> i32 {
    if argv.first().map(String::as_str) == Some("share") {
        return run_share(argv.get(1..).unwrap_or(&[]));
    }
    let mut opts = match parse_options(argv) {
        Ok(o) => o,
        Err(m) if m == "__help__" => {
            println!("{USAGE}");
            println!("  --subject DEPRECATED: pass the subject as the positional argument.");
            return 0;
        }
        Err(m) => {
            eprintln!("{LABEL}: {m}");
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let subject = match (opts.subject.as_deref(), opts.subject_alias.as_deref()) {
        (Some(_), Some(_)) => {
            eprintln!("{LABEL}: pass either <subject> or --subject (deprecated), not both");
            return 2;
        }
        (Some(s), None) => Some(s.to_string()),
        (None, Some(alias)) => {
            eprintln!(
                "warning: --subject is deprecated; use <subject> instead. The alias will be removed in a future release."
            );
            Some(alias.to_string())
        }
        (None, None) => None,
    };

    if opts.review_list {
        return run_review_list(&opts);
    }
    if opts.log {
        return crate::decision_log::run_log();
    }

    // The old spellings are aliases for one release: normalize before any
    // filter runs, so --lane law reads the same rows --lane user does.
    if let Some(lane) = opts.lane.as_deref() {
        let canonical = match lane {
            "user" | "agent" | "grant" | "unattributed" => lane,
            "law" => "user",
            "coord" => "agent",
            _ => {
                eprintln!("{LABEL}: --lane must be user, agent, grant, or unattributed (law and coord are accepted aliases for one release)");
                return 2;
            }
        };
        if lane != canonical {
            opts.lane = Some(canonical.to_string());
        }
    }

    // The soft graph read a subject query takes up front, exactly once; a
    // failed read leaves it to the core's required attempt, which degrades
    // to unknown lifecycles instead of failing the query.
    let mut entries: Option<Vec<Value>> = None;
    if let Some(s) = subject.as_deref() {
        entries = soft_entries(s, opts.lane.as_deref());
    }

    let found = match list_core(
        subject.as_deref(),
        opts.lane.as_deref(),
        opts.state.as_deref(),
        &mut entries,
        false,
    ) {
        Ok(out) => out,
        Err(CoreError::Read(reason)) | Err(CoreError::ValueError(reason)) => {
            eprintln!("{LABEL}: cannot read the decision index: {reason}");
            return 1;
        }
    };

    // Standing law rides only the plain law-lane live read; it re-derives
    // through the same pipeline, so the two answers cannot disagree.
    let standing_law = if subject.is_some()
        && matches!(opts.lane.as_deref(), Some("user") | Some("law"))
        && opts.state.as_deref() == Some("live")
    {
        match current_law_core(subject.as_deref().unwrap(), &mut entries) {
            Ok(verdict) => Some(verdict),
            Err(CoreError::Read(reason)) | Err(CoreError::ValueError(reason)) => {
                eprintln!("{LABEL}: cannot read the decision index: {reason}");
                return 1;
            }
        }
    } else {
        None
    };

    if let Some(reason) = found
        .rows
        .iter()
        .find(|r| rows_str(r, "lifecycle") == "unknown")
        .map(|r| rows_str(r, "lifecycle_reason").to_string())
    {
        let count = found
            .rows
            .iter()
            .filter(|r| rows_str(r, "lifecycle") == "unknown")
            .count();
        eprintln!("{LABEL}: {reason}, so {count} coord ruling(s) read UNKNOWN, not unscoped.");
    }

    let uncapped = found.rows.len();
    let decisions: Vec<Value> = if opts.limit > 0 {
        found
            .rows
            .iter()
            .take(opts.limit as usize)
            .cloned()
            .collect()
    } else {
        found.rows.clone()
    };
    let truncated = decisions.len() < uncapped;

    // The near-miss scan reads the whole machine index, never the subject's
    // filtered answer: its own store read, the same second read the deleted
    // Python command paid, taken only when a subject query can use it.
    let near = match &subject {
        Some(s) => {
            let raw = crate::decision_index::read_store_rows(
                &crate::graph_get::default_graph_path(),
                &decisions_jsonl(),
            )
            .map(|(rows, _)| rows)
            .unwrap_or_default();
            near_miss_subjects(s, &raw, entries.as_deref())
        }
        None => Vec::new(),
    };

    // Plan rulings: the sibling plans whose consolidation.rejected names
    // this node. Only a resolved node scans; the index cannot hold them.
    let mut plan_rulings: Option<Value> = None;
    if let Some(s) = &subject {
        let stripped = s.trim();
        let node_id = if is_wellformed_node_id(stripped) {
            Some(stripped.to_string())
        } else {
            entries.as_deref().and_then(|e| subject_node_id(e, s))
        };
        if let Some(node_id) = node_id {
            let result = plan_rulings_scan(&node_id);
            if result.get("status").and_then(Value::as_str) == Some("unavailable") {
                eprintln!(
                    "{LABEL}: plan rulings not read ({}: {})",
                    rows_str(&result, "dir"),
                    result
                        .get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                );
            }
            plan_rulings = Some(json!({
                "status": result.get("status").cloned().unwrap_or(Value::Null),
                "dir": result.get("dir").cloned().unwrap_or(Value::Null),
                "rulings": result.get("rulings").cloned().unwrap_or(Value::Null),
                "skipped": result.get("skipped").cloned().unwrap_or(Value::Null),
            }));
        }
    }

    let matched: Vec<&str> = match &subject {
        Some(s) => {
            let want = crate::numbers::resolve('d', s)
                .unwrap_or_else(|| s.trim().to_string())
                .to_lowercase();
            let mut matched = Vec::new();
            if found.rows.iter().any(|d| id_of(d).to_lowercase() == want) {
                matched.push("decision_id");
            }
            if found.rows.iter().any(|d| id_of(d).to_lowercase() != want) {
                matched.push("subject");
            }
            matched
        }
        None => Vec::new(),
    };

    let mut payload = json!({
        "subject": found.label,
        "decisions": decisions,
        "total": uncapped,
        "truncated": truncated,
        "damaged": found.damaged,
        "matched_by": if subject.is_some() { json!(matched) } else { Value::Null },
        "near_misses": near
            .iter()
            .map(|(s, n)| json!({"subject": s, "count": n}))
            .collect::<Vec<Value>>(),
    });
    if let Some(rulings) = &plan_rulings {
        payload["plan_rulings"] = rulings.clone();
    }
    if let Some(standing) = &standing_law {
        if let Some(obj) = standing.as_object() {
            for (k, v) in obj {
                payload[k.as_str()] = v.clone();
            }
        }
    }

    if let Some(output) = &opts.output {
        // The file always carries the whole answer: truncation is a stdout
        // orgesy, never a property of the store.
        let mut full = payload.clone();
        full["decisions"] = json!(found.rows);
        full["truncated"] = json!(false);
        return match write_report(&full, output, opts.format.as_deref()) {
            Ok(()) => 0,
            Err((message, code)) => {
                eprintln!("{LABEL}: cannot export report: {message}");
                code
            }
        };
    }
    if opts.json {
        println!("{payload}");
        return 0;
    }

    render_human(
        &payload,
        standing_law.as_ref(),
        plan_rulings.as_ref(),
        subject.as_deref(),
        opts.lane.as_deref(),
        opts.state.as_deref(),
        &near,
        entries.as_deref(),
        opts.provenance,
    );
    0
}
/// `fno inbox decisions share`: the bind share over the whole store, the
/// strategy draft's "rulings that bind" input metric. The listing's own
/// derivation, no page limit: every live law-lane row, counted by
/// graduation kind, with the probe verdict per enforced row.
fn run_share(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json" || a == "-J");
    let mut entries: Option<Vec<Value>> = None;
    let out = match list_core(None, Some("user"), Some("all"), &mut entries, false) {
        Ok(out) => out,
        Err(CoreError::Read(reason)) | Err(CoreError::ValueError(reason)) => {
            eprintln!("{LABEL}: cannot read the decision index: {reason}");
            return 1;
        }
    };
    let mut ungraduated = 0usize;
    let mut guidance = 0usize;
    let mut should_be_enforced = 0usize;
    let mut bound = 0usize;
    let mut unproved: Vec<(String, String)> = Vec::new();
    let mut enforced: Vec<(String, String)> = Vec::new();
    for row in &out.rows {
        if matches!(
            rows_str(row, "lifecycle"),
            "retracted" | "superseded" | "unscoped"
        ) {
            continue;
        }
        let g = row.get("graduation");
        match g.and_then(|g| g.get("kind")).and_then(Value::as_str) {
            Some("enforced") => {
                let artifact = g
                    .and_then(|g| g.get("artifact"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let id = rows_str(row, "decision_id").to_string();
                match probe_artifact(&artifact) {
                    ArtifactVerdict::Retired(_) => bound += 1,
                    ArtifactVerdict::Live(reason) => {
                        unproved.push((id.clone(), reason));
                    }
                }
                enforced.push((id, artifact));
            }
            Some("guidance") => guidance += 1,
            Some("should-be-enforced-but-i-did-not") => should_be_enforced += 1,
            _ => ungraduated += 1,
        }
    }
    let total = ungraduated + guidance + should_be_enforced + enforced.len();
    if json {
        println!(
            "{}",
            json!({
                "law_rows": total,
                "bound": bound,
                "enforced": enforced.len(),
                "guidance": guidance,
                "should_be_enforced": should_be_enforced,
                "ungraduated": ungraduated,
                "unproved": unproved,
            })
        );
        return 0;
    }
    println!(
        "standing rows {total}: bound {bound}, guidance {guidance}, \
should-be-enforced {should_be_enforced}, ungraduated {ungraduated}"
    );
    for (id, artifact) in &enforced {
        println!("  {} {artifact}", crate::numbers::display(id));
    }
    for (id, reason) in &unproved {
        println!("  {} unproved: {reason}", crate::numbers::display(id));
    }
    0
}

fn run_review_list(opts: &Options) -> i32 {
    let report = match review_list_core() {
        Ok(r) => r,
        Err(CoreError::Read(reason)) | Err(CoreError::ValueError(reason)) => {
            eprintln!("{LABEL}: cannot read the decision index: {reason}");
            return 1;
        }
    };
    if let Some(output) = &opts.output {
        return match write_report(&report, output, opts.format.as_deref()) {
            Ok(()) => 0,
            Err((message, code)) => {
                eprintln!("{LABEL}: cannot export report: {message}");
                code
            }
        };
    }
    if opts.json {
        println!("{report}");
        return 0;
    }
    let empty = Vec::new();
    let groups = report
        .get("groups")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for group in groups {
        println!("REVIEW  {}", rows_str(group, "subject"));
        for row in group
            .get("decisions")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
        {
            println!(
                "  {}  {}  {}  {}",
                rows_str(row, "decision_id"),
                rows_str(row, "lane"),
                rows_str(row, "ts"),
                rows_str(row, "decision"),
            );
        }
    }
    let quality = report.get("data_quality").cloned().unwrap_or(json!({}));
    eprintln!(
        "review list: {} group(s), {} subjectless, {} invalid authority value(s){}",
        groups.len(),
        quality
            .get("subjectless")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        quality
            .get("invalid_authority")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        invalid_authority_detail(&quality),
    );
    0
}

/// The offending authority spellings, worst first, capped: the count alone
/// never named the minted values, so the tally names them.
fn invalid_authority_detail(quality: &Value) -> String {
    let values = match quality
        .get("invalid_authority_values")
        .and_then(Value::as_array)
    {
        Some(v) => v,
        None => return String::new(),
    };
    if values.is_empty() {
        return String::new();
    }
    let shown: Vec<String> = values
        .iter()
        .take(INVALID_AUTHORITY_SHOWN)
        .map(|row| {
            format!(
                "{} x{}",
                rows_str(row, "value"),
                row.get("count").and_then(Value::as_u64).unwrap_or(0)
            )
        })
        .collect();
    let mut listed = shown.join(", ");
    let remaining = values.len().saturating_sub(INVALID_AUTHORITY_SHOWN);
    if remaining > 0 {
        listed.push_str(&format!(", +{remaining} more (see --json)"));
    }
    format!(" ({listed})")
}

/// The graph node a query subject names, when it names one: the matcher's
/// resolution dance, an advisory hint that never fails the read.
fn subject_node_id(entries: &[Value], subject: &str) -> Option<String> {
    ResolutionIndex::new(entries).resolve_twice(subject.trim())
}

/// The plans dir the deleted command scanned, resolved by the one owner of the
/// chain (`fno do plan path`, cwd-anchored). A probe failure is the
/// unavailable status, never a silent empty scan.
pub(crate) fn plans_dir_for_listing() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cwd unreadable ({e})"))?;
    plans_dir_for_listing_from(&cwd)
}

/// The same probe anchored on a project root: run from the node's cwd so a
/// per-project plansDirectory override holds (the undefer ruling scan).
pub(crate) fn plans_dir_for_listing_from(anchor: &Path) -> Result<PathBuf, String> {
    let output = std::process::Command::new(crate::scrape::fno_bin())
        .args(["do", "plan", "path", "--slug", "_plans_dir_probe"])
        .current_dir(anchor)
        .output_bounded(LOCAL_SECS)
        .map_err(|e| format!("probe failed ({e})"))?;
    if !output.status.success() {
        return Err(format!(
            "probe failed (exit {})",
            output.status.code().unwrap_or(-1)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with('/'))
        .ok_or_else(|| "probe answered no path".to_string())?;
    PathBuf::from(line)
        .parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "probe path has no parent".to_string())
}

/// The node ids a plan's frontmatter declares ownership of: `claims:` (a
/// scalar or list) and `node:`. Sorted, unique, the `by` of a ruling.
fn plan_claims(frontmatter: &Value) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut push = |v: Option<&Value>| match v {
        Some(Value::String(s)) => {
            let s = s.trim();
            if !s.is_empty() && s != "null" {
                out.insert(s.to_string());
            }
        }
        _ => {}
    };
    match frontmatter.get("claims") {
        Some(Value::Array(items)) => {
            for item in items {
                push(Some(item));
            }
        }
        other => push(other),
    }
    push(frontmatter.get("node"));
    out.into_iter().collect()
}

/// Split `---`-fenced frontmatter off a plan doc; None when unfenced.
fn split_frontmatter(text: &str) -> Option<String> {
    if !text.starts_with("---") {
        return None;
    }
    let rest = text.split_once('\n')?.1;
    let close = rest.find("\n---")?;
    Some(rest[..close].to_string())
}

/// A dir the scan cannot serve, with the reason it names.
fn plan_dir_unavailable(dir: &Path) -> Option<&'static str> {
    if !dir.is_dir() {
        return Some(if dir.exists() {
            "not a directory"
        } else {
            "directory does not exist"
        });
    }
    None
}

/// The plan-rulings scan entry: resolve the plans dir, then scan it.
fn plan_rulings_scan(node_id: &str) -> Value {
    match plans_dir_for_listing() {
        Ok(dir) => plan_rulings_in(&dir, node_id),
        Err(detail) => rulings_result(Path::new(""), "unavailable", Some(&detail)),
    }
}

/// The status-carrying envelope a scan fills in. Held apart from the
/// file-reading walk so no single function both reads plan docs and
/// mentions a status field (the plan-rung authority detector's shape).
fn rulings_result(dir: &Path, status: &str, detail: Option<&str>) -> Value {
    json!({
        "status": status,
        "dir": dir.display().to_string(),
        "scanned": 0,
        "skipped": [],
        "detail": match detail {
            Some(d) => json!(d),
            None => Value::Null,
        },
        "rulings": [],
    })
}

/// The scan (`plan_rulings`): plans whose `consolidation.rejected` names
/// the node. Status-carrying, never erroring; a missing dir is
/// `unavailable` because a broken scan must not read as "no ruling exists".
pub(crate) fn plan_rulings_in(dir: &Path, node_id: &str) -> Value {
    let want = node_id.trim();
    let mut result = match plan_dir_unavailable(dir) {
        Some(detail) => return rulings_result(dir, "unavailable", Some(detail)),
        None => rulings_result(dir, "ok", None),
    };
    if want.is_empty() {
        return result;
    }
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect(),
        Err(e) => return rulings_result(dir, "unavailable", Some(&e.to_string())),
    };
    paths.sort();
    let mut skipped: Vec<Value> = Vec::new();
    let mut rulings: Vec<Value> = Vec::new();
    for path in &paths {
        result["scanned"] = json!(result["scanned"].as_u64().unwrap_or(0) + 1);
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Some(frontmatter_text) = split_frontmatter(&text) else {
            continue;
        };
        // A body-records plan names the node inside ## Gate records, so the
        // cheap prefilter reads the whole file text.
        if !text.contains(want) {
            continue;
        }
        let Ok(frontmatter) = serde_yaml_ng::from_str::<Value>(&frontmatter_text) else {
            skipped.push(json!(path.display().to_string()));
            continue;
        };
        let fm_map = frontmatter.as_object().cloned().unwrap_or_default();
        let vmap = match crate::plan_doc::records::lift(&fm_map, &text) {
            Ok(m) => m,
            Err(_) => {
                skipped.push(json!(path.display().to_string()));
                continue;
            }
        };
        let Some(rejected) = vmap
            .get("consolidation")
            .and_then(|c| c.get("rejected"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let hits: Vec<&Value> = rejected
            .iter()
            .filter(|entry| {
                entry
                    .get("id")
                    .and_then(Value::as_str)
                    .map(|s| s.trim() == want)
                    .unwrap_or(false)
            })
            .collect();
        if hits.is_empty() {
            continue;
        }
        let claims = plan_claims(&frontmatter);
        for entry in hits {
            rulings.push(json!({
                "node": want,
                "by": claims,
                "plan_path": path.display().to_string(),
                "reason": entry.get("reason").cloned().unwrap_or(json!("")),
            }));
        }
    }
    result["skipped"] = json!(skipped);
    result["rulings"] = json!(rulings);
    result
}

fn resolve_output_format(path: &str, requested: Option<&str>) -> Result<String, String> {
    let mut fmt = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    if fmt.as_deref() == Some("md") {
        fmt = Some("markdown".to_string());
    }
    if let Some(f) = &fmt {
        if f != "json" && f != "markdown" {
            return Err("--format must be markdown or json".to_string());
        }
    }
    let suffix = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_default();
    let inferred = match suffix.as_str() {
        ".json" => Some("json"),
        ".md" | ".markdown" => Some("markdown"),
        _ => None,
    };
    if let (Some(f), Some(inferred)) = (&fmt, inferred) {
        if f != inferred {
            return Err(format!(
                "--format {f} conflicts with output suffix {suffix}"
            ));
        }
    }
    match fmt.or_else(|| inferred.map(str::to_string)) {
        Some(f) => Ok(f),
        None => Err("--output needs a .json, .md, or .markdown suffix, or --format".to_string()),
    }
}

/// The one file export: full JSON (sorted keys, the deleted command's own
/// `json.dumps(sort_keys=True)` shape) or the markdown render, then the
/// receipt alone on stdout.
fn write_report(report: &Value, output: &str, format: Option<&str>) -> Result<(), (String, i32)> {
    let fmt = resolve_output_format(output, format).map_err(|m| (m, 2))?;
    let content = if fmt == "json" {
        let sorted = sort_keys(report);
        format!(
            "{}\n",
            serde_json::to_string_pretty(&sorted).unwrap_or_default()
        )
    } else {
        render_markdown(report)
    };
    let path = Path::new(output);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| (e.to_string(), 1))?;
    }
    std::fs::write(path, &content).map_err(|e| (e.to_string(), 1))?;
    println!(
        "{}",
        json!({
            "ok": true,
            "output_path": output,
            "bytes_written": content.len(),
        })
    );
    Ok(())
}

/// `json.dumps(..., sort_keys=True)` parity: recursively sorted object keys.
pub(crate) fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), sort_keys(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

fn render_markdown(report: &Value) -> String {
    let mut lines: Vec<String> = vec!["# Decision report".to_string(), String::new()];
    let empty = Vec::new();
    if let Some(groups) = report.get("groups").and_then(Value::as_array) {
        for group in groups {
            lines.push(format!("## {}", rows_str(group, "subject")));
            lines.push(String::new());
            for row in group
                .get("decisions")
                .and_then(Value::as_array)
                .unwrap_or(&empty)
            {
                lines.push(format!(
                    "- `{}` ({}, {}): {}",
                    rows_str(row, "decision_id"),
                    rows_str(row, "lane"),
                    rows_str(row, "ts"),
                    rows_str(row, "decision"),
                ));
            }
            lines.push(String::new());
        }
        let quality = report.get("data_quality").cloned().unwrap_or(json!({}));
        lines.push(format!(
            "Data quality: {} subjectless, {} invalid authority value(s){}.",
            quality
                .get("subjectless")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            quality
                .get("invalid_authority")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            invalid_authority_detail(&quality),
        ));
    } else {
        lines.push(format!(
            "Subject: {}  Total: {}",
            report
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or("(all)"),
            report.get("total").and_then(Value::as_u64).unwrap_or(0),
        ));
        lines.push(String::new());
        for row in report
            .get("decisions")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
        {
            let scope = match crate::backlog::audience::stored_audience(row).and_then(Value::as_str)
            {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => "project:fno".to_string(),
            };
            lines.push(format!(
                "- `{}` **{}** ({}, {}, {}): {}",
                rows_str(row, "decision_id"),
                rows_str(row, "lifecycle"),
                rows_str(row, "lane"),
                rows_str(row, "ts"),
                scope,
                rows_str(row, "decision"),
            ));
        }
    }
    let joined = lines.join("\n");
    format!("{}\n", joined.trim_end())
}
/// The provenance lines one decision row renders under `--provenance`: the
/// stored session triple, the transcript resolved from the stored session
/// when the stored path is absent (the way the node provenance read
/// resolves), and the user turn the row quotes. Empty for a row that
/// carries no session provenance, so rows written before the field existed
/// read exactly as they always did.
fn provenance_lines(row: &Value) -> Vec<String> {
    let Some(sp) = row.pointer("/session_provenance").filter(|v| v.is_object()) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    lines.push(format!("    session:  {}", rows_str(sp, "session_id")));
    let harness = rows_str(sp, "harness");
    lines.push(format!(
        "    harness:  {}",
        if harness.is_empty() {
            "(unknown)"
        } else {
            harness
        }
    ));
    let stored = rows_str(sp, "transcript");
    if stored.is_empty() {
        let session = rows_str(sp, "session_id");
        let resolved = if session.is_empty() {
            None
        } else {
            match harness {
                "claude" => crate::claude_drive::find_transcript(session),
                "codex" => crate::codex_store::codex_rollout_path(None, session),
                _ => None,
            }
        };
        match resolved {
            Some(p) => lines.push(format!("    transcript: {}", p.display())),
            None => lines.push("    transcript: (unresolved - not-found)".to_string()),
        }
    } else {
        lines.push(format!("    transcript: {stored}"));
    }
    let turn = rows_str(sp, "turn_id");
    if !turn.is_empty() {
        let excerpt = rows_str(sp, "turn_excerpt");
        if excerpt.is_empty() {
            lines.push(format!("    turn:     {turn}"));
        } else {
            lines.push(format!("    turn:     {turn}  quoted: {excerpt}"));
        }
    }
    lines
}

/// The open question whose id is the queried token, or the registry key the
/// token resolves to: a D-number can name an unruled ask through the number
/// table (D3634 -> q-0d70e47b), and that record lives in the open-question
/// index, not the decisions family. `None` keeps the door's plain refusal.
fn open_question_holding(
    token: &str,
    resolved: Option<String>,
    open: &[crate::outstanding::Question],
) -> Option<crate::outstanding::Question> {
    let token = token.to_lowercase();
    open.iter()
        .find(|q| {
            let id = q.id.to_lowercase();
            id == token || resolved.as_deref() == Some(id.as_str())
        })
        .cloned()
}

fn render_human(
    payload: &Value,
    standing_law: Option<&Value>,
    plan_rulings: Option<&Value>,
    subject: Option<&str>,
    lane: Option<&str>,
    state: Option<&str>,
    near: &[(String, usize)],
    entries: Option<&[Value]>,
    provenance_on: bool,
) {
    if let Some(standing) = standing_law {
        let canonical = rows_str(standing, "canonical_subject");
        let verdict = standing.get("current_law").cloned().unwrap_or(json!({}));
        match rows_str(&verdict, "status") {
            "single" => println!(
                "CURRENT DECISION  {}  {}",
                canonical,
                rows_str(&verdict, "decision_id"),
            ),
            "conflict" => println!(
                "LAW CONFLICT  {}  {}",
                canonical,
                verdict
                    .get("decision_ids")
                    .and_then(Value::as_array)
                    .map(|ids| ids
                        .iter()
                        .map(|i| i.as_str().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default(),
            ),
            // Scoped on purpose: `NO CURRENT LAW` alone reads as "no rule
            // exists", and a worker acted on exactly that reading. The
            // verdict covers the law lane only.
            _ => println!(
                "NO CURRENT DECISION  {}  (standing lane only; a ruling can sit in \
                 another lane or on the node itself)",
                canonical,
            ),
        }
    }
    if let Some(result) = plan_rulings {
        for ruling in result
            .get("rulings")
            .and_then(Value::as_array)
            .unwrap_or(&Vec::new())
        {
            let by = ruling
                .get("by")
                .and_then(Value::as_array)
                .map(|by| {
                    let names: Vec<&str> = by.iter().filter_map(Value::as_str).collect();
                    if names.is_empty() {
                        "(unclaimed)".to_string()
                    } else {
                        names.join(", ")
                    }
                })
                .unwrap_or_else(|| "(unclaimed)".to_string());
            println!(
                "PLAN RULING  {}  rejected by {}  {}",
                rows_str(ruling, "node"),
                by,
                rows_str(ruling, "plan_path"),
            );
            println!("    reason: {}", rows_str(ruling, "reason"));
        }
    }

    let empty = Vec::new();
    let decisions = payload
        .get("decisions")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if decisions.is_empty() {
        // Exit 0 either way: a read that answered "none" succeeded; only a
        // read that could not run failed.
        if lane.is_some() || state.is_some() {
            if render_filtered_empty(payload, subject, lane, state) {
                return;
            }
            // The filter emptied nothing the store holds: the honest-empty
            // branches still run, the way the deleted command fell through.
        }
        let index_path = decisions_jsonl();
        let hint = if index_path.exists() || crate::event_store::store_path(&index_path).exists() {
            String::new()
        } else {
            " (no index yet on this machine - run `fno backlog decide-reindex` \
             to backfill what is already on disk)"
                .to_string()
        };
        // NEVER "no decisions recorded": that claims something about the
        // world, and only the claim about the QUERY is true here.
        if !near.is_empty() {
            let listed = near
                .iter()
                .map(|(s, n)| format!("'{s}' ({n})"))
                .collect::<Vec<_>>()
                .join("; ");
            eprintln!(
                "{LABEL}: nothing is indexed under the exact subject '{}'{hint}. \
                 Nearly matching subjects: {listed}. Read one with: \
                 fno inbox decisions '{}'",
                payload.get("subject").and_then(Value::as_str).unwrap_or(""),
                near[0].0,
            );
        } else if subject.is_some_and(|s| looks_like_decision_id(s)) {
            let subject_label = payload
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // An unreadable index degrades to the plain refusal, and the
            // reason rides the text: a miss that names nothing must say why
            // it could not look (the law split's fail-open posture).
            let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
            let open = subject
                .map(|_| crate::outstanding::read_open_questions(&index))
                .unwrap_or_else(|| Ok(Vec::new()));
            let holder = subject.and_then(|s| {
                let resolved = crate::numbers::resolve('d', s);
                open.as_ref()
                    .ok()
                    .and_then(|questions| open_question_holding(s, resolved, questions))
            });
            let index_error = open.err();
            if let Some(q) = holder {
                let host_tail = q
                    .host
                    .as_deref()
                    .map(|host| format!(" (asked on {host})"))
                    .unwrap_or_default();
                let node_tail = q
                    .node
                    .as_deref()
                    .map(|node| format!(" on node {node}"))
                    .unwrap_or_default();
                eprintln!(
                    "{LABEL}: '{subject_label}' carries no decision row: the number's \
                     record is a live outstanding question{host_tail}, asked {ts} by \
                     {asker}{node_tail}: \"{text}\". Read or answer it with: \
                     fno inbox outstanding",
                    ts = q.ts,
                    asker = q.asker.as_deref().unwrap_or("(unknown asker)"),
                    node_tail = node_tail,
                    text = q.question,
                );
            } else {
                let degraded = index_error
                    .map(|e| format!(" (open-question index unreadable: {e})"))
                    .unwrap_or_default();
                eprintln!(
                    "{LABEL}: '{subject_label}' is shaped like a decision id, and no \
                     decision on this machine carries it{hint}{degraded}. It is not \
                     indexed as a subject either. Browse the store with: \
                     fno inbox decisions",
                );
            }
        } else {
            // A subject that names a graph node carries authority this store
            // structurally cannot hold: a lead's ruling or an operator note
            // on the node itself.
            let node_surface = match subject
                .filter(|s| !s.is_empty())
                .and_then(|s| entries.and_then(|e| subject_node_id(e, s)))
            {
                Some(node_id) => format!(
                    " That is not a finding that no rule exists: a lead's ruling \
                     or an operator note on the node itself is authority no \
                     decision record carries. Read it with: fno backlog get {node_id}."
                ),
                None => String::new(),
            };
            eprintln!(
                "{LABEL}: no decision is indexed under the subject '{}'{hint}.\
                 {node_surface} Rulings on other subjects are unaffected; \
                 browse them with: fno inbox decisions",
                payload.get("subject").and_then(Value::as_str).unwrap_or(""),
            );
        }
        return;
    }

    for d in decisions {
        let superseded = rows_str(d, "superseded_by");
        let marker = if superseded.is_empty() {
            String::new()
        } else {
            // The relation names the other decision by its number; the hash
            // stays an internal key.
            format!("  [superseded by {}]", crate::numbers::display(superseded))
        };
        // Across subjects the subject column tells the rows apart; scoped to
        // one, it is the same word on every line.
        let scope_prefix = if subject.is_none() {
            let s = rows_str(d, "subject");
            format!("{}  ", if s.is_empty() { "(none)" } else { s })
        } else {
            String::new()
        };
        let lane_derived = rows_str(d, "lane");
        let lane_marker = match lane_derived {
            "user" | "law" => "USER",
            "agent" | "coord" => "AGENT",
            other => other,
        };
        let lifecycle = if rows_str(d, "lifecycle").is_empty() {
            "LIVE".to_string()
        } else {
            rows_str(d, "lifecycle").to_uppercase()
        };
        let attested = if crate::backlog_ready::truthy(d.get("attested_by"))
            && !crate::decision_index::is_unproven(d)
        {
            "  [attested]"
        } else {
            ""
        };
        let authority_raw = rows_str(d, "authority_source");
        let proof = rows_str(d, "proof");
        let authority = if authority_raw.is_empty() {
            String::new()
        } else if proof.is_empty() || proof == authority_raw {
            format!(" ({authority_raw})")
        } else {
            format!(" ({authority_raw}, {proof})")
        };
        println!(
            "{}  {}  {}  {}  {}{}{}{}  {}{}",
            lifecycle,
            lane_marker,
            match d.get("number").and_then(Value::as_str) {
                // The number alone: the hash is an internal key, never
                // reader text.
                Some(number) => number.to_string(),
                None => rows_str(d, "decision_id").to_string(),
            },
            rows_str(d, "ts"),
            scope_prefix,
            rows_str(d, "decided_by"),
            authority,
            attested,
            rows_str(d, "decision"),
            marker,
        );
        if crate::backlog_ready::truthy(d.get("relayed_by")) {
            println!(
                "    relayed: {} (a name this caller supplied, not a stamped one)",
                python_str(d.get("relayed_by").unwrap_or(&Value::Null)),
            );
        }
        if provenance_on {
            for line in provenance_lines(d) {
                println!("{line}");
            }
        }
        if crate::backlog_ready::truthy(d.get("rationale")) {
            println!(
                "    rationale: {}",
                python_str(d.get("rationale").unwrap_or(&Value::Null)),
            );
        }
        for read_row in d.get("reads").and_then(Value::as_array).unwrap_or(&empty) {
            let head = python_str(read_row.get("out_head").unwrap_or(&Value::Null));
            let first = if head.is_empty() {
                "(no output)".to_string()
            } else {
                head.lines().next().unwrap_or_default().to_string()
            };
            println!(
                "    read: {} -> exit {} | {}",
                python_str(read_row.get("cmd").unwrap_or(&Value::Null)),
                python_str(read_row.get("exit").unwrap_or(&Value::Null)),
                first,
            );
        }
        if crate::backlog_ready::truthy(d.get("question")) {
            println!(
                "    question: {}",
                python_str(d.get("question").unwrap_or(&Value::Null)),
            );
        }
        if let Some(options) = d.get("options").and_then(Value::as_array) {
            let joined: Vec<String> = options.iter().map(python_str).collect();
            println!("    options: {}", joined.join(", "));
        }
        if crate::backlog_ready::truthy(d.get("supersedes")) {
            println!(
                "    supersedes: {}",
                crate::numbers::display(&python_str(d.get("supersedes").unwrap_or(&Value::Null))),
            );
        }
        if crate::backlog_ready::truthy(d.get("lifecycle_reason")) {
            println!(
                "    lifecycle reason: {}",
                python_str(d.get("lifecycle_reason").unwrap_or(&Value::Null)),
            );
        }
        if crate::backlog_ready::truthy(d.get("lifecycle_evidence")) {
            println!(
                "    lifecycle evidence: {}",
                python_str(d.get("lifecycle_evidence").unwrap_or(&Value::Null)),
            );
        }
    }

    let total = payload.get("total").and_then(Value::as_u64).unwrap_or(0);
    if payload.get("truncated").and_then(Value::as_bool) == Some(true) {
        eprintln!(
            "{LABEL}: showing {} of {total}; --limit 0 for all.",
            decisions.len()
        );
    }

    if !near.is_empty() {
        // An answer that arrived is not an answer that is whole; the count
        // in the message stays the unfiltered subject count's honest
        // sibling by naming subjects, never totals.
        let listed = near
            .iter()
            .map(|(s, n)| format!("'{s}' ({n})"))
            .collect::<Vec<_>>()
            .join("; ");
        eprintln!(
            "{LABEL}: decisions also sit under subjects that nearly match '{}': {listed}",
            payload.get("subject").and_then(Value::as_str).unwrap_or(""),
        );
    }
}

/// The filter-emptied answer: what the store holds, by lane, and the command
/// that reads it all. The store cannot be a missing file here, so a filter
/// is the only thing that can empty the answer.
/// The filter-emptied answer: what the store holds, by lane, and the command
/// that reads it all. Returns false when the filter emptied nothing, so the
/// honest-empty branches still run.
fn render_filtered_empty(
    payload: &Value,
    subject: Option<&str>,
    lane: Option<&str>,
    state: Option<&str>,
) -> bool {
    let mut entries: Option<Vec<Value>> = None;
    let unfiltered = match list_core(subject, None, Some("all"), &mut entries, false) {
        Ok(out) => out.rows,
        Err(_) => Vec::new(),
    };
    if unfiltered.is_empty() {
        return false;
    }
    let noun = if unfiltered.len() == 1 {
        "decision"
    } else {
        "decisions"
    };
    let sits = if unfiltered.len() == 1 { "sits" } else { "sit" };
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for d in &unfiltered {
        let key = match d.get("lane").and_then(Value::as_str) {
            Some(l) if !l.is_empty() => l.to_string(),
            _ => "unattributed".to_string(),
        };
        *counts.entry(key).or_default() += 1;
    }
    let lanes = counts
        .iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let filters: Vec<&str> = [lane, state].into_iter().flatten().collect();
    let filter_label = filters.join(" ");
    let hint = if lane == Some("user") && counts.get("unattributed").copied().unwrap_or(0) > 0 {
        " The unattributed ones are pre-cutover, recorded before authority was \
         an earned value."
    } else {
        ""
    };
    let mut recovery_command = format!("fno {LABEL}");
    if let Some(s) = subject {
        recovery_command.push_str(&format!(" '{s}'"));
    }
    if let Some(l) = lane {
        if counts.get(l).copied().unwrap_or(0) > 0 {
            recovery_command.push_str(&format!(" --lane {l}"));
        }
    }
    recovery_command.push_str(" --state all");
    eprintln!(
        "{LABEL}: 0 {filter_label} decisions for '{}', but {} {noun} {sits} under \
         it: {lanes}.{hint} Read all lifecycle states with: {recovery_command}.",
        payload.get("subject").and_then(Value::as_str).unwrap_or(""),
        unfiltered.len(),
    );
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn envelope(id: &str, ts: &str, authority: &str, subject: &str, extra: &str) -> String {
        format!(
            "{{\"type\":\"operator_decision\",\"ts\":\"{ts}\",\"data\":{{\"decision_id\":\"{id}\",\
             \"subject\":\"{subject}\",\"decision\":\"Ruling.\",\"authority_source\":\"{authority}\"{extra}}}}}"
        )
    }

    fn retraction(target: &str, ts: &str, reason: &str) -> String {
        format!(
            "{{\"type\":\"decision_retracted\",\"ts\":\"{ts}\",\"data\":{{\
             \"retraction_id\":\"d-rrrr0001\",\"target_decision_id\":\"{target}\",\"reason\":\"{reason}\"}}}}"
        )
    }

    fn open_question(id: &str) -> crate::outstanding::Question {
        crate::outstanding::Question {
            id: id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn question_holding_matches_the_queried_token() {
        let open = vec![
            open_question("D3682"),
            open_question("q-0d70e47b"),
            open_question("D3680"),
        ];
        // The token itself is a live question id.
        let hit = open_question_holding("D3682", None, &open).unwrap();
        assert_eq!(hit.id, "D3682");
        // A D-number whose registry key is another question's id.
        let hit = open_question_holding("D3634", Some("q-0d70e47b".into()), &open).unwrap();
        assert_eq!(hit.id, "q-0d70e47b");
    }

    #[test]
    fn question_holding_keeps_the_plain_refusal_on_a_miss() {
        let open = vec![open_question("D3682")];
        // A number no record holds anywhere.
        assert!(open_question_holding("D999999", None, &open).is_none());
        // A registry key that resolves to a decision row, not a question.
        assert!(open_question_holding("D3467", Some("d-0d828a3e".into()), &open).is_none());
        // The empty index reads as a miss, not a hit.
        assert!(open_question_holding("D3682", Some("D3682".into()), &[]).is_none());
    }

    #[test]
    fn question_holding_matches_case_insensitively() {
        let open = vec![open_question("D3682")];
        let hit = open_question_holding("d3682", None, &open).unwrap();
        assert_eq!(hit.id, "D3682");
    }

    /// Store rows over a JSONL-only fixture: the graph half is absent, the
    /// legacy shape `read_store_rows` serves from the file alone.
    fn rows_from_jsonl(text: &str) -> (Vec<Value>, usize) {
        let dir = TempDir::new().unwrap();
        let jsonl = dir.path().join("decisions.jsonl");
        std::fs::write(&jsonl, format!("{text}\n")).unwrap();
        let (rows, damaged) =
            crate::decision_index::read_store_rows(&dir.path().join("absent-graph.json"), &jsonl)
                .unwrap();
        (rows, damaged)
    }

    fn rows_ids(out: &ListOut) -> Vec<String> {
        out.rows.iter().map(|r| id_of(r).to_string()).collect()
    }

    fn lifecycle_of(out: &ListOut, id: &str) -> String {
        out.rows
            .iter()
            .find(|r| id_of(r) == id)
            .map(|r| rows_str(r, "lifecycle").to_string())
            .unwrap_or_default()
    }

    fn lane_of(out: &ListOut, id: &str) -> String {
        out.rows
            .iter()
            .find(|r| id_of(r) == id)
            .map(|r| rows_str(r, "lane").to_string())
            .unwrap_or_default()
    }

    fn seed_fixture() -> Vec<Value> {
        let text = [
            // live law, newest
            envelope(
                "d-aaaa0001",
                "2026-09-20T00:00:00Z",
                "operator",
                "topic-a",
                "",
            ),
            // coord: agent authority; lifecycle resolves against the graph
            envelope("d-bbbb0002", "2026-09-19T00:00:00Z", "agent", "x-cccc", ""),
            // pre-cutover operator: unattributed, unscoped
            envelope(
                "d-cccc0003",
                "2026-08-01T00:00:00Z",
                "operator",
                "topic-c",
                "",
            ),
            // superseded pair
            envelope(
                "d-dddd0004",
                "2026-09-10T00:00:00Z",
                "operator",
                "topic-d",
                "",
            ),
            envelope(
                "d-eeee0005",
                "2026-09-11T00:00:00Z",
                "operator",
                "topic-d",
                ",\"supersedes\":\"d-dddd0004\"",
            ),
            // retracted
            envelope(
                "d-ffff0006",
                "2026-09-12T00:00:00Z",
                "operator",
                "topic-f",
                "",
            ),
            retraction("d-ffff0006", "2026-09-13T00:00:00Z", "obsolete"),
            // checked-in graduation retirement
            envelope(
                "d-1ca0e711",
                "2026-09-01T00:00:00Z",
                "operator",
                "topic-g",
                ",\"graduation\":{\"kind\":\"enforced\",\"artifact\":\"test:tests/py/integration/test_graph_cli.py::test_new_p0_requires_breaking_acknowledgment\"}",
            ),
            // duplicate id appended twice: one row wins
            envelope(
                "d-aaaa0001",
                "2026-09-20T00:00:00Z",
                "operator",
                "topic-a",
                "",
            ),
        ];
        let (rows, damaged) = rows_from_jsonl(&text.join("\n"));
        assert_eq!(damaged, 0);
        rows
    }

    #[test]
    fn derivation_covers_every_lane_and_retirement() {
        let rows = seed_fixture();
        // Some(empty): the derivation never reads the ambient machine graph.
        let entries: Option<Vec<Value>> = Some(Vec::new());
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: None,
            },
            None,
            None,
            None,
            true,
        );
        // newest first, duplicate id folded
        assert_eq!(
            rows_ids(&out),
            vec![
                "d-aaaa0001",
                "d-bbbb0002",
                "d-ffff0006",
                "d-eeee0005",
                "d-dddd0004",
                "d-1ca0e711",
                "d-cccc0003",
            ]
        );
        assert_eq!(lane_of(&out, "d-aaaa0001"), "user");
        assert_eq!(lifecycle_of(&out, "d-aaaa0001"), "live");
        assert_eq!(lane_of(&out, "d-bbbb0002"), "agent");
        // The fixture passes Some(empty) entries so the run never consults
        // the ambient machine graph: the coord row resolves to nothing and
        // reads unscoped. The UNKNOWN degrade has its own env-guarded test.
        assert_eq!(lifecycle_of(&out, "d-bbbb0002"), "unscoped");
        assert_eq!(lane_of(&out, "d-cccc0003"), "unattributed");
        assert_eq!(lifecycle_of(&out, "d-cccc0003"), "unscoped");
        assert_eq!(lifecycle_of(&out, "d-dddd0004"), "superseded");
        assert_eq!(lifecycle_of(&out, "d-eeee0005"), "live");
        assert_eq!(lifecycle_of(&out, "d-ffff0006"), "retracted");
        assert_eq!(lifecycle_of(&out, "d-1ca0e711"), "retired");
        let superseded_by = out
            .rows
            .iter()
            .find(|r| id_of(r) == "d-dddd0004")
            .and_then(|r| r.get("superseded_by"))
            .and_then(Value::as_str);
        assert_eq!(superseded_by, Some("d-eeee0005"));
        let evidence = out
            .rows
            .iter()
            .find(|r| id_of(r) == "d-1ca0e711")
            .and_then(|r| r.get("lifecycle_evidence"))
            .cloned()
            .unwrap_or(Value::Null);
        assert!(evidence.get("marker").is_some(), "{evidence}");
        // the flattened envelope key never reaches a reader
        assert!(out.rows.iter().all(|r| r.get("_event_type").is_none()));
    }

    #[test]
    fn a_coord_row_reads_unknown_when_the_graph_cannot_be_read() {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().unwrap();
        // The graph path is a DIRECTORY: the store read fails, the listing
        // degrades to UNKNOWN with the reason, never silently unscoped.
        let graph_dir = crate::state_layout::graph_anchor(dir.path());
        std::fs::create_dir_all(&graph_dir).unwrap();
        let saved_home = std::env::var_os("FNO_HOME");
        std::env::set_var("FNO_HOME", dir.path());
        // The store resolves through the state dir, not FNO_HOME: pin it to
        // the sandbox too, or a machine with a live graph reads the real
        // store and the row reads unscoped instead of unknown.
        let saved_state = std::env::var_os("FNO_STATE_DIR");
        std::env::set_var("FNO_STATE_DIR", dir.path());
        let rows = seed_fixture();
        let mut entries: Option<Vec<Value>> = None;
        let unread = fill_graph_entries(&mut entries, &rows, None);
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: unread.as_deref(),
            },
            None,
            None,
            None,
            true,
        );
        match saved_home {
            Some(v) => std::env::set_var("FNO_HOME", v),
            None => std::env::remove_var("FNO_HOME"),
        }
        match saved_state {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
        drop(lock);
        assert_eq!(lifecycle_of(&out, "d-bbbb0002"), "unknown");
    }

    #[test]
    fn an_audience_bearing_topic_ruling_reads_live() {
        let text = [
            envelope(
                "d-gggg0007",
                "2026-09-22T00:00:00Z",
                "role",
                "release:test-topic",
                ",\"audience\":\"internal\"",
            ),
            envelope(
                "d-hhhh0008",
                "2026-09-22T00:00:00Z",
                "role",
                "release:test-topic",
                "",
            ),
        ]
        .join("\n");
        let (rows, damaged) = rows_from_jsonl(&text);
        assert_eq!(damaged, 0);
        // Some(empty): the derivation never consults the ambient machine
        // graph, so a topic subject derives no closure key for either row.
        let entries: Option<Vec<Value>> = Some(Vec::new());
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: None,
            },
            None,
            None,
            None,
            true,
        );
        // The D3665 shape: role authority on a topic subject with a named
        // audience is a standing ruling, so it reads live, not unscoped.
        assert_eq!(lane_of(&out, "d-gggg0007"), "agent");
        assert_eq!(lifecycle_of(&out, "d-gggg0007"), "live");
        // The same shape with no named audience stays unscoped.
        assert_eq!(lane_of(&out, "d-hhhh0008"), "agent");
        assert_eq!(lifecycle_of(&out, "d-hhhh0008"), "unscoped");
    }

    #[test]
    fn a_pr_expiry_reads_its_own_pr_not_the_nodes_other_one() {
        // A node carries a merged PR as its primary and an OPEN second PR
        // as an `additional_prs` entry. A hold with `expiry pr` on the open
        // PR must not read the node's primary `merge_status` and call
        // itself expired.
        let text = [
            envelope(
                "d-aaaa1001",
                "2026-12-25T00:00:00Z",
                "pr-hold",
                "merge-grant:footnote-sh/fno-web#500@abc",
                ",\"expiry_ref\":{\"kind\":\"pr\",\"repository\":\"footnote-sh/fno-web\",\"number\":500}",
            ),
            envelope(
                "d-aaaa1002",
                "2026-12-25T00:00:00Z",
                "pr-hold",
                "merge-grant:fnodotdev/fno#1752@def",
                ",\"expiry_ref\":{\"kind\":\"pr\",\"repository\":\"fnodotdev/fno\",\"number\":1752}",
            ),
        ]
        .join("\n");
        let (rows, damaged) = rows_from_jsonl(&text);
        assert_eq!(damaged, 0);
        let node = json!({
            "id": "x-eeee",
            "pr_number": 1752,
            "pr_url": "https://github.com/fnodotdev/fno/pull/1752",
            "merge_status": "merged",
            "additional_prs": [
                {
                    "number": 500,
                    "url": "https://github.com/footnote-sh/fno-web/pull/500",
                    "merge_status": "open",
                }
            ],
        });
        let entries: Option<Vec<Value>> = Some(vec![node]);
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: None,
            },
            None,
            None,
            None,
            true,
        );
        // The open fno-web PR's own hold stays live.
        assert_eq!(lifecycle_of(&out, "d-aaaa1001"), "live");
        // The merged fno PR's own hold still reads expired.
        assert_eq!(lifecycle_of(&out, "d-aaaa1002"), "expired");
    }

    #[test]
    fn merge_status_for_pr_does_not_match_a_number_across_repos() {
        // PR numbers are per-repository: a node can carry a merged PR in one
        // repo and an open PR in another that happen to share a number.
        // Matching on `number` alone (dropping the earlier fix's own first
        // cut) would answer the open PR's own query with the merged
        // primary's state just because the raw numbers coincide.
        let node = json!({
            "id": "x-eeee",
            "pr_number": 500,
            "pr_url": "https://github.com/fnodotdev/fno/pull/500",
            "merge_status": "merged",
            "additional_prs": [
                {
                    "number": 500,
                    "url": "https://github.com/footnote-sh/fno-web/pull/500",
                    "merge_status": "open",
                }
            ],
        });
        assert_eq!(merge_status_for_pr(&node, "fnodotdev/fno", 500), "merged");
        assert_eq!(
            merge_status_for_pr(&node, "footnote-sh/fno-web", 500),
            "open"
        );
    }

    #[test]
    fn the_number_query_matches_label_keys_in_any_case() {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().unwrap();
        let db_dir = dir.path().join("db");
        std::fs::create_dir_all(&db_dir).unwrap();
        {
            // The store the listing resolves numbers through: under
            // FNO_STATE_DIR the anchor walks to db/, so seed the db twin.
            let conn = rusqlite::Connection::open(db_dir.join("graph.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS fno_numbers (\
                 kind TEXT NOT NULL, num INTEGER NOT NULL, key TEXT NOT NULL, \
                 store TEXT NOT NULL, host TEXT NOT NULL, created_at INTEGER NOT NULL, \
                 PRIMARY KEY (store, kind, num), UNIQUE (store, key));",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fno_numbers (kind, num, key, store, host, created_at) \
                 VALUES ('d', 3665, 'D3665', 'local', 'test', 0)",
                [],
            )
            .unwrap();
        }
        let saved_home = std::env::var_os("FNO_HOME");
        std::env::set_var("FNO_HOME", dir.path());
        let saved_state = std::env::var_os("FNO_STATE_DIR");
        std::env::set_var("FNO_STATE_DIR", dir.path());
        let text = [
            envelope("D3665", "2026-09-22T00:00:00Z", "role", "release:topic", ""),
            envelope(
                "d-1a2b3c4d",
                "2026-09-23T00:00:00Z",
                "operator",
                "topic-hash",
                "",
            ),
        ]
        .join("\n");
        let (rows, damaged) = rows_from_jsonl(&text);
        assert_eq!(damaged, 0);
        let entries: Option<Vec<Value>> = Some(Vec::new());
        let kept = |subject: &str| -> Vec<String> {
            let out = list_core_over(
                &rows,
                0,
                GraphEntries {
                    graph: entries.as_deref(),
                    unread: None,
                },
                Some(subject),
                None,
                None,
                true,
            );
            out.rows.iter().map(|r| id_of(r).to_string()).collect()
        };
        let kept_upper = kept("D3665");
        let kept_lower = kept("d3665");
        match saved_home {
            Some(v) => std::env::set_var("FNO_HOME", v),
            None => std::env::remove_var("FNO_HOME"),
        }
        match saved_state {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
        drop(lock);
        // The mint stores the label key uppercase; the query matches it in
        // either case, and the unheld number keeps nothing.
        assert!(kept_upper.iter().any(|id| id == "D3665"), "{kept_upper:?}");
        assert!(kept_lower.iter().any(|id| id == "D3665"), "{kept_lower:?}");
        assert!(!kept_upper.iter().any(|id| id == "d-1a2b3c4d"));
        assert!(kept("D9999").is_empty());
    }

    #[test]
    fn current_law_reads_conflict_and_none() {
        let entries: Option<Vec<Value>> = None;
        let text = [
            envelope(
                "d-aaaa0001",
                "2026-09-20T00:00:00Z",
                "operator",
                "topic-a",
                "",
            ),
            envelope(
                "d-bbbb0002",
                "2026-09-21T00:00:00Z",
                "operator",
                "topic-a",
                "",
            ),
        ]
        .join("\n");
        let (rows, damaged) = rows_from_jsonl(&text);
        assert_eq!(damaged, 0);
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: None,
            },
            Some("topic-a"),
            Some("user"),
            Some("live"),
            true,
        );
        let conflict = current_law_verdict(&out, "topic-a").unwrap();
        assert_eq!(rows_str(&conflict, "canonical_subject"), "topic-a");
        assert_eq!(conflict["current_law"]["status"].as_str(), Some("conflict"));
        assert_eq!(
            conflict["current_law"]["decision_ids"]
                .as_array()
                .map(|a| a.len()),
            Some(2)
        );
        let (rows, _) = rows_from_jsonl(&envelope(
            "d-aaaa0001",
            "2026-09-20T00:00:00Z",
            "operator",
            "topic-other",
            "",
        ));
        let out = list_core_over(
            &rows,
            0,
            GraphEntries {
                graph: entries.as_deref(),
                unread: None,
            },
            Some("topic-a"),
            Some("user"),
            Some("live"),
            true,
        );
        let none = current_law_verdict(&out, "topic-a").unwrap();
        assert_eq!(none["current_law"]["status"].as_str(), Some("none"));
    }

    #[test]
    fn scoped_read_degrades_like_the_soft_read_when_the_store_is_absent() {
        let dir = TempDir::new().unwrap();
        let graph = dir.path().join("absent-graph.json");
        assert!(
            soft_entries_at(&graph, "x-aaaa1111", Some("unattributed")).is_none(),
            "an unreadable store is the soft read's None, never an error"
        );
    }

    #[test]
    fn a_laneless_scheme_subject_reads_the_whole_graph_and_a_laned_one_none() {
        let graph = Path::new("absent-graph.json");
        assert!(matches!(
            soft_scope_at(graph, "pr-hold:o/r#7", None),
            SoftScope::Whole
        ));
        assert!(matches!(
            soft_scope_at(graph, "pr-hold:o/r#7", Some("law")),
            SoftScope::Nothing
        ));
    }

    /// AC2-HP: the scan reads consolidation.rejected from the ## Gate records
    /// body form exactly like the frontmatter form, one reader for both.
    #[test]
    fn plan_rulings_reads_the_gate_records_body_form() {
        let dir = TempDir::new().unwrap();
        let fm_form = "---\nstatus: ready\nconsolidation:\n  rejected:\n    - id: x-bbbb\n      reason: legacy fm form\n---\n\nbody\n";
        std::fs::write(dir.path().join("legacy.md"), fm_form).unwrap();
        let body_form = "---\nstatus: ready\n---\n\n# P\n\n## Gate records\n\n```yaml\nconsolidation:\n  outcome: proceed_alone\n  proceed_alone_against: []\n  rejected:\n    - id: x-bbbb\n      reason: body form\n```\n";
        std::fs::write(dir.path().join("body.md"), body_form).unwrap();
        let res = plan_rulings_in(dir.path(), "x-bbbb");
        let rulings = res
            .pointer("/rulings")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        assert_eq!(rulings.len(), 2, "{res}");
        let reasons: Vec<String> = rulings
            .iter()
            .map(|r| r["reason"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(reasons, ["body form", "legacy fm form"], "{res}");
    }

    /// A row carrying session provenance renders the session triple, the
    /// stored transcript path, and the turn it quotes; a row without the
    /// field renders nothing, so old rows read as they always did.
    #[test]
    fn provenance_lines_render_the_session_triple_and_the_turn() {
        let row = serde_json::json!({
            "decision_id": "d-prov0001",
            "subject": "x-prov",
            "decision": "Ruling.",
            "session_provenance": {
                "session_id": "4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d",
                "harness": "claude",
                "transcript": "/store/-repo/4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d.jsonl",
                "turn_id": "u-ruling",
                "turn_excerpt": "the docs gate reads the #NNN form",
                "turn_ts": "2026-11-20T10:01:00.000Z",
            },
        });
        let lines = provenance_lines(&row);
        assert_eq!(
            lines,
            vec![
                "    session:  4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d".to_string(),
                "    harness:  claude".to_string(),
                "    transcript: /store/-repo/4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d.jsonl"
                    .to_string(),
                "    turn:     u-ruling  quoted: the docs gate reads the #NNN form".to_string(),
            ]
        );
        // A row without the field renders nothing (the old-row shape).
        let bare = serde_json::json!({"decision_id": "d-prov0002", "subject": "x-prov"});
        assert!(provenance_lines(&bare).is_empty());
    }

    /// A stored session without a transcript path resolves the transcript
    /// from the stored session id at read time, the way the node
    /// provenance read does; a session nothing resolves prints the named
    /// unknown.
    #[test]
    fn a_stored_session_without_a_path_resolves_at_read_time() {
        let _env_lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let config = tempfile::tempdir().unwrap();
        let projects = config.path().join("projects").join("-repo");
        std::fs::create_dir_all(&projects).unwrap();
        let session = "4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d";
        let planted = projects.join(format!("{session}.jsonl"));
        std::fs::write(&planted, "{}\n").unwrap();
        let _cfg =
            crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", config.path().to_str().unwrap());
        let row = serde_json::json!({
            "decision_id": "d-prov0003",
            "subject": "x-prov",
            "session_provenance": {
                "session_id": session,
                "harness": "claude",
            },
        });
        let lines = provenance_lines(&row);
        // Three lines: the fixture carries no turn, so the render adds no
        // turn line behind session, harness and transcript.
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.ends_with(&format!("{session}.jsonl"))),
            "{lines:?}"
        );
        // An unresolvable session names the unknown instead of guessing.
        let lost = serde_json::json!({
            "decision_id": "d-prov0004",
            "subject": "x-prov",
            "session_provenance": {
                "session_id": "ffffffff-ffff-4fff-8fff-ffffffffffff",
                "harness": "claude",
            },
        });
        let lines = provenance_lines(&lost);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("transcript: (unresolved - not-found)")),
            "{lines:?}"
        );
    }
}
