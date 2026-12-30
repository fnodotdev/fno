//! The first-turn bind door: a claude `UserPromptSubmit` payload names one
//! backlog node and this door stamps the session's roster row (minting one
//! adopt-style when no row exists) with `node` + `node_basis: "first-turn"`.
//! The bind holds NO claim - `node:<id>` stays free and no manifest is
//! written; `fno do target start <id> --steps` remains the only claim door.
//! One payload in on stdin, at most one line out on stdout, and every
//! failure is silent exit 0: nothing optional sits on the foreground path
//! (law d-bad5a42f). Found and written strictly by harness session id,
//! never by name (law d-e952ed19); the basis rides the row beside the node
//! (law d-d6cb1827).

use crate::harness::Harness;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Read;

/// Node statuses a first-turn mention never binds: terminal or withdrawn
/// work. Everything else (intake, ready, in_progress, blocked, deferred)
/// binds.
const UNBINDABLE: [&str; 3] = ["done", "superseded", "retracted"];

/// What the door decided for one payload. `Silent` writes and prints
/// nothing; the other two carry the one line the shim relays.
#[derive(Debug)]
pub(crate) enum BindOutcome {
    Silent,
    Bound(String),
    Ambiguous(String),
}

pub fn run(_rest: &[String]) -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    match bind_first_turn(&input) {
        BindOutcome::Silent => {}
        BindOutcome::Bound(line) | BindOutcome::Ambiguous(line) => println!("{line}"),
    }
    0
}

/// The door's one decision, testable without stdin. Reads the graph and the
/// agent registry through their environment seams, so a test redirects both
/// with `FNO_STATE_DIR` and `FNO_AGENT_HOME`.
pub(crate) fn bind_first_turn(payload: &str) -> BindOutcome {
    let Ok(payload) = serde_json::from_str::<Value>(payload) else {
        return BindOutcome::Silent;
    };
    let sid = payload
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(sid) = sid else {
        return BindOutcome::Silent;
    };
    let prompt = payload
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let resolved = match open_nodes_named(prompt) {
        Ok(nodes) => nodes,
        Err(e) => {
            eprintln!("node-bind: graph unreadable, no bind: {e}");
            return BindOutcome::Silent;
        }
    };
    match resolved.len() {
        0 => BindOutcome::Silent,
        1 => bind_session(
            sid,
            cwd,
            resolved.into_iter().next().expect("one open node"),
        ),
        _ => BindOutcome::Ambiguous(format!(
            "first turn names several open nodes: {}; bound nothing. To claim \
one: fno do target start <node-id> --steps",
            resolved.into_iter().collect::<Vec<_>>().join(", ")
        )),
    }
}

/// The DISTINCT open node ids the prompt names, resolved by exact graph
/// lookup through the shared id-shape gate. A token the graph does not hold
/// is not a candidate; a done, superseded or retracted node is not open.
fn open_nodes_named(prompt: &str) -> Result<BTreeSet<String>, String> {
    let graph = crate::backlog::settings::graph_path();
    let rows = crate::graph_store::read_rows(&graph).map_err(|e| e.to_string())?;
    let mut open = BTreeSet::new();
    for token in prompt
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'))
    {
        if !crate::backlog::node_ref::is_wellformed_node_id(token) {
            continue;
        }
        let Some(row) = crate::backlog::node_ref::resolve_tiers(&rows, token) else {
            continue;
        };
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
        let status = row
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if id.is_empty() || UNBINDABLE.contains(&status) {
            continue;
        }
        open.insert(id.to_string());
    }
    Ok(open)
}

/// The one open node an adopted row works, read from its first fno call's
/// arguments (basis `first-turn`) or, failing that, its worktree path
/// (basis `worktree`). Several open nodes in either source bind nothing.
pub(crate) fn adoption_node(
    sid: &str,
    account: Option<&str>,
    cwd: &str,
) -> Option<(String, &'static str)> {
    let one = |text: &str| {
        let nodes = open_nodes_named(text).ok()?;
        (nodes.len() == 1).then(|| nodes.into_iter().next())?
    };
    if let Some(node) = crate::session_backfill::first_fno_invocation_args(sid, account)
        .as_deref()
        .and_then(one)
    {
        return Some((node, "first-turn"));
    }
    one(cwd).map(|node| (node, "worktree"))
}

/// True when the row's node was only read off the session's text or folder and
/// its seed opens no target start on it: a mention, never an assignment.
pub(crate) fn only_mentions_node(row: &crate::state::RegistryEntry) -> bool {
    matches!(row.node_basis.as_deref(), Some("first-turn" | "worktree"))
        && crate::naming::target_seed_node(row.spawn_payload.as_deref().unwrap_or("")) != row.node
}

/// Bind a freshly minted row that names no node. Only a claude row with a
/// session id is read; every other row, and a row that already holds a node,
/// is left alone.
pub(crate) fn bind_adopted_node(entry: &mut crate::state::RegistryEntry) {
    let sid = entry.harness_session_id.clone().unwrap_or_default();
    if entry.node.is_some() || sid.is_empty() || entry.harness_kind() != Harness::Claude {
        return;
    }
    if let Some((node, basis)) = adoption_node(&sid, entry.launch_account.as_deref(), &entry.cwd) {
        entry.node = Some(node);
        entry.node_basis = Some(basis.to_string());
    }
}

/// Stamp `node` + `node_basis: "first-turn"` on the row keyed by `sid`,
/// minting one adopt-style when the session has no row. A row that already
/// names a node is left untouched (spawn and target work reads as claimed by
/// absence of the basis).
fn bind_session(sid: &str, cwd: &str, node: String) -> BindOutcome {
    let home = crate::paths::AgentsHome::from_env();
    let registry_path = home.registry_json();
    let entries = match crate::state::load_registry(&registry_path) {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("node-bind: registry unreadable, no bind: {e}");
            return BindOutcome::Silent;
        }
    };
    let existing = entries
        .entries
        .iter()
        .any(|e| e.harness_session_id.as_deref() == Some(sid));
    let wrote = if existing {
        // Re-locate by sid INSIDE the locked write: the load-time snapshot
        // can go stale on a concurrent writer. A row another writer stamped
        // between load and lock keeps its node and stays silent; a row the
        // reaper removed between load and lock falls through to the mint
        // below, so the confirm line never describes a write that did not
        // happen.
        let found = std::cell::Cell::new(false);
        let held = std::cell::Cell::new(false);
        let wrote = crate::state::update_registry(&registry_path, |reg| {
            if let Some(row) = reg
                .entries
                .iter_mut()
                .find(|e| e.harness_session_id.as_deref() == Some(sid))
            {
                found.set(true);
                if row.is_headless_once() {
                    held.set(true);
                } else if row.node.as_deref().is_none_or(|n| n.is_empty()) {
                    row.node = Some(node.clone());
                    row.node_basis = Some("first-turn".to_string());
                } else {
                    held.set(true);
                }
            }
        });
        match wrote {
            Ok(()) if held.get() => return BindOutcome::Silent,
            Ok(()) if found.get() => None,
            Ok(()) => Some(()),
            Err(e) => {
                eprintln!("node-bind: registry write failed, no bind: {e}");
                return BindOutcome::Silent;
            }
        }
    } else {
        Some(())
    };
    if let Some(()) = wrote {
        // Read before the lock, like the register doors.
        let print_run = crate::claude_ask::hand_typed_print_run(Some("claude"));
        if let Err(e) = mint_and_upsert(&registry_path, sid, cwd, &node, print_run) {
            eprintln!("node-bind: registry write failed, no bind: {e}");
            return BindOutcome::Silent;
        }
        if print_run {
            return BindOutcome::Silent;
        }
    }
    BindOutcome::Bound(format!(
        "bound this session to {node} (named in your first turn). It holds no \
claim. To claim it without the loop: fno do target start {node} --steps"
    ))
}

/// The adopt-shaped mint for a session no registry row holds: identity only,
/// origin `adopted` (or `operator` when the operator checks say so), no
/// liveness or runtime state - reconcile owns those. Every ManifestIdentity
/// field is written out on purpose: the mint guard's text scan reads any
/// default-spread literal in production code, comments included.
fn mint_for_session(sid: &str, cwd: &str) -> crate::state::RegistryEntry {
    crate::client_commands::mint_synthesized_entry(
        &crate::manifest_lookup::ManifestIdentity {
            harness: "claude".to_string(),
            harness_session_id: sid.to_string(),
            claude_session_id: sid.to_string(),
            codex_thread_id: String::new(),
            owner_cwd: cwd.to_string(),
            fno_id: String::new(),
            manifest_path: std::path::PathBuf::new(),
        },
        &crate::daemon::now_rfc3339_like(),
    )
}

/// Mint the row and stamp the bind on it in one upsert. Also the fallback
/// for a row that vanished between the load and the locked write. A print run
/// typed by hand files as headless, the word the register doors give it.
fn mint_and_upsert(
    registry_path: &std::path::Path,
    sid: &str,
    cwd: &str,
    node: &str,
    print_run: bool,
) -> Result<(), crate::state::StateError> {
    let mut minted = mint_for_session(sid, cwd);
    if !print_run {
        minted.node = Some(node.to_string());
        minted.node_basis = Some("first-turn".to_string());
    }
    minted.substrate = print_run.then(|| "headless".to_string());
    crate::client_commands::upsert_synthesized_row(registry_path, minted)
}

#[cfg(test)]
#[path = "node_bind_tests.rs"]
mod tests;
