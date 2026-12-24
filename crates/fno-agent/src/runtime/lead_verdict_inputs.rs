//! The one native owner of every non-journal input to `lead-verdict` :
//! caller team, canonical scope, manifest, config values, graph rows, the
//! check-in window, and the inherited/filed delivery split. `lead_history.rs`
//! keeps the journal scan, verdict, payload, and rendering it already owns.
//!
//! Python assembled these nine values and passed them on the argv (PR 1911);
//! this module is the port that lets the Python shell shrink to a transport
//! (law d-b6cc1a2a: new code in `crates/`, existing Python ported, never
//! extended). Every refusal is a typed `Err` naming the failed reading -
//! nothing here degrades to fleet-wide, zero, or a default verdict.

use crate::harness::{AsHarness, Harness};
use crate::AgentStatus;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The default check-in interval (`config.lead.checkin_interval`, "55m").
pub(crate) const DEFAULT_CHECKIN_SECS: i64 = 3300;
/// The close lookback is twelve check-in intervals (11h at the default). A
/// lead delivers in bursts: on 2026-11-25 one closed five nodes between 05:57Z
/// and 09:30Z, then read `stalled` at 12:42Z because a three-interval (165m)
/// window had already slid past the last close. A stall needs a gap longer than
/// a normal burst-and-review cycle.
const WINDOW_INTERVALS: i64 = 12;
/// The default compaction ceiling for a harness with no override.
pub(crate) const DEFAULT_COMPACTION_CEILING: i64 = 3;
/// Codex compacts about four times as often per hour (the 2026-10-03 lead
/// comparison), so its built-in handoff point sits four claude ceilings out.
const DEFAULT_COMPACTION_CEILING_CODEX: i64 = 12;

/// A sortable instant: the `Z` and `+00:00` UTC spellings must compare equal,
/// so a Z-suffixed manifest date and a +00:00 graph date cannot misorder at
/// the same-second teaming boundary.
fn ts_key(raw: &str) -> String {
    if let Some(stripped) = raw.strip_suffix('Z') {
        format!("{stripped}+00:00")
    } else {
        raw.to_string()
    }
}

/// The delivery trend split so filing cannot inflate it (Python `scope_split`,
/// lead/scope.py). A lead filing real nodes raises undelivered by working
/// well, so the undelivered sides stay split inherited vs filed. Every
/// in-window close counts, whoever filed or closed the row. The close side
/// once carried a guard that dropped a row the lead's own session filed, but
/// the projected row never carried a filer field, so the guard never fired
/// while its tests passed on hand-built rows - and a filer-based exclusion
/// would read a delivering team as stalled anyway, which is what the guard
/// was written to prevent. The graph records no closer (a reconcile is
/// detached on purpose), so there is no closer key to honor and counting
/// every close is the only honest read. A row with no birth date reads as
/// inherited: an old undated backlog is work the lead can be stalled on,
/// never fresh filing that excuses it.
pub(crate) fn scope_split(
    ids: &std::collections::HashSet<String>,
    entries: &[Value],
    generation_start: &str,
    window_start: &str,
) -> (u64, u64, u64, u64) {
    let generation_start = ts_key(generation_start);
    let window = ts_key(window_start);
    let mut inherited_undelivered: u64 = 0;
    let mut filed_undelivered: u64 = 0;
    let mut inherited_closed_in_window: u64 = 0;
    let mut filed_closed_in_window: u64 = 0;
    for row in entries {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !ids.contains(id) {
            continue;
        }
        let created = ts_key(row.get("created_at").and_then(Value::as_str).unwrap_or(""));
        let inherited = created < generation_start;
        if !crate::graph_store::is_terminal_entry(row) {
            if inherited {
                inherited_undelivered += 1;
            } else {
                filed_undelivered += 1;
            }
        } else {
            let completed = ts_key(
                row.get("completed_at")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            if completed >= window {
                if inherited {
                    inherited_closed_in_window += 1;
                } else {
                    filed_closed_in_window += 1;
                }
            }
        }
    }
    (
        inherited_undelivered,
        filed_undelivered,
        inherited_closed_in_window,
        filed_closed_in_window,
    )
}

/// The close lookback for one check-in interval.
fn close_window_secs(interval_secs: i64) -> i64 {
    WINDOW_INTERVALS * interval_secs
}

/// `f"{window_s // 3600}h" if window_s % 3600 == 0 else f"{window_s // 60}m"`
/// - the display spelling Python passed as `--window`.
fn window_display(window_secs: i64) -> String {
    if window_secs % 3600 == 0 {
        format!("{}h", window_secs / 3600)
    } else {
        format!("{}m", window_secs / 60)
    }
}

/// Every input the verdict read needs, resolved. `window` is the display
/// spelling the payload carries.
#[derive(Debug)]
pub(crate) struct VerdictInputs {
    pub scope: String,
    /// The parsed manifest, carried so the verdict command never re-reads it.
    pub manifest: crate::loopcheck::LeadManifest,
    pub manifest_path: PathBuf,
    pub harness: String,
    /// Where the harness answer came from: `manifest`, or `registry` when the
    /// holder row outranked a manifest naming a foreign harness.
    pub harness_source: String,
    /// Set when the holder row's harness differs from the manifest's claim:
    /// the manifest is stale, the row wins, and the payload says so.
    pub harness_disagreement: Option<String>,
    pub now: chrono::DateTime<chrono::Utc>,
    pub window: String,
    pub checkin_interval_secs: i64,
    pub team_age_secs: i64,
    pub generation_start: String,
    pub generation_start_source: String,
    pub team_inherited: Option<bool>,
    pub team_from_session: Option<String>,
    pub compaction_ceiling: u64,
    pub inherited_undelivered: u64,
    pub filed_undelivered: u64,
    pub inherited_closed_in_window: u64,
    /// In-window closes on rows filed after the team's generation start,
    /// whoever filed or closed them.
    pub filed_closed_in_window: u64,
}

/// The caller's canonical team scope: explicit `--scope` wins (canonicalized,
/// refused when it names nothing); else the live registry row for this
/// session's own identity, requiring a stamped team on a row the
/// `row_verdict` door has not finished. Shared by the
/// verdict, checkin and history commands: the Rust reader tolerates unknown
/// keys, so a registry row carrying a field this binary predates no longer
/// blinds the team resolution the way the strict Python reader did.
pub(crate) fn resolve_scope(
    explicit_scope: Option<&str>,
    registry_path: &Path,
) -> Result<String, String> {
    with_live_grants(|grants| {
        resolve_scope_in(
            explicit_scope,
            registry_path,
            grants,
            &crate::team_reap::transcript_age_now,
        )
    })
}

/// Call `f` with the grant receipts this machine holds.
fn with_live_grants<T>(f: impl FnOnce(&Grants) -> T) -> T {
    let role_of = |scope: &str| {
        let answer =
            crate::territory::resolve_role_kind(&serde_json::json!({"scopes": [scope]})).ok()?;
        Some((
            answer.get("level")?.as_u64()? as u32,
            answer.get("scope")?.as_str()?.to_string(),
        ))
    };
    // A grant recorded for another project on this machine never stamps here.
    let laws = || {
        let mut index = crate::decision_index::default_store_live().map_err(|e| e.to_string())?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let project =
            crate::law_match::resolve_project(Some(&cwd), &crate::law_match::settings_sources())
                .ok();
        crate::decision_index::retain_in_scope(&mut index, project.as_deref());
        Ok(index)
    };
    let vacated_at = |session: &str| newest_vacate(&role_journals(), session);
    let promoted_at = |name: &str| newest_promote(&role_journals(), name);
    f(&Grants {
        spaces_root: &crate::paths::spaces_root(),
        laws: &laws,
        role_of: &role_of,
        vacated_at: &vacated_at,
        promoted_at: &promoted_at,
    })
}

/// Where a user grant can live when the registry row lost its stamp: the
/// session's lead manifest, or a law row the agent recorded from the user's
/// chat words. Injected so a test reads no machine state.
struct Grants<'a> {
    spaces_root: &'a Path,
    laws: &'a dyn Fn() -> Result<crate::decision_index::Index, String>,
    role_of: &'a dyn Fn(&str) -> Option<(u32, String)>,
    /// When this session last gave up a role (`agent_role_vacated`). A chat
    /// grant older than that is spent: `org done` must not be undone by it.
    vacated_at: &'a dyn Fn(&str) -> Option<chrono::DateTime<chrono::Utc>>,
    /// When this row last took a role by name (`agent_promoted`). A grant older
    /// than that never widens: a later promote may have narrowed it on purpose.
    promoted_at: &'a dyn Fn(&str) -> Option<chrono::DateTime<chrono::Utc>>,
}

fn parse_ts(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

/// Both journals a role event can land in: the agents home's own and the state
/// root's. `hq done` writes the first, a succession at spawn the second.
fn role_journals() -> [PathBuf; 2] {
    let home = crate::paths::AgentsHome::from_env();
    [
        home.events_jsonl(),
        crate::client_commands::trace_events_path(&home),
    ]
}

/// The newest `kind` event in the journals whose `pointer` field equals
/// `value`. The store also answers the aliases of a type, and an alias can
/// mean another thing (a dead holder did not give its role up), so the exact
/// type is checked here.
fn newest_event(
    journals: &[PathBuf],
    kind: &str,
    pointer: &str,
    value: &str,
) -> Option<chrono::DateTime<chrono::Utc>> {
    let query = crate::event_store::EventQuery {
        types: vec![kind.to_string()],
        ..Default::default()
    };
    let newest_in = |journal: &PathBuf| {
        crate::event_store::journal_text_checked(journal, &query)
            .unwrap_or_else(|e| {
                eprintln!("warning: {kind} rows not read: {e}");
                String::new()
            })
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|e| e.get("type").and_then(Value::as_str) == Some(kind))
            .filter(|e| e.pointer(pointer).and_then(Value::as_str) == Some(value))
            .filter_map(|e| parse_ts(e.get("ts")?.as_str()?))
            .max()
    };
    journals.iter().filter_map(newest_in).max()
}

/// The newest time `session` itself gave up a role.
fn newest_vacate(journals: &[PathBuf], session: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    newest_event(
        journals,
        "agent_role_vacated",
        "/data/holder_session",
        session,
    )
}

/// The newest `agent_promoted` time for the row named `name`.
fn newest_promote(journals: &[PathBuf], name: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    newest_event(journals, "agent_promoted", "/data/name", name)
}

/// The line that tells an agent how to record a grant the user says in chat.
pub(crate) fn chat_grant_line(scope: &str, handle: &str) -> String {
    format!(
        "When the user grants it in chat, record their exact words: fno inbox decisions set \
         'role-grant:{scope}' '{handle}' --scope internal --quote '<their words>' --why 'the \
         user granted this role in chat'. The next check-in stamps the role."
    )
}

fn resolve_scope_in(
    explicit_scope: Option<&str>,
    registry_path: &Path,
    grants: &Grants,
    transcript_age_s: &dyn Fn(&str) -> Option<i64>,
) -> Result<String, String> {
    if let Some(raw) = explicit_scope {
        let canonical = crate::territory::canonical_scope(raw.trim());
        if canonical.is_empty() {
            return Err("--scope names no team territory.".to_string());
        }
        let (session, harness) = crate::claims::resolve_identity();
        if let (Some(session), Some(harness)) = (session, harness) {
            if let Ok(registry) = crate::state::load_registry(registry_path) {
                if let Some(row) =
                    crate::lead_state::find_by_session(&registry.entries, &session, Some(&harness))
                {
                    let writing = crate::lead_state::served_live(&session, transcript_age_s);
                    if writing
                        || (!matches!(row.status, AgentStatus::Failed)
                            && !matches!(
                                crate::row_verdict::fno_verdict(row),
                                crate::row_verdict::RowVerdict::Finished(_)
                            ))
                    {
                        heal_role(registry_path, grants, &session, row, Some(&canonical));
                    }
                }
            }
        }
        return Ok(canonical);
    }
    let (session, harness) = crate::claims::resolve_identity();
    let (Some(session), Some(harness)) = (session, harness) else {
        return Err("cannot resolve the caller's team: no teamed registry row. \
             Pass --scope explicitly."
            .to_string());
    };
    let registry = crate::state::load_registry(registry_path).map_err(|e| {
        format!("cannot resolve the caller's team: the agent registry could not be read: {e}")
    })?;
    let Some(row) = crate::lead_state::find_by_session(&registry.entries, &session, Some(&harness))
    else {
        return Err(format!(
            "cannot resolve the caller's team: no registry row names session {session}"
        ));
    };
    // A stored terminal word refuses only a session the harness is not
    // writing: the sweep can stamp `exited` over a live session (measured
    // 2026-11-03 on a lead whose transcript kept moving), and the check-in
    // is the one command that session runs from inside itself.
    let served_live = crate::lead_state::served_live(&session, transcript_age_s);
    if matches!(row.status, AgentStatus::Failed) && !served_live {
        return Err(format!(
            "the registry row for {session} is failed, a terminal state"
        ));
    }
    if !served_live {
        if let crate::row_verdict::RowVerdict::Finished(why) = crate::row_verdict::fno_verdict(row)
        {
            return Err(format!(
                "the registry row for {session} is finished ({why}), a terminal state"
            ));
        }
    }
    let stamped = row
        .role_scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let team = match stamped.filter(|_| row.role_level.is_some()) {
        Some(team) => team,
        None => heal_role(registry_path, grants, &session, row, None).ok_or_else(|| {
            format!(
                "the registry row for {session} carries no complete role, and no live lead \
                 manifest or chat grant holds a grant the user made: the row is \
                 unstamped, so no team proves this session's authority. Ask your lead \
                 to grant the team. {}",
                chat_grant_line("<scope>", &row.name)
            )
        })?,
    };
    let team = team.as_str();
    let canonical = crate::territory::canonical_scope(team);
    if canonical.is_empty() {
        return Err("this session holds no team. Pass --scope <territory>.".to_string());
    }
    Ok(canonical)
}

/// A hand-off can leave the registry row unstamped while the user's grant
/// still stands. Two receipts hold it: a live (not superseded) lead manifest
/// for this exact session granted by `human`, or the newest user-ruling law
/// at `role-grant:<scope>` naming this row. The row re-stamps from the first
/// one found and the check-in goes on.
fn heal_role(
    registry_path: &Path,
    grants: &Grants,
    session: &str,
    row: &crate::state::RegistryEntry,
    requested: Option<&str>,
) -> Option<String> {
    let (scope, level) =
        manifest_grant(grants.spaces_root, session).or_else(|| chat_grant(grants, session, row))?;
    if let Some(requested) = requested {
        if crate::territory::canonical_scope(&scope) != requested {
            let cwd = std::env::current_dir().ok()?;
            let projects = crate::org_board::project_map(&cwd).ok()?;
            let entries = crate::territory::graph_entries(&cwd).ok()?;
            let entry_of = |id: &str| {
                entries
                    .iter()
                    .find(|row| crate::org_board::s_str(row, "id") == Some(id))
            };
            if !crate::territory::scope_contains(&scope, requested, &entry_of, &projects) {
                return None;
            }
        }
    }
    stamp_role(registry_path, session, scope, level)
}

/// A law may name a row by handle, by short id, or by the 8-character session
/// prefix a user reads off a status line.
fn law_names_session(decision: &str, names: &[&str], session: &str) -> bool {
    let matches = |target: &str| {
        !target.is_empty()
            && (names.contains(&target) || (target.len() >= 8 && session.starts_with(target)))
    };
    // A status line may annotate the grantee with " on <host>".
    matches(decision)
        || decision.split_once(" on ").is_some_and(|(target, host)| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                && matches(target)
        })
}

/// A user-ruling law row at `role-grant:<scope>` whose decision names this
/// row's handle, short id or session. The scope resolves to its level.
/// The user's words are stored, not checked against a transcript: the same
/// limit `law set --rationale` and the freeze lift carry (lead ruling C). A
/// live rival holder still refuses the stamp in `stamp_role`.
fn chat_grant(
    grants: &Grants,
    session: &str,
    row: &crate::state::RegistryEntry,
) -> Option<(String, u32)> {
    let index = (grants.laws)().ok()?;
    let subject = newest_grant_law(&index, grants, session, row)?
        .get("subject")?
        .as_str()?;
    let (level, scope) = (grants.role_of)(subject.strip_prefix("role-grant:")?.trim())?;
    Some((scope, level))
}

/// The newest unspent user grant that names this row.
fn newest_grant_law<'a>(
    index: &'a crate::decision_index::Index,
    grants: &Grants,
    session: &str,
    row: &crate::state::RegistryEntry,
) -> Option<&'a Value> {
    let names = [row.name.as_str(), row.short_id.as_str(), session];
    let spent_before = (grants.vacated_at)(session);
    let mut rows: Vec<&Value> = index
        .rows
        .iter()
        .filter(|r| crate::decision_index::is_user_ruling(r))
        .filter(|r| {
            r.get("decision")
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|d| law_names_session(d, &names, session))
        })
        .filter(|r| {
            r.get("subject")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("role-grant:"))
        })
        .filter(|r| match spent_before {
            Some(vacated) => r
                .get("ts")
                .and_then(Value::as_str)
                .and_then(parse_ts)
                .is_some_and(|ts| ts > vacated),
            None => true,
        })
        .collect();
    rows.sort_by_key(|r| {
        r.get("ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    });
    rows.last().copied()
}

/// The role the newest grant names, when it strictly contains the role the row
/// holds and postdates the row's last promote.
fn wider_grant(
    grants: &Grants,
    session: &str,
    row: &crate::state::RegistryEntry,
    held: &str,
    contains: &dyn Fn(&str, &str) -> bool,
) -> Option<(String, u32)> {
    let index = (grants.laws)().ok()?;
    let law = newest_grant_law(&index, grants, session, row)?;
    if let Some(promoted) = (grants.promoted_at)(&row.name) {
        if parse_ts(law.get("ts")?.as_str()?)? <= promoted {
            return None;
        }
    }
    let subject = law.get("subject")?.as_str()?;
    let (level, scope) = (grants.role_of)(subject.strip_prefix("role-grant:")?.trim())?;
    contains(&scope, held).then_some((scope, level))
}

/// The user widened a lead that already holds a role: `heal_role` skips a
/// stamped row, and `promote` refuses a self-edit. Re-stamp from the newest
/// wider grant. Answers `(held, wider)` when the role moved.
pub(crate) fn honor_wider_grant(home: &crate::paths::AgentsHome) -> Option<(String, String)> {
    // Most callers hold no stamped row: they read no graph and no law store.
    let (row, session) = stamped_live_row(home)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Rung derivation reads this map: a guessed empty one would hide a rival.
    let projects = crate::org_board::project_map(&cwd).ok()?;
    let entries = crate::territory::graph_entries(&cwd).unwrap_or_default();
    let lead_enabled = crate::lead_state::lead_loop_enabled(&cwd);
    let (name, held, scope, level) = with_live_grants(|grants| {
        widen_stamped_role(
            home,
            grants,
            &row,
            &session,
            &projects,
            &entries,
            lead_enabled,
        )
    })?;
    crate::role_grant::settle_user_rescope(home, &name, &held, &scope, level);
    Some((held, scope))
}

/// This session's registry row, when it is live and holds a whole role.
fn stamped_live_row(
    home: &crate::paths::AgentsHome,
) -> Option<(crate::state::RegistryEntry, String)> {
    let (session, harness) = crate::claims::resolve_identity();
    let (session, harness) = (session?, harness?);
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let row = crate::lead_state::find_by_session(&registry.entries, &session, Some(&harness))?;
    if matches!(row.status, AgentStatus::Failed)
        || matches!(
            crate::row_verdict::fno_verdict(row),
            crate::row_verdict::RowVerdict::Finished(_)
        )
    {
        return None;
    }
    row.role_level?;
    row.role_scope.as_deref().filter(|s| !s.trim().is_empty())?;
    Some((row.clone(), session))
}

fn widen_stamped_role(
    home: &crate::paths::AgentsHome,
    grants: &Grants,
    row: &crate::state::RegistryEntry,
    session: &str,
    projects: &std::collections::HashMap<String, String>,
    entries: &[Value],
    lead_enabled: bool,
) -> Option<(String, String, String, u32)> {
    let held = row.role_scope.clone()?;
    let entry_of = |id: &str| entries.iter().find(|e| e["id"].as_str() == Some(id));
    let contains = |outer: &str, inner: &str| {
        crate::territory::scope_contains(outer, inner, &entry_of, projects)
    };
    let (scope, level) = wider_grant(grants, session, row, &held, &contains)?;
    match crate::role_grant::rescope_from_user_grant(
        home,
        row,
        &scope,
        level,
        projects,
        lead_enabled,
    ) {
        Ok(()) => {
            eprintln!("lead: the user's grant widened this role from {held} to {scope}");
            Some((row.name.clone(), held, scope, level))
        }
        Err(e) => {
            eprintln!("lead: the user's grant over {scope} did not apply: {e}");
            None
        }
    }
}

fn manifest_grant(spaces_root: &Path, session: &str) -> Option<(String, u32)> {
    use crate::claude_adopt::manifest_field;
    let manifests = crate::lead_state::collect_lead_manifests(spaces_root);
    let superseded = crate::lead_state::superseded_manifests(&manifests);
    manifests
        .iter()
        .filter(|(path, _)| !superseded.contains(path))
        .find_map(|(_, content)| {
            let ours = manifest_field(content, "harness_session_id").as_deref() == Some(session);
            let user = manifest_field(content, "role_grantor").as_deref() == Some("human");
            let scope = manifest_field(content, "role_scope").filter(|s| !s.trim().is_empty())?;
            let level =
                manifest_field(content, "role_level").and_then(|l| l.parse::<u32>().ok())?;
            (ours && user).then_some((scope, level))
        })
}

fn stamp_role(registry_path: &Path, session: &str, scope: String, level: u32) -> Option<String> {
    crate::state::update_registry(registry_path, |doc| {
        // Another live holder of the territory means a real conflict, not a
        // dropped stamp: healing would mint a second holder.
        let key = crate::lead_state::territory_key(&scope);
        let mine = |r: &crate::state::RegistryEntry| {
            [
                r.harness_session_id.as_deref(),
                r.cc_session_id.as_deref(),
                r.session_id.as_deref(),
            ]
            .contains(&Some(session))
        };
        if doc.entries.iter().any(|r| {
            !mine(r)
                && !crate::lead_state::is_terminal(r)
                && r.role_scope
                    .as_deref()
                    .is_some_and(|s| crate::lead_state::territory_key(s) == key)
        }) {
            return None;
        }
        let row = doc.entries.iter_mut().find(|r| {
            [
                r.harness_session_id.as_deref(),
                r.cc_session_id.as_deref(),
                r.session_id.as_deref(),
            ]
            .contains(&Some(session))
        })?;
        // Half a role is no role: the grant completes it.
        if row.role_level.is_some()
            && row
                .role_scope
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            return None;
        }
        row.role_scope = Some(scope.clone());
        row.role_level = Some(level);
        row.role_grantor = Some("human".to_string());
        eprintln!(
            "lead: re-stamped the registry row for {session} over {scope:?} from the user's grant"
        );
        Some(scope.clone())
    })
    .ok()
    .flatten()
}

/// The manifest the verdict reads: explicit and authoritative, else
/// `<space>/leads/<scope>.md` for the named scope (a deliberate change from
/// Python, which resolved the CALLER's manifest even under an explicit scope
/// - reading one team's lead through another team's manifest is the bug
/// closes).
fn resolve_manifest(
    cwd: &Path,
    scope: &str,
    explicit_manifest: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(p) = explicit_manifest {
        let path = p.to_path_buf();
        if !path.is_file() {
            return Err(format!("{}: manifest not found", path.display()));
        }
        return Ok(path);
    }
    let path = crate::lead_state::manifest_path(&crate::paths::space_dir(cwd), scope)?;
    if !path.is_file() {
        return Err(format!("{}: manifest not found", path.display()));
    }
    Ok(path)
}

fn generation_start(
    registry: &crate::state::Registry,
    harness: &str,
    manifest: &crate::loopcheck::LeadManifest,
    manifest_created_at: &str,
    manifest_created: &chrono::DateTime<chrono::FixedOffset>,
    registry_path: &Path,
) -> Result<(String, String), String> {
    let Some(session_id) = manifest
        .harness_session_id
        .as_deref()
        .filter(|session_id| !session_id.trim().is_empty())
    else {
        return Ok((manifest_created_at.to_string(), "manifest".to_string()));
    };
    let Some(row) = registry.find_by_session(harness, session_id) else {
        return Ok((manifest_created_at.to_string(), "manifest".to_string()));
    };
    let row_created = chrono::DateTime::parse_from_rfc3339(&row.created_at).map_err(|error| {
        format!(
            "{}: registry row for session {session_id} has invalid created_at: {error}",
            registry_path.display()
        )
    })?;
    let (start, source) = if row_created < manifest_created.clone() {
        (row.created_at.clone(), "registry")
    } else {
        (manifest_created_at.to_string(), "manifest")
    };
    Ok((start, source.to_string()))
}

/// Alias members (a project's `short_name` spelling) resolve to their
/// canonical project, so the manifest path and the graph compile select what
/// the team actually wrote at `<space>/leads/<canonical>.md`. Canonical
/// members map to themselves, so a registry-derived scope is unchanged.
pub(crate) fn canonical_members_with_aliases(scope: &str, cwd: &Path) -> String {
    let map = crate::org_board::scope::project_map(cwd).unwrap_or_default();
    let members: Vec<String> = scope
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|m| map.get(m).cloned().unwrap_or_else(|| m.to_string()))
        .collect();
    crate::territory::canonical_scope(&members.join(","))
}

/// `lead.checkin_interval` through the layered config lookup, with Python's
/// default. An unparseable interval IS the default (the Pydantic validator's
/// behavior). Shared by the verdict window and the hook beat's due check.
pub(crate) fn checkin_interval_secs(cwd: &Path) -> i64 {
    match crate::agents_config::config_lookup(cwd, &["lead", "checkin_interval"]) {
        Some(v) => crate::territory::parse_duration_to_seconds(&v).unwrap_or(DEFAULT_CHECKIN_SECS),
        None => DEFAULT_CHECKIN_SECS,
    }
}

/// The built-in handoff point for a harness with no config override.
pub(crate) fn default_ceiling(harness: &str) -> i64 {
    if harness.as_harness() == Harness::Codex {
        DEFAULT_COMPACTION_CEILING_CODEX
    } else {
        DEFAULT_COMPACTION_CEILING
    }
}

/// The lead's handoff point for one harness: `lead.handoff.<harness>.
/// compaction_ceiling`, then the global `lead.compaction_ceiling`, then the
/// built-in default. A non-integer or negative value is a named refusal
/// naming the full key, never zero. Zero itself is a legitimate ceiling: it
/// declares that no compaction is ever acceptable.
pub(crate) fn compaction_ceiling_for(cwd: &Path, harness: &str) -> Result<i64, String> {
    let specific = format!("lead.handoff.{harness}.compaction_ceiling");
    for (keys, name) in [
        (
            vec!["lead", "handoff", harness, "compaction_ceiling"],
            specific,
        ),
        (
            vec!["lead", "compaction_ceiling"],
            "lead.compaction_ceiling".to_string(),
        ),
    ] {
        let Some(v) = crate::agents_config::config_lookup(cwd, &keys) else {
            continue;
        };
        return match v.as_integer() {
            Some(n) if n >= 0 => Ok(n),
            Some(_) => Err(format!("config {name} must be a non-negative integer")),
            None => Err(format!("config {name} must be an integer")),
        };
    }
    Ok(default_ceiling(harness))
}

/// `lead.checkin_interval` and the per-harness handoff point through the
/// layered config lookup, with the defaults above.
fn read_config(cwd: &Path, harness: &str) -> Result<(i64, i64), String> {
    let interval = checkin_interval_secs(cwd);
    let ceiling = compaction_ceiling_for(cwd, harness)?;
    Ok((interval, ceiling))
}

/// The one entry point. `now` is injectable so tests pin the window; `cwd`
/// anchors the config candidates, the graph, and the space dir exactly as the
/// Python shell did.
pub(crate) fn resolve_verdict_inputs(
    cwd: &Path,
    explicit_scope: Option<&str>,
    explicit_manifest: Option<&Path>,
    registry_path: &Path,
    now: impl Fn() -> chrono::DateTime<chrono::Utc>,
) -> Result<VerdictInputs, String> {
    if crate::graph_get::external_backend_selected() {
        return Err("tracker metadata unavailable under an external tracker backend".to_string());
    }
    let scope = resolve_scope(explicit_scope, registry_path)?;
    let scope = canonical_members_with_aliases(&scope, cwd);
    let manifest_path = resolve_manifest(cwd, &scope, explicit_manifest)?;

    let content = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: unreadable manifest: {e}", manifest_path.display()))?;
    let manifest = crate::loopcheck::parse_lead_manifest(&content)
        .ok_or_else(|| "lead manifest has no frontmatter".to_string())?;
    let registry = crate::state::load_registry(registry_path)
        .map_err(|error| format!("{}: registry unreadable: {error}", registry_path.display()))?;
    let manifest_harness = crate::loopcheck::scan_manifest_field(&content, "harness")
        .unwrap_or_else(|| "claude".into());
    let holder_session = manifest
        .harness_session_id
        .clone()
        .filter(|s| !s.trim().is_empty());
    // The row outranks the manifest on a harness disagreement: a role write
    // that stamped the arming caller's harness (fixed at the write) leaves
    // older manifests naming a foreign harness, and every transcript reader
    // keyed on the manifest harness resolves blind. Prefer the holder row's
    // own harness and name the source so the payload can print the split.
    let (harness, harness_source, harness_disagreement) = match holder_session.as_deref() {
        Some(session_id) => {
            let row = crate::lead_state::find_by_session(
                &registry.entries,
                session_id,
                Some(&manifest_harness),
            )
            .or_else(|| crate::lead_state::find_by_session(&registry.entries, session_id, None));
            match row {
                Some(row) if row.harness.as_deref().is_some_and(|h| !h.is_empty()) => {
                    let row_harness = row.harness.clone().unwrap();
                    let disagreement = (row_harness != manifest_harness).then(|| {
                        format!(
                            "manifest names harness {manifest_harness}; the holder row says \
                             {row_harness}, which wins"
                        )
                    });
                    (row_harness, "registry".to_string(), disagreement)
                }
                _ => (manifest_harness.clone(), "manifest".to_string(), None),
            }
        }
        None => (manifest_harness.clone(), "manifest".to_string(), None),
    };
    let (interval, ceiling) = read_config(cwd, &harness)?;
    let teamed_at = manifest.created_at.clone().ok_or_else(|| {
        format!(
            "{}: no created_at; no measurable split.",
            manifest_path.display()
        )
    })?;

    let created_at = chrono::DateTime::parse_from_rfc3339(&teamed_at).map_err(|e| {
        format!(
            "{}: created_at is not RFC3339: {e}",
            manifest_path.display()
        )
    })?;
    let holder_row = holder_session
        .as_deref()
        .and_then(|session_id| registry.find_by_session(&harness, session_id));
    let (generation_start, generation_start_source) = generation_start(
        &registry,
        &harness,
        &manifest,
        &teamed_at,
        &created_at,
        registry_path,
    )?;
    let (team_inherited, team_from_session) = match holder_row {
        Some(row) => {
            let parent = row
                .spawned_by_session
                .as_deref()
                .filter(|session| !session.trim().is_empty());
            let inherited = parent.is_some() && row.role_grantor.as_deref() != Some("human");
            (
                Some(inherited),
                inherited.then(|| parent.map(str::to_string)).flatten(),
            )
        }
        None => (None, None),
    };
    let current = now();
    let team_age_secs = current
        .signed_duration_since(created_at.with_timezone(&chrono::Utc))
        .num_seconds()
        .max(0);
    let window_secs = close_window_secs(interval);
    let window_start = (current - chrono::Duration::seconds(window_secs))
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false);

    let entries = crate::graph_store::read_rows_where(
        &crate::org_board::scope::graph_json_path(cwd),
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "deferred_kind",
                    "superseded_by",
                    "completed_at",
                    "id",
                    "type",
                    "parent",
                    "project",
                    "status",
                    "created_at",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|e| format!("scope {scope} graph unreadable: {e}"))?;
    let projects: Result<HashMap<String, String>, String> =
        crate::org_board::scope::project_map(cwd);
    let ids = crate::territory::compile_scope_ids(&scope, &entries, &projects)
        .map_err(|e| format!("scope {scope} unreadable: {e}"))?;
    let (
        inherited_undelivered,
        filed_undelivered,
        inherited_closed_in_window,
        filed_closed_in_window,
    ) = scope_split(&ids, &entries, &generation_start, &window_start);

    Ok(VerdictInputs {
        scope,
        manifest,
        manifest_path,
        harness,
        harness_source,
        harness_disagreement,
        now: current,
        window: window_display(window_secs),
        checkin_interval_secs: interval,
        team_age_secs,
        generation_start,
        generation_start_source,
        team_inherited,
        team_from_session,
        compaction_ceiling: ceiling as u64,
        inherited_undelivered,
        filed_undelivered,
        inherited_closed_in_window,
        filed_closed_in_window,
    })
}

#[cfg(test)]
#[path = "lead_verdict_inputs_tests.rs"]
mod tests;
