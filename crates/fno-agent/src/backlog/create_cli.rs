//! `fno backlog add` - the create-a-node surface, ported from
//! `_create_node_impl`/`cmd_add` in `cli/src/fno/graph/cli.py`. Validation
//! order is load-bearing (the first refusal wins), the mutator runs inside
//! one locked write with the rollup resolution, and every post-write step
//! (vote, receipt, dedup, birth hook, readback) is non-fatal except the
//! readback guard.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::harness::Harness;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use super::autolink;
use super::relatedness;
use super::{birth, node_ref};

/// The captured `fno backlog add --help` (typer's rendering, byte for byte);
/// the cut-over wave prints this where the forward used to.
pub(crate) const ADD_HELP: &str = include_str!("create_help.txt");

pub(crate) const DIFFICULTY_HELP: &str = "Intrinsic work difficulty: expected duration, edge cases, unknowns, and a senior tech lead's estimate. Do not use current capacity or model quality.";
pub(crate) const SOURCE_KINDS: [&str; 5] = [
    "organic",
    "from_inbox",
    "from_observation",
    "from_supervisor",
    "operator_request",
];
const VALID_NODE_TYPES: [&str; 4] = ["bug", "epic", "feature", "roadmap"];

#[derive(Debug, Default, Clone)]
pub struct AddArgs {
    pub title: String,
    pub domain: String,
    pub priority: String,
    pub blocks_everything: bool,
    pub difficulty: Option<String>,
    pub blocked_by: Option<String>,
    pub parent: Option<String>,
    pub no_epic: Option<String>,
    pub machine_filing: bool,
    pub type_: String,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub roadmap_id: Option<String>,
    pub vision_path: Option<String>,
    pub details: Option<String>,
    pub evidence: Option<String>,
    pub origin_evidence: Option<String>,
    pub description: Option<String>,
    pub size: Option<String>,
    pub batch: Option<String>,
    pub tag: Vec<String>,
    pub source_node: Option<String>,
    pub source_kind: String,
    pub related: Vec<String>,
    /// Who the node serves (`--audience`): no default; a `--parent` create
    /// carries the parent's scope and the receipt says so.
    pub audience: Option<String>,
    /// The goal behind the ask (`--why`); the user's words when the ask came
    /// from him. Required.
    pub why: Option<String>,
    /// Acceptance a merge check can read (`--done-means`). Optional at
    /// filing; required by the scoping gates (move to ready, blueprint,
    /// target start).
    pub done_means: Option<String>,
    /// The persona jobs served (`--job <persona>/<job-slug>`, repeatable);
    /// one per named persona when the scope names personas.
    pub job: Vec<String>,
    // The legacy `new` word's extras (node_builder.cmd_new's surface):
    // scoped opt-outs and inbox provenance.
    pub source_project: Option<String>,
    pub source_inbox_msg: Option<String>,
    pub source_inbox_thread: Option<String>,
    pub source_session_id: Option<String>,
    pub unscoped: bool,
    pub force_domain: bool,
    /// Per-create id prefix (`--prefix go`): the minter uses it in place of
    /// the configured prefix. The word passes the same shape gate.
    pub prefix: Option<String>,
    /// Set programmatically by the `new` word's arm (never a CLI flag): the
    /// scoped-create spelling stamps `source: "fno-new"` where plain add
    /// records null.
    pub scoped_new: bool,
    pub help: bool,
}

/// `Args` | `Refusal { message, exit }` | `Help`.
pub enum ParsedAdd {
    Args(AddArgs),
    Refusal { message: String, exit: i32 },
    Help,
}

fn flag_name(arg: &str) -> Option<&str> {
    let long = [
        "--domain",
        "--priority",
        "--difficulty",
        "--blocked-by",
        "--parent",
        "--no-epic",
        "--type",
        "--project",
        "--cwd",
        "--roadmap-id",
        "--vision-path",
        "--details",
        "--evidence",
        "--origin-evidence",
        "--description",
        "--size",
        "--batch",
        "--tag",
        "--source-node",
        "--source-kind",
        "--source-project",
        "--source-inbox-msg",
        "--source-inbox-thread",
        "--source-session-id",
        "--prefix",
        "--related",
        "--audience",
        "--why",
        "--done-means",
        "--job",
    ];
    if long.contains(&arg) {
        return Some(arg);
    }
    match arg {
        "-p" => Some("--priority"),
        "-t" => Some("--type"),
        "-c" => Some("--cwd"),
        "-d" => Some("--details"),
        "-e" => Some("--evidence"),
        "--scope" => Some("--audience"),
        _ => None,
    }
}

fn flag_bool(arg: &str) -> Option<&'static str> {
    match arg {
        "--blocks-everything" => Some("--blocks-everything"),
        "--unscoped" => Some("--unscoped"),
        "--force-domain" => Some("--force-domain"),
        "--machine-filing" => Some("--machine-filing"),
        _ => None,
    }
}

fn default_add_args() -> AddArgs {
    AddArgs {
        domain: "code".into(),
        priority: "p2".into(),
        type_: "feature".into(),
        source_kind: "organic".into(),
        ..Default::default()
    }
}

pub fn parse(tail: &[String]) -> ParsedAdd {
    let mut args = default_add_args();
    let mut positionals: Vec<&String> = Vec::new();
    let mut i = 0;
    while i < tail.len() {
        let arg = tail[i].as_str();
        i += 1;
        match arg {
            "--help" | "-h" => return ParsedAdd::Help,
            "--blocks-everything" => {
                args.blocks_everything = true;
            }
            "--machine-filing" => args.machine_filing = true,
            "--unscoped" => {
                args.unscoped = true;
            }
            "--force-domain" => {
                args.force_domain = true;
            }
            _ if flag_bool(arg).is_some() => unreachable!(),
            _ if flag_name(arg).is_some() => {
                let name = flag_name(arg).expect("flag name");
                if name == "--tag" || name == "--related" {
                    // Repeatable; a missing value still consumes the slot.
                    if i < tail.len() {
                        let value = tail[i].clone();
                        i += 1;
                        if name == "--tag" {
                            args.tag.push(value);
                        } else {
                            args.related.push(value);
                        }
                    }
                    continue;
                }
                let Some(value) = tail.get(i) else {
                    return ParsedAdd::Refusal {
                        message: format!("Error: Option '{name}' requires an argument"),
                        exit: 2,
                    };
                };
                i += 1;
                let value = value.clone();
                match name {
                    "--domain" => args.domain = value,
                    "--priority" => args.priority = value,
                    "--difficulty" => args.difficulty = Some(value),
                    "--blocked-by" => args.blocked_by = Some(value),
                    "--parent" => args.parent = Some(value),
                    "--no-epic" => args.no_epic = Some(value.trim().to_string()),
                    "--type" => args.type_ = value,
                    "--project" => args.project = Some(value),
                    "--cwd" => args.cwd = Some(value),
                    "--roadmap-id" => args.roadmap_id = Some(value),
                    "--vision-path" => args.vision_path = Some(value),
                    "--details" => args.details = Some(value),
                    "--evidence" => args.evidence = Some(value),
                    "--origin-evidence" => args.origin_evidence = Some(value),
                    "--description" => args.description = Some(value),
                    "--size" => args.size = Some(value),
                    "--batch" => args.batch = Some(value),
                    "--source-node" => args.source_node = Some(value),
                    "--source-kind" => args.source_kind = value,
                    "--source-project" => args.source_project = Some(value),
                    "--source-inbox-msg" => args.source_inbox_msg = Some(value),
                    "--source-inbox-thread" => args.source_inbox_thread = Some(value),
                    "--source-session-id" => args.source_session_id = Some(value),
                    "--prefix" => args.prefix = Some(value.to_lowercase()),
                    "--audience" => args.audience = Some(value),
                    "--why" => args.why = Some(value),
                    "--done-means" => args.done_means = Some(value),
                    "--job" => args.job.push(value),
                    _ => unreachable!("long flags covered"),
                }
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return ParsedAdd::Refusal {
                    message: format!("Error: No such option: {arg}"),
                    exit: 2,
                };
            }
            _ => positionals.push(&tail[i - 1]),
        }
    }
    let Some(title) = positionals.first() else {
        return ParsedAdd::Refusal {
            message: "Error: Missing argument 'TITLE'".into(),
            exit: 2,
        };
    };
    args.title = (*title).clone();
    if positionals.len() > 1 {
        return ParsedAdd::Refusal {
            message: "Error: Got unexpected extra argument(s)".into(),
            exit: 2,
        };
    }
    ParsedAdd::Args(args)
}

pub(crate) struct Refusal {
    pub(crate) message: String,
    pub(crate) exit: i32,
}

/// What [`create_node`] answers: the minted id, or the existing row its
/// `reuse` hook matched inside the same snapshot (nothing was written).
pub(crate) struct Born {
    pub(crate) id: String,
    pub(crate) reused: Option<Value>,
    /// The short number minted in step with the filing, when the store could
    /// answer. `None` leaves the receipt hash-only; the daemon beat backfills
    /// the number later.
    pub(crate) number: Option<String>,
}

fn refused(message: impl Into<String>, exit: i32) -> Refusal {
    Refusal {
        message: message.into(),
        exit,
    }
}

/// Shortest `why` a node may carry. Placeholders such as `s`, `tbd` and
/// `todo` fall under it; the PR gate later quotes the stored text back as the
/// goal the body must answer, so a stub there is unanswerable.
const MIN_WHY_CHARS: usize = 8;

/// The refusal message for a `why` that names no goal, or `None` when it
/// passes. Shared by the create and update doors, which each wrap it in their
/// own refusal type.
pub(crate) fn why_text_refusal(label: &str, why: &str) -> Option<String> {
    let n = why.trim().chars().count();
    (n < MIN_WHY_CHARS).then(|| {
        format!(
            "Error: {label} `{}` is too short ({n} chars, minimum {MIN_WHY_CHARS}): write the goal behind the ask in a phrase, not a placeholder.",
            why.trim()
        )
    })
}

/// The canonical (main) checkout: `git worktree list --porcelain`'s main
/// worktree, else the cwd. A backlog node outlives the worktree it was
/// filed from.
pub(crate) fn repo_root(cwd: &Path) -> String {
    let out = fno_proto::git::git_in(cwd)
        .args(["worktree", "list", "--porcelain"])
        .output_bounded(LOCAL_SECS);
    if let Ok(out) = out {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(path) = line.strip_prefix("worktree ") {
                    return path.to_string();
                }
            }
        }
    }
    cwd.to_string_lossy().into_owned()
}

/// Project name -> work-map path lives in settings; the walk also answers
/// detection (path -> name) through the same candidates.
pub(crate) fn detect_project(cwd: &Path) -> Option<String> {
    for doc in super::settings::config_candidates() {
        for (name, raw) in work_pairs(&doc) {
            let expanded = expand_home(&raw).to_string_lossy().into_owned();
            if Path::new(&expanded) == cwd {
                return Some(name);
            }
        }
    }
    // The exact path missed: a worktree, a subdirectory, or a sibling clone
    // of a mapped checkout still names the project through repo identity.
    let caller_repo = crate::paths::canonical_repo_root(cwd);
    for doc in super::settings::config_candidates() {
        if let Some((name, _)) = configured_checkout_for_in(
            caller_repo.clone(),
            &work_pairs(&doc),
            &crate::paths::canonical_repo_root,
        ) {
            return Some(name);
        }
    }
    None
}

pub(crate) fn work_pairs(doc: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(work) = doc.get("work") else {
        return out;
    };
    if let Some(projects) = work.get("workspaces").and_then(Value::as_object) {
        for ws in projects.values() {
            let Some(rows) = ws.get("projects").and_then(Value::as_array) else {
                continue;
            };
            for row in rows {
                if let (Some(name), Some(path)) = (row.get("name"), row.get("path")) {
                    if let (Some(name), Some(path)) = (name.as_str(), path.as_str()) {
                        out.push((name.to_string(), path.to_string()));
                    }
                }
            }
        }
    }
    if let Some(projects) = work.get("projects").and_then(Value::as_object) {
        for (name, cfg) in projects {
            if let Some(path) = cfg.get("path").and_then(Value::as_str) {
                out.push((name.clone(), path.to_string()));
            }
        }
    }
    out
}

/// The work-map `type` of a project, over the same config candidates
/// `detect_project` walks. None when the project is unmapped or carries no
/// type. A `docs`-type project is a markdown checkout: it cannot build code.
/// The work map is parsed at the boundary into typed structs (R1), so no
/// string-key read walks past the parse.
pub(crate) fn project_type(project: &str) -> Option<String> {
    if project.is_empty() {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Row {
        name: Option<String>,
        #[serde(rename = "type")]
        ty: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Workspace {
        #[serde(default)]
        projects: Vec<Row>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        #[serde(rename = "type")]
        ty: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Work {
        #[serde(default)]
        workspaces: std::collections::BTreeMap<String, Workspace>,
        #[serde(default)]
        projects: std::collections::BTreeMap<String, Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Doc {
        work: Option<Work>,
    }
    for doc in super::settings::config_candidates() {
        let Ok(parsed) = serde_json::from_value::<Doc>(doc) else {
            continue;
        };
        let Some(work) = parsed.work else {
            continue;
        };
        // Multi-workspace shape first, then the flat shape, in declaration
        // order: the first row or entry naming the project wins.
        for ws in work.workspaces.values() {
            for row in &ws.projects {
                if row.name.as_deref() == Some(project) {
                    return row.ty.clone();
                }
            }
        }
        if let Some(entry) = work.projects.get(project) {
            return entry.ty.clone();
        }
    }
    None
}

pub(crate) fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

/// The configured checkout whose repo identity matches `caller_repo`, over
/// one work map. None when the caller has no repo identity or no entry's
/// repo matches. `repo_of` is injected so the core stays pure.
fn configured_checkout_for_in(
    caller_repo: Option<PathBuf>,
    pairs: &[(String, String)],
    repo_of: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Option<(String, String)> {
    if caller_repo.is_none() {
        return None;
    }
    for (name, raw) in pairs {
        let configured = expand_home(raw);
        if repo_of(&configured) == caller_repo {
            return Some((name.clone(), configured.to_string_lossy().into_owned()));
        }
    }
    None
}

/// [`configured_checkout_for_in`] over the config candidates and real git,
/// keyed on a caller root's repo identity: first candidate naming a
/// repo-match wins.
fn configured_checkout_for(caller_root: &str) -> Option<(String, String)> {
    let caller_repo = crate::paths::canonical_repo_root(Path::new(caller_root));
    for doc in super::settings::config_candidates() {
        let found = configured_checkout_for_in(
            caller_repo.clone(),
            &work_pairs(&doc),
            &crate::paths::canonical_repo_root,
        );
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The shared priority gate: PRIORITY_ORDER membership, then the write rule.
/// Exit 1 is the membership miss, exit 2 the write rule.
pub(crate) fn validate_priority(priority: &str, blocks_everything: bool) -> Result<(), Refusal> {
    if !["p0", "p1", "p2", "p3"].contains(&priority) {
        return Err(refused(
            format!("Error: invalid priority '{priority}'. Must be: p0, p1, p2, p3"),
            1,
        ));
    }
    if priority == "p0" && !blocks_everything {
        return Err(refused(
            "Error: p0 blocks everything else, usually a bug. Use --blocks-everything \
             only when a broken service or fleet-wide resource leak blocks all \
             downstream work. If it does, say so with --blocks-everything; otherwise \
             file it p1.",
            2,
        ));
    }
    Ok(())
}

/// The one line a filing with no `--difficulty` prints: the node files at
/// medium, and routing reads difficulty, so the line names the fix.
pub(crate) fn defaulted_difficulty_warning(id: &str) -> String {
    format!(
        "warning: no --difficulty; filed as medium (defaulted). Routing reads difficulty: fno backlog update {id} --set difficulty=<low|medium|high>"
    )
}

pub(crate) fn normalize_difficulty(value: &str) -> Result<String, Refusal> {
    let band = value.trim().to_lowercase();
    if !["low", "medium", "high"].contains(&band.as_str()) {
        return Err(refused(
            format!(
                "Error: invalid difficulty '{value}'; must be one of: low, medium, high. {DIFFICULTY_HELP}"
            ),
            2,
        ));
    }
    Ok(band)
}

fn normalize_tag(raw: &str) -> Result<String, Refusal> {
    super::fields::normalize_tag(raw).map_err(|e| refused(format!("Error: {e}"), 1))
}

/// The external-backend guard fired before any read or write: creation of
/// graph-owned rows belongs to the default backend only.
fn refuse_tracker_owned(label: &str) -> Result<(), Refusal> {
    let backend = active_backend_name();
    if backend != "graph" {
        return Err(refused(
            format!(
                "fno backlog {label}: this command owns graph state; under the {backend} \
                 tracker backend it is refused. Track the item in the tracker by its id."
            ),
            1,
        ));
    }
    Ok(())
}

fn sorted_source_kinds() -> String {
    let mut kinds = SOURCE_KINDS.to_vec();
    kinds.sort();
    kinds.join(", ")
}

fn active_backend_name() -> String {
    crate::tracker::backend_name(None)
}

/// One birth record through the native owner, in-process. Returns
/// `(origin, evidence_ref, refused)`; the caller refuses operator_request
/// births the origin did not grant.
pub(crate) fn stamp_request_origin(
    source_kind: &str,
    birth_channel: &str,
    origin_evidence: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let record = crate::node_origin::BirthRecord {
        request_origin: None,
        source_kind: Some(source_kind.to_string()),
        birth_channel: Some(birth_channel.to_string()),
        origin_evidence: origin_evidence.map(str::to_string),
    };
    let turns = if record.source_kind.as_deref() == Some("operator_request") {
        crate::operator_turns::session_turn_evidence(
            &|key| std::env::var(key).ok(),
            &crate::paths::AgentsHome::from_env(),
            &std::env::current_dir().unwrap_or_default(),
            chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
        )
    } else {
        Ok(crate::operator_turns::TurnEvidence::default())
    };
    let resolution = crate::node_origin::resolve(&record, &turns);
    (
        resolution.origin.as_str().to_string(),
        resolution.evidence,
        resolution.refused,
    )
}

/// Parent-edge provenance for a node born inside a live session. Every key
/// degrades to None and this never fails. Origin precedence: an explicit
/// --source-node, then the owned manifest (claude-only), then FNO_NODE.
pub(crate) fn session_provenance(
    cwd: &Path,
    source_node: Option<&str>,
    known_ids: Option<&std::collections::BTreeSet<String>>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let get = |name: &str| std::env::var(name).ok();
    let ident = crate::spawn_context::resolve_self_identity(
        &get,
        None,
        None,
        &crate::paths::AgentsHome::from_env(),
    );
    let mut session = ident.session_id.clone().filter(|s| !s.trim().is_empty());
    let mut harness = ident.harness.clone().filter(|s| !s.trim().is_empty());
    if session.is_none() {
        // The Python identity's vendor fallback: a lone ambient marker names
        // its harness and session without proof (single family, one value).
        // Two families or two ids of one family stay unresolved.
        let markers: [(&str, &str); 6] = [
            ("CODEX_THREAD_ID", "codex"),
            ("CLAUDE_CODE_SESSION_ID", "claude"),
            ("CODEX_SESSION_ID", "codex"),
            ("GEMINI_SESSION_ID", "gemini"),
            ("OPENCODE_SESSION_ID", "opencode"),
            ("CLAUDE_SESSION_ID", "claude"),
        ];
        let mut winner: Option<(&str, String)> = None;
        let mut conflicted = false;
        for (marker, family) in markers {
            let Some(value) = get(marker)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
            else {
                continue;
            };
            if winner.is_none() {
                winner = Some((family, value));
            } else if let Some((f, v)) = &winner {
                if f != &family || v != &value {
                    conflicted = true;
                }
            }
        }
        if !conflicted {
            if let Some((family, value)) = winner {
                harness = Some(family.to_string());
                session = Some(value);
            }
        }
    }

    let mut source_node_id: Option<String> = None;
    let mut source_plan_path: Option<String> = None;
    if session.is_some() && harness.as_deref().map(Harness::parse) == Some(Harness::Claude) {
        if let Ok(text) = std::fs::read_to_string(cwd.join(".fno").join("target-state.md")) {
            let manifest_sid = birth::scan_md_field(&text, "claude_session_id")
                .or_else(|| birth::scan_md_field(&text, "claude_transcript_id"));
            if manifest_sid.as_deref() == session.as_deref() {
                let nid = birth::scan_md_field(&text, "graph_node_id")
                    .filter(|v| !v.eq_ignore_ascii_case("null"));
                source_node_id = nid;
                let plan = birth::scan_md_field(&text, "plan_path")
                    .filter(|v| !v.eq_ignore_ascii_case("null"));
                source_plan_path = plan;
            }
        }
    }
    if source_node_id.is_none() {
        source_node_id = std::env::var("FNO_NODE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
    }

    let mut dropped: Option<String> = None;
    if let (Some(id), Some(known)) = (&source_node_id, known_ids) {
        if !known.contains(id) {
            dropped = source_node_id.take();
        }
    }
    if let Some(explicit) = source_node {
        source_node_id = Some(explicit.to_string());
        dropped = None;
    }

    let source_cwd = session.as_ref().map(|_| cwd.to_string_lossy().into_owned());
    (
        session,
        harness,
        source_cwd,
        source_node_id,
        source_plan_path,
        dropped,
    )
}

/// The retired ids every row carries as aliases, best-effort. A rename keeps
/// the old id on the row, so the minter must never mint it again. A read
/// failure degrades to an empty pool, like the archive pool.
pub(crate) fn alias_pool() -> std::collections::BTreeSet<String> {
    alias_pool_at(&super::settings::graph_path())
}

/// The same pool at an explicit store path. The env-resolving wrapper reads
/// FNO_STATE_DIR per call, which races the parallel tests that move it; the
/// unit test seeds and reads one explicit path instead.
pub(crate) fn alias_pool_at(graph: &std::path::Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let Ok(rows) = crate::graph_store::read_rows(graph) else {
        return out;
    };
    for row in &rows {
        if let Some(items) = row.get("aliases").and_then(Value::as_array) {
            out.extend(items.iter().filter_map(|v| v.as_str().map(str::to_string)));
        }
    }
    out
}

/// Mint a fresh, collision-free node id against the snapshot's ids, the
/// legacy archive pool, the mint tombstones (this machine's file only: the
/// numbered-node rows carry the ids a peer minted), every id a plan
/// frontmatter names, and every retired alias. The tail never reads as a
/// node number: a replica's unsynced all-digit hash and the primary's next
/// number can collide inside the sync window. Must run inside the locked write.
pub(crate) fn mint_node_id(
    existing: &std::collections::BTreeSet<String>,
) -> Result<String, String> {
    let prefix = super::settings::resolved_node_id_prefix()
        .map_err(|e| format!("node id mint refused: {e}"))?;
    if super::settings::node_id_sequential() {
        // Sequential ids also join the pool, so the pool holds every id this
        // binary minted whichever mode minted it.
        let minted = mint_sequential_node_id(existing, &prefix).map_err(|e| e.to_string())?;
        record_id_tombstone(&minted);
        return Ok(minted);
    }
    let width = super::settings::node_id_hex_width();
    let archive_ids = archived_id_pool();
    let tombstones = load_id_tombstones();
    let plan_ids = plan_frontmatter_ids();
    let aliases = alias_pool();
    let numbers = crate::numbers::numbered_node_pool();
    let minted = mint_node_id_with_prefix(
        existing,
        &[&archive_ids, &tombstones, &plan_ids, &aliases, &numbers],
        &prefix,
        width,
    )?;
    record_id_tombstone(&minted);
    Ok(minted)
}

/// Why a sequential node id was not minted.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SequentialMintError {
    #[error(
        "backlog.id_mode = \"sequential\" refused: prefix {prefix:?} also names nodes in \
         project(s) {}. Pick a prefix no other project uses (backlog.id_prefix).",
        .projects.join(", ")
    )]
    SharedPrefix {
        prefix: String,
        projects: Vec<String>,
    },
    #[error(transparent)]
    Reserve(#[from] crate::numbers::ReserveError),
    #[error("sequential id reserve for {0:?} kept naming held ids")]
    Exhausted(String),
}

/// `backlog.id_mode = "sequential"`: the next `<prefix>-<n>` from the store's
/// node counter. Refused while another project files nodes under the prefix,
/// because the counter is per prefix and the other project's hex ids would
/// then share a sequence it never opted into.
fn mint_sequential_node_id(
    existing: &std::collections::BTreeSet<String>,
    prefix: &str,
) -> Result<String, SequentialMintError> {
    let graph = crate::backlog::database_path(&super::settings::graph_path());
    // The same derivation that stamps a new node's `project`, so the
    // caller's own nodes never read as another project's.
    let cwd = std::env::current_dir().unwrap_or_default();
    let caller_root = repo_root(&cwd);
    let checkout = configured_checkout_for(&caller_root).map_or(caller_root, |(_, path)| path);
    let own = detect_project(Path::new(&checkout)).unwrap_or_default();
    let others = sequential_prefix_owners(&graph, prefix, &own);
    if !others.is_empty() {
        return Err(SequentialMintError::SharedPrefix {
            prefix: prefix.to_string(),
            projects: others,
        });
    }
    // A reserved number a node already holds (a stale cache after a sync)
    // is burned and the next one tried: ids stay unique, never gapless.
    for _ in 0..8 {
        let id = crate::numbers::reserve_node_id(&graph, prefix)?;
        if !existing.contains(&id) {
            return Ok(id);
        }
    }
    Err(SequentialMintError::Exhausted(prefix.to_string()))
}

/// The projects other than `own` that hold a node under `prefix`.
pub(crate) fn sequential_prefix_owners(
    graph: &std::path::Path,
    prefix: &str,
    own: &str,
) -> Vec<String> {
    let pattern = format!("{}-%", prefix.trim_end_matches('-'));
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(graph, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT project FROM nodes WHERE id LIKE ?1 \
         AND project IS NOT NULL AND project != '' AND project != ?2 ORDER BY project",
    ) else {
        return Vec::new();
    };
    stmt.query_map(rusqlite::params![pattern, own], |row| row.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// The mint with an explicit per-create prefix (`--prefix go` on add): the
/// word replaces the configured prefix and passes the same shape gate.
pub(crate) fn mint_node_id_prefixed(
    existing: &std::collections::BTreeSet<String>,
    prefix: &str,
) -> Result<String, String> {
    if !node_ref::valid_prefix_word(prefix) {
        return Err(format!(
            "invalid prefix {prefix:?}: a lowercase word of up to 7 letters or digits"
        ));
    }
    let width = super::settings::node_id_hex_width();
    let archive_ids = archived_id_pool();
    let tombstones = load_id_tombstones();
    let plan_ids = plan_frontmatter_ids();
    let aliases = alias_pool();
    let numbers = crate::numbers::numbered_node_pool();
    let minted = mint_node_id_with_prefix(
        existing,
        &[&archive_ids, &tombstones, &plan_ids, &aliases, &numbers],
        prefix,
        width,
    )?;
    record_id_tombstone(&minted);
    Ok(minted)
}

fn mint_node_id_with_prefix(
    existing: &std::collections::BTreeSet<String>,
    excluded: &[&std::collections::BTreeSet<String>],
    prefix: &str,
    width: usize,
) -> Result<String, String> {
    let prefix = if prefix.ends_with('-') {
        prefix.to_string()
    } else {
        format!("{prefix}-")
    };
    // Demo determinism: with FNO_DEMO_ID_SEED set, ids come from a stable hash
    // of the seed and the attempt index instead of OS entropy, so a seeded
    // board mints the same ids on every shoot and the frames compare sees
    // paint, never re-rolled ids. The demo scripts give each idea its own
    // seed token; production never sets the variable.
    let demo_seed = std::env::var("FNO_DEMO_ID_SEED")
        .ok()
        .filter(|s| !s.is_empty());
    for attempt in 0..64u64 {
        let bytes: [u8; 8] = match &demo_seed {
            Some(seed) => {
                let mut input = Vec::with_capacity(seed.len() + 8);
                input.extend_from_slice(seed.as_bytes());
                input.extend_from_slice(&attempt.to_le_bytes());
                super::backlog_share::fnv1a(&input).to_le_bytes()
            }
            None => {
                let mut b = [0u8; 8];
                getrandom::fill(&mut b).map_err(|e| format!("mint entropy failed: {e}"))?;
                b
            }
        };
        let candidate = format!("{prefix}{}", &hex_lower(&bytes)[..width]);
        // An all-digit tail reads as a node number (`x-1111`), so a fresh
        // hash with one could collide with a number the primary mints for a
        // different node before the sync lands. `numbers::numbered_node_pool`
        // only knows the local cache; the guard removes the class outright.
        let reads_as_number = candidate[prefix.len()..]
            .bytes()
            .all(|b| b.is_ascii_digit());
        if !reads_as_number
            && !existing.contains(&candidate)
            && excluded.iter().all(|set| !set.contains(&candidate))
        {
            return Ok(candidate);
        }
    }
    Err("node-ID space near exhaustion after 64 mint attempts".to_string())
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The legacy archive id pool, best-effort. Archived rows stamped in the
/// store are already in the snapshot; a pre-store archive the store never
/// folded is not, and a mint over one of its ids revives a dead node. Both
/// spellings of the JSON archive and both spellings of the SQLite archive
/// db feed the excluded set; every read degrades to nothing.
fn archived_id_pool() -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    if let Some(dir) = super::settings::state_dir() {
        out.extend(archived_id_pool_in(&dir));
    }
    out
}

/// One state-dir read set: the migrated db/ spelling of each archive file
/// first, then the legacy top-level spelling a not-yet-migrated root holds.
fn archived_id_pool_in(dir: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for name in ["graph-archive.json", "graph-archive.db"] {
        if let Some(row) = crate::state_layout::find(name) {
            let home = dir.join(&row.new);
            out.extend(archive_file_ids(&home));
        }
        out.extend(archive_file_ids(&dir.join(name)));
    }
    out
}

/// One best-effort archive read, dispatched by suffix: the JSON `entries`
/// shape, or the SQLite archive in either row shape the store has used
/// (`entries` blob rows, or the store's own `nodes` table). A missing or
/// unparsable file contributes nothing.
fn archive_file_ids(path: &Path) -> std::collections::BTreeSet<String> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("db") => archive_db_ids(path),
        _ => archive_json_ids(path),
    }
}

/// One best-effort JSON archive read. A missing or unparsable file
/// contributes nothing.
fn archive_json_ids(path: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    if let Some(entries) = value.get("entries").and_then(Value::as_array) {
        for e in entries {
            if let Some(id) = e.get("id").and_then(Value::as_str) {
                out.insert(id.to_string());
            }
        }
    }
    out
}

/// One best-effort SQLite archive read, over every row shape the store has
/// used: entries blob rows, the typed nodes table, and nodes_raw, which the
/// working import parks an unrepresentable row in (both tables count as
/// live, so all three feed the exclusion set). The open is the shared
/// read-only archive open.
fn archive_db_ids(path: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let Some(conn) = crate::graph_store::open_read_only_wal_safe(path) else {
        return out;
    };
    for sql in [
        "SELECT id FROM entries",
        "SELECT id FROM nodes",
        "SELECT id FROM nodes_raw",
    ] {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Ok(Some(row)) = rows.next() {
            if let Ok(id) = row.get::<_, String>(0) {
                out.insert(id);
            }
        }
    }
    out
}

const ID_TOMBSTONES: &str = "id-tombstones.json";

/// (home, legacy): the layout table's place for the pool, and the old
/// top-level spelling a not-yet-migrated root still holds.
fn id_tombstone_paths(dir: &Path) -> (PathBuf, PathBuf) {
    let legacy = dir.join(ID_TOMBSTONES);
    let home = crate::state_layout::find(ID_TOMBSTONES)
        .map(|row| dir.join(&row.new))
        .unwrap_or_else(|| legacy.clone());
    (home, legacy)
}

/// <state_dir>/db/id-tombstones.json: every id this binary ever minted. A node
/// removed from the store leaves its tombstone, so a removed node's id is
/// never minted again while old plans may still name it. A root still holding
/// the legacy top-level file reads it as a fallback until the migrate pass
/// moves it.
fn load_id_tombstones() -> std::collections::BTreeSet<String> {
    match super::settings::state_dir() {
        Some(dir) => load_id_tombstones_in(&dir),
        None => Default::default(),
    }
}

/// One best-effort read: a missing or unparsable file contributes nothing.
fn parse_id_tombstones(path: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    if let Some(ids) = value.as_array() {
        for v in ids {
            if let Some(id) = v.as_str() {
                out.insert(id.to_string());
            }
        }
    }
    out
}

fn load_id_tombstones_in(dir: &Path) -> std::collections::BTreeSet<String> {
    let (home, legacy) = id_tombstone_paths(dir);
    let mut out = parse_id_tombstones(&home);
    for id in parse_id_tombstones(&legacy) {
        out.insert(id);
    }
    out
}

/// Append one id to the tombstone pool, best-effort: a failed write is
/// reported on stderr and the mint proceeds, so an install with no
/// writable state dir can still create nodes.
fn record_id_tombstone(id: &str) {
    let Some(dir) = super::settings::state_dir() else {
        return;
    };
    record_id_tombstone_in(&dir, id);
}

fn record_id_tombstone_in(dir: &Path, id: &str) {
    let (home, _legacy) = id_tombstone_paths(dir);
    let Some(parent) = home.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        eprintln!("fno-agent: id-tombstone dir missing for {id}");
        return;
    }
    // The read-modify-write holds the pool's lock. Without it, two mints that
    // each read the pool before either wrote drop one id on the second rename.
    let _lock = match crate::graph_store::BoundedLock::acquire(
        &home,
        crate::graph_store::DEFAULT_LOCK_TIMEOUT,
    ) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("fno-agent: id-tombstone lock failed for {id}: {e}");
            return;
        }
    };
    // An unparsable pool loads as empty, and writing that back would replace
    // every recorded id with this one. Set the damaged bytes aside instead.
    let unreadable = std::fs::read(&home)
        .is_ok_and(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).is_err());
    if unreadable {
        eprintln!("fno-agent: id-tombstone pool unreadable; kept as .corrupt");
        std::fs::rename(&home, home.with_extension("json.corrupt")).ok();
    }
    let mut ids = load_id_tombstones_in(dir);
    let inserted = ids.insert(id.to_string());
    if !inserted {
        return;
    }
    let Ok(body) = serde_json::to_string(&ids) else {
        eprintln!("fno-agent: id-tombstone serialize failed for {id}");
        return;
    };
    // Write-then-rename so a crash mid-write never truncates the pool. The
    // temp name carries the pid: a shared name lets two writers interleave
    // bytes into one file before the rename.
    let tmp = home.with_extension(format!("json.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, &body).is_ok() && std::fs::rename(&tmp, &home).is_ok() {
        return;
    }
    std::fs::remove_file(&tmp).ok();
    std::fs::write(&home, &body).ok();
}

/// Every id a plan names in any registered project's plans dir: the
/// `claims:` and `node:` frontmatter scalars (inline `[a, b]` lists too) and
/// the `-<id>` tail of the file name. A template `plans_dir` such as
/// `~/c3po/internal/{project}/plans` has no single dir, so the pool reads
/// every registered project's, whatever cwd the mint runs from. Best-effort
/// per file: no frontmatter, an unreadable file, or a missing dir all
/// contribute nothing.
fn plan_frontmatter_ids() -> std::collections::BTreeSet<String> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut dirs = super::plans_dirs::plans_dirs(&cwd);
    dirs.extend(crate::paths_cli::plans_dir_for(&cwd));
    dirs.sort();
    dirs.dedup();
    let mut out = std::collections::BTreeSet::new();
    for dir in dirs {
        out.extend(plan_frontmatter_ids_in(&dir));
    }
    out
}

/// The id a plan file name ends with: `<date>-<slug>-ab-12f3.md` names `ab-12f3`.
fn id_from_plan_file_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let mut tail = stem.rsplitn(3, '-');
    let (hex, prefix) = (tail.next()?, tail.next()?);
    let hex_ok = hex.len() >= 3 && hex.chars().all(|c| c.is_ascii_hexdigit());
    let prefix_ok = !prefix.is_empty()
        && prefix.len() <= 7
        && prefix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    (hex_ok && prefix_ok).then(|| format!("{prefix}-{hex}"))
}

fn plan_frontmatter_ids_in(dir: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return out,
        Err(err) => {
            eprintln!(
                "warning: plans dir {} is unreadable ({err}); minting without its claimed ids",
                dir.display()
            );
            return out;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        out.extend(id_from_plan_file_name(&path));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("---") {
            continue;
        }
        for line in lines {
            if line.trim() == "---" {
                break;
            }
            let Some((key, val)) = line.split_once(':') else {
                continue;
            };
            if key.trim() != "claims" && key.trim() != "node" {
                continue;
            }
            let val = val.trim();
            if val.starts_with('[') {
                for part in val.trim_start_matches('[').trim_end_matches(']').split(',') {
                    let id = part.trim().trim_matches(['\'', '"']);
                    if !id.is_empty() {
                        out.insert(id.to_string());
                    }
                }
            } else {
                let id = val.trim_matches(['\'', '"']);
                if !id.is_empty() {
                    out.insert(id.to_string());
                }
            }
        }
    }
    out
}

/// The dedup net: score the just-born node against every live node plus the
/// archived residents. Warn-only; stderr keeps stdout machine-readable.
pub(crate) fn warn_similar_nodes(node: &Value, entries: &[Value], minted_id: &str) {
    let candidates = relatedness::similar_nodes(node, entries, 3, None);
    if candidates.is_empty() {
        return;
    }
    let mut lines = vec![format!(
        "dedup: {count} similar existing node(s) for {minted_id}:",
        count = candidates.len()
    )];
    for (cid, score, _reason) in &candidates {
        let cand = entries
            .iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(cid.as_str()));
        let status = cand
            .and_then(|c| c.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("?");
        let mut title = cand
            .and_then(|c| c.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if title.chars().count() > 60 {
            title = title.chars().take(60).collect::<String>() + "...";
        }
        let pr = cand
            .and_then(|c| c.get("pr_number"))
            .and_then(Value::as_i64);
        let pr_tok = pr.map(|n| format!("  PR#{n}")).unwrap_or_default();
        lines.push(format!(
            "  {cid}  {status:<10}{score:.2}{pr_tok}  \"{title}\""
        ));
    }
    lines.push(
        "consolidate: `fno backlog supersede` / `fno backlog update` the existing node".to_string(),
    );
    #[derive(serde::Deserialize, Default)]
    struct OpenNode {
        status: Option<String>,
        plan_path: Option<String>,
        contained_in: Option<String>,
        pr_number: Option<i64>,
    }
    let planless = |cid: &str| {
        entries
            .iter()
            .find(|e| crate::lead_checkin::s_str(e, "id") == Some(cid))
            .is_some_and(|e| {
                let node: OpenNode = serde_json::from_value(e.clone()).unwrap_or_default();
                matches!(
                    node.status.as_deref(),
                    Some("idea" | "triage" | "ready" | "next")
                ) && node.plan_path.as_deref().is_none_or(str::is_empty)
                    && node.contained_in.as_deref().is_none_or(str::is_empty)
                    && node.pr_number.is_none()
            })
    };
    if let Some((cid, _, _)) = candidates.iter().find(|(cid, _, _)| planless(cid)) {
        lines.push(format!(
            "batch: {cid} is open with no plan, so both could ship as one PR: `fno backlog contain {cid} {minted_id}`"
        ));
    }
    eprintln!("{}", lines.join("\n"));
}

/// The creation vote: best-effort creator encounter after the node lands.
/// Style gate, identity, and the same-voter duplicate refusal ride the
/// append. Filing stays primary: every failure prints one warning.
fn append_creation_vote(graph: &Path, node_id: &str, evidence: &str) {
    use super::encounter_cli::{append_vote, style_refusal, vote_record, VoteRefusal, Voter};
    let warn = |why: &str| eprintln!("warning: creation vote skipped for {node_id}: {why}");
    let evidence = evidence.trim();
    if evidence.is_empty() {
        warn("an encounter with no evidence is a poll");
        return;
    }
    if let Some(report) = style_refusal(evidence) {
        warn(&report);
        return;
    }
    let get = |name: &str| std::env::var(name).ok();
    let ident = crate::spawn_context::resolve_self_identity(
        &get,
        None,
        None,
        &crate::paths::AgentsHome::from_env(),
    );
    let session_id = ident.session_id.clone().filter(|s| !s.trim().is_empty());
    let harness = ident.harness.clone().filter(|s| !s.trim().is_empty());
    if session_id.is_none() || harness.is_none() {
        warn("no provable session identity");
        return;
    }
    let voter = Voter {
        session_id,
        harness,
        operator: false,
    };
    // The creation vote keeps its `ts` stamp key; the reader accepts both.
    if let Err(VoteRefusal::Missing(e) | VoteRefusal::Duplicate(e) | VoteRefusal::Store(e)) =
        append_vote(graph, node_id, vote_record("ts", evidence, &voter))
    {
        warn(&e);
    }
}

/// The add flow end to end: parse, gate order, locked write with the rollup
/// inside it, then the post-write ladder. Every post step is non-fatal
/// except the readback guard.
pub fn run(tail: &[String]) -> i32 {
    let mut args = match parse(tail) {
        ParsedAdd::Help => {
            print!("{ADD_HELP}");
            return 0;
        }
        ParsedAdd::Refusal { message, exit } => {
            eprintln!("{message}");
            return exit;
        }
        ParsedAdd::Args(a) => a,
    };
    let dir = filing_dir(&args);
    assume_record_fields(&mut args, &dir);
    prompt_missing_record_fields(&mut args);
    match create_node(&args, &|_| None) {
        Ok(born) => {
            // stderr, not stdout: the JSON payload stays machine-readable,
            // and the number line rides with the other advisory receipt
            // lines.
            if let Some(number) = &born.number {
                super::receipt::emit_line_to(std::io::stderr(), &format!("number: {number}"));
            }
            println!(
                "{}",
                super::render::py_json_pretty(&receipt_json(&born, &args.title))
            );
            0
        }
        Err(r) => {
            eprintln!("{}", r.message);
            r.exit
        }
    }
}

/// The stdout receipt. `number` rides along only when the store minted in
/// step; consumers read fields by name, so the key is additive.
fn receipt_json(born: &Born, title: &str) -> Value {
    let mut receipt = json!({"id": born.id, "title": title});
    if let Some(number) = &born.number {
        receipt["number"] = json!(number);
    }
    receipt
}

/// The create flow without the stdout receipt. `reuse` runs over every
/// fresh snapshot the write loop reads, before the mint: a row it returns
/// wins and nothing is written. Because a lost publish race re-reads and
/// re-asks, two concurrent identical births end with one node.
/// A user-action node (`#jc`, the user's own todo tag, in the title or the
/// details, or the `user-only` tag that assigns it to the user) ships with
/// a path the user can act on: the details must cite a
/// runbook or plan file that exists on disk, checked against the working
/// directory and the repo root. Without it the user reads a title and no
/// steps. Existence is checked at filing time, so a moved file resurfaces
/// at the next edit or re-file, not silently at act time.
pub(crate) fn refuse_unrunbooked_user_node(
    title: &str,
    details: Option<&str>,
    tags: &[String],
) -> Result<(), Refusal> {
    let body = details.unwrap_or_default();
    let assigned_to_user = tags
        .iter()
        .any(|t| t == crate::backlog_ready::USER_ONLY_TAG);
    if !title.contains("#jc") && !body.contains("#jc") && !assigned_to_user {
        return Ok(());
    }
    if cited_runbook(body).is_some() {
        return Ok(());
    }
    Err(refused(
        "Error: a user-action node (#jc or the user-only tag) ships with a path the user can act on: the details cite no runbook or plan file that exists. Add the path of a file that exists to the details, or drop the marker if this is not a user action.",
        2,
    ))
}

/// The first path in `details` that names a file on disk, checked against
/// the working directory and the repo root: the runbook a user-action node
/// cites. The check-in prints it on the user's row.
pub(crate) fn cited_runbook(details: &str) -> Option<String> {
    path_spans(details).iter().find_map(|(start, end)| {
        let token = &details[*start..*end];
        let exists = std::path::Path::new(token).is_file()
            || std::env::var_os("FNO_REPO_ROOT")
                .is_some_and(|root| std::path::Path::new(&root).join(token).is_file());
        exists.then(|| token.to_string())
    })
}

/// A bare create at a real terminal prompts for the who/why instead of
/// refusing: the v0.1.0 tester path (lead ruling, 2026-11-16). Agent
/// sessions keep the refusal: their stdin is a pane pty, and a prompt there
/// would hang the pane. Non-tty callers (scripts, the golden replays) keep
/// it too, so the recorded doors stay verbatim.
fn interactive_stdin() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
        && std::env::var_os("CLAUDECODE").is_none()
        && std::env::var_os("CLAUDE_CODE_SESSION_ID").is_none()
        && std::env::var_os("CODEX_THREAD_ID").is_none()
}

/// One prompted line. Empty input leaves the field as it was, so the
/// caller's refusal still fires; the prompt rides stderr because stdout is
/// the receipt surface.
fn prompt_value(label: &str, hint: &str) -> Option<String> {
    if !interactive_stdin() {
        return None;
    }
    eprintln!("{label}: {hint}");
    eprint!("> ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    let trimmed = line.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Fill the who/why fields the door would refuse on, from one prompted line
/// each. Only what is missing is asked; a present flag is never overwritten.
/// --done-means is not asked here: it is staged (D3526) and becomes required
/// when the node is scoped, so an interactive filer is never prompted into
/// guessing an acceptance.
fn prompt_missing_record_fields(args: &mut AddArgs) {
    if args.parent.is_none()
        && args.no_epic.is_none()
        && matches!(args.type_.as_str(), "feature" | "bug")
        && super::rank_cli::agent_harness_writing_rank().is_none()
    {
        if let Some(answer) = prompt_value("epic", "epic id, or leave empty to file without one") {
            args.parent = Some(answer);
        }
    }
    if args.why.as_deref().map(str::trim).unwrap_or("").is_empty() {
        if let Some(w) = prompt_value(
            "why",
            "required: the goal behind the ask, quoted from the user's words when the ask came from him",
        ) {
            args.why = Some(w);
        }
    }
    // A --parent create inherits the parent's audience, so it prompts
    // nothing: asking would override the carry with an explicit value.
    if args.audience.is_none() && args.parent.is_none() {
        if let Some(a) = prompt_value(
            "audience",
            "who this record serves: internal, customers, customer:<persona>, or ask (mint held until the operator answers); the coarse audience files the node, a customer node names its persona when it is scoped",
        ) {
            args.audience = Some(a);
        }
    }
}

/// Who and why are the fno repo's own filing rule. In a user's project the
/// door fills what is missing and says what it assumed. `dir` is the folder
/// the node is filed for.
fn assume_record_fields(args: &mut AddArgs, dir: &Path) {
    if crate::test_delta::house_rules_apply(dir) {
        return;
    }
    if args.why.as_deref().map(str::trim).unwrap_or("").is_empty() {
        let why = format!("filed as: {}", args.title);
        eprintln!("assumed --why {why:?} (change it: fno backlog update <id> --set why=<goal>)");
        args.why = Some(why);
    }
    if args.audience.is_none() && args.parent.is_none() {
        eprintln!("assumed --audience internal");
        args.audience = Some("internal".to_string());
    }
}

/// The folder a filing is for: the `--project` checkout, else `--cwd`, else
/// where the caller stands. The same order the node's cwd is stamped in.
fn filing_dir(args: &AddArgs) -> PathBuf {
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    args.project
        .as_deref()
        .and_then(super::settings::project_root)
        .map(PathBuf::from)
        .or_else(|| args.cwd.as_deref().map(|cwd| here.join(cwd)))
        .unwrap_or(here)
}

/// The graph-free flag checks every filing runs, in the order the refusals
/// have always fired. `idea` runs it before the prior-work read so a refused
/// filing prints no foreign node id ahead of its error.
fn check_filing_flags(args: &AddArgs) -> Result<(String, &'static str), Refusal> {
    if let Some(reason) = &args.no_epic {
        if let Some(message) = why_text_refusal("--no-epic", reason) {
            return Err(refused(message, 2));
        }
        if args.parent.is_some() {
            return Err(refused(
                "Error: --no-epic cannot be combined with --parent",
                2,
            ));
        }
    }
    validate_priority(&args.priority, args.blocks_everything)?;
    if let Some(word) = &args.prefix {
        if !node_ref::valid_prefix_word(word) {
            return Err(refused(
                format!(
                    "Error: invalid --prefix '{word}': use a lowercase word of up to 7 letters or digits"
                ),
                2,
            ));
        }
    }
    let difficulty_pair = match &args.difficulty {
        None => ("medium".to_string(), "defaulted"),
        Some(d) => (normalize_difficulty(d)?, "filed"),
    };
    if !VALID_NODE_TYPES.contains(&args.type_.as_str()) {
        return Err(refused(
            format!(
                "Error: invalid type '{}'. Must be one of: {}",
                args.type_,
                VALID_NODE_TYPES.join(", ")
            ),
            1,
        ));
    }
    if !SOURCE_KINDS.contains(&args.source_kind.as_str()) {
        return Err(refused(
            format!(
                "Error: invalid --source-kind '{}'. Must be one of: {}",
                args.source_kind,
                sorted_source_kinds()
            ),
            1,
        ));
    }
    // Who and why have no default on a node: each filing names who it serves
    // and the goal behind the ask. The acceptance is staged (D3526): filing
    // takes the coarse audience and the why, and --done-means becomes
    // required when the node is scoped - the move to ready, a blueprint, or
    // a target start - so a filer who has only seen a symptom never guesses
    // an acceptance. A carried scope still refuses a missing why.
    if args.why.as_deref().map(str::trim).unwrap_or("").is_empty() {
        let message = if args.audience.is_none() && args.parent.is_none() {
            "Error: --why and --audience are required. --why is the goal behind the ask, \
             quoted from the user's words when the ask came from him. If nobody asked to track \
             this, save nothing. --audience is who the node serves: pass what the user or the \
             plan names, or --audience ask to file now and let the operator answer. Accepted: \
             internal, customers, customer:<persona>."
                .to_string()
        } else {
            "Error: --why is required: the goal behind the ask, quoted from the user's words \
             when the ask came from him. If nobody asked to track this, save nothing."
                .to_string()
        };
        return Err(refused(message, 1));
    }
    if let Some(m) = why_text_refusal("--why", args.why.as_deref().unwrap_or_default()) {
        return Err(refused(m, 1));
    }
    Ok(difficulty_pair)
}

/// An explicit `--audience` word that needs no graph or persona file to
/// refuse: `customer:<persona>` and `ask` defer to the mint.
fn check_audience_word(args: &AddArgs) -> Result<(), Refusal> {
    match args.audience.as_deref().map(str::trim) {
        Some(w) if !w.is_empty() && w != "ask" && !w.starts_with("customer:") => {
            crate::backlog::audience::parse_audience(Some(w), "fno")
                .map(|_| ())
                .map_err(|e| refused(format!("Error: {}", e.0), 1))
        }
        _ => Ok(()),
    }
}

pub(crate) fn create_node(
    args: &AddArgs,
    reuse: &dyn Fn(&[Value]) -> Option<Value>,
) -> Result<Born, Refusal> {
    refuse_tracker_owned("add")?;
    refuse_unrunbooked_user_node(&args.title, args.details.as_deref(), &args.tag)?;
    let (difficulty, difficulty_source) = check_filing_flags(args)?;
    // The `new` word's domain suggestion (the wheel's suggest_domain): a
    // unique case-insensitive prefix match over the filed domains proposes
    // the full name and refuses until --domain spells it out or
    // --force-domain keeps the shorthand. Exact and unfamiliar pass through;
    // plain add has never suggested.
    if args.scoped_new && !args.force_domain {
        let graph = super::settings::graph_path();
        let domains: std::collections::BTreeSet<String> =
            match crate::graph_store::read_rows(&graph) {
                Ok(rows) => rows
                    .iter()
                    .filter_map(|r| r.get("domain").and_then(Value::as_str))
                    .map(String::from)
                    .collect(),
                Err(_) => Default::default(),
            };
        let q = args.domain.trim();
        if !q.is_empty() && !domains.contains(q) {
            let ql = q.to_lowercase();
            let hits: Vec<&String> = domains
                .iter()
                .filter(|d| d.to_lowercase().starts_with(&ql))
                .collect();
            if hits.len() == 1 {
                let m = hits[0];
                return Err(refused(
                    format!(
                        "fno backlog new: did you mean --domain {m}? Pass --domain {m} or add --force-domain to keep {:?}.",
                        args.domain
                    ),
                    2,
                ));
            }
        }
    }
    if args.details.is_some() && args.description.is_some() {
        return Err(refused(
            "Error: pass --details or --description, not both",
            1,
        ));
    }
    let details = args.details.clone().or_else(|| args.description.clone());
    let mut resolved_tags: Vec<String> = Vec::new();
    for t in &args.tag {
        resolved_tags.push(normalize_tag(t)?);
    }
    let mut dedup_tags: Vec<String> = Vec::new();
    for t in resolved_tags {
        if !dedup_tags.contains(&t) {
            dedup_tags.push(t);
        }
    }
    let (origin, origin_evidence_ref, refused_note) =
        stamp_request_origin(&args.source_kind, "idea", args.origin_evidence.as_deref());
    if args.source_kind == "operator_request" && origin != "operator_request" {
        return Err(refused(
            format!("Error: {}", refused_note.unwrap_or_default()),
            1,
        ));
    }

    // Store an absolute path so downstream detection finds matches. No
    // explicit --cwd: record the canonical main checkout, not os.getcwd().
    let cwd_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // The scope ladder: an explicit --project derives cwd from the work map
    // REGARDLESS of --unscoped (a named project is a stronger signal than the
    // auto-scope opt-out); --unscoped otherwise skips the git-root auto-scope.
    let mapped = args
        .project
        .as_deref()
        .and_then(super::settings::project_root);
    let (resolved_project, resolved_cwd): (Option<String>, Option<String>) =
        if args.unscoped && mapped.is_none() {
            (None, None)
        } else {
            let cwd: String = match (mapped, &args.cwd) {
                (Some(root), _) => root,
                (None, Some(cwd)) => {
                    let p = Path::new(cwd);
                    let joined = if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        cwd_root.join(p)
                    };
                    joined.to_string_lossy().into_owned()
                }
                // The default arm stamps the CONFIGURED checkout: the
                // caller's repo identity names the project through the work
                // map, not whatever clone the filer stood in.
                (None, None) => {
                    let caller_root = repo_root(&cwd_root);
                    match configured_checkout_for(&caller_root) {
                        Some((_, path)) => path,
                        None => caller_root,
                    }
                }
            };
            (
                args.project
                    .clone()
                    .or_else(|| detect_project(&PathBuf::from(&cwd))),
                Some(cwd),
            )
        };

    // A docs-type project is a markdown checkout: it cannot build code. When
    // the door auto-detects one (no --project, no --cwd), a code bug filed
    // from a docs session would land under the docs project and surface to
    // its lead's pick, which cannot build the code. Mint unscoped and ask
    // which project owns the node instead, mirroring the --audience ask hold.
    let docs_auto_project = if args.project.is_none() && args.cwd.is_none() {
        resolved_project
            .as_deref()
            .filter(|p| project_type(p).as_deref() == Some("docs"))
            .map(String::from)
    } else {
        None
    };
    let resolved_project = if docs_auto_project.is_some() {
        None
    } else {
        resolved_project
    };

    // One snapshot read feeds the fail-closed assertions, the mint, and the
    // mutation: an unresolvable assertion must leave the graph untouched. The
    // write cycle retries on conflict the way the keeper's op loop does: a
    // peer publish between this read and the lock re-runs the whole decision
    // body (mint, rollup resolution, related edges) over a fresh snapshot,
    // so two concurrent filings both persist.
    let graph = super::settings::graph_path();
    let mut retry = 0u8;
    // The filing session's identity, captured per retry and read after the
    // loop: the filing session's own think row rides on it. The initializer
    // is always overwritten before the first read (the capture runs in every
    // iteration, before any break), which is exactly the shape
    // unused_assignments names.
    #[allow(unused_assignments)]
    let mut filing_think: (Option<String>, Option<String>) = (None, None);
    // The audience has no default. An explicit --audience wins; a --parent create
    // carries the parent's scope and the receipt names the carry. Neither
    // refuses: the author names who the node serves or points at a parent
    // that already did.
    let mut scope_carried_from: Option<String> = None;
    // --audience ask: the who is undecided on purpose. The row stores audience?,
    // one question goes to the lead with the node linked, and the node
    // holds from dispatch until a scope lands (backlog_ready selection).
    let scope_ask = args.audience.as_deref().map(str::trim) == Some("ask");
    let effective_scope = if scope_ask {
        Some("audience?".to_string())
    } else {
        match args.audience.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => Some(s.to_string()),
            _ => {
                let parent_scope = args.parent.as_deref().and_then(|pid| {
                    crate::graph_store::read_rows(&graph).ok().and_then(|rows| {
                        rows.iter()
                            .find(|r| {
                                crate::backlog::question_intake::str_field(r, "id") == Some(pid)
                            })
                            .and_then(|r| crate::backlog::question_intake::str_field(r, "audience"))
                            .map(String::from)
                    })
                });
                match parent_scope {
                    Some(s) => {
                        scope_carried_from = args.parent.clone();
                        Some(s)
                    }
                    // A parent that names nobody: a user's project assumes,
                    // the fno repo asks.
                    None if !crate::test_delta::house_rules_apply(&filing_dir(args)) => {
                        eprintln!("assumed --audience internal");
                        Some("internal".to_string())
                    }
                    None => None,
                }
            }
        }
    };
    let project_id = resolved_project.as_deref().unwrap_or("fno");
    // A derived value of audience? (a --audience ask, a fork carry from a parent
    // whose scope is still undecided) is the undecided state: store scope?,
    // skip the job check; only the explicit --audience ask files the question.
    let undecided = effective_scope.as_deref() == Some("audience?");
    let scope: String = if undecided {
        "audience?".to_string()
    } else {
        match crate::backlog::audience::parse_audience_flag(
            effective_scope.as_deref(),
            project_id,
            "--audience",
        ) {
            Ok(s) => s,
            Err(e) => {
                // No audience was passed at all (and none carried from a
                // parent): point the refusal at --audience ask, never guess.
                let message = if effective_scope.is_none() {
                    "Error: --audience is required. Pass what the user or the plan names. If \
                     neither names it, pass --audience ask: the node files now and the operator \
                     answers. Never infer it from the code. Accepted: internal, customers, \
                     customer:<persona>. --scope is an accepted alias of --audience."
                        .to_string()
                } else {
                    format!("Error: {} --scope is an accepted alias of --audience.", e.0)
                };
                return Err(refused(message, 1));
            }
        }
    };
    if !undecided {
        if let Err(e) = crate::backlog::audience::validate_job(&scope, &args.job, project_id) {
            return Err(refused(format!("Error: {}", e.0), 1));
        }
    }
    let (minted, node, rollup_lines, dropped, source_node_id) = loop {
        retry += 1;
        let (base_version, snapshot) = crate::graph_store::read_snapshot(&graph)
            .map_err(|e| refused(format!("graph read failed: {e}"), 1))?;
        let rows: &[Value] = &snapshot.rows;
        let known_ids: std::collections::BTreeSet<String> = rows
            .iter()
            .filter_map(|r| r.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        if let Some(row) = reuse(rows) {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            return Ok(Born {
                id,
                reused: Some(row),
                number: None,
            });
        }

        // Fail closed BEFORE minting: an unresolvable assertion names the flag.
        let resolved_source_node: Option<String> = match &args.source_node {
            Some(token) => {
                let resolved = node_ref::resolve_asserted_id(token, rows, "--source-node", None)
                    .map_err(|e| refused(e.0, e.1))?;
                Some(resolved)
            }
            None => None,
        };

        let mut filing_resolution = None;
        if requires_epic_answer(
            args,
            super::rank_cli::agent_harness_writing_rank().is_some(),
        ) {
            let provisional = serde_json::json!({"id": "", "title": args.title,
                "type": args.type_, "project": project_id, "domain": args.domain});
            let resolution = autolink::resolve(&provisional, rows, None);
            if matches!(resolution.kind, "suggest" | "orphan") {
                let candidates = resolution
                    .candidates
                    .iter()
                    .map(|(id, score, _)| {
                        #[derive(serde::Deserialize, Default)]
                        struct Candidate {
                            #[serde(default)]
                            id: String,
                            #[serde(default)]
                            title: String,
                        }
                        let title = rows
                            .iter()
                            .filter_map(|row| serde_json::from_value::<Candidate>(row.clone()).ok())
                            .find(|row| row.id == *id)
                            .map(|row| row.title)
                            .unwrap_or_default();
                        format!("  {id} {score:.2} {title}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(refused(format!("Error: name an epic or explain why this stands alone. No id was minted.\n{candidates}\nUse --parent <id>, file a new small epic with fno backlog idea <title> --type epic --audience internal --why <goal>, or --no-epic \"<why it stands alone>\"."), 2));
            }
            filing_resolution = Some(resolution);
        }

        let minted = match &args.prefix {
            Some(word) => mint_node_id_prefixed(&known_ids, word).map_err(|e| refused(e, 1))?,
            None => mint_node_id(&known_ids).map_err(|e| refused(e, 1))?,
        };

        // Build the node (the builder's field set, byte-shaped like Python's).
        let now = crate::graph_store::now_isoformat();
        let provenance =
            session_provenance(&cwd_root, resolved_source_node.as_deref(), Some(&known_ids));
        let (
            source_session_id,
            source_harness,
            source_cwd,
            source_node_id,
            source_plan_path,
            dropped,
        ) = provenance;
        // Captured before the node json! consumes the pair: the filing
        // session's think row rides on it.
        filing_think = (source_session_id.clone(), source_harness.clone());
        // The creating session's registry row AT BIRTH: the lane facts the
        // activity feed's provenance view prints for a node_created row. A
        // session no registry row holds (a human filing by hand) reads as
        // absent, never guessed.
        let (source_model, source_effort, source_parent, source_team) = source_session_id
            .as_deref()
            .and_then(|sid| {
                let registry = crate::state::load_registry(
                    &crate::paths::AgentsHome::from_env().registry_json(),
                )
                .ok()?;
                registry
                    .entries
                    .iter()
                    .find(|e| e.harness_session_id.as_deref() == Some(sid))
                    .map(|e| {
                        (
                            e.model.clone(),
                            e.effort.clone(),
                            e.spawned_by_session.clone(),
                            e.role_level
                                .zip(e.role_scope.clone())
                                .map(|(level, scope)| format!("L{level} {scope}")),
                        )
                    })
            })
            .unwrap_or((None, None, None, None));
        let mut node = json!({
            "id": minted,
            "parent": args.parent,
            "orphan_ok": args.no_epic,
            "tags": dedup_tags,
            "title": args.title,
            "type": args.type_,
            "project": resolved_project,
            "audience": scope,
            "why": args.why,
            "done_means": args.done_means,
            "job": args.job,
            "cwd": resolved_cwd,
            // Plan-less birth: the derived status the Python write stored.
            "status": "idea",
            "priority": args.priority,
            "blocks_everything": args.blocks_everything,
            "difficulty": difficulty,
            "difficulty_history": [{"value": difficulty, "source": difficulty_source, "ts": now}],
            "domain": args.domain,
            "blocked_by": parse_blocker_list(args.blocked_by.as_deref()),
            "session_id": Value::Null,
            "locked_at": Value::Null,
            "completed_at": Value::Null,
            "has_brief": false,
            "roadmap_id": args.roadmap_id,
            "vision_path": args.vision_path,
            "details": details,
            "size": args.size,
            "batch": args.batch,
            "cost_usd": Value::Null,
            "cost_sessions": [],
            "plan_path": Value::Null,
            "pr_number": Value::Null,
            "pr_url": Value::Null,
            "merge_status": Value::Null,
            "created_at": now,
            // The `new` word's birth mark (node_builder.cmd_new stamped
            // source="fno-new"; plain add records null).
            "source": if args.scoped_new {
                Value::String("fno-new".to_string())
            } else {
                Value::Null
            },
            "source_kind": args.source_kind,
            "source_project": args.source_project,
            "source_inbox_msg": args.source_inbox_msg,
            "source_inbox_thread": args.source_inbox_thread,
            "artifact_url": Value::Null,
            "completion_note": Value::Null,
            // A --source-session-id flag (the `new` word's inbox provenance)
            // outranks the ambient walk's value.
            "source_session_id": args.source_session_id.clone().or(source_session_id),
            "source_harness": source_harness,
            "source_model": source_model,
            "source_effort": source_effort,
            "source_parent_session": source_parent,
            "source_team": source_team,
            "source_cwd": source_cwd,
            "source_node_id": source_node_id,
            "source_plan_path": source_plan_path,
            "request_origin": origin,
            "origin_evidence": origin_evidence_ref,
        });
        // A high-confidence audience or area guess lands with the birth; a
        // low one waits on the `admin backfill-tags` review list.
        for g in super::tags::classify(&node) {
            if g.confidence == super::tags::Confidence::High {
                if let Some(tags) = node.pointer_mut("/tags").and_then(Value::as_array_mut) {
                    tags.push(json!(g.tag));
                }
            }
        }

        // Refuse a birth --parent that cannot hold the child; the scope and
        // lenient pass-through cases are named in strand.birth_parent_refusal.
        if let Some(parent) = &args.parent {
            if let Some(message) = birth_parent_refusal(rows, &node, parent) {
                return Err(refused(message, 1));
            }
        }

        let resolution = filing_resolution.unwrap_or_else(|| autolink::resolve(&node, rows, None));
        let rollup_lines = autolink::apply_resolution(&mut node, rows, resolution);
        let mut working = rows.to_vec();
        working.push(node.clone());

        // The symmetric related edges, resolved against the mint's own snapshot
        // (self-references refuse with the flag's name).
        if !args.related.is_empty() {
            let mut tokens: Vec<String> = Vec::new();
            for token in parse_blocker_list_args(&args.related) {
                let resolved =
                    node_ref::resolve_asserted_id(&token, &working, "--related", Some(&minted))
                        .map_err(|e| refused(e.0, e.1))?;
                tokens.push(resolved);
            }
            let _ = crate::graph_keeper::set_related(&mut working, &minted, &tokens);
        }

        // The shared write pipeline recomputes statuses across the graph on
        // every commit (a plan-less filing's stored status lands as idea), the
        // same recompute commit_rows_via_store ran.
        crate::graph_store::recompute_statuses_with_plan_rungs(&mut working, None);
        match crate::graph_store::locked_mutate_snapshot(
            &graph,
            crate::graph_store::MutateInput {
                entries: working,
                canonical_path: None,
                base_version,
                plan_rungs: None,
            },
            snapshot,
            crate::graph_store::DEFAULT_LOCK_TIMEOUT,
        ) {
            Ok(_) => break (minted, node, rollup_lines, dropped, source_node_id),
            Err(crate::graph_store::StoreError::Conflict) if retry < 5 => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(refused(format!("graph write failed: {e}"), 1)),
        }
    };

    // The creation vote lands right after the write, before the receipts.
    if let Some(evidence) = &args.evidence {
        append_creation_vote(&graph, &minted, evidence);
    }
    // stderr, not stdout: stdout is a machine-readable JSON payload callers
    // pipe through jq. Every receipt here is advisory human output.
    for line in &rollup_lines {
        super::receipt::emit_line_to(std::io::stderr(), line);
    }
    // The scope receipt: a carried value always says so, an explicit value
    // never reads as carried.
    if let Some(parent) = &scope_carried_from {
        super::receipt::emit_line_to(
            std::io::stderr(),
            &format!("audience: carried {scope} from {parent}"),
        );
    } else {
        super::receipt::emit_line_to(std::io::stderr(), &format!("audience: {scope}"));
    }
    // --audience ask: one question to the lead, the node linked, one per node.
    // The question rides a full question file: the intake refuses flag-only
    // options (they carry no What happens next), so the ask generates the
    // sections itself from what the create door knows.
    if scope_ask {
        let ask_file = crate::outstanding_cmds::question_file_text(
            crate::outstanding_cmds::QuestionFile {
                question: "Which customer does the node serve?",
                options: &[
                    ("internal", "the node records audience internal and leaves the hold"),
                    ("customers", "the node serves every customer persona of this project"),
                    ("customer:<persona>", "name the persona file under profile/customers and the job it serves"),
                ],
                blocked_because: "the node holds at audience? and no live dispatcher takes it until the audience is set",
                rationale: "the create door refuses a default: each record names who it serves, and these are the three audiences it accepts",
                downside: "the question waits on the operator and the node stays off the dispatch lane meanwhile",
                recommend: 1,
                recommend_why: "internal, when the node is this project's own operation; name the persona otherwise",
                not_thought_through: "whether the named persona file exists; the update door checks that when the audience is set",
                tried: "the create door has no default to offer: the who is genuinely undecided at filing time",
                evidence: "the create door minted the node at audience? and filed this question",
                reversible: "yes",
                meanwhile: "the node stays on the board at audience?; everything but dispatch keeps moving",
            },
        );
        match crate::outstanding_cmds::file_ask(
            crate::outstanding_cmds::AskFiling {
                text: ask_file,
                template: false,
                ask: Some(format!("fno backlog update {minted} audience=<audience>")),
                options: Vec::new(),
                blocks: vec![minted.clone()],
                node: Some(minted.clone()),
                subject: Some(format!("audience ask for {minted}")),
                // The ask itself serves this project's own operation.
                audience: Some("internal".to_string()),
                why: args.why.clone(),
                job: Vec::new(),
                images: Vec::new(),
            },
            &cwd_root,
        ) {
            (0, Some(qid)) => {
                super::receipt::emit_line_to(
                    std::io::stderr(),
                    &format!(
                        "audience: ask filed {qid}; held from dispatch until the audience is set"
                    ),
                );
            }
            (code, _) => {
                super::receipt::emit_line_to(
                    std::io::stderr(),
                    &format!(
                        "audience: ask filing exited {code}; the node still holds at audience?"
                    ),
                );
            }
        }
    }
    // A docs-type auto-detection mints the node unscoped and asks which
    // project owns it, mirroring the --audience ask hold. The unscoped node
    // is invisible to a project pick until the answer names a project.
    if let Some(docs_project) = &docs_auto_project {
        let ask_file = crate::outstanding_cmds::question_file_text(
            crate::outstanding_cmds::QuestionFile {
                question: "Which project does this node belong to?",
                options: &[
                    (docs_project.as_str(), "the node is about the docs site in this checkout"),
                    ("fno", "the node is a bug or feature in the fno code"),
                ],
                blocked_because: "the node mints unscoped and no project lead picks it until the owner is named",
                rationale: "a docs-type checkout cannot build code; a code bug filed from a docs session must not land under the docs project",
                downside: "the question waits on the operator and the node stays unscoped meanwhile",
                recommend: 1,
                recommend_why: "fno when the node is a bug in the fno code; the docs project when it is about the docs site",
                not_thought_through: "which other configured projects exist; the answer names one",
                tried: "the create door cannot tell a docs-site idea from a code bug at filing time",
                evidence: "the auto-detected project is a docs-type checkout and the node was filed from it",
                reversible: "yes",
                meanwhile: "the node stays unscoped; everything but project routing keeps moving",
            },
        );
        match crate::outstanding_cmds::file_ask(
            crate::outstanding_cmds::AskFiling {
                text: ask_file,
                template: false,
                ask: Some(format!("fno backlog update {minted} project=<name>")),
                options: Vec::new(),
                blocks: vec![minted.clone()],
                node: Some(minted.clone()),
                subject: Some(format!("project ask for {minted}")),
                // The ask itself serves this project's own operation.
                audience: Some("internal".to_string()),
                why: args.why.clone(),
                job: Vec::new(),
                images: Vec::new(),
            },
            &cwd_root,
        ) {
            (0, Some(qid)) => {
                super::receipt::emit_line_to(
                    std::io::stderr(),
                    &format!(
                        "project: docs-type auto-detection '{docs_project}'; ask filed {qid}; the node mints unscoped until the owner is named"
                    ),
                );
            }
            (code, _) => {
                super::receipt::emit_line_to(
                    std::io::stderr(),
                    &format!("project: ask filing exited {code}; the node still mints unscoped"),
                );
            }
        }
    }
    // Name a captured origin on stderr. Silent when no signal existed at
    // all, never silent when one was found and rejected.
    if let Some(dropped) = &dropped {
        eprintln!("origin: dropped '{dropped}' (not in graph); filed with no origin");
    } else if let Some(sid) = &source_node_id {
        eprintln!("origin: {sid}");
    }
    // The filing session's own think row: the node's sessions[] shows what
    // the filing looked like from inside, with started_at at the session's
    // first user turn. Strictly best-effort - never fails the filing.
    if let (Some(sid), Some(harness)) = (&filing_think.0, &filing_think.1) {
        append_filing_think_row(&graph, &minted, harness, sid);
    }
    // Filing-time dedup net, fresh read, non-fatal. The corpus adds the
    // archived residents: a shipped done node is the answer to a duplicate.
    {
        if let Ok(mut post_rows) = crate::graph_store::read_rows(&graph) {
            // The pydantic read derives the single-entry status; the dedup
            // lines name the same derived word the live readers present.
            for row in post_rows.iter_mut() {
                if let Some(obj) = row.as_object_mut() {
                    let derived = derive_status(obj, &graph);
                    obj.insert("status".into(), Value::String(derived));
                }
            }
            if let Some(born) = post_rows
                .iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(minted.as_str()))
            {
                warn_similar_nodes(born, &post_rows, &minted);
            }
        }
    }
    // Born-with-why, gate-first and strictly non-fatal.
    let _ = birth::on_node_born(&graph, &node, None);
    // Repaint the new child's ancestors so a parent rollup reflects the
    // birth immediately (a plan-less idea still counts toward children_total).
    if let Some(parent) = node.get("parent").and_then(Value::as_str) {
        if !parent.is_empty() {
            if let Ok(rows_now) = crate::graph_store::read_rows(&graph) {
                crate::plan_doc::project::project_graph_nodes(
                    &rows_now,
                    std::slice::from_ref(&minted),
                    None,
                    None,
                    None,
                    None,
                );
            }
        }
    }
    // The read-back guard: a write the store cannot confirm is an error. The
    // arms split a failed read from a read that worked and found the row
    // gone: the first is a store fault, the second means the write did not
    // land, which under a shared backlog is a refused flush's take-back.
    match crate::graph_store::read_rows_where(
        &graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(vec![minted.clone()]),
                ..Default::default()
            },
            with_blockers: true,
            ..Default::default()
        },
    ) {
        Err(error) => {
            return Err(refused(
                format!(
                    "Error: filed {minted} but the read-back failed: {error}; verify before re-filing"
                ),
                1,
            ));
        }
        Ok(rows) => match rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(minted.as_str()))
        {
            Some(row) if !row.is_null() => {}
            _ => {
                // The read worked and found no (live) row: the write did not
                // land. Under a shared backlog, a refused flush takes rows
                // back; point the operator at the audit table.
                let at = crate::backlog::open(&graph).ok().and_then(|connection| {
                    connection
                        .query_row("SELECT MAX(at) FROM backlog_refused", [], |r| {
                            r.get::<_, Option<i64>>(0)
                        })
                        .ok()
                });
                let share_hint = match crate::store_remote::share_backlog() {
                    Ok(Some(_)) => format!(
                        " A refused shared-backlog flush takes rows back; run `fno agent claim backlog sync` and inspect backlog_refused{}.",
                        at.flatten()
                            .map(|ms| format!(
                                " (last refusal {})",
                                chrono::DateTime::from_timestamp_millis(ms)
                                    .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                                    .unwrap_or_else(|| format!("{ms} ms"))
                            ))
                            .unwrap_or_default()
                    ),
                    _ => String::new(),
                };
                return Err(refused(
                    format!(
                        "Error: filed {minted} but it does not read back from the store; the write did not land.{share_hint}"
                    ),
                    1,
                ));
            }
        },
    }
    // The receipt's short number, minted in step with the filing so the
    // filer leaves with it. Advisory: any failure reads None, the receipt
    // stays hash-only, and the daemon beat mints the same key as a no-op.
    let number =
        crate::numbers::mint_now(&graph, &format!("{}{minted}", crate::numbers::NODE_KIND));
    if args.difficulty.is_none() {
        eprintln!("{}", defaulted_difficulty_warning(&minted));
    }
    Ok(Born {
        id: minted,
        reused: None,
        number,
    })
}

/// The one think row an `idea` filing appends for the session that filed the
/// node: started_at at that session's first user turn, ended_at at the
/// filing time. When the transcript cannot be read, both stamps are the
/// filing time and the receipt says so. Best-effort end to end: a refused
/// row or an unreadable transcript never fails the filing that already
/// landed.
fn append_filing_think_row(graph: &Path, node_id: &str, harness: &str, sid: &str) {
    let ended = crate::graph_store::now_isoformat();
    let (started, basis) = match super::super::session_backfill::first_user_turn(harness, sid) {
        Some(ts) => {
            let basis = format!("first turn {ts}");
            (ts, basis)
        }
        None => (
            ended.clone(),
            "transcript unreadable; started_at = filing time".to_string(),
        ),
    };
    let row = match crate::graph_keeper::session_row(
        "think",
        harness,
        sid,
        None,
        Some(&started),
        Some(&ended),
        None,
        None,
        None,
    ) {
        Ok(row) => row,
        Err(e) => {
            eprintln!(
                "session: think row refused for {harness}:{sid} ({e}); the node stands without it"
            );
            return;
        }
    };
    let appended = crate::backlog::mutate_single_row(graph, "session_append", |rows| {
        crate::graph_keeper::session_append(rows, node_id, row.clone())
            .map(|(found, _added)| found)
            .map_err(|e| e.to_string())
    });
    match appended {
        Ok(true) => eprintln!("session: think {harness}:{sid} on {node_id} ({basis})"),
        Ok(false) => eprintln!("session: think row skipped; {node_id} not found on rewrite"),
        Err(e) => eprintln!("session: think row failed, the node stands without it: {e}"),
    }
}

/// The single-entry status ladder the Python model derives on every read:
/// terminal fields, then PR, blockers, lock, then the plan rung (no plan ->
/// idea; unreadable plan or a plan-side terminal -> ready; design -> design).
pub(crate) fn derive_status(entry: &serde_json::Map<String, Value>, _graph: &Path) -> String {
    if entry.get("completed_at").is_some_and(|v| !v.is_null()) {
        return "done".into();
    }
    if entry.get("superseded_by").is_some_and(|v| !v.is_null()) {
        return "superseded".into();
    }
    if entry.get("deferred_at").is_some_and(|v| !v.is_null()) {
        return "deferred".into();
    }
    if entry.get("pr_number").is_some_and(|v| !v.is_null()) {
        return "in_review".into();
    }
    if entry
        .get("blocked_by")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return "blocked".into();
    }
    if ["locked_by", "session_id"].iter().any(|k| {
        entry
            .get(*k)
            .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
    }) {
        return "in_progress".into();
    }
    let Some(plan_path) = entry
        .get("plan_path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
    else {
        return "idea".into();
    };
    let resolved = match Path::new(plan_path).is_absolute() {
        true => PathBuf::from(plan_path),
        false => {
            let cwd = entry.get("cwd").and_then(Value::as_str).unwrap_or_default();
            if cwd.is_empty() {
                // Repo-relative with no anchor: cannot tell, fail open.
                return "ready".into();
            }
            Path::new(cwd).join(plan_path)
        }
    };
    let Ok(text) = std::fs::read_to_string(&resolved) else {
        return "ready".into();
    };
    match plan_frontmatter_status(&text) {
        Some(word) => match word.as_str() {
            "design" => "design".into(),
            "idea" => "idea".into(),
            // Plan-side terminals map to ready: graph truth for those is
            // completed_at/pr_number/superseded_by, never the doc itself.
            _ => "ready".into(),
        },
        // Readable, but declares no status: ready, the pre-ladder answer.
        None => "ready".into(),
    }
}

/// The first `status:` scalar in a leading frontmatter block, if any.
fn plan_frontmatter_status(text: &str) -> Option<String> {
    let mut in_block = false;
    for line in text.lines() {
        let lead = line.trim();
        if lead == "---" {
            if in_block {
                break;
            }
            in_block = true;
            continue;
        }
        if in_block {
            if let Some(rest) = lead.strip_prefix("status:") {
                let value = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string();
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// Refusal line for a birth `--parent` that cannot hold the child, else
/// None. A closed parent refuses because the healers clear that edge after
/// birth; an unresolvable parent keeps the lenient birth pass-through.
fn birth_parent_refusal(entries: &[Value], node: &Value, parent: &str) -> Option<String> {
    const EPIC_NEST_MAX_DEPTH: usize = 2;
    let target = node_ref::find_node(entries, parent)?;
    let status = target
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(status, "done" | "superseded" | "deferred") {
        return Some(format!(
            "Error: --parent {} is {status}; the next reconcile re-parents children of closed \
             nodes, so the edge would not survive. File under a live parent, or without --parent.",
            target.get("id").and_then(Value::as_str).unwrap_or_default()
        ));
    }
    if node_ref::would_exceed_epic_depth(entries, node, target) {
        return Some(format!(
            "Error: parenting epic {} under {} exceeds the {EPIC_NEST_MAX_DEPTH}-level cap \
             (mission -> epic -> leaf); an epic nests only under a mission",
            node.get("id").and_then(Value::as_str).unwrap_or_default(),
            target.get("id").and_then(Value::as_str).unwrap_or_default()
        ));
    }
    None
}

fn parse_blocker_list_args(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for v in values {
        for token in v.split(',') {
            let t = token.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "create_cli_tests.rs"]
mod tests;

fn parse_blocker_list(value: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(v) = value {
        for token in v.split(',') {
            let t = token.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

/// The holder of a live/suspect `node:<id>` claim, else None. A suspect
/// claim (TTL unexpired, pid dead) still belongs to its session, so it
/// counts as a worker here too.
pub(crate) fn live_worker(node_id: &str) -> Option<String> {
    let key = format!("node:{node_id}");
    let (state, record) = crate::claims::status(&key, None);
    match state {
        crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect => {
            record.map(|r| r.holder)
        }
        _ => None,
    }
}

/// The idea-only flag tail on top of add's surface: wave filing, the fold
/// gate's escape, and the JSON receipt.
#[derive(Debug, Default)]
pub struct IdeaArgs {
    pub add: AddArgs,
    pub wave_of: Option<String>,
    pub separate: bool,
    /// `--peer <id>`: file anyway and join the new node to an existing one
    /// filed for the same outcome (the symmetric `related` edge).
    pub peer: Vec<String>,
    pub json_out: bool,
    pub details_file: Option<String>,
    /// The tail as the caller typed it, so a receipt can print it back.
    pub typed: Vec<String>,
}

pub enum ParsedIdea {
    Args(IdeaArgs),
    Refusal { message: String, exit: i32 },
    Help,
}

pub fn parse_idea(tail: &[String]) -> ParsedIdea {
    let mut idea = IdeaArgs {
        typed: tail.to_vec(),
        ..Default::default()
    };
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tail.len() {
        let arg = tail[i].as_str();
        match arg {
            "--wave-of" => {
                let Some(v) = tail.get(i + 1) else {
                    return ParsedIdea::Refusal {
                        message: "Error: Option '--wave-of' requires an argument".into(),
                        exit: 2,
                    };
                };
                idea.wave_of = Some(v.clone());
                i += 2;
            }
            "--separate" => {
                idea.separate = true;
                i += 1;
            }
            "--peer" => {
                let Some(v) = tail.get(i + 1) else {
                    return ParsedIdea::Refusal {
                        message: "Error: Option '--peer' requires an argument".into(),
                        exit: 2,
                    };
                };
                idea.peer.extend(parse_blocker_list(Some(v.as_str())));
                i += 2;
            }
            "--json" | "-J" => {
                idea.json_out = true;
                i += 1;
            }
            "--details-file" => {
                let Some(v) = tail.get(i + 1) else {
                    return ParsedIdea::Refusal {
                        message: "Error: Option '--details-file' requires an argument".into(),
                        exit: 2,
                    };
                };
                idea.details_file = Some(v.clone());
                i += 2;
            }
            _ => {
                rest.push(tail[i].clone());
                i += 1;
            }
        }
    }
    match parse(&rest) {
        ParsedAdd::Help => ParsedIdea::Help,
        ParsedAdd::Refusal { message, exit } => ParsedIdea::Refusal { message, exit },
        ParsedAdd::Args(add) => {
            idea.add = add;
            ParsedIdea::Args(idea)
        }
    }
}

/// shlex.quote: wrap in single quotes when the token is not shell-safe.
fn shlex_quote(token: &str) -> String {
    if !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_%+=:,@./-".contains(&b))
    {
        return token.to_string();
    }
    format!("'{}'", token.replace('\'', "'\\''"))
}

/// The caller's command again, to paste as printed: every typed argument
/// except the flags in `drop` (long names), then `extra`. `--details-file -`
/// becomes `--details <text>`, because a rerun has no stdin to read.
fn idea_command(typed: &[String], drop: &[&str], details: Option<&str>, extra: &[&str]) -> String {
    let mut out: Vec<String> = vec!["fno backlog idea".to_string()];
    let mut tokens = typed.iter();
    while let Some(arg) = tokens.next() {
        let name = flag_name(arg).unwrap_or(arg);
        let takes_value =
            flag_name(arg).is_some() || matches!(name, "--wave-of" | "--peer" | "--details-file");
        let value = if takes_value { tokens.next() } else { None };
        if drop.contains(&name) {
            continue;
        }
        match (name, value) {
            ("--details-file", Some(v)) if v == "-" => {
                out.push("--details".to_string());
                out.push(shlex_quote(details.unwrap_or("")));
            }
            _ => {
                out.push(shlex_quote(arg));
                out.extend(value.map(|v| shlex_quote(v)));
            }
        }
    }
    out.extend(extra.iter().map(|e| shlex_quote(e)));
    out.join(" ")
}

/// Flags a wave note refuses (it files no node), plus the fold doors.
const WAVE_DROPS: &[&str] = &[
    "--blocked-by",
    "--parent",
    "--no-epic",
    "--roadmap-id",
    "--vision-path",
    "--project",
    "--cwd",
    "--size",
    "--batch",
    "--related",
    "--type",
    "--priority",
    "--peer",
    "--wave-of",
    "--separate",
];

/// Flags the two "file it" doors replace.
const DOOR_DROPS: &[&str] = &["--peer", "--wave-of", "--separate"];

/// Append the wave note to the target's progress_notes under one locked
/// write, with the keeper's same terminal and missing-target refusals.
fn file_wave(
    json_out: bool,
    target_id: &str,
    title: &str,
    body: Option<&str>,
    difficulty: &str,
    source_node: Option<&str>,
) -> Result<(), Refusal> {
    let text = body.unwrap_or(title).to_string();
    let mut source = source_node
        .map(str::to_string)
        .or_else(|| std::env::var("FNO_NODE").ok())
        .unwrap_or_else(|| "fno backlog idea".to_string());
    if source.trim().is_empty() {
        source = "fno backlog idea".to_string();
    }
    let note = json!({
        "ts": crate::graph_store::now_isoformat(),
        "kind": "wave",
        "title": title,
        "details": body,
        "difficulty": difficulty,
        "source": source,
        "text": text,
    });
    let graph = super::settings::graph_path();
    let run = || -> Result<(), String> {
        let base_version = crate::graph_store::base_version(&graph).map_err(|e| e.to_string())?;
        let mut entries = crate::graph_store::read_rows(&graph).map_err(|e| e.to_string())?;
        let Some(idx) = entries
            .iter()
            .position(|r| r.get("id").and_then(Value::as_str) == Some(target_id))
        else {
            return Err(format!("no node resolves to '{target_id}'"));
        };
        {
            let obj = entries[idx].as_object_mut().expect("row is an object");
            let stored_done = matches!(
                obj.get("status").and_then(Value::as_str),
                Some("done") | Some("superseded")
            );
            let completed = obj
                .get("completed_at")
                .map(|v| !v.is_null())
                .unwrap_or(false);
            if stored_done || completed {
                return Err(format!("wave target '{target_id}' is terminal"));
            }
            let notes = obj
                .entry("progress_notes".to_string())
                .or_insert_with(|| Value::Array(vec![]));
            if !notes.is_array() {
                *notes = Value::Array(vec![]);
            }
            notes
                .as_array_mut()
                .expect("just made an array")
                .push(note.clone());
        }
        // The same plan-rung map _run_op rides: locked_mutate's ladder write
        // is skipped when no map is supplied, and the wave append must land
        // the derived status (a live wave node reads back status: idea). The
        // map rides MutateInput, so locked_mutate recomputes and takes the
        // curation pre-image from the derived status (no touched_at stamp).
        let mut plan_rungs = std::collections::BTreeMap::new();
        for e in entries.iter() {
            let Some(id) = e.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(plan_path) = e.get("plan_path").and_then(Value::as_str) else {
                continue;
            };
            if let Ok(text) = std::fs::read_to_string(plan_path) {
                if let Some(status) = plan_frontmatter_status(&text) {
                    plan_rungs.insert(id.to_string(), status);
                }
            }
        }
        crate::graph_store::locked_mutate(
            &graph,
            crate::graph_store::MutateInput {
                entries,
                canonical_path: None,
                base_version,
                plan_rungs: Some(plan_rungs),
            },
            crate::graph_store::DEFAULT_LOCK_TIMEOUT,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    };
    let char_count = text.chars().count();
    run().map_err(|e| refused(format!("Error: {e}"), 2))?;
    // The receipt prints only after a read-back confirms the note landed:
    // an op that reports success without persisting is a refusal, never a
    // folded-as-wave receipt (the Python leg's _confirm_note_landed).
    let readback = crate::graph_store::read_rows_where(
        &graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(vec![target_id.to_string()]),
                ..Default::default()
            },
            with_blockers: true,
            ..Default::default()
        },
    )
    .ok()
    .and_then(|rows| {
        rows.iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(target_id))
            .cloned()
    });
    let landed = readback
        .as_ref()
        .and_then(|row| row.get("progress_notes"))
        .and_then(Value::as_array)
        .map(|notes| notes.iter().any(|n| n.get("ts") == note.get("ts")))
        .unwrap_or(false);
    if readback.is_none() {
        return Err(refused(
            "Error: wave append reported success but the read-back could not confirm it \
             (store read failed); verify the target before retrying",
            2,
        ));
    }
    if !landed {
        return Err(refused(
            format!(
                "Error: wave append reported success but the note is not in the published \
                 target ('{target_id}' read back without it); the write did not land"
            ),
            2,
        ));
    }
    if json_out {
        println!(
            "{}",
            super::render::py_json_pretty(&json!({
                "outcome": "wave",
                "node_id": target_id,
                "note": note,
                "minted_id": Value::Null,
            }))
        );
    } else {
        println!("wave note appended to {target_id} progress_notes ({char_count} chars); no node minted. Read it: fno backlog get {target_id}. It stays open until disposed, and lists once the host closes: fno backlog wave-notes");
    }
    Ok(())
}

// -- idea: the pre-mint fold gate (A8) and wave filing (A9) --

fn stdin_is_interactive() -> bool {
    // SAFETY: isatty only reads the descriptor's mode, like law_match.rs.
    unsafe { libc::isatty(0) == 1 }
}

/// discovery._PATH_RE: a slash-bearing path token not preceded by an
/// identifier character. The regex crate has no lookbehind, so the scan is
/// hand-rolled over the same ASCII classes, leftmost-longest, non-overlapping.
fn path_spans(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let is_class = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'-';
    let mut out = Vec::new();
    let n = b.len();
    let mut start = 0;
    while start < n {
        if !is_class(b[start])
            || (start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_'))
        {
            start += 1;
            continue;
        }
        let mut pos = start;
        let mut segments = 0usize;
        loop {
            let seg_start = pos;
            while pos < n && is_class(b[pos]) {
                pos += 1;
            }
            if pos == seg_start || pos >= n || b[pos] != b'/' {
                pos = seg_start;
                break;
            }
            pos += 1;
            segments += 1;
        }
        if segments == 0 {
            start += 1;
            continue;
        }
        let tail_start = pos;
        while pos < n && is_class(b[pos]) {
            pos += 1;
        }
        if pos == tail_start {
            start += 1;
            continue;
        }
        out.push((start, pos));
        start = pos;
    }
    out
}

/// Drop fenced code blocks and quoted spans (a quoted path is something the
/// filer read, not a surface they touch), then lift the path tokens.
pub(crate) fn filing_paths(text: &str) -> Vec<String> {
    let mut cleaned = text.to_string();
    // ```.*?``` (dotall): collapse each fence pair.
    while let Some(open) = cleaned.find("```") {
        let Some(close_rel) = cleaned[open + 3..].find("```") else {
            cleaned.replace_range(open.., " ");
            break;
        };
        let close = open + 3 + close_rel + 3;
        cleaned.replace_range(open..close, " ");
    }
    // (?<![A-Za-z0-9])(['\"])[^'\"\n]*\1(?![A-Za-z0-9]): one span at a
    // time, same quote both ends, no quote or newline inside.
    loop {
        let bytes = cleaned.as_bytes();
        let mut hit: Option<(usize, usize)> = None;
        for q in 0..bytes.len() {
            let quote = bytes[q];
            if quote != b'\'' && quote != b'"' {
                continue;
            }
            if q > 0 && (bytes[q - 1].is_ascii_alphanumeric()) {
                continue;
            }
            let Some(rel) = bytes[q + 1..]
                .iter()
                .position(|&c| c == quote || c == b'\n')
            else {
                continue;
            };
            if rel == 0 {
                continue; // empty span: * matches at least one char
            }
            let end_quote = q + 1 + rel;
            if bytes[end_quote] != quote {
                continue; // hit a newline first
            }
            match bytes.get(end_quote + 1) {
                Some(c) if c.is_ascii_alphanumeric() => continue,
                _ => {}
            }
            hit = Some((q, end_quote + 1));
            break;
        }
        let Some((s, e)) = hit else { break };
        cleaned.replace_range(s..e, " ");
    }
    path_spans(&cleaned)
        .into_iter()
        .map(|(s, e)| cleaned[s..e].to_string())
        .collect()
}

fn strip_path_cell(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Trailing parenthetical annotation: `path (template)` -> `path`.
    if let Some(open) = s.rfind('(') {
        if s.ends_with(')') && !s[open + 1..s.len() - 1].contains('(') {
            let head = s[..open].trim_end().to_string();
            s = head;
        }
    }
    s = s.replace('`', "").trim().to_string();
    // Trailing line suffix: `path.py:42` or `path.py:42-90` -> `path.py`.
    let byte_len = s.len();
    let mut cut = byte_len;
    let b = s.as_bytes();
    // scan back over digits, then an optional -digits, then the colon
    let mut i = b.len();
    while i > 0 && b[i - 1].is_ascii_digit() {
        i -= 1;
    }
    if i < b.len() && i > 0 && b[i - 1] == b'-' {
        let mut j = i - 1;
        while j > 0 && b[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < i - 1 && j > 0 && b[j - 1] == b':' {
            cut = j - 1;
        }
    } else if i < b.len() && i > 0 && b[i - 1] == b':' {
        cut = i - 1;
    }
    if cut < byte_len {
        s.truncate(cut);
    }
    s
}

fn is_separator_row(line: &str) -> bool {
    // ^\|[\s:|-]+\|[\s:|-]*$
    let b = line.as_bytes();
    if b.first() != Some(&b'|') {
        return false;
    }
    let mut i = 1;
    let mut seen = 0;
    while i < b.len() && b[i] != b'|' {
        if !(b[i].is_ascii_whitespace() || b[i] == b':' || b[i] == b'|' || b[i] == b'-') {
            return false;
        }
        seen += 1;
        i += 1;
    }
    if seen == 0 || i >= b.len() {
        return false;
    }
    i += 1; // the second '|'
    while i < b.len() {
        if !(b[i].is_ascii_whitespace() || b[i] == b':' || b[i] == b'|' || b[i] == b'-') {
            return false;
        }
        i += 1;
    }
    true
}

fn looks_like_separator_prefix(line: &str) -> bool {
    // ^\|[\s:|-]+\|
    let b = line.as_bytes();
    if b.first() != Some(&b'|') {
        return false;
    }
    let mut i = 1;
    let mut seen = 0;
    while i < b.len() && b[i] != b'|' {
        if !(b[i].is_ascii_whitespace() || b[i] == b':' || b[i] == b'|' || b[i] == b'-') {
            return false;
        }
        seen += 1;
        i += 1;
    }
    seen > 0 && i < b.len() && b[i] == b'|'
}

const FILE_HEADINGS: [&str; 5] = [
    "files to modify",
    "files to change",
    "files touched",
    "file ownership map",
    "files",
];

fn extract_files_from_section(lines: &[&str], heading_index: usize) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    let mut saw_header = false;
    let mut saw_separator = false;
    for line in lines.iter().skip(heading_index + 1) {
        let stripped = line.trim();
        if stripped.starts_with("##") {
            break;
        }
        if !stripped.starts_with('|') || is_separator_row(stripped) {
            if saw_header && saw_separator && stripped.is_empty() {
                saw_header = false;
                saw_separator = false;
            }
            continue;
        }
        if !saw_header {
            saw_header = true;
            continue;
        }
        if !saw_separator {
            if looks_like_separator_prefix(stripped) {
                saw_separator = true;
                continue;
            }
            saw_separator = true; // tolerate a missing separator; fall through
        }
        let body = stripped.trim_matches('|');
        let Some(cell) = body.split('|').next() else {
            continue;
        };
        let cell = strip_path_cell(cell);
        if !cell.is_empty() && !files.contains(&cell) {
            files.push(cell);
        }
    }
    files
}

fn scan_one_plan(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        eprintln!("Warning: collision parser cannot read {path:?}");
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Vec<String> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let stripped = line.trim();
        if !stripped.starts_with("##") {
            continue;
        }
        let heading = stripped.trim_start_matches('#').trim().to_lowercase();
        if FILE_HEADINGS.iter().any(|h| heading.starts_with(h)) {
            for f in extract_files_from_section(&lines, idx) {
                if !found.contains(&f) {
                    found.push(f);
                }
            }
        }
    }
    found
}

/// collision.parse_files_to_modify: the plan's declared file surface. A
/// folder plan spreads its tables across 00-INDEX.md and the phase files.
fn parse_files_to_modify(plan_path: &Path) -> Vec<String> {
    if plan_path.is_dir() {
        let mut found: Vec<String> = Vec::new();
        let mut children: Vec<PathBuf> = std::fs::read_dir(plan_path)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().map(|x| x == "md").unwrap_or(false))
                    .collect()
            })
            .unwrap_or_default();
        children.sort();
        for child in children {
            for f in scan_one_plan(&child) {
                if !found.contains(&f) {
                    found.push(f);
                }
            }
        }
        return found;
    }
    if !plan_path.exists() {
        return Vec::new();
    }
    scan_one_plan(plan_path)
}

/// discovery.candidates over the filing pool: union the FTS lane with
/// relatedness recall, ranked by relatedness score. `limit=5` here, matching
/// the Python fold gate.
fn discovery_candidates(
    title: &str,
    details: &str,
    pool: &[Value],
    graph: &Path,
    limit: usize,
) -> (Vec<(String, f64, String, Vec<String>)>, Option<String>) {
    let mut by_id: std::collections::BTreeMap<String, &Value> = std::collections::BTreeMap::new();
    for e in pool {
        if let Some(id) = e.get("id").and_then(Value::as_str) {
            by_id.insert(id.to_string(), e);
        }
    }
    let query = [title, details]
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let mut fts_ids: Vec<String> = Vec::new();
    let mut warning: Option<String> = None;
    if query.is_empty() {
        warning = Some(
            "graph entries were injected without the graph file; \
             the fts lane is unavailable"
                .to_string(),
        );
    } else {
        match super::search::search(&super::api::Store::new(graph), &query, None) {
            Ok(ids) => {
                for id in ids {
                    if by_id.contains_key(&id) && !fts_ids.contains(&id) {
                        fts_ids.push(id);
                    }
                }
            }
            // Golden captures ran with the FTS cache present, so the exact
            // degraded wording is unpinned; the shape mirrors Python's str(exc).
            Err(err) => warning = Some(err.0),
        }
    }
    let mut incoming = Map::new();
    incoming.insert("id".into(), json!("__incoming__"));
    incoming.insert("title".into(), json!(title));
    incoming.insert("details".into(), json!(details));
    incoming.insert("domain".into(), json!("code"));
    let incoming = Value::Object(incoming);
    let related_rows = relatedness::similar_nodes(&incoming, pool, usize::MAX, None);
    let mut all: Vec<(String, f64, String, Vec<String>)> = Vec::new();
    for (id, score, reason) in related_rows {
        if !by_id.contains_key(&id) {
            continue;
        }
        all.push((id, score, reason, vec!["relatedness".into()]));
    }
    for id in &fts_ids {
        if let Some(entry) = by_id.get(id) {
            if all.iter().any(|(eid, _, _, _)| eid == id) {
                let slot = all
                    .iter_mut()
                    .find(|(eid, _, _, _)| eid == id)
                    .expect("checked above");
                slot.3.push("fts".into());
            } else {
                let (score, reason) = relatedness::score_pair(&incoming, entry, false);
                all.push((id.clone(), score, reason, vec!["fts".into()]));
            }
        }
    }
    all.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    all.truncate(limit);
    (all, warning)
}

/// The fold gate's candidate list: live filing siblings, then any live plan
/// surface naming the same files. Raw stored statuses; the write pipeline
/// keeps them in step.
fn fold_candidates(title: &str, details: Option<&str>, entries: &[Value]) -> (Vec<Value>, String) {
    let sidecar = super::settings::graph_path()
        .parent()
        .map(|p| p.join("relatedness.json"))
        .unwrap_or_else(|| PathBuf::from("relatedness.json"));
    let (candidates, source) = relatedness::filing_candidates(entries, &sidecar);
    let details_owned = details.unwrap_or("").to_string();
    let graph = super::settings::graph_path();
    let (ranked, warning) = discovery_candidates(title, &details_owned, &candidates, &graph, 5);
    let mut out: Vec<Value> = Vec::new();
    for (node_id, score, reason, lanes) in &ranked {
        let Some(node) = candidates
            .iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(node_id.as_str()))
        else {
            continue;
        };
        let mut reason = reason.clone();
        if lanes.len() == 1 && lanes[0] == "fts" {
            reason = format!(
                "fts-only: {}",
                if reason.is_empty() {
                    "full-text match"
                } else {
                    reason.as_str()
                }
            );
        }
        // Python serializes the lane set sorted.
        let mut lanes = lanes.clone();
        lanes.sort();
        out.push(json!({
            "id": node_id,
            "title": node.get("title").cloned().unwrap_or(Value::Null),
            "status": node.get("status").cloned().unwrap_or(Value::Null),
            "holder": live_worker(node_id),
            "score": score,
            "evidence": reason,
            "lanes": lanes,
        }));
    }
    let mut source = source;
    if let (true, Some(warning)) = (!out.is_empty() || !ranked.is_empty(), warning.as_ref()) {
        if !ranked.is_empty() {
            source = format!("{source}; degraded: {warning}");
        }
    }
    // A live plan surface is an independent fold signal when the filing
    // names one of the same files.
    let incoming: std::collections::BTreeSet<String> =
        filing_paths(&details_owned).into_iter().collect();
    if !incoming.is_empty() {
        let known: std::collections::BTreeSet<String> = out
            .iter()
            .filter_map(|c| c.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        for node in entries {
            let Some(surface_node_id) = node.get("id").and_then(Value::as_str) else {
                continue;
            };
            if known.contains(surface_node_id)
                || node.get("status").and_then(Value::as_str) != Some("in_progress")
            {
                continue;
            }
            let Some(plan_path) = node.get("plan_path").and_then(Value::as_str) else {
                continue;
            };
            let declared: std::collections::BTreeSet<String> =
                parse_files_to_modify(Path::new(plan_path))
                    .into_iter()
                    .collect();
            let overlap: Vec<String> = incoming.intersection(&declared).cloned().collect();
            if !overlap.is_empty() {
                out.push(json!({
                    "id": surface_node_id,
                    "title": node.get("title").cloned().unwrap_or(Value::Null),
                    "status": node.get("status").cloned().unwrap_or(Value::Null),
                    "holder": live_worker(surface_node_id),
                    "score": 1.0,
                    "evidence": format!("file overlap: {}", overlap.join(", ")),
                }));
            }
        }
    }
    (out, source)
}

/// typer.confirm's y/N read, reduced: prints the prompt with typer's default
/// marker, reads one line, yes when it starts y/Y. EOF answers no.
fn confirm(prompt: &str) -> bool {
    eprint!("{prompt} [y/N] ");
    use std::io::BufRead;
    let line = std::io::stdin().lock().lines().next();
    matches!(line, Some(Ok(text)) if {
        let t = text.trim();
        t.starts_with('y') || t.starts_with('Y')
    })
}

/// The idea command's pre-mint prior-work read: pointers to stderr, never a
/// gate, skipped for a wave filing (a wave note files no new node).
fn emit_prior_work(idea: &IdeaArgs) {
    let anchor = idea
        .add
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    for line in super::find_cli::prior_work_lines(&idea.add.title, &anchor) {
        eprintln!("{line}");
    }
}

/// The fields the duplicate refusal prints for one match.
#[derive(serde::Deserialize, Default)]
struct DupRow {
    status: Option<String>,
    title: Option<String>,
    completed_at: Option<String>,
}

/// The pre-mint duplicate check. A filing that scores at the refusal floor
/// against a live node, or one done in the last 30 days, mints nothing: the
/// refusal names the match and the two doors out. `--peer <id>` files the
/// node and joins it to the existing one; `--separate` files it alone.
fn refuse_duplicate_filing(idea: &IdeaArgs, mint: &mut AddArgs) -> Result<(), Refusal> {
    let graph = super::settings::graph_path();
    let Ok(entries) = crate::graph_store::read_rows(&graph) else {
        // Filing stays primary: an unreadable graph is create_node's error.
        return Ok(());
    };
    if !idea.peer.is_empty() {
        for token in &idea.peer {
            let id = node_ref::resolve_asserted_id(token, &entries, "--peer", None)
                .map_err(|(message, exit)| refused(message, exit))?;
            mint.related.push(id);
        }
        return Ok(());
    }
    if idea.separate {
        return Ok(());
    }
    let entry = json!({
        "title": mint.title,
        "details": mint.details.clone().or_else(|| mint.description.clone()),
        "domain": mint.domain,
    });
    let now_s = chrono::Utc::now().timestamp();
    let found = relatedness::duplicate_candidates(&entry, &entries, 3, now_s);
    let Some(top) = found.first().map(|f| f.0.clone()) else {
        return Ok(());
    };
    let mut lines = vec![format!(
        "Error: filing refused, no id minted. {} existing node(s) read as the same outcome:",
        found.len()
    )];
    for (cid, score, _reason) in &found {
        let cand: DupRow = entries
            .iter()
            .find(|e| super::workflows::text_at(e, "id") == Some(cid.as_str()))
            .and_then(|e| serde_json::from_value(e.clone()).ok())
            .unwrap_or_default();
        let status = if cand.completed_at.is_some() {
            "done"
        } else {
            cand.status.as_deref().unwrap_or("?")
        };
        let title: String = cand
            .title
            .as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .take(60)
            .collect();
        lines.push(format!("  {cid}  {status:<10}{score:.2}  \"{title}\""));
    }
    let details = mint.details.as_deref();
    lines.push(format!(
        "Same outcome, file it joined: {}",
        idea_command(&idea.typed, DOOR_DROPS, details, &["--peer", &top])
    ));
    lines.push(format!(
        "Different outcome: {}",
        idea_command(&idea.typed, DOOR_DROPS, details, &["--separate"])
    ));
    Err(refused(lines.join("\n"), 2))
}

/// `fno backlog idea` — the plan-less capture command with the pre-mint fold
/// gate and wave filing. Share add's create path once the gate passes.
pub fn run_idea(tail: &[String]) -> i32 {
    let idea = match parse_idea(tail) {
        ParsedIdea::Help => {
            print!("{}", include_str!("idea_help.txt"));
            return 0;
        }
        ParsedIdea::Refusal { message, exit } => {
            eprintln!("{message}");
            return exit;
        }
        ParsedIdea::Args(mut a) => {
            if a.wave_of.is_none() {
                let dir = filing_dir(&a.add);
                assume_record_fields(&mut a.add, &dir);
            }
            prompt_missing_record_fields(&mut a.add);
            if a.wave_of.is_none() {
                if let Err(r) = check_filing_flags(&a.add).and_then(|_| check_audience_word(&a.add))
                {
                    eprintln!("{}", r.message);
                    return r.exit;
                }
                emit_prior_work(&a);
            }
            a
        }
    };
    match idea_create(&idea) {
        Ok(()) => 0,
        Err(r) => {
            eprintln!("{}", r.message);
            r.exit
        }
    }
}

fn wave_normalize_difficulty(raw: &str) -> Result<String, Refusal> {
    let band = raw.trim().to_lowercase();
    if !["low", "medium", "high"].contains(&band.as_str()) {
        // The wave path carries no DIFFICULTY_HELP suffix; the golden pins it.
        return Err(refused(
            format!("Error: invalid difficulty '{raw}'; must be one of: low, medium, high"),
            2,
        ));
    }
    Ok(band)
}

fn idea_create(idea: &IdeaArgs) -> Result<(), Refusal> {
    refuse_tracker_owned("idea")?;
    let add = &idea.add;
    let details = crate::text_or_file::read_text_arg(
        add.details.as_deref(),
        idea.details_file.as_deref(),
        "the details",
    )
    .map_err(|e| refused(e, 1))?;
    let wave_body: Option<String> = details.clone().or_else(|| add.description.clone());
    refuse_unrunbooked_user_node(&add.title, wave_body.as_deref(), &add.tag)?;

    if let Some(wave_of) = &idea.wave_of {
        if add.evidence.is_some() {
            return Err(refused("Error: --wave-of cannot record a creation vote", 2));
        }
        if idea.separate {
            return Err(refused(
                "Error: --wave-of and --separate are mutually exclusive",
                2,
            ));
        }
        let mut topology_flags: Vec<String> = Vec::new();
        let mut push_flag = |given: bool, name: &str| {
            if given {
                topology_flags.push(name.to_string());
            }
        };
        push_flag(add.blocked_by.is_some(), "--blocked-by");
        push_flag(add.parent.is_some(), "--parent");
        push_flag(add.no_epic.is_some(), "--no-epic");
        push_flag(add.roadmap_id.is_some(), "--roadmap-id");
        push_flag(add.vision_path.is_some(), "--vision-path");
        push_flag(add.project.is_some(), "--project");
        push_flag(add.cwd.is_some(), "--cwd");
        push_flag(add.size.is_some(), "--size");
        push_flag(add.batch.is_some(), "--batch");
        push_flag(!add.related.is_empty(), "--related");
        push_flag(!idea.peer.is_empty(), "--peer");
        push_flag(add.type_ != "feature", "--type");
        push_flag(add.priority != "p2", "--priority");
        if !topology_flags.is_empty() {
            return Err(refused(
                format!(
                    "Error: wave filing cannot use node-only topology flags: {}",
                    topology_flags.join(", ")
                ),
                2,
            ));
        }
        let difficulty = match &add.difficulty {
            None => {
                if !stdin_is_interactive() {
                    return Err(refused(
                        "Error: non-interactive wave filing requires --difficulty (low, medium, high)",
                        2,
                    ));
                }
                let mut value;
                loop {
                    eprint!("Difficulty (low|medium|high): ");
                    use std::io::BufRead;
                    let line = std::io::stdin()
                        .lock()
                        .lines()
                        .next()
                        .unwrap_or_else(|| Ok(String::new()))
                        .unwrap_or_default();
                    value = line.trim().to_lowercase();
                    if ["low", "medium", "high"].contains(&value.as_str()) {
                        break;
                    }
                }
                value
            }
            Some(d) => wave_normalize_difficulty(d)?,
        };
        let graph = super::settings::graph_path();
        let entries =
            crate::graph_store::read_rows(&graph).map_err(|e| refused(format!("{e}"), 2))?;
        let target_id = node_ref::resolve_asserted_id(wave_of, &entries, "--wave-of", None)
            .map_err(|(message, exit)| refused(message, exit))?;
        file_wave(
            idea.json_out,
            &target_id,
            &add.title,
            wave_body.as_deref(),
            &difficulty,
            add.source_node.as_deref(),
        )?;
        return Ok(());
    }

    if add.difficulty.is_some() && !idea.separate && idea.peer.is_empty() {
        if let Ok(normalized) =
            wave_normalize_difficulty(add.difficulty.as_deref().expect("checked"))
        {
            let graph = super::settings::graph_path();
            let entries =
                crate::graph_store::read_rows(&graph).map_err(|e| refused(format!("{e}"), 2))?;
            let (candidates, candidate_source) =
                fold_candidates(&add.title, wave_body.as_deref(), &entries);
            if !candidates.is_empty() {
                if add.evidence.is_some() {
                    return Err(refused(
                        "Error: --evidence cannot be used when an idea fold is offered; \
                         rerun with --separate to mint a node and record the creation vote.",
                        2,
                    ));
                }
                let top = &candidates[0];
                let top_id = top.get("id").and_then(Value::as_str).unwrap_or("");
                let wave_command = idea_command(
                    &idea.typed,
                    WAVE_DROPS,
                    details.as_deref(),
                    &["--wave-of", top_id],
                );
                let marker = format!(
                    "fold offered: {} status={} holder={} evidence={}",
                    top.get("title").and_then(Value::as_str).unwrap_or(""),
                    top.get("status").and_then(Value::as_str).unwrap_or(""),
                    top.get("holder").and_then(Value::as_str).unwrap_or("none"),
                    top.get("evidence").and_then(Value::as_str).unwrap_or(""),
                );
                let separate_command =
                    idea_command(&idea.typed, DOOR_DROPS, details.as_deref(), &["--separate"]);
                if !stdin_is_interactive() {
                    if idea.json_out {
                        println!(
                            "{}",
                            super::render::py_json_pretty(&json!({
                                "outcome": "choice_required",
                                "marker": marker,
                                "candidate_source": candidate_source,
                                "candidates": candidates,
                                "wave_command": wave_command,
                                "separate_command": separate_command,
                                "minted_id": Value::Null,
                            }))
                        );
                    } else {
                        println!("{marker}");
                        println!("wave: {wave_command}");
                        println!("separate: {separate_command}");
                    }
                    return Err(refused(
                        "Error: nothing was saved, no id minted. Run one of the printed \
                         commands: wave adds to the existing node, separate files a new one.",
                        2,
                    ));
                }
                if confirm(&format!("{marker}. Fold into {top_id}?")) {
                    file_wave(
                        idea.json_out,
                        top_id,
                        &add.title,
                        wave_body.as_deref(),
                        &normalized,
                        add.source_node.as_deref(),
                    )?;
                    return Ok(());
                }
            }
        }
    }

    let mut mint = add.clone();
    mint.details = details;
    refuse_duplicate_filing(idea, &mut mint)?;
    let born = create_node(&mint, &|_| None)?;
    println!(
        "{}",
        super::render::py_json_pretty(&json!({"id": born.id, "title": mint.title}))
    );
    Ok(())
}

fn requires_epic_answer(args: &AddArgs, agent: bool) -> bool {
    agent && !args.machine_filing && args.no_epic.is_none() && args.parent.is_none()
}

pub(crate) fn machine_filing_args(why: &str) -> Vec<String> {
    vec![
        "--audience".into(),
        "internal".into(),
        "--why".into(),
        why.into(),
        "--machine-filing".into(),
        "--separate".into(),
    ]
}
