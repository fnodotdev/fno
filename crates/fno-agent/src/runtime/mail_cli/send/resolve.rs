// Ported from the single-file draft of send.rs; split by question.
use super::*;
use crate::claude_roster::ClaudeAgentRow;
use fno_mail::session::ShortForm;

/// 32-hex or dashed-uuid shape.
/// `pub(crate)`: the reply leaf's provenance arm reads it.
pub(crate) fn is_full_session_id(token: &str) -> bool {
    let stripped: String = token.chars().filter(|c| *c != '-').collect();
    if stripped.len() != 32 {
        return false;
    }
    stripped.chars().all(|c| c.is_ascii_hexdigit())
}

/// A full id or an 8-hex short handle.
pub(super) fn is_session_shaped(token: &str) -> bool {
    is_full_session_id(token) || is_unsafe_short_address(token)
}

// ---------------------------------------------------------------------------
// Address resolution: the five durable stores
// ---------------------------------------------------------------------------

/// One stored session a token can name.
/// `pub(crate)`: the reply leaf's ladder reads it.
#[derive(Clone, Debug)]
pub(crate) struct ReachableSession {
    pub(crate) session_id: String,
    pub(crate) source: &'static str,
    pub(crate) agent: String,
    pub(crate) cwd: Option<String>,
}

/// The Python `resolve_reachable` result: `Ok((hit, ambiguous))` on clean
/// reads, `Err((degraded, resolved))` when a store could not be read. A
/// degraded read with exactly one hit still carries the hit: the caller
/// refuses before any delivery side effect (unproven uniqueness).
/// `pub(crate)`: the reply leaf's ladder reads it.
pub(crate) struct ReachResult {
    pub(crate) hit: Option<ReachableSession>,
    pub(crate) ambiguous: Vec<String>,
    pub(crate) degraded: Vec<&'static str>,
}

/// Full id or 8-hex short, case-folded hex.
pub(super) fn token_matches(token: &str, session_id: &str) -> bool {
    if token.is_empty() || session_id.is_empty() {
        return false;
    }
    crate::identity::session_handle_tier(token, session_id).is_some()
}

/// Best-effort cwd from a claude projects dir
/// name. The encoding is lossy, so this stays a guess (verbatim=False).
pub(super) fn decode_project_dir(name: &str) -> Option<String> {
    if !name.starts_with('-') {
        return None;
    }
    let candidate = format!("/{}", name[1..].replace('-', "/"));
    if Path::new(&candidate).is_dir() {
        Some(candidate)
    } else {
        None
    }
}

/// `pub(crate)`: the reply leaf's transcript scan reads the same store.
pub(crate) fn projects_dir() -> PathBuf {
    // Precedence, which the delivery-matrix
    // cell 6b fixture pins: the fno override leads, and a blank value never
    // redirects the scan at a cwd-relative path.
    if let Ok(dir) = std::env::var(crate::claude_drive::PROJECTS_DIR_ENV) {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("projects");
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
        .join(".claude")
        .join("projects")
}

pub(super) fn roster_path() -> PathBuf {
    let base = std::env::var("FNO_CLAUDE_DAEMON_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
                .join(".claude")
                .join("daemon")
        });
    base.join("roster.json")
}

/// Alias map inversion plus the registry rows'
/// alias lists. `Err(())` reads degraded (a torn store is not a clean miss).
pub(crate) fn alias_to_session_ids(token: &str) -> Result<Vec<String>, ()> {
    let path = AgentsHome::from_env().root().join("name-map.json");
    let mut hits: Vec<String> = Vec::new();
    if path.exists() {
        let raw = std::fs::read_to_string(&path).map_err(|_| ())?;
        let doc: Value = serde_json::from_str(&raw).map_err(|_| ())?;
        let Some(obj) = doc.as_object() else {
            return Err(());
        };
        for (sid, alias) in obj {
            if alias.as_str() == Some(token) {
                hits.push(sid.clone());
            }
        }
    }
    let registry = AgentsHome::shared_registry_json();
    if let Ok(rows) = crate::client_commands::load_registry_entries(&registry) {
        for row in &rows {
            let aliases = row.get("aliases").and_then(Value::as_array);
            if let Some(aliases) = aliases {
                if aliases.iter().any(|a| a.as_str() == Some(token)) {
                    if let Some(sid) = opt_str_field(row, "harness_session_id")
                        .or_else(|| opt_str_field(row, "short_id"))
                    {
                        if !hits.contains(&sid) {
                            hits.push(sid);
                        }
                    }
                }
            }
        }
    }
    Ok(hits)
}

pub(super) fn reachable_from_registry(token: &str) -> (Vec<ReachableSession>, bool) {
    let registry = AgentsHome::shared_registry_json();
    let rows = match crate::client_commands::load_registry_entries(&registry) {
        Ok(rows) => rows,
        Err(_) => return (Vec::new(), false),
    };
    let mut hits: Vec<ReachableSession> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = Default::default();
    for e in &rows {
        let Some(sid) = opt_str_field(e, "harness_session_id") else {
            continue;
        };
        let harness = opt_str_field(e, "harness").unwrap_or_else(|| "claude".to_string());
        let key = (
            harness.clone(),
            crate::spawn_context::session_identity_key(&sid),
        );
        if token_matches(token, &sid) && !seen.contains(&key) {
            seen.insert(key);
            hits.push(ReachableSession {
                session_id: sid,
                source: "registry",
                agent: harness,
                cwd: opt_str_field(e, "cwd"),
            });
        }
    }
    (hits, true)
}

/// A registry row's own `name` field, not a session id -- `token_matches`
/// above and every `reachable_from_*` source match the latter only, so a
/// registered display name with no live session anywhere still reads as no
/// hit. The reply leaf's bare-handle refusal needs this name-shaped match
/// too: a name this machine's registry still carries is not a dead end the
/// way an unknown one is, even long offline.
/// `pub(crate)`: the reply leaf's refusal gate reads it.
pub(crate) fn registry_has_name(target: &str) -> bool {
    let registry = AgentsHome::shared_registry_json();
    let Ok(rows) = crate::client_commands::load_registry_entries(&registry) else {
        return false;
    };
    rows.iter()
        .any(|row| opt_str_field(row, "name").as_deref() == Some(target))
}

/// Python `_reachable_from_transcripts`: `<uuid>.jsonl` files inside the
/// claude projects subdirs. An absent root is a definitive empty; an
/// unreadable root is a failure.
pub(super) fn reachable_from_transcripts(token: &str) -> (Vec<ReachableSession>, bool) {
    let root = projects_dir();
    if !root.exists() {
        return (Vec::new(), true);
    }
    let read = match std::fs::read_dir(&root) {
        Ok(read) => read,
        Err(_) => return (Vec::new(), false),
    };
    let mut hits: Vec<ReachableSession> = Vec::new();
    for entry in read.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let files = match std::fs::read_dir(&dir) {
            Ok(files) => files,
            Err(_) => return (Vec::new(), false),
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if token_matches(token, stem) {
                hits.push(ReachableSession {
                    session_id: stem.to_string(),
                    source: "transcript",
                    agent: "claude".to_string(),
                    cwd: dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(decode_project_dir),
                });
            }
        }
    }
    (hits, true)
}

/// The claude daemon roster rows, exited
/// ones included. Absent file: real empty. Type-drifted: failure.
pub(super) fn reachable_from_roster(token: &str) -> (Vec<ReachableSession>, bool) {
    let path = roster_path();
    if !path.exists() {
        return (Vec::new(), true);
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return (Vec::new(), false),
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return (Vec::new(), false);
    };
    let Some(workers) = doc.get("workers").and_then(Value::as_object) else {
        return (Vec::new(), false);
    };
    let mut hits: Vec<ReachableSession> = Vec::new();
    for (_key, row) in workers {
        let Some(sid) = row.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if token_matches(token, sid) {
            hits.push(ReachableSession {
                session_id: sid.to_string(),
                source: "roster",
                agent: "claude".to_string(),
                cwd: opt_str_field(row, "cwd"),
            });
        }
    }
    (hits, true)
}

/// Session stamps on backlog nodes. The
/// malformed-tolerant read Python used has no Rust twin, so an unreadable
/// store reads degraded, never empty.
pub(super) fn reachable_from_graph(token: &str) -> (Vec<ReachableSession>, bool) {
    let graph_path = crate::org_board::scope::graph_json_path(Path::new("."));
    let Ok(stamps) = crate::backlog::session_stamps(&graph_path) else {
        return (Vec::new(), false);
    };
    let mut hits: Vec<ReachableSession> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = Default::default();
    for stamp in stamps {
        if !token_matches(token, &stamp.session_id) {
            continue;
        }
        let harness = if stamp.harness.is_empty() {
            "claude".to_string()
        } else {
            stamp.harness
        };
        let key = (
            harness.clone(),
            crate::spawn_context::session_identity_key(&stamp.session_id),
        );
        if seen.insert(key) {
            hits.push(ReachableSession {
                session_id: stamp.session_id,
                source: "graph",
                agent: harness,
                cwd: stamp.cwd,
            });
        }
    }
    (hits, true)
}

/// Python `_reachable_from_harness_stores` over
/// `store_fallback.complete_store_hits`. The per-harness store probes
/// (claude/codex/opencode JSONL scans) have no Rust twin yet, so this leg
/// reads clean and empty rather than degrading on stores it never opened;
/// the token ladder's other four legs carry resolution.
pub(super) fn reachable_from_harness_stores(_token: &str) -> (Vec<ReachableSession>, bool) {
    (Vec::new(), true)
}

fn daemon_list_rows() -> (Vec<ClaudeAgentRow>, bool) {
    use crate::claude_roster::ClaudeAgentsSnapshot;
    if std::env::var("FNO_TEST_HERMETIC").ok().as_deref() == Some("1") {
        return (Vec::new(), true);
    }
    let snapshot = crate::claude_roster::read_all_agents_union();
    // Rows from a partial read are still evidence. An empty Unknown read
    // stays a clean miss, not a degraded one: a host with no claude binary
    // reads Unknown every time, and degrading there would turn every unknown
    // name on a codex-only box into "unreadable stores".
    let (ClaudeAgentsSnapshot::Known { rows, .. } | ClaudeAgentsSnapshot::Unknown { rows, .. }) =
        snapshot;
    (rows, true)
}

pub(crate) fn daemon_hits_from_rows(token: &str, rows: &[ClaudeAgentRow]) -> Vec<ReachableSession> {
    rows.iter()
        .filter_map(|row| {
            let name = row.name.as_deref()?;
            if name != token && !name.eq_ignore_ascii_case(token) {
                return None;
            }
            let sid = row.session_id.as_deref()?;
            Some(ReachableSession {
                session_id: sid.to_string(),
                source: "daemon",
                agent: "claude".to_string(),
                cwd: row.cwd.clone(),
            })
        })
        .collect()
}

pub(crate) fn reachable_from_daemon_list(token: &str) -> (Vec<ReachableSession>, bool) {
    let (rows, read_ok) = daemon_list_rows();
    if !read_ok {
        return (Vec::new(), false);
    }
    (daemon_hits_from_rows(token, &rows), true)
}

/// Python `resolve_reachable`: the union with the same merge, ambiguity and
/// degradation rules.
/// `pub(crate)`: the reply leaf's ladder resolves through it.
pub(crate) fn resolve_reachable(token: &str) -> ReachResult {
    if token.trim().is_empty() {
        return ReachResult {
            hit: None,
            ambiguous: Vec::new(),
            degraded: Vec::new(),
        };
    }
    let mut tokens: Vec<String> = vec![token.to_string()];
    let mut degraded: Vec<&'static str> = Vec::new();
    match alias_to_session_ids(token) {
        Ok(more) => tokens.extend(more),
        Err(()) => degraded.push("registry"),
    }
    type Source = fn(&str) -> (Vec<ReachableSession>, bool);
    let sources: [(&'static str, Source); 6] = [
        ("transcript", reachable_from_transcripts),
        ("harness-store", reachable_from_harness_stores),
        ("registry", reachable_from_registry),
        ("daemon", reachable_from_daemon_list),
        ("roster", reachable_from_roster),
        ("graph", reachable_from_graph),
    ];
    let mut found: std::collections::HashMap<(String, String), ReachableSession> =
        Default::default();
    let mut cwd_verbatim: std::collections::HashMap<(String, String), bool> = Default::default();
    for (source, lookup) in sources {
        for tok in &tokens {
            let (hits, read_ok) = lookup(tok);
            if !read_ok && !degraded.contains(&source) {
                degraded.push(source);
            }
            if !read_ok {
                continue;
            }
            for hit in hits {
                let key = (
                    hit.agent.clone(),
                    crate::spawn_context::session_identity_key(&hit.session_id),
                );
                let prior = found.get(&key);
                let take_cwd = match prior {
                    None => true,
                    Some(prior) => {
                        (prior.cwd.is_none() && hit.cwd.is_some())
                            || (hit.cwd.is_some()
                                && source_matches_verbatim(source)
                                && !cwd_verbatim.get(&key).copied().unwrap_or(false))
                    }
                };
                if let std::collections::hash_map::Entry::Vacant(slot) = found.entry(key.clone()) {
                    slot.insert(hit);
                    cwd_verbatim.insert(key.clone(), source_is_verbatim(source));
                } else if take_cwd {
                    let prior = found.get_mut(&key).expect("checked above");
                    prior.cwd = hit.cwd;
                    cwd_verbatim.insert(key.clone(), source_is_verbatim(source));
                }
            }
        }
    }
    if found.len() > 1 {
        let mut ids: Vec<String> = found.values().map(|f| f.session_id.clone()).collect();
        ids.sort();
        named_ambiguity(token, &found);
        return ReachResult {
            hit: None,
            ambiguous: ids,
            degraded: Vec::new(),
        };
    }
    if found.len() == 1 {
        let hit = found.into_values().next().expect("len == 1");
        if !degraded.is_empty() {
            return ReachResult {
                hit: Some(hit),
                ambiguous: Vec::new(),
                degraded,
            };
        }
        return ReachResult {
            hit: Some(hit),
            ambiguous: Vec::new(),
            degraded: Vec::new(),
        };
    }
    ReachResult {
        hit: None,
        ambiguous: Vec::new(),
        degraded,
    }
}

pub(super) fn source_is_verbatim(source: &str) -> bool {
    matches!(source, "registry" | "roster" | "graph" | "harness-store")
}

pub(super) fn source_matches_verbatim(source: &str) -> bool {
    source_is_verbatim(source)
}

/// Names each candidate and its first source.
pub(super) fn named_ambiguity(
    token: &str,
    found: &std::collections::HashMap<(String, String), ReachableSession>,
) {
    let mut named: Vec<String> = found
        .values()
        .map(|f| format!("{} (source={}, agent={})", f.session_id, f.source, f.agent))
        .collect();
    named.sort();
    eprintln!(
        "resolve_reachable: token {} is ambiguous: {}",
        py_repr(token),
        named.join(", ")
    );
}

// ---------------------------------------------------------------------------
// Token exits (cli.py)
// ---------------------------------------------------------------------------

/// `pub(crate)`: the reply leaf mirrors the send leaf's refusal exits.
pub(crate) fn ambiguous_token_exit(name: &str, candidates: &[String]) -> i32 {
    eprintln!(
        "ambiguous session token {}: matches {}. Send to a full session id.",
        py_repr(name),
        candidates.join(", ")
    );
    2
}

pub(super) fn unreachable_token_line(name: &str, candidates: &[String]) -> String {
    let hint = if candidates.is_empty() {
        String::new()
    } else {
        format!(
            " Send to a session id. Closest live sessions: {}.",
            candidates.join(", ")
        )
    };
    format!(
        "unknown agent or live-session handle: {}.{hint}",
        py_repr(name)
    )
}

/// A worker bound to a node (`FNO_NODE`) that mails a handle nobody knows
/// still has a place to send its RESULT: the live lead of the node's project
/// or epic. The line names that lead and the exact retry.
fn node_lead_hint(token: &str) -> Option<String> {
    let node = std::env::var("FNO_NODE").ok().filter(|v| !v.is_empty())?;
    let cwd = std::env::current_dir().ok()?;
    let (session, scope) = crate::backlog::autobrief::live_node_lead(&node, &cwd)?;
    Some(node_lead_hint_line(token, &node, &session, &scope))
}

pub(super) fn node_lead_hint_line(token: &str, node: &str, session: &str, scope: &str) -> String {
    format!(
        "node {node} is bound to this session, and {} is not a live handle. The live lead of {scope} is {session}: fno mail send {session}",
        py_repr(token)
    )
}

/// `pub(crate)`: the reply leaf mirrors the send leaf's refusal exits.
pub(crate) fn unreachable_token_exit(name: &str, candidates: &[String], code: i32) -> i32 {
    eprintln!("{}", unreachable_token_line(name, candidates));
    if let Some(hint) = node_lead_hint(name) {
        eprintln!("{hint}");
    }
    code
}

/// `pub(crate)`: the reply leaf mirrors the send leaf's refusal exits.
pub(crate) fn unavailable_token_exit(name: &str, failed: &[String], candidates: &[String]) -> i32 {
    let visible = if candidates.is_empty() {
        String::new()
    } else {
        format!(" Visible candidates: {}.", candidates.join(", "))
    };
    let line = format!(
        "cannot resolve short session token {}: unreadable stores: {}.{} Send to a full session id.",
        py_repr(name),
        failed.join(", "),
        visible
    );
    eprintln!("{line}");
    2
}

pub(crate) fn spelling_near(name: &str, token: &str) -> bool {
    let (name, token) = (name.to_lowercase(), token.to_lowercase());
    if name.starts_with(&token) || token.starts_with(&name) {
        return true;
    }
    if name.len() < 3 || token.len() < 3 {
        return name == token;
    }
    name.as_bytes()
        .windows(3)
        .any(|w| token.as_bytes().windows(3).any(|t| t == w))
}

/// The near rows over daemon rows: name spelling-neighbors, short id first.
pub(crate) fn near_from_daemon_rows(
    token: &str,
    rows: &[ClaudeAgentRow],
) -> Vec<(ShortForm, String)> {
    rows.iter()
        .filter_map(|row| {
            let name = row.name.as_deref()?;
            if !spelling_near(name, token) {
                return None;
            }
            Some((ShortForm::from_head(&row.short_id), name.to_string()))
        })
        .collect()
}

/// The near rows over registry rows: harness_title (or name) spelling
/// neighbors, short id keyed.
pub(crate) fn near_from_registry_rows(token: &str, rows: &[Value]) -> Vec<(ShortForm, String)> {
    rows.iter()
        .filter_map(|row| {
            let sid = opt_str_field(row, "short_id")?;
            let title =
                opt_str_field(row, "harness_title").or_else(|| opt_str_field(row, "name"))?;
            if !spelling_near(&title, token) {
                return None;
            }
            Some((ShortForm::from_head(&sid), title))
        })
        .collect()
}

/// The live sessions whose names or titles share a spelling with the token:
/// the daemon rows first, then registry rows, dedup by short id, at most 5.
pub(crate) fn near_sessions(token: &str) -> Vec<(ShortForm, String)> {
    let mut out: Vec<(ShortForm, String)> = Vec::new();
    let (rows, read_ok) = daemon_list_rows();
    if read_ok {
        out.extend(near_from_daemon_rows(token, &rows));
    }
    let registry = AgentsHome::shared_registry_json();
    if let Ok(entries) = crate::client_commands::load_registry_entries(&registry) {
        out.extend(near_from_registry_rows(token, &entries));
    }
    // Dedup by short id, daemon rows first.
    let mut seen: std::collections::HashSet<String> = Default::default();
    out.retain(|(sid, _)| seen.insert(sid.as_str().to_string()));
    out.truncate(5);
    out
}

/// The refusal's candidate strings: `<short id> (<name>)`.
pub(crate) fn format_near(near: &[(ShortForm, String)]) -> Vec<String> {
    near.iter()
        .map(|(sid, name)| format!("{} ({})", sid.as_str(), name))
        .collect()
}

// ---------------------------------------------------------------------------
// The name lane and the dispatch engine
// ---------------------------------------------------------------------------

/// Canonical own address after resolution.
pub(super) fn self_recipient(
    token: &str,
    resolved_session_id: Option<&str>,
    full_only: bool,
) -> Option<String> {
    let own = resolve_self_session().unwrap_or_default();
    if own.is_empty() {
        return None;
    }
    let candidate = resolved_session_id.unwrap_or(token);
    let tier = crate::identity::session_handle_tier(candidate, &own);
    let tier = tier?;
    if (resolved_session_id.is_some() && tier != 0) || (full_only && tier != 0) {
        return None;
    }
    Some(crate::identity::canonical_handle(&own))
}

/// The pure core of [`self_match_session_for`], parameterized on the
/// already-resolved own session so a test can inject one without ambient
/// identity.
fn self_match_session_for_with(own: Option<String>, from_name: Option<&str>) -> Option<String> {
    let session = own?;
    let named = from_name.unwrap_or("").trim().to_string();
    if named.is_empty() {
        return Some(session);
    }
    let key = crate::spawn_context::session_identity_key(&session);
    let exact = [
        key.chars().take(8).collect::<String>(),
        key,
        session.clone(),
    ];
    if exact.contains(&named) {
        return Some(session);
    }
    let hex_fold = named.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && !named.is_empty();
    if hex_fold {
        let lowered = named.to_lowercase();
        if exact.iter().any(|c| c.to_lowercase() == lowered) {
            return Some(session);
        }
    }
    None
}

/// The collision-safe sender session id in any spelling this session
/// already owns (full id, short-8 hex, or a hex-folded form of either).
/// `None` proves nothing about a third address: see `reply_session_for`.
pub(super) fn self_match_session_for(from_name: Option<&str>) -> Option<String> {
    self_match_session_for_with(resolve_self_session(), from_name)
}

/// `name` names a row this process can find in the shared registry (by
/// name, alias, `fno_id` or short id).
fn has_a_registry_row(name: &str) -> bool {
    let registry = AgentsHome::shared_registry_json();
    crate::client_commands::load_registry_entries(&registry)
        .ok()
        .is_some_and(|rows| crate::client_commands::find_agent_entry(&rows, name).is_ok())
}

/// Whether `name` already has a durable address of its own, read strictly:
/// a registry row, or an arm the daemon table actually names. Dozens of
/// real daemon arms (`fno/quiet-recovery` among them) are never added to
/// that table, so this strict read is only for deciding whether a FRESH
/// `--from-name` typed by a live agent session should be trusted verbatim
/// - a narrow, low-stakes call, since a real daemon arm never runs inside
/// an agent session to begin with. It must never gate an EXISTING stored
/// sender's reply floor: that floor already reports a durable-but-
/// unconfirmed landing (`crate::mail_receipt::NOT_LANDED_EXIT`) through the
/// existing landing check, for a registered name and an orphan alike.
/// `pub(crate)`: `reply_session_for`'s send-side fallback reads it.
pub(crate) fn has_a_registered_home(name: &str) -> bool {
    crate::system_sender::is_known_system_arm(name) || has_a_registry_row(name)
}

/// The pure core of [`reply_session_for`], parameterized on the
/// already-resolved own session.
fn reply_session_for_with(own: Option<String>, from_name: Option<&str>) -> Option<String> {
    if let Some(session) = self_match_session_for_with(own.clone(), from_name) {
        return Some(session);
    }
    let named = from_name.unwrap_or("").trim();
    if named.is_empty() || has_a_registered_home(named) {
        return None;
    }
    own
}

/// The collision-safe sender session id, or None when `from_name` named a
/// third address with a home of its own. A name that is neither this
/// session's own handle, a registry row, nor a known system arm falls back
/// to this session's own address instead of stamping an orphan: see
/// `has_a_registered_home`.
pub(super) fn reply_session_for(from_name: Option<&str>) -> Option<String> {
    reply_session_for_with(resolve_self_session(), from_name)
}

/// Reachability BEFORE the envelope is addressed.
pub(super) fn resolve_token(
    token: &str,
) -> Result<(Option<ReachableSession>, Option<String>), TokenFailure> {
    let reach = resolve_reachable(token);
    // A StoreReadError outranks ambiguity exactly as the Python exception
    // ordering does: an unreadable store with a lone hit is the unproven-
    // uniqueness case, not a clean multi-match.
    if !reach.degraded.is_empty() {
        if !is_full_session_id(token) {
            let candidates: Vec<String> = reach
                .hit
                .as_ref()
                .map(|h| vec![h.session_id.clone()])
                .unwrap_or_default();
            return Err(TokenFailure::Unavailable {
                failed: reach.degraded.iter().map(|s| s.to_string()).collect(),
                candidates,
            });
        }
        return Ok((
            reach.hit,
            Some(format!(
                "wake=stores-unreadable({})",
                reach.degraded.join(",")
            )),
        ));
    }
    if !reach.ambiguous.is_empty() {
        return Err(TokenFailure::Ambiguous {
            candidates: reach.ambiguous.clone(),
        });
    }
    Ok((reach.hit, None))
}

pub(super) enum TokenFailure {
    Ambiguous {
        candidates: Vec<String>,
    },
    Unavailable {
        failed: Vec<String>,
        candidates: Vec<String>,
    },
}

pub(super) fn is_job_token(token: &str) -> bool {
    token.starts_with("node:") || token.starts_with("pr:")
}

#[cfg(test)]
#[path = "orphan_sender_tests.rs"]
mod orphan_sender_tests;
