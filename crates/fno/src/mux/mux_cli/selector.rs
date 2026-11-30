//! The selector family: one resolver turns a selector token into one agent
//! registry row, shared by `pane focus`, `view`, `where`, the harness
//! command door and deep links (Locked Decision 2: a resolver wired into one
//! door is the decorative-guard pitfall). The node tier in this module is
//! what makes a backlog node id, bare hex or slug fragment resolve (node
//! x-df9e): the registry row name is the only node carrier the row tiers
//! have, so the tier joins the graph and the claim sweep instead.

use std::collections::BTreeSet;

use super::{location_lookup, EXIT_AMBIGUOUS, EXIT_NOT_FOUND, EXIT_REGISTRY_UNAVAILABLE};
use crate::agents_view::RegistryAgent;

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
        .unwrap_or(&tier[0]);
    Resolution::Found(Box::new((*row).clone()))
}

/// The refusal listing: one line per candidate.
fn print_candidates(command: &str, selector: &str, candidates: &[Candidate]) {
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
fn resolve_row_or_print(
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
        Resolution::NotFound => {
            eprintln!("{command}: no agent matches {selector:?}");
            Err(EXIT_NOT_FOUND)
        }
    }
}

/// Resolve a selector to an agent row, falling through to the tab-location
/// branch when the agent resolver returns NotFound: the shared head
/// of `view` and `where`. Ambiguity keeps its own refusal; registry failures
/// keep their own exit class.
#[allow(clippy::too_many_arguments)]
fn resolve_row_or_location(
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
        Resolution::NotFound => Err(location_lookup(
            command,
            selector,
            workspace,
            session_flag,
            env_session,
            json,
            focus,
            url,
        )),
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
    fn pane_row(name: &str, session: &str, pane: u64) -> PaneRow {
        PaneRow {
            name: name.to_string(),
            session: session.to_string(),
            pane,
            age_s: None,
        }
    }
}
