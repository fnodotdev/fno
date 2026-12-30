//! The roster-side sweep (gap one): claude rows no fno registry row
//! names.
//!
//! Every removal door was keyed off an fno registry row, so a claude row
//! whose fno row is already gone was reachable by nothing. This sweep
//! iterates the CLAUDE ROSTER and asks, per row, whether anything still
//! owns it. An unmatched row is not automatically garbage: a human starts
//! sessions by hand and fno never spawned them, so the eligibility gates
//! are positive reasons to remove, never an absence.
//!
//! The gates, in order. The enumeration must be trusted: a snapshot that
//! failed outright keeps everything. No fno registry row that owns its
//! session may name the row, by session id, short id, or name: an owned
//! row is the registry sweep's business, and this sweep keeps it with that
//! reason (an adopted, unpromoted row owns nothing: see the scope rule
//! below). The shared
//! provenance verdict must resolve a provenance and read the node done,
//! with the PR confirm passing - the same function the registry sweep runs,
//! so the two sweeps cannot disagree about which rows are dead. The
//! transcript must read quiet past the grace, with an unreadable transcript
//! never quiet. Only then is the row removed from the claude active surface
//! through the same cascade `rm` walks, with the typed outcome recorded and
//! a receipt staged when none exists yet (an earlier retirement's receipt
//! is the record it already made; this pass's outcome is in the summary).
//! A history deletion never happens: the transcript survives the `rm`. The
//! receipt carries the resume command, but a removed claude background
//! session no longer resumes - the job state is gone with it.
//!
//! The scope (`agents.reap.roster_scope`) names the population that may
//! retire, as an operator setting: `off` retires nothing, `provenanced`
//! (the default) is the chain above, `all` widens to rows fno itself
//! spawned (sessions or registry provenance) whose work is open. The rule
//! under every value is positive: an unowned session retires only on an
//! fno-ownership marker - a sessions[] row fno wrote, a reap receipt
//! an earlier retirement staged for the same session (the
//! leaked-retirement class: the sweep that leaked a session is the sweep
//! that staged its receipt), or a claimed launch record naming the
//! launcher session (the record `native_bg_mint` already reads as
//! `origin: spawn`, written only by a launcher hook or dispatcher that
//! observed the launch). A name
//! pattern or a transcript mention is exactly how a hand-started session
//! acquires a phantom node, so weak provenance keeps. An adopted registry
//! row is a healer's or `fno agent registry adopt`'s note about a session, not
//! work fno itself spawned, so it does not shield its listed session; when
//! this sweep removes that session, the registry sweep's `origin_corpse`
//! exit retires the row on the next pass. A session with no marker at all
//! is unreachable by construction, not by default value, and a wrong
//! config cannot reach it.

use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::claude_roster::{ClaudeAgentRow, ClaudeAgentsSnapshot};
use crate::daemon::CascadeOutcome;
use crate::gc_sweep::{open_pr_verdict, provenance_verdict, GraphRead, OpenPrVerdict};
use crate::graph_store::WorkState;
use crate::state::RegistryEntry;

/// One roster row the pass judged, with the reason it landed where it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterJudgement {
    /// The row's short id (the identity `claude agents rm` takes).
    pub short_id: String,
    /// The resolved node, when provenance resolved one.
    pub node: Option<String>,
    /// Why the row was kept or retired, in both directions.
    pub reason: String,
    pub retired: bool,
    pub class: &'static str,
}

#[derive(Debug, Default)]
pub struct RosterReapSummary {
    pub visited: usize,
    /// Unique rows this pass JUDGED (visited minus deduped) - beside
    /// `visited` so a reader can tell "looked at 75, answered about 3"
    /// from "looked at 75, all fine" (change 1).
    pub enumerated: usize,
    /// Rows that reached the quiet gate and so cost a batch age answer.
    pub probed: usize,
    /// Of those, rows the batch actually answered. Zero answers over a
    /// non-empty probe set means the probe resolved nothing, and the run
    /// refuses instead of reporting a clean pass.
    pub answered: usize,
    /// Duplicate listing rows collapsed before judging: one session can be
    /// minted more than once into a listing, and judging each copy is how
    /// one removal becomes three.
    pub deduped: usize,
    /// Rows the fno registry still names: the registry sweep's business.
    pub kept_owned: usize,
    /// An instrument this pass could not read (the claude roster
    /// enumeration, or the fno registry). Everything was kept, and the
    /// tick detail names the failed read instead of counting keeps.
    pub instrument_unread: bool,
    pub kept: Vec<RosterJudgement>,
    pub retired: Vec<RosterJudgement>,
    /// Apply-mode removals whose typed outcome did not confirm: named,
    /// never silent, retried by the next pass.
    pub refused: Vec<(String, String)>,
    /// Keeps that protect a live lead or a just-active turn, shaped like the
    /// registry sweep's holds so the tick's `retire_holds` row names them.
    pub holds: Vec<crate::gc_sweep::Hold>,
}

impl RosterReapSummary {
    /// AC1-ERR (change 1): rows reached the quiet gate and the batch
    /// answered none of them. That is not a clean pass with nothing to do -
    /// the probe resolved nothing at all - so the command refuses instead of
    /// reporting success while removing nothing.
    pub fn nothing_resolved(&self) -> bool {
        self.probed > 0 && self.answered == 0
    }
}

fn judgement(
    short_id: &str,
    node: Option<String>,
    reason: String,
    retired: bool,
) -> RosterJudgement {
    judgement_class(short_id, node, reason, retired, "unmarked")
}

fn judgement_class(
    short_id: &str,
    node: Option<String>,
    reason: String,
    retired: bool,
    class: &'static str,
) -> RosterJudgement {
    RosterJudgement {
        short_id: short_id.to_string(),
        node,
        reason,
        retired,
        class,
    }
}

/// Render the pass. Pure over the summary; every bucket appears at every
/// pass, zero counts included, so a silent pass is never confused with an
/// empty one.
pub fn render(summary: &RosterReapSummary, json_out: bool, dry_run: bool) -> String {
    if json_out {
        let rows = |rows: &Vec<RosterJudgement>| -> Vec<serde_json::Value> {
            rows.iter()
                .map(|j| {
                    serde_json::json!({
                        "id": j.short_id,
                        "node": j.node,
                        "reason": j.reason,
                        "retired": j.retired,
                        "class": j.class,
                    })
                })
                .collect()
        };
        return format!(
            "{}\n",
            serde_json::json!({
                "visited": summary.visited,
                "enumerated": summary.enumerated,
                "probed": summary.probed,
                "answered": summary.answered,
                "deduped": summary.deduped,
                "kept_owned": summary.kept_owned,
                "kept": rows(&summary.kept),
                "retired": rows(&summary.retired),
                "refused": summary
                    .refused
                    .iter()
                    .map(|(id, r)| serde_json::json!({"id": id, "reason": r}))
                    .collect::<Vec<_>>(),
                "dry_run": dry_run,
            })
        );
    }
    let command = if dry_run { "would retire" } else { "retired" };
    let mut out = format!(
        "{command} {} of {} roster row(s)\n",
        summary.retired.len(),
        summary.visited
    );
    // The judged count beside the enumerated count (AC1-ERR): "looked at
    // 75, answered about 3" must never read as "looked at 75, all fine".
    out.push_str(&format!(
        "  enumerated {} judged, {} probed through the quiet gate, {} resolved\n",
        summary.enumerated, summary.probed, summary.answered
    ));
    let mut classes = [0usize; 4];
    for j in summary.kept.iter().chain(summary.retired.iter()) {
        match j.class {
            "fleet" => classes[0] += 1,
            "unmarked" => classes[1] += 1,
            "owned" => classes[2] += 1,
            "contested" => classes[3] += 1,
            _ => {}
        }
    }
    out.push_str(&format!(
        "  classes: fleet {}, unmarked {}, owned {}, contested {}\n",
        classes[0], classes[1], classes[2], classes[3]
    ));
    if summary.nothing_resolved() {
        out.push_str("  refusing: every probe came back unresolved; the sweep removed nothing\n");
    }
    if summary.deduped > 0 {
        out.push_str(&format!(
            "  deduped {} duplicate listing row(s)\n",
            summary.deduped
        ));
    }
    for j in &summary.retired {
        let node = j.node.as_deref().unwrap_or("-");
        out.push_str(&format!(
            "  {command} {} [{}] ({}: {node})\n",
            j.short_id, j.class, j.reason
        ));
    }
    for (id, reason) in &summary.refused {
        out.push_str(&format!("  refused {id} ({reason})\n"));
    }
    for j in &summary.kept {
        out.push_str(&format!(
            "  kept {} [{}] ({})\n",
            j.short_id, j.class, j.reason
        ));
    }
    out
}

/// The two route-settings anchors a saved `--settings` path can name.
/// Two writers keep the dirs apart: the spawn floor files under the state
/// root's route-settings dir, and the model-env scrub twins live under
/// the agents home's. A path under either names fno's own launcher. The
/// state root resolves the way the spawn floor's own writer does, minus
/// the project cwd a daemon sweep does not carry.
fn route_settings_anchor_dirs(home: &crate::paths::AgentsHome) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(state) = crate::agents_config::state_dir(std::path::Path::new(".")) {
        if let Some(dir) = crate::state_layout::place_dir(&state, "route-settings") {
            dirs.push(dir);
        }
    }
    dirs.push(home.root().join("route-settings"));
    dirs
}

/// Seconds since the newest of `paths` was written, `None` when none stats.
fn newest_mtime_age(paths: Option<&[PathBuf]>, now: i64) -> Option<i64> {
    paths?
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok()?.modified().ok())
        .max()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| now.saturating_sub(t.as_secs() as i64))
}

/// An adopted row with no role level mints no ownership: a healer or
/// `fno agent registry adopt` wrote the row ABOUT a session, and the session's own
/// gates judge it. One predicate for both readers, the owned-set builder
/// and the stopped-copy basis.
fn adopted_unpromoted(e: &RegistryEntry) -> bool {
    e.origin.as_deref() == Some("adopted") && e.role_level.is_none()
}

/// The roster-side sweep. Every I/O seam is injected so a test stages the
/// world; production wiring is [`roster_reap`].
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    home: &crate::paths::AgentsHome,
    grace_secs: i64,
    scope: crate::agents_config::RosterScope,
    dry_run: bool,
    roster: &ClaudeAgentsSnapshot,
    registry: &[RegistryEntry],
    read_graph: &dyn Fn() -> Option<GraphRead>,
    transcripts: &dyn Fn(&RegistryEntry) -> Option<Vec<PathBuf>>,
    age_many: &dyn Fn(&[&RegistryEntry]) -> HashMap<String, Option<i64>>,
    now: i64,
    remove: &dyn Fn(&RegistryEntry) -> CascadeOutcome,
    job_settings: &dyn Fn(&ClaudeAgentRow) -> Option<String>,
) -> RosterReapSummary {
    run_with_scope_workers(
        home,
        grace_secs,
        scope,
        dry_run,
        &BTreeMap::new(),
        roster,
        registry,
        read_graph,
        transcripts,
        age_many,
        now,
        remove,
        job_settings,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_scope_workers(
    home: &crate::paths::AgentsHome,
    grace_secs: i64,
    scope: crate::agents_config::RosterScope,
    dry_run: bool,
    scope_workers: &BTreeMap<String, String>,
    roster: &ClaudeAgentsSnapshot,
    registry: &[RegistryEntry],
    read_graph: &dyn Fn() -> Option<GraphRead>,
    transcripts: &dyn Fn(&RegistryEntry) -> Option<Vec<PathBuf>>,
    age_many: &dyn Fn(&[&RegistryEntry]) -> HashMap<String, Option<i64>>,
    now: i64,
    remove: &dyn Fn(&RegistryEntry) -> CascadeOutcome,
    job_settings: &dyn Fn(&ClaudeAgentRow) -> Option<String>,
) -> RosterReapSummary {
    let route_settings_dirs = route_settings_anchor_dirs(home);
    let mut summary = RosterReapSummary::default();
    let rows: Vec<ClaudeAgentRow> = match roster {
        ClaudeAgentsSnapshot::Known { rows, .. } => rows.clone(),
        ClaudeAgentsSnapshot::Unknown { rows, warnings } => {
            if rows.is_empty() {
                // The enumeration failed outright: keep everything. A sweep
                // that cannot see the roster removes nothing.
                summary.instrument_unread = true;
                summary.kept = warnings
                    .iter()
                    .map(|w| {
                        judgement_class(
                            "",
                            None,
                            format!("roster unreadable: {w}"),
                            false,
                            "contested",
                        )
                    })
                    .collect();
                return summary;
            }
            rows.clone()
        }
    };
    summary.visited = rows.len();
    // One session can be minted more than once into a listing (measured:
    // three listing rows for one operator session). Judge each SESSION
    // once: the full harness session id is the identity, the short id the
    // fallback for a listing that omits it. First copy wins; the duplicates
    // are counted, never judged.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut unique: Vec<ClaudeAgentRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let key = match row.session_id.as_deref().filter(|s| !s.is_empty()) {
            Some(sid) => sid.to_string(),
            None => row.short_id.clone(),
        };
        if !seen.insert(key) {
            summary.deduped += 1;
            continue;
        }
        unique.push(row);
    }
    let rows: Vec<ClaudeAgentRow> = unique;
    summary.enumerated = rows.len();
    // The listing's own session-id -> harness-state read: the stopped-copy
    // name mark judges the ORIGINAL's liveness from the same listing the
    // copy came from, so a name shared with a stopped original keeps.
    let roster_states: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| {
            let sid = r.session_id.as_deref().filter(|s| !s.is_empty())?;
            let state = r.state.as_deref()?;
            Some((sid.to_string(), state.to_string()))
        })
        .collect();
    let mut graph = read_graph();
    let mut extra_read = crate::additional_prs::gh_pr_state_reader();
    // An adopted row is a fact a healer or `fno agent registry adopt` wrote ABOUT a
    // session, not work fno itself spawned: the registry sweep keeps the row
    // while the session is listed, so here it stops shielding and this
    // sweep's own gates judge the session. Removing the session is the
    // first tick; the registry sweep's `origin_corpse` exit retires the row
    // on the next pass. Every other entry still shields, including an
    // entry with no origin.
    // Ids own outright. A name or alias is a label (D1051), so it owns a
    // listed session only when its row names no session or names this one:
    // a name another session's row carries shields nothing here.
    let owners = || registry.iter().filter(|e| !adopted_unpromoted(e));
    let owned_ids: BTreeSet<String> = owners()
        .flat_map(|e| {
            [e.short_id.as_str()]
                .into_iter()
                .chain(e.harness_session_id.as_deref())
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect::<Vec<String>>()
        })
        .collect();
    let mut name_owners: HashMap<String, Vec<Option<String>>> = HashMap::new();
    for e in owners() {
        let sid = e.harness_session_id.clone().filter(|s| !s.is_empty());
        for label in e.aliases.iter().chain([&e.name]) {
            name_owners
                .entry(label.clone())
                .or_default()
                .push(sid.clone());
        }
    }
    // Pass one: every gate up to the quiet gate, judged per row; the rows
    // that survive it become the batch's age candidates.
    struct Candidate {
        entry: RegistryEntry,
        ident: String,
        node: Option<String>,
        basis: String,
        terminal: Option<String>,
        pid: Option<u32>,
        class: &'static str,
        grace: i64,
        early_fire: bool,
        hits: Option<Vec<PathBuf>>,
        started_at_ms: Option<i64>,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut lead_roles = crate::lead_state::ManifestRoleCache::new();
    for row in &rows {
        let ident = row
            .session_id
            .clone()
            .or_else(|| row.name.clone())
            .unwrap_or_else(|| row.short_id.clone());
        // An owned row is the registry sweep's business. A stopped row
        // owned ONLY BY NAME is the stopped-copy population: a stopped
        // twin of an fno row keeps nothing by that name alone - the
        // sweep's own gates and the stopped-copy marks judge it below.
        // Id-owned (short id or session id) and every non-stopped row
        // keep as before.
        let id_owned = owned_ids.contains(&row.short_id)
            || row
                .session_id
                .as_deref()
                .is_some_and(|sid| owned_ids.contains(sid));
        let name_owned = row
            .name
            .as_deref()
            .and_then(|n| name_owners.get(n))
            .is_some_and(|sids| {
                sids.iter()
                    .any(|owner| match (owner, row.session_id.as_deref()) {
                        (Some(owner), Some(sid)) => owner == sid,
                        _ => true,
                    })
            });
        let stopped_copy = row.state.as_deref() == Some("stopped");
        let owned_match = if stopped_copy && name_owned && !id_owned {
            false
        } else {
            id_owned || name_owned
        };
        if owned_match {
            summary.kept_owned += 1;
            summary.kept.push(judgement_class(
                &ident,
                None,
                "owned by an fno row".into(),
                false,
                "owned",
            ));
            continue;
        }
        // The user's keep mark on the session itself: an unowned session the
        // user ruled kept. The class is owned - the user owns it by ruling.
        if let Some(why) = row
            .session_id
            .as_deref()
            .and_then(|sid| crate::keep_mark::for_session(home, sid))
        {
            summary
                .kept
                .push(judgement_class(&ident, None, why, false, "owned"));
            continue;
        }
        // Scope off retires nothing and judges nothing: no graph read, no
        // transcript probe.
        if scope == crate::agents_config::RosterScope::Off {
            summary
                .kept
                .push(judgement(&ident, None, "roster scope off".into(), false));
            continue;
        }
        // A session at an open permission prompt waits on a person.
        if crate::prompt_wait::waiting_on_permission(row, roster.carries_pids()) {
            summary.kept.push(judgement_class(
                &ident,
                None,
                "waiting at a permission prompt".into(),
                false,
                "owned",
            ));
            continue;
        }
        // The synthetic identity: the roster row's own fields, shaped like
        // the registry entry the removal cascade and the store index read.
        // Built through the sanctioned constructor and then specialized -
        // the mint guard bars a default-based literal here, and the guard
        // is right that identity fields should be set on purpose.
        let mut entry = RegistryEntry::new(
            row.session_id.clone(),
            crate::state::Lineage::unproven("synthetic row for a read, never written"),
        );
        entry.name = row.name.clone().unwrap_or_else(|| row.short_id.clone());
        entry.short_id = row.short_id.clone();
        entry.harness = Some("claude".into());
        entry.cwd = row.cwd.clone().unwrap_or_default();
        entry.origin = Some("spawn".into());
        // A session a lead manifest names as holder owns a live org role. One
        // finished node never retires a lead: it runs many.
        if lead_roles.holds(&entry) {
            let detail = "lead manifest names this session as holder".to_string();
            summary.holds.push(crate::gc_sweep::Hold {
                id: ident.clone(),
                reason: "live_lead_role",
                detail: detail.clone(),
                age_s: None,
                age_basis: "unmeasured",
                escalated: false,
            });
            summary
                .kept
                .push(judgement_class(&ident, None, detail, false, "owned"));
            continue;
        }
        let terminal = row
            .state
            .as_deref()
            .filter(|s| crate::claude_roster::is_terminal_roster_state(s));
        if let Some(scope_key) = row.name.as_deref().and_then(|name| scope_workers.get(name)) {
            if let Some(state) = terminal {
                candidates.push(Candidate {
                    entry,
                    ident,
                    node: None,
                    basis: format!("territory blueprinter for scope {scope_key}"),
                    terminal: Some(state.to_string()),
                    pid: row.pid,
                    class: "fleet",
                    grace: grace_secs,
                    early_fire: false,
                    hits: None,
                    started_at_ms: row.started_at_ms,
                });
            } else {
                summary.kept.push(judgement_class(
                    &ident,
                    None,
                    format!(
                        "territory blueprinter for scope {scope_key}: harness state {} is not terminal",
                        row.state.as_deref().unwrap_or("unknown")
                    ),
                    false,
                    "fleet",
                ));
            }
            continue;
        }
        let Some(graph) = graph.as_mut() else {
            summary.kept.push(judgement_class(
                &ident,
                None,
                "graph unreadable".into(),
                false,
                "contested",
            ));
            continue;
        };
        let hits = transcripts(&entry);
        // A session whose own tail waits on a person keeps, as the registry
        // sweep's WaitingOnUser keep does, up to the same cap.
        if let Some(finding) = crate::reap_evidence::tail_finding(hits.as_deref(), "claude")
            .filter(crate::reap_evidence::finding_waits_on_user)
        {
            let quiet = newest_mtime_age(hits.as_deref(), now);
            if quiet.is_none_or(|age| age < crate::gc::WAITING_ON_USER_CAP_SECS) {
                summary.kept.push(judgement_class(
                    &ident,
                    None,
                    format!("waiting on user: transcript tail reads {}", finding.word),
                    false,
                    "owned",
                ));
                continue;
            }
        }
        let sid = entry.harness_session_id.as_deref().unwrap_or("").trim();
        let mut verdict = provenance_verdict(&entry, sid, graph, hits.as_deref(), None);
        // An additional PR with no recorded merge holds a done node until one
        // GitHub read per extra settles it; an apply run stamps the answer so
        // every other reader stops holding too.
        while let Some(crate::gc_sweep::ProvenanceHold::PrStateContradicts { node: held, .. }) =
            verdict.hold.clone()
        {
            let unsettled = graph
                .pr_state
                .get(&held)
                .is_some_and(|(_, _, open)| *open > 0);
            if !unsettled
                || !crate::additional_prs::settle_node_extras(
                    home,
                    &held,
                    &mut extra_read,
                    !dry_run,
                )
            {
                break;
            }
            if let Some(state) = graph.pr_state.get_mut(&held) {
                state.2 = 0;
            }
            verdict = provenance_verdict(&entry, sid, graph, hits.as_deref(), None);
        }
        let node = verdict.route.node.clone();
        // A hold (conflict or PR contradiction) names itself, and stays a
        // keep at every scope: contested truth is not a scope question.
        if let Some(hold) = &verdict.hold {
            summary.kept.push(judgement_class(
                &ident,
                node,
                hold.as_str().to_string(),
                false,
                "contested",
            ));
            continue;
        }
        // The basis names why the row may retire. `all` widens the
        // population to rows fno ITSELF spawned (the sessions join or the
        // registry) whose work is open; a name pattern or a transcript
        // mention is exactly how a hand-started operator session acquires a
        // phantom node, so weak provenance keeps even at `all`.
        // NoProvenance keeps at EVERY scope: an operator session names no
        // fno node, so this keep is by construction, not by default value.
        // open NODE state alone is not evidence a SESSION is alive.
        // A terminal harness state on the row itself, a parked or
        // never-started node, or a recorded merge the status lags release
        // the open-work hold the same way they do in the registry sweep -
        // INSIDE the population the scope already allows. `all` is the only
        // scope whose population includes open-work rows, so the release
        // retires there; at every other scope the row still keeps, and the
        // reason names the release so the operator can see what a wider
        // scope would do. Supersession is registry-only: roster rows carry
        // no created_at to order by.
        let via = verdict
            .route
            .source
            .map(|s| s.as_str())
            .unwrap_or("sessions");
        // The fno-ownership marker: a sessions[] row fno wrote, a reap
        // receipt an earlier retirement staged for this session (the same
        // `<harness>-<session id>` key `write_receipt` files under - a
        // stat, not a receipt build, which would walk the transcript store
        // per row), or a claimed launch record naming a launcher session -
        // the record `native_bg_mint` already reads as `origin: spawn`,
        // written only by a launcher hook or dispatcher that observed the
        // launch. An empty `launcher_session` names no launcher and is no
        // evidence. A name pattern or a transcript mention is exactly how a
        // hand-started session acquires a phantom node, so weak provenance
        // is not a marker. Checked only where a retirement is possible.
        // Sessions only: the Registry source reads the entry's stored node
        // field, which a synthetic roster row never carries, so naming it
        // here would be a dead arm.
        let strong_source = matches!(
            verdict.route.source,
            Some(crate::node_route::NodeSource::Sessions)
        );
        // Mark one of the stopped-copy pair, consulted wherever any other
        // ownership marker is: the saved job replays a `--settings` file
        // under one of fno's route-settings dirs (the spawn floor's under
        // the state root, or the model-env scrub's under the agents
        // home), a launch flag only fno's own launcher writes. The prefix
        // reads path components, so a sibling directory shares nothing.
        let route_settings_mark = job_settings(row).is_some_and(|saved| {
            route_settings_dirs
                .iter()
                .any(|dir| std::path::Path::new(&saved).starts_with(dir))
        });
        let ownership_marker = || {
            route_settings_mark
                || entry
                    .harness_session_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(|sid| {
                        crate::receipt::reap_receipt_path_for(home, entry.harness_name(), sid)
                            .exists()
                            || crate::launch_record::claimed_edge(home.root(), sid)
                                .is_some_and(|record| !record.launcher_session.is_empty())
                    })
        };
        let marker_class = if strong_source || ownership_marker() {
            "fleet"
        } else {
            "unmarked"
        };
        // An open execute row on an unfinished node makes the session a
        // worker, never a planner whose finished plan retires it.
        if let WorkState::Open { .. } = &verdict.work {
            if strong_source
                && !crate::gc_sweep::executing_unfinished(graph, &sid.to_ascii_lowercase())
            {
                if let Some(signals) = crate::planning_lane::signals(graph, sid, &entry.name) {
                    if !signals.assignments.is_empty() {
                        if let Some((planning_node, planning_status)) =
                            crate::planning_lane::unfinished(
                                &signals.assignments,
                                &signals.closed,
                                &signals.plan_written,
                                false,
                            )
                        {
                            let reason_node = planning_node.clone();
                            summary.kept.push(judgement_class(
                                &ident,
                                Some(reason_node),
                                "planning assignment not finished by this session".to_string()
                                    + &format!(": {planning_node} {planning_status}"),
                                false,
                                "fleet",
                            ));
                            continue;
                        }
                        let nodes = signals
                            .assignments
                            .iter()
                            .map(|(node, _)| node.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        candidates.push(Candidate {
                            entry,
                            ident,
                            node,
                            basis: format!("planning finished: {nodes} (via sessions)"),
                            terminal: terminal.map(str::to_string),
                            pid: row.pid,
                            class: "fleet",
                            grace: crate::gc::PLANNING_IDLE_RETIRE_SECS,
                            early_fire: false,
                            hits: hits.clone(),
                            started_at_ms: row.started_at_ms,
                        });
                        continue;
                    }
                }
            }
        }
        // the terminal read hoisted out of the Open arm. Every row
        // here is claude by construction, so `row.state` is in hand, and
        // recency must be able to yield to it exactly as the registry
        // sweep's grace_gate does.
        let open_release: Option<String> = match &verdict.work {
            WorkState::Open { node: n, status } => {
                let inactive = crate::gc::INACTIVE_NODE_STATUSES.contains(&status.as_str());
                let merged = verdict.merged_but_open.is_some();
                if terminal.is_some() || inactive || merged {
                    Some(match (terminal, inactive, merged) {
                        (Some(state), _, _) => format!(
                            "session terminal: harness state {state} (via {via}); node {n} {status}"
                        ),
                        (None, true, _) => format!("node {n} is {status}, not active work"),
                        (None, false, true) => {
                            format!("node {n} {status}; recorded merge_status merged")
                        }
                        (None, false, false) => unreachable!("release required a positive fact"),
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        // Mark two of the stopped-copy pair, judged only where no
        // provenance answered: the row's name belongs to a fno registry
        // row whose OWN session is listed and non-terminal - a stopped
        // twin of a session still running. An original that is itself
        // stopped keeps: a mass stop is indistinguishable from a paused
        // original by name alone. An adopted, unpromoted row owns
        // nothing, so it mints no mark, mirroring the keep above.
        let stopped_copy_basis = || -> Option<String> {
            if terminal != Some("stopped") {
                return None;
            }
            if route_settings_mark {
                return Some("stopped copy: route-settings launch mark".to_string());
            }
            let name = row.name.as_deref()?;
            for e in registry {
                if adopted_unpromoted(e) {
                    continue;
                }
                if e.name != name && !e.aliases.iter().any(|a| a == name) {
                    continue;
                }
                let Some(orig) = e.harness_session_id.as_deref().filter(|s| !s.is_empty()) else {
                    continue;
                };
                if roster_states
                    .get(orig)
                    .is_some_and(|st| !crate::claude_roster::is_terminal_roster_state(st))
                {
                    return Some(format!("stopped copy: name matches live fno row {name}"));
                }
            }
            None
        };
        let basis: String = match &verdict.work {
            WorkState::AllDone { nodes } => {
                if strong_source || ownership_marker() {
                    format!("every named node done: {} (via {via})", nodes.join(", "),)
                } else {
                    summary.kept.push(judgement(
                        &ident,
                        node,
                        format!("no fno ownership marker (via {via})"),
                        false,
                    ));
                    continue;
                }
            }
            WorkState::Open { node: n, status } => {
                let scope_all_strong = scope == crate::agents_config::RosterScope::All
                    && (strong_source || ownership_marker());
                // The open-PR keep at scope all, asked through the one
                // predicate the registry sweep runs: the graph record names
                // the candidate and both sweeps read the same answer. No
                // GitHub reader is supplied here, so a candidate holds as it
                // always has - the record alone decides at this scope. The
                // default scope is unchanged.
                if scope_all_strong {
                    match open_pr_verdict(graph, sid, n, &entry.cwd, true, None) {
                        OpenPrVerdict::Holds { node, pr } | OpenPrVerdict::Unread { node, pr } => {
                            summary.kept.push(judgement_class(
                                &ident,
                                Some(node.clone()),
                                format!("open pr: {node} #{pr}"),
                                false,
                                marker_class,
                            ));
                            continue;
                        }
                        _ => {}
                    }
                }
                match &open_release {
                    Some(release) => {
                        if scope_all_strong {
                            release.clone()
                        } else {
                            summary.kept.push(judgement_class(
                                &ident,
                                Some(n.clone()),
                                format!("open work: {n} {status}; {release}"),
                                false,
                                marker_class,
                            ));
                            continue;
                        }
                    }
                    None if scope_all_strong => {
                        format!("open work {n} {status} at roster scope all (via {via})")
                    }
                    None => {
                        summary.kept.push(judgement_class(
                            &ident,
                            Some(n.clone()),
                            format!("open work: {n} {status}"),
                            false,
                            marker_class,
                        ));
                        continue;
                    }
                }
            }
            WorkState::NoProvenance => {
                // The registry sweep's decision with the roster's own
                // witness: a harness state of `done` is the row's own
                // finished report, so with a receipt marker it falls to the
                // quiet gate every other state takes below. A `stopped`
                // row keeps too unless a stopped-copy mark names it (the
                // saved route-settings launch flag, or a name shared with
                // a live fno row); `failed` and the unmarked rest keep.
                if terminal == Some("done") && ownership_marker() {
                    format!(
                        "no provenance; harness state {state} is the row's own finished report",
                        state = terminal.unwrap_or_default()
                    )
                } else if let Some(basis) = stopped_copy_basis() {
                    basis
                } else {
                    summary.kept.push(judgement(
                        &ident,
                        None,
                        crate::reap_render::NO_PROVENANCE.to_string(),
                        false,
                    ));
                    continue;
                }
            }
        };
        let class = if strong_source || ownership_marker() {
            "fleet"
        } else {
            "unmarked"
        };
        candidates.push(Candidate {
            entry,
            ident,
            node,
            basis,
            terminal: terminal.map(str::to_string),
            pid: row.pid,
            class,
            grace: grace_secs,
            early_fire: true,
            hits,
            started_at_ms: row.started_at_ms,
        });
    }

    // Pass two: ONE batched age call answers every candidate, keyed by
    // `row_handle` - the exact seam `gc_sweep::run` takes, whose production
    // default pages 24 handles per truth probe instead of paying one
    // subprocess per row. Judgements push in roster order. `answered`
    // beside `probed` is what turns "nothing resolved" into a refusal the
    // command can act on (change 1, AC1-ERR).
    let refs: Vec<&RegistryEntry> = candidates.iter().map(|c| &c.entry).collect();
    let ages = age_many(&refs);
    summary.probed = candidates.len();
    for c in &candidates {
        let ident = c.ident.clone();
        let node = c.node.clone();
        let basis = c.basis.clone();
        let class = c.class;
        let probed_age = ages
            .get(&crate::gc::row_handle(&c.entry))
            .copied()
            .flatten();
        // A terminal row the probe left unanswered still has two clocks: its
        // transcript file's mtime, else, with no transcript at all, the
        // listing's start time once that is past the grace.
        let fallback = || -> Option<(i64, String)> {
            c.terminal.as_ref()?;
            if let Some(age) = newest_mtime_age(c.hits.as_deref(), now) {
                return Some((age, format!("transcript file written {age}s ago")));
            }
            if c.hits.as_ref().is_some_and(|h| !h.is_empty()) {
                return None;
            }
            let age = now - c.started_at_ms? / 1000;
            (age > c.grace).then(|| (age, format!("no transcript; listed start {age}s ago")))
        };
        let (age, clock) = match probed_age {
            Some(age) => (Some(age), None),
            None => match fallback() {
                Some((age, clock)) => (Some(age), Some(clock)),
                None => (None, None),
            },
        };
        if age.is_some() {
            summary.answered += 1;
        }
        let basis = match clock {
            Some(clock) => format!("{basis}; {clock}"),
            None => basis,
        };
        let pid_gone = c.pid.is_some_and(crate::daemon::pid_is_gone);
        let pid_dead = c.pid.is_none() || pid_gone;
        match age {
            None => summary.kept.push(judgement_class(
                &ident,
                node,
                "transcript unresolved".into(),
                false,
                class,
            )),
            Some(_age) if !c.early_fire && c.terminal.is_none() => {
                summary.kept.push(judgement_class(
                    &ident,
                    node,
                    format!(
                        "session not terminal: harness state {}",
                        c.terminal.as_deref().unwrap_or("unknown")
                    ),
                    false,
                    class,
                ))
            }
            Some(age) if !c.early_fire && age <= c.grace => summary.kept.push(judgement_class(
                &ident,
                node,
                format!("active: transcript written {age}s ago"),
                false,
                class,
            )),
            Some(_age) if !c.early_fire && !pid_dead => summary.kept.push(judgement_class(
                &ident,
                node,
                format!("active: process for {} is alive", ident),
                false,
                class,
            )),
            Some(age) if c.early_fire && age <= c.grace && !pid_gone && c.terminal.is_none() => {
                summary.kept.push(judgement_class(
                    &ident,
                    node,
                    format!("active: transcript written {age}s ago"),
                    false,
                    class,
                ))
            }
            Some(age) => {
                // Name the early fire: a retirement INSIDE the grace window
                // went because the harness says the session finished, not
                // because the transcript aged out. A dead pid and a terminal
                // harness state are the two early-fire witnesses.
                let basis = if c.early_fire && c.terminal.is_some() && age <= c.grace {
                    format!(
                        "{basis}; session terminal: harness state {}",
                        c.terminal.as_deref().unwrap_or_default()
                    )
                } else {
                    basis
                };
                let basis = if pid_gone {
                    format!("{basis}; pid {} is gone", c.pid.unwrap_or(0))
                } else {
                    basis
                };
                if dry_run {
                    summary
                        .retired
                        .push(judgement_class(&ident, node, basis, true, class));
                } else {
                    let outcome = remove(&c.entry);
                    if outcome.satisfies_applied() {
                        write_receipt(
                            home,
                            &c.entry,
                            &outcome,
                            node.as_deref(),
                            &basis,
                            transcripts,
                        );
                        summary
                            .retired
                            .push(judgement_class(&ident, node, basis, true, class));
                    } else {
                        // Name WHY the removal did not confirm, not just the
                        // outcome tag: the detail is what tells the operator
                        // whether the row is a race to re-run or a real
                        // refusal (sub-defect b).
                        let detail = outcome.detail().unwrap_or_else(|| "no detail".to_string());
                        summary.refused.push((
                            ident.clone(),
                            format!(
                                "the native removal did not confirm ({}: {detail})",
                                outcome.as_str()
                            ),
                        ));
                    }
                }
            }
        }
    }
    summary
}

/// Stage a reap receipt for a roster-only row this pass positively removed,
/// unless an earlier retirement already staged one (its record is the
/// record it made; this pass's fresh outcome is in the summary).
fn write_receipt(
    home: &crate::paths::AgentsHome,
    entry: &RegistryEntry,
    outcome: &CascadeOutcome,
    node: Option<&str>,
    basis: &str,
    transcripts: &dyn Fn(&RegistryEntry) -> Option<Vec<PathBuf>>,
) {
    // The event's `resumable` is the receipt's measured resume-evidence
    // verdict (the same basis the retirement sweep emits), never the fact
    // that a receipt happened to stage: a transcript gone from the store
    // reports `no-transcript` even though the receipt itself staged fine.
    let (receipt_staged, evidence) = match crate::receipt::build_reap_receipt(
        entry,
        None,
        crate::receipt::Writer::RosterReap,
        transcripts,
    ) {
        Ok(mut receipt) => {
            let evidence = crate::gc_sweep::resume_evidence_effect(&receipt);
            if crate::receipt::reap_receipt_path(home, &receipt).exists() {
                (true, evidence)
            } else {
                receipt.effects = vec![outcome.effect_record("active-surface")];
                let staged = crate::receipt::write_reap_receipt(home, &receipt).is_ok();
                (staged, evidence)
            }
        }
        Err(_) => (false, crate::gc_sweep::resume_evidence_effect_unbuilt()),
    };
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let _ = emitter.emit(
        "agent_row_reaped",
        &serde_json::json!({
            "short_id": entry.short_id,
            "name": entry.name,
            "node_id": node,
            "session_id": entry.harness_session_id,
            "termination_event": false,
            "harness": entry.harness_name(),
            "harness_session_id": entry.harness_session_id,
            "basis": basis,
            "resumable": evidence.outcome == "confirmed-removed",
            "resumable_basis": evidence.detail,
            "receipt_staged": receipt_staged,
            "remover": "roster-reap",
        }),
    );
}

/// The production shell: enumeration, registry, graph, transcripts and the
/// removal cascade from the live seams.
pub fn roster_reap(
    home: &crate::paths::AgentsHome,
    _cwd: &std::path::Path,
    grace_secs: i64,
    scope: crate::agents_config::RosterScope,
    dry_run: bool,
) -> RosterReapSummary {
    let roster = crate::claude_roster::read_all_agents_union_fresh();
    let registry = match crate::state::load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(e) => {
            // The same fail-closed posture the registry sweep holds: a
            // registry that cannot be read cannot prove that none of its
            // rows owns a session, so this sweep removes nothing.
            let mut summary = RosterReapSummary::default();
            summary.instrument_unread = true;
            summary.kept = vec![judgement_class(
                "",
                None,
                format!("registry unreadable: {e}"),
                false,
                "contested",
            )];
            return summary;
        }
    };
    let store = std::cell::RefCell::new(crate::gc_inventory::HarnessStoreIndex::default());
    // The blueprinter record store is deleted, so no recorded scope workers
    // exist and the sweep's blueprinter leg matches nothing.
    let scope_workers = BTreeMap::new();
    // The saved `--settings` reader for the stopped-copy arm: the job's
    // own state.json under the jobs root its roster account resolves to
    // (an isolated account's config dir, else the ambient jobs dir). The
    // same read the revive path makes before respawning a saved job.
    let account_dirs = crate::claude_roster::isolated_account_dirs();
    let job_settings = |row: &ClaudeAgentRow| -> Option<String> {
        let state = match row.account.as_deref() {
            Some(id) => {
                let dir = account_dirs
                    .iter()
                    .find(|(aid, _)| aid == id)
                    .map(|(_, dir)| dir)?;
                dir.join("jobs").join(&row.short_id).join("state.json")
            }
            None => crate::scratch::default_jobs_dir()?
                .join(&row.short_id)
                .join("state.json"),
        };
        crate::reentry::saved_job_settings(&state)
    };
    run_with_scope_workers(
        home,
        grace_secs,
        scope,
        dry_run,
        &scope_workers,
        &roster,
        &registry.entries,
        &|| crate::gc_sweep::read_graph_entries(home),
        &|e| store.borrow_mut().matches(e),
        &crate::gc::probe_entry_ages,
        crate::daemon::now_epoch_secs(),
        &crate::gc_native::apply_active_surface_removal,
        &job_settings,
    )
}

#[cfg(test)]
#[path = "roster_reap_tests.rs"]
mod tests;
