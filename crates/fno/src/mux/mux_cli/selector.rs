//! The selector family: one resolver turns a selector token into one agent
//! registry row, shared by `pane focus`, `view`, `where`, the harness
//! command door and deep links (Locked Decision 2: a resolver wired into one
//! door is the decorative-guard pitfall). The node tier in this module is
//! what makes a backlog node id, bare hex or slug fragment resolve: the
//! registry row name is the only node carrier the row tiers have, so the
//! tier joins the graph and the claim sweep instead.

use std::collections::HashMap;

use super::{location_lookup, EXIT_AMBIGUOUS, EXIT_NOT_FOUND, EXIT_REGISTRY_UNAVAILABLE};
use crate::agents_view::RegistryAgent;
use crate::backlog::node_row::NodeRow;
use crate::backlog::store_client;
use crate::config::config_doctor::bounded_output;
use crate::ui::digest_overlay::fno_agent_bin;

/// One ambiguity-refusal line's worth of a candidate: exactly what
/// the operator needs to disambiguate - the name to retype, the pane it
/// hosts, and how stale the row is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    name: String,
    pane: Option<(String, u64)>,
    /// Seconds since the row's freshest activity stamp; `None` = unstamped.
    age_s: Option<u64>,
}

/// What shared selector resolution decided.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resolution {
    Found(Box<crate::agents_view::RegistryAgent>),
    Ambiguous(Vec<Candidate>),
    NotFound,
}

/// The dedup key for "same candidate": the durable identity, else the name
/// (every registry row carries a name). Two rows sharing a key are one agent
/// listed twice, not an ambiguity.
fn candidate_key(a: &crate::agents_view::RegistryAgent) -> &str {
    a.effective_identity().unwrap_or(a.name.as_str())
}

fn ambiguity_candidates(
    tier: &[&crate::agents_view::RegistryAgent],
    now: u64,
    distinguish_panes: bool,
) -> Vec<Candidate> {
    let mut seen: Vec<(String, Option<(String, u64)>)> = Vec::new();
    let mut candidates = Vec::new();
    for a in tier {
        let key = candidate_key(a).to_string();
        let pane = a.mux.clone();
        let dedup = (
            key.clone(),
            distinguish_panes.then(|| pane.clone()).flatten(),
        );
        if seen.contains(&dedup) {
            continue;
        }
        seen.push(dedup);
        candidates.push(Candidate {
            name: a.name.clone(),
            pane,
            age_s: a.updated_at.map(|t| now.saturating_sub(t)),
        });
    }
    candidates
}

/// The one selector resolver shared by `view`, `pane focus` and `where`
/// (Locked Decision 2: a resolver wired into one door is the
/// decorative-guard pitfall). Tiers, first non-empty tier wins; ambiguity
/// inside the winning tier refuses and never falls through to a looser tier.
///
/// 1. Exact: the assembled name, or either session-id spelling.
/// 2. Prefix: a session-id prefix - the rule `where` shipped with, unchanged.
/// 3. Substring over the name, case-insensitive - the tier that makes a node
///    id or slug resolve, because the name is the only node carrier the
///    registry row has.
pub(crate) fn resolve_selector(
    rows: &[crate::agents_view::RegistryAgent],
    selector: &str,
    now: u64,
) -> Resolution {
    let mut tier: Vec<&crate::agents_view::RegistryAgent> = rows
        .iter()
        .filter(|a| {
            a.name == selector
                || a.session_id.as_deref() == Some(selector)
                || a.harness_session_id.as_deref() == Some(selector)
        })
        .collect();
    if tier.is_empty() {
        tier = rows
            .iter()
            .filter(|a| {
                a.session_id
                    .as_deref()
                    .is_some_and(|v| v.starts_with(selector))
                    || a.harness_session_id
                        .as_deref()
                        .is_some_and(|v| v.starts_with(selector))
            })
            .collect();
    }
    if tier.is_empty() {
        let needle = selector.to_lowercase();
        tier = rows
            .iter()
            .filter(|a| a.name.to_lowercase().contains(&needle))
            .collect();
    }
    if tier.is_empty() {
        return Resolution::NotFound;
    }
    collapse(tier, now)
}

/// The tail every tier shares: one identity or the refusal listing, and the
/// live-pane preference (one identity, possibly several rows; no writer
/// clears `mux` on exit, so an exited spelling can carry a stale pane ref).
fn collapse(tier: Vec<&RegistryAgent>, now: u64) -> Resolution {
    let mut keys: Vec<&str> = tier.iter().map(|a| candidate_key(a)).collect();
    keys.sort_unstable();
    keys.dedup();
    if keys.len() > 1 {
        // One line per DISTINCT candidate - dedup by the same identity key the
        // ambiguity count used, never by name: two identities can share a
        // name, and printing "matches 1 agents" while refusing is a lie.
        return Resolution::Ambiguous(ambiguity_candidates(&tier, now, false));
    }
    let live_pane_refs: Vec<(String, u64)> = tier
        .iter()
        .filter(|a| !a.exited)
        .filter_map(|a| a.mux.clone())
        .collect();
    let mut distinct_live_pane_refs = live_pane_refs.clone();
    distinct_live_pane_refs.sort_unstable();
    distinct_live_pane_refs.dedup();
    let has_paneless_live_row = tier.iter().any(|a| !a.exited && a.mux.is_none());
    let has_any_pane_ref = tier.iter().any(|a| a.mux.is_some());
    let stale_pane_refs_disagree = tier
        .iter()
        .filter(|a| a.exited)
        .filter_map(|a| a.mux.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    if distinct_live_pane_refs.len() > 1
        || (distinct_live_pane_refs.is_empty() && has_paneless_live_row && has_any_pane_ref)
        || stale_pane_refs_disagree
    {
        return Resolution::Ambiguous(ambiguity_candidates(&tier, now, true));
    }
    // One identity, possibly several rows. No writer clears `mux` on exit, so
    // an exited spelling can carry a stale pane ref: prefer a LIVE pane-hosted
    // row, then any pane-hosted row (the exited flag lies in both
    // directions), then whatever is left - a paneless duplicate never masks
    // the live pane.
    let row = tier
        .iter()
        .find(|a| !a.exited && a.mux.is_some())
        .or_else(|| tier.iter().find(|a| a.mux.is_some()))
        .or_else(|| tier.first());
    let Some(row) = row else {
        return Resolution::NotFound;
    };
    Resolution::Found(Box::new((*row).clone()))
}

/// The refusal listing: one line per candidate.
pub(crate) fn print_candidates(command: &str, selector: &str, candidates: &[Candidate]) {
    eprintln!(
        "{command}: ambiguous selector {selector:?} matches {} agents",
        candidates.len()
    );
    for c in candidates {
        let pane = c
            .pane
            .as_ref()
            .map_or_else(|| "-".to_string(), |(s, p)| format!("{s}:{p}"));
        let age = c.age_s.map_or_else(|| "-".to_string(), |a| format!("{a}s"));
        eprintln!("  {}  pane {pane}  updated {age} ago", c.name);
    }
}

/// Read the agent registry into derived rows. The shared head of
/// every selector door; a read failure is EXIT_REGISTRY_UNAVAILABLE, never a
/// silent "not found" (the rule `where` already shipped with).
pub(crate) fn registry_rows_or(
    command: &str,
) -> Result<(Vec<crate::agents_view::RegistryAgent>, u64), i32> {
    let raw = match crate::registry_read::registry_text(&crate::agents_view::registry_path()) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{command}: no agent registry");
            return Err(EXIT_REGISTRY_UNAVAILABLE);
        }
        Err(e) => {
            eprintln!("{command}: registry unreadable: {e}");
            return Err(EXIT_REGISTRY_UNAVAILABLE);
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match crate::agents_view::derive_rows(&raw, now) {
        Some(rows) => Ok((rows, now)),
        None => {
            eprintln!("{command}: registry malformed");
            Err(EXIT_REGISTRY_UNAVAILABLE)
        }
    }
}

/// Resolve a selector to one row, printing the refusal and its exit code on
/// any non-Found outcome.
pub(crate) fn resolve_row_or_print(
    command: &str,
    selector: &str,
) -> Result<crate::agents_view::RegistryAgent, i32> {
    let (rows, now) = registry_rows_or(command)?;
    match resolve_selector(&rows, selector, now) {
        Resolution::Found(row) => Ok(*row),
        Resolution::Ambiguous(candidates) => {
            print_candidates(command, selector, &candidates);
            Err(EXIT_AMBIGUOUS)
        }
        Resolution::NotFound => match resolve_node_tier(command, selector, now, &rows) {
            Some(res) => res,
            None => {
                eprintln!("{command}: no agent matches {selector:?}");
                Err(EXIT_NOT_FOUND)
            }
        },
    }
}

/// Resolve a selector to an agent row, falling through to the tab-location
/// branch when the agent resolver returns NotFound: the shared head
/// of `view` and `where`. Ambiguity keeps its own refusal; registry failures
/// keep their own exit class.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_row_or_location(
    command: &str,
    selector: &str,
    workspace: Option<&str>,
    session_flag: Option<&str>,
    env_session: Option<&str>,
    json: bool,
    focus: bool,
    url: bool,
) -> Result<crate::agents_view::RegistryAgent, i32> {
    let (rows, now) = registry_rows_or(command)?;
    match resolve_selector(&rows, selector, now) {
        Resolution::Found(row) => Ok(*row),
        Resolution::Ambiguous(candidates) => {
            print_candidates(command, selector, &candidates);
            Err(EXIT_AMBIGUOUS)
        }
        Resolution::NotFound => match resolve_node_tier(command, selector, now, &rows) {
            Some(res) => res,
            None => Err(location_lookup(
                command,
                selector,
                workspace,
                session_flag,
                env_session,
                json,
                focus,
                url,
            )),
        },
    }
}

// -- the node tier -------------------------------------------------------------
//
// The operator remembers backlog nodes, not worker names: "i can kind of
// remember nodes, maybe i can fuzzy match on a slug" (missed-ask sweep
// finding, 2026-08-18). The row tiers above match the registry row name only,
// so `fno mux pane focus df9e` refused while the node's worker pane lived.
// This tier matches the
// token against the backlog graph (exact id, exact slug, bare-hex prefix, slug
// substring), joins the node's session identities to registry rows, and feeds
// the result through the same collapse tail. Any read failure degrades to
// `None`: the caller keeps its pre-change refusal byte-identical.

/// One node row the tier needs, projected through the store keeper.
#[derive(Debug)]
struct NodeRef {
    id: String,
    slug: String,
    status: String,
    session_ids: Vec<String>,
}

/// What the node tier decided. The caller prints and maps to exit codes.
#[derive(Debug)]
enum NodeTier {
    Found(Box<RegistryAgent>),
    /// One line per matching node; the caller prints them, then refuses
    /// ambiguous.
    NodeAmbiguous(Vec<String>),
    /// Rows joined but stayed ambiguous; the caller prints row candidates via
    /// [`print_candidates`].
    RowAmbiguous(Vec<Candidate>),
    /// A real node matched and no registry row carries its session ids.
    Rowless {
        id: String,
        slug: String,
    },
}

/// Every session id the node row names: `sessions[].session_id` plus the
/// row-level `source_session_id` / `spawned_by_session`, deduplicated, blanks
/// dropped. The same extraction Card.session_ids does for search
/// (backlog_model.rs:735).
fn node_session_ids(row: &NodeRow) -> Vec<String> {
    let mut ids: Vec<String> = row
        .sessions
        .iter()
        .flatten()
        .map(|s| s.session_id.clone().unwrap_or_default())
        .chain([
            row.source_session_id.clone().unwrap_or_default(),
            row.spawned_by_session.clone().unwrap_or_default(),
        ])
        .filter(|s| !s.is_empty())
        .collect();
    sort_dedup(&mut ids);
    ids
}

fn sort_dedup(ids: &mut Vec<String>) {
    ids.sort_unstable();
    ids.dedup();
    ids.retain(|s| !s.is_empty());
}

/// The node matches a bare-hex run only when the run is at least 3 hex
/// digits (the resolve_node_id floor, agents_view.rs:1588).
const NODE_HEX_MIN: usize = 3;

/// Match one selector token against the projected node rows, in order: exact
/// id case-insensitive, exact slug, bare-hex prefix matching the node id's
/// hex suffix, case-insensitive slug substring. The hex tier runs before the
/// substring tier, so a token that reads as hex gets hex semantics even when
/// the letters also sit inside some slug.
fn match_nodes(selector: &str, nodes: &[NodeRef]) -> NodeMatch {
    let sel = selector.trim();
    let mut tier: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.id.eq_ignore_ascii_case(sel))
        .map(|(i, _)| i)
        .collect();
    if tier.is_empty() {
        tier = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.slug == sel)
            .map(|(i, _)| i)
            .collect();
    }
    let is_hex = sel.len() >= NODE_HEX_MIN && sel.bytes().all(|b| b.is_ascii_hexdigit());
    if tier.is_empty() && is_hex {
        tier = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| node_hex(&n.id).is_some_and(|h| h.starts_with(sel)))
            .map(|(i, _)| i)
            .collect();
        if tier.len() > 1 {
            return NodeMatch::Many(tier);
        }
    }
    if tier.is_empty() {
        let needle = sel.to_lowercase();
        tier = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.slug.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect();
    }
    match tier.as_slice() {
        [] => NodeMatch::None,
        [i] => NodeMatch::One(*i),
        _ => NodeMatch::Many(tier),
    }
}

/// The node id's hex suffix (the part after the id prefix's dash), lowercase.
/// The id prefix is config-driven, so any prefix counts; a malformed id
/// names no hex.
fn node_hex(id: &str) -> Option<&str> {
    id.split_once('-')
        .map(|(_, hex)| hex)
        .filter(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Match rules over the projected nodes.
#[derive(Debug)]
enum NodeMatch {
    One(usize),
    Many(Vec<usize>),
    None,
}

/// The pure node tier: match the token, join the node's session identities
/// (the live claim holder's `session_id` first, then the node's own ids) to
/// registry rows, and collapse through the shared tail. `None` = no node
/// matched, the caller keeps its pre-change behavior.
fn node_tier_resolve(
    selector: &str,
    rows: &[RegistryAgent],
    nodes: &[NodeRef],
    claims: &HashMap<String, String>,
    now: u64,
) -> Option<NodeTier> {
    let node = match match_nodes(selector, nodes) {
        NodeMatch::One(idx) => nodes.get(idx),
        NodeMatch::Many(idxs) => {
            let lines = idxs
                .iter()
                .filter_map(|i| nodes.get(*i))
                .map(node_line)
                .collect();
            return Some(NodeTier::NodeAmbiguous(lines));
        }
        NodeMatch::None => return None,
    };
    let Some(node) = node else {
        return None;
    };
    let joined = node_join(&node_identities(node, claims), rows);
    if joined.is_empty() {
        return Some(NodeTier::Rowless {
            id: node.id.clone(),
            slug: node.slug.clone(),
        });
    }
    match collapse(joined, now) {
        Resolution::Found(row) => Some(NodeTier::Found(row)),
        Resolution::Ambiguous(candidates) => Some(NodeTier::RowAmbiguous(candidates)),
        Resolution::NotFound => Some(NodeTier::Rowless {
            id: node.id.clone(),
            slug: node.slug.clone(),
        }),
    }
}

/// The session identities a node joins on: the live claim holder's
/// `session_id` first, then the node's own ids.
fn node_identities(node: &NodeRef, claims: &HashMap<String, String>) -> Vec<String> {
    let mut ids: Vec<String> = claims.get(&node.id).into_iter().cloned().collect();
    ids.extend(node.session_ids.iter().cloned());
    sort_dedup(&mut ids);
    ids
}

/// The registry rows whose session, harness session or attach id is one of
/// `ids`.
fn node_join<'a>(ids: &[String], rows: &'a [RegistryAgent]) -> Vec<&'a RegistryAgent> {
    rows.iter()
        .filter(|a| {
            [
                a.session_id.as_deref(),
                a.harness_session_id.as_deref(),
                a.attach_id.as_deref(),
            ]
            .iter()
            .flatten()
            .any(|id| ids.iter().any(|other| other == id))
        })
        .collect()
}

/// The `--fzf <token>` seed: the live rows the node tier joins for EVERY
/// node the token matches, so several matches become picker rows instead of
/// a refusal. Exited rows drop: their stored pane id may since have been
/// reused by another worker. `None` = no node matched.
fn node_tier_seed(
    selector: &str,
    rows: &[RegistryAgent],
    nodes: &[NodeRef],
    claims: &HashMap<String, String>,
) -> Option<Vec<RegistryAgent>> {
    let idxs = match match_nodes(selector, nodes) {
        NodeMatch::One(idx) => vec![idx],
        NodeMatch::Many(idxs) => idxs,
        NodeMatch::None => return None,
    };
    let mut ids: Vec<String> = idxs
        .iter()
        .filter_map(|i| nodes.get(*i))
        .flat_map(|n| node_identities(n, claims))
        .collect();
    sort_dedup(&mut ids);
    Some(
        node_join(&ids, rows)
            .into_iter()
            .filter(|a| !a.exited)
            .cloned()
            .collect(),
    )
}

/// The `--fzf` picker's roster: every registry row, or with a node token
/// only the rows [`node_tier_seed`] keeps. Prints its own refusals.
pub(crate) fn picker_roster(
    command: &str,
    seed: Option<&str>,
) -> Result<(Vec<RegistryAgent>, u64), i32> {
    let (rows, now) = registry_rows_or(command)?;
    let Some(token) = seed else {
        return Ok((rows, now));
    };
    let Some((nodes, claims)) = node_tier_inputs() else {
        eprintln!(
            "{command}: backlog graph or claim sweep unreadable; cannot seed --fzf from {token:?}"
        );
        return Err(EXIT_REGISTRY_UNAVAILABLE);
    };
    match node_tier_seed(token, &rows, &nodes, &claims) {
        Some(seeded) => Ok((seeded, now)),
        None => {
            eprintln!("{command}: no node matches {token:?}");
            Err(EXIT_NOT_FOUND)
        }
    }
}

/// One ambiguity-refusal line for the node tier: the id to retype, the slug,
/// and the status, exactly what disambiguates.
fn node_line(n: &NodeRef) -> String {
    format!("  {}  {}  {}", n.id, n.slug, n.status)
}

/// Gather the node tier's inputs. `None` on any read failure: the caller
/// degrades to its pre-change refusal (the digest idiom - a flaky read never
/// invents a resolution).
fn node_tier_inputs() -> Option<(Vec<NodeRef>, HashMap<String, String>)> {
    let path = crate::ui::backlog_view::graph_path();
    let conn = store_client::nodes(
        &path,
        serde_json::json!({}),
        None,
        None,
        true,
        None,
        Some(&[
            "id",
            "slug",
            "status",
            "sessions",
            "source_session_id",
            "spawned_by_session",
        ]),
    )
    .ok()?;
    let nodes: Vec<NodeRef> = conn
        .nodes
        .iter()
        .filter_map(|row| {
            let id = row.id()?.to_string();
            let status = row.status.as_ref().map(|s| s.as_str().to_string())?;
            Some(NodeRef {
                slug: row.slug.clone().unwrap_or_default(),
                status,
                id,
                session_ids: node_session_ids(row),
            })
        })
        .collect();
    let claims = claim_sessions_bounded()?;
    Some((nodes, claims))
}

/// One bounded sync sweep: node id -> holder session id, for live `node:`
/// claims carrying a plain `session_id`. Reuses `bounded_output` (the crate's
/// one sync bounded-spawn helper) - no new poll loop. `None` on timeout or
/// unparseable output.
fn claim_sessions_bounded() -> Option<HashMap<String, String>> {
    let mut cmd = std::process::Command::new(fno_agent_bin());
    cmd.args(["claim", "sweep", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let out = bounded_output(&mut cmd, None, std::time::Duration::from_secs(2)).ok()?;
    node_claim_sessions(&String::from_utf8_lossy(&out.stdout))
}

/// The sweep document, typed just enough to reach its claim rows. A missing
/// array parses as empty, which joins nothing - the honest read of an
/// unexpected shape.
#[derive(serde::Deserialize)]
struct ClaimSweep {
    #[serde(default)]
    claims: Vec<serde_json::Value>,
}

/// One row of `fno-agent claim sweep --json`, typed for the one join the
/// node tier needs. Rows that fail to parse as this shape drop, the same
/// skip semantics the Value-based reader had.
#[derive(serde::Deserialize)]
struct ClaimRow {
    key: String,
    state: String,
    #[serde(default)]
    session_id: Option<String>,
}

/// Parse the sweep JSON into node id -> holder session id. Only live `node:`
/// claims with a session_id count; every other row drops. Exported for the
/// tests only through the test mod's `use super::*`.
fn node_claim_sessions(stdout: &str) -> Option<HashMap<String, String>> {
    let sweep: ClaimSweep = serde_json::from_str(stdout.trim()).ok()?;
    let mut map = HashMap::new();
    for row in &sweep.claims {
        let Ok(c) = serde_json::from_value::<ClaimRow>(row.clone()) else {
            continue;
        };
        let Some(id) = c.key.strip_prefix("node:") else {
            continue;
        };
        if c.state != "live" {
            continue;
        }
        let Some(session) = c.session_id else {
            continue;
        };
        map.insert(id.to_string(), session);
    }
    Some(map)
}

/// Run the node tier on a selector miss, with IO. Prints every refusal it
/// decides; `None` hands the decision back to the caller.
pub(crate) fn resolve_node_tier(
    command: &str,
    selector: &str,
    now: u64,
    rows: &[RegistryAgent],
) -> Option<Result<crate::agents_view::RegistryAgent, i32>> {
    let (nodes, claims) = node_tier_inputs()?;
    match node_tier_resolve(selector, rows, &nodes, &claims, now) {
        None => None,
        Some(NodeTier::Found(row)) => Some(Ok(*row)),
        Some(NodeTier::NodeAmbiguous(lines)) => {
            eprintln!(
                "{command}: ambiguous selector {selector:?} matches {} nodes",
                lines.len()
            );
            for line in lines {
                eprintln!("{line}");
            }
            Some(Err(EXIT_AMBIGUOUS))
        }
        Some(NodeTier::RowAmbiguous(candidates)) => {
            print_candidates(command, selector, &candidates);
            Some(Err(EXIT_AMBIGUOUS))
        }
        Some(NodeTier::Rowless { id, slug }) => {
            let slug = if slug.is_empty() { "-" } else { &slug };
            eprintln!("{command}: node {id} ({slug}) joins no agent row");
            Some(Err(EXIT_NOT_FOUND))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- shared selector resolution --------------------------------

    fn reg_row(name: &str, session_id: Option<&str>) -> crate::agents_view::RegistryAgent {
        crate::agents_view::RegistryAgent {
            name: name.to_string(),
            cwd: "/x".into(),
            session_id: session_id.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_selector_three_tiers_and_refusals() {
        // Tier 3 substring over the name: the tier that makes a node id and a
        // slug resolve, because change 3 puts both in the minted name.
        let rows = vec![
            reg_row("t-x919-sentinel-arms-glm53", Some("aaaa1111")),
            reg_row("sweep-storm-fix", Some("bbbb2222")),
        ];
        match resolve_selector(&rows, "x919", 0) {
            Resolution::Found(r) => assert_eq!(r.name, "t-x919-sentinel-arms-glm53"),
            other => panic!("expected Found, got {other:?}"),
        }
        // A slug fragment resolves the same way, case-insensitively.
        match resolve_selector(&rows, "Sentinel", 0) {
            Resolution::Found(r) => assert_eq!(r.name, "t-x919-sentinel-arms-glm53"),
            other => panic!("expected Found, got {other:?}"),
        }
        // Ambiguity inside the winning tier refuses - never falls through to a
        // looser tier, never picks a winner.
        let rows2 = vec![
            reg_row("sweep-storm-fix", Some("aaaa1111")),
            reg_row("sweep-night-build", Some("bbbb2222")),
        ];
        match resolve_selector(&rows2, "sweep", 0) {
            Resolution::Ambiguous(c) => {
                assert_eq!(c.len(), 2, "one line per candidate");
                assert!(c.iter().any(|x| x.name == "sweep-storm-fix"));
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        // A row listed twice is ONE candidate (same effective identity).
        let dup = vec![
            reg_row("finish-925", Some("aaaa1111")),
            reg_row("finish-925", Some("aaaa1111")),
        ];
        assert!(matches!(
            resolve_selector(&dup, "finish", 0),
            Resolution::Found(_)
        ));
        // Tier 1 exact: the name, or either session-id spelling.
        assert!(matches!(
            resolve_selector(&rows, "sweep-storm-fix", 0),
            Resolution::Found(_)
        ));
        assert!(matches!(
            resolve_selector(&rows, "aaaa1111", 0),
            Resolution::Found(_)
        ));
        // Tier 2 prefix: the rule `where` shipped with, unchanged.
        assert!(matches!(
            resolve_selector(&rows, "aaaa", 0),
            Resolution::Found(_)
        ));
        // No match at any tier.
        assert_eq!(
            resolve_selector(&rows, "zzz-nothing", 0),
            Resolution::NotFound
        );
    }

    #[test]
    fn resolve_selector_duplicate_identity_tie_breaks() {
        // One identity, two rows: the pane-hosted spelling wins so a paneless
        // duplicate never masks the live pane.
        let mut paneless = reg_row("wake-cac9965a", Some("aaaa1111"));
        paneless.mux = None;
        let mut hosted = reg_row("wake-cac9965a", Some("aaaa1111"));
        hosted.mux = Some(("work".into(), 7));
        match resolve_selector(&[paneless, hosted.clone()], "cac9965a", 0) {
            Resolution::Found(r) => assert_eq!(r.mux, Some(("work".to_string(), 7))),
            other => panic!("expected Found, got {other:?}"),
        }
        assert!(hosted.mux.is_some());

        // No writer clears `mux` on exit, so an exited row can carry a dead
        // pane ref: a live pane-hosted spelling of the same identity wins.
        let mut dead = reg_row("t-x919-finish", Some("aaaa1111"));
        dead.exited = true;
        dead.mux = Some(("work".into(), 12));
        let mut live = reg_row("t-x919-finish", Some("aaaa1111"));
        live.mux = Some(("work".into(), 13));
        match resolve_selector(&[dead, live], "finish", 0) {
            Resolution::Found(r) => {
                assert!(!r.exited);
                assert_eq!(r.mux, Some(("work".to_string(), 13)));
            }
            other => panic!("expected Found, got {other:?}"),
        }

        // A live paneless row and an exited row disagree about the mux ref.
        // The stale ref is not a safe fallback: selecting it can address a
        // different worker after the pane id was reused.
        let paneless = reg_row("t-x919-finish", Some("aaaa1111"));
        let mut stale = reg_row("t-x919-finish", Some("aaaa1111"));
        stale.exited = true;
        stale.mux = Some(("work".into(), 12));
        match resolve_selector(&[paneless, stale], "finish", 0) {
            Resolution::Ambiguous(candidates) => assert_eq!(candidates.len(), 2),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    // -- the node tier tests ---------------------------------------

    fn node_ref(id: &str, slug: &str, status: &str, sessions: &[&str]) -> NodeRef {
        NodeRef {
            id: id.to_string(),
            slug: slug.to_string(),
            status: status.to_string(),
            session_ids: sessions.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    fn claims(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn node_tier_resolves_bare_hex_through_a_live_claim() {
        // AC1-HP: the claim holder's session joins the pane-hosted row; the
        // bare-hex token resolves the node, the join resolves the row.
        let mut worker = reg_row("t-focus-worker", Some("u1"));
        worker.mux = Some(("work".into(), 7));
        let nodes = vec![node_ref(
            "x-df9e1",
            "focus-mux-pane-by-fuzzy-node",
            "in_progress",
            &[],
        )];
        match node_tier_resolve("df9e1", &[worker], &nodes, &claims(&[("x-df9e1", "u1")]), 0) {
            Some(NodeTier::Found(row)) => {
                assert_eq!(row.name, "t-focus-worker");
                assert_eq!(row.mux, Some(("work".to_string(), 7)));
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn node_tier_refuses_a_slug_fragment_matching_three_nodes() {
        // AC2-ERR: several node matches refuse with one line per node,
        // carrying the id, the slug and the status.
        let nodes = vec![
            node_ref("x-a0011", "pane-gate-one", "in_progress", &[]),
            node_ref("x-a0022", "pane-gate-two", "done", &[]),
            node_ref("x-a0033", "pane-gate-three", "deferred", &[]),
        ];
        match node_tier_resolve("pane-gate", &[], &nodes, &claims(&[]), 0) {
            Some(NodeTier::NodeAmbiguous(lines)) => {
                assert_eq!(lines.len(), 3);
                assert!(lines.iter().all(|l| l.contains("  x-a00")));
                for (line, slug) in
                    lines
                        .iter()
                        .zip(["pane-gate-one", "pane-gate-two", "pane-gate-three"])
                {
                    assert!(line.contains(slug), "line {line} names {slug}");
                }
            }
            other => panic!("expected NodeAmbiguous, got {other:?}"),
        }
    }

    #[test]
    fn node_tier_passthrough_when_nothing_matches() {
        // AC3-HP: with the tier ARMED (nodes and claims present), a token
        // that names neither a node nor a row still returns None, so the
        // caller's refusal stays byte-identical.
        let nodes = vec![node_ref("x-b0011", "mail-thread", "done", &[])];
        let rows = vec![reg_row("mail", Some("u2"))];
        assert!(node_tier_resolve("zzz-nothing", &rows, &nodes, &claims(&[]), 0).is_none());
    }

    #[test]
    fn node_tier_joins_an_exited_row_and_keeps_its_stored_pane() {
        // AC4-EDGE: the node's sessions[] names a dead session; only an
        // exited row carries it. The tier resolves that row through the
        // shared tail and never invents a pane ref: the mux field rides as
        // stored.
        let mut dead = reg_row("t-old-worker", Some("u9"));
        dead.exited = true;
        dead.mux = Some(("work".into(), 3));
        let nodes = vec![node_ref("x-c0011", "old-node", "done", &["u9"])];
        match node_tier_resolve("x-c0011", &[dead], &nodes, &claims(&[]), 0) {
            Some(NodeTier::Found(row)) => {
                assert!(row.exited);
                assert_eq!(row.mux, Some(("work".to_string(), 3)));
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn node_tier_reports_a_rowless_node() {
        // A matched node whose join finds no row gets its own honest refusal
        // instead of a generic no-agent-matches.
        let nodes = vec![node_ref("x-d0011", "lonely-node", "ready", &[])];
        match node_tier_resolve("lonely", &[], &nodes, &claims(&[]), 0) {
            Some(NodeTier::Rowless { id, slug }) => {
                assert_eq!(id, "x-d0011");
                assert_eq!(slug, "lonely-node");
            }
            other => panic!("expected Rowless, got {other:?}"),
        }
    }

    #[test]
    fn node_tier_seed_unions_every_matched_node_and_drops_exited_rows() {
        // A slug fragment matching two nodes seeds the rows of both (the
        // plain selector refuses this as ambiguous); an exited row and a row
        // joined to no matched node stay out; no node match is None.
        let mut one = reg_row("t-gate-one", Some("u1"));
        one.mux = Some(("work".into(), 1));
        let mut two = reg_row("t-gate-two", Some("u2"));
        two.mux = Some(("work".into(), 2));
        let mut dead = reg_row("t-gate-old", Some("u3"));
        dead.exited = true;
        dead.mux = Some(("work".into(), 3));
        let other = reg_row("t-unrelated", Some("u4"));
        let nodes = vec![
            node_ref("x-a0011", "pane-gate-one", "in_progress", &[]),
            node_ref("x-a0022", "pane-gate-two", "done", &["u2", "u3"]),
            node_ref("x-b0011", "unrelated", "ready", &["u4"]),
        ];
        let rows = [one, two, dead, other];
        let claims = claims(&[("x-a0011", "u1")]);
        let seeded = node_tier_seed("pane-gate", &rows, &nodes, &claims).expect("nodes match");
        let names: Vec<&str> = seeded.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["t-gate-one", "t-gate-two"]);
        assert!(node_tier_seed("zzz-nothing", &rows, &nodes, &claims).is_none());
    }

    #[test]
    fn sweep_rows_join_by_the_session_id_field() {
        // The join key is the sweep row's plain session_id field. Live
        // node: claims only; non-live, non-node and session-less rows drop.
        let stdout = r#"{"claims":[
            {"key":"node:x-00faa","state":"live","session_id":"3809a1"},
            {"key":"node:x-00fbb","state":"stale","session_id":"dead-beef"},
            {"key":"dispatch:x-00fcc","state":"live","session_id":"d1"},
            {"key":"node:x-00fdd","state":"live"}
        ]}"#;
        let map = node_claim_sessions(stdout).expect("sweep json parses");
        const KEY: &str = "x-00faa";
        assert_eq!(map.get(KEY).map(String::as_str), Some("3809a1"));
        assert!(!map.contains_key("x-00fbb"));
        assert!(!map.contains_key("x-00fcc"));
        assert!(!map.contains_key("x-00fdd"));
    }
}
