//! `fno-agent backlog update` : the one patch door for stored node
//! fields, status included. Status is never a stored input - the derivation
//! ladder rewrites it from facts on every write - so `--status X` changes the
//! facts that derive X, recomputes, and refuses unless the readback agrees.
//! Every carried lifecycle command (CLI defer/retract/undefer/unsupersede, the
//! typed `node_update` status arm) is a transport over this planner.
//!
//! The cycle: resolve -> read rows + version -> patch a working copy -> build
//! the full plan-rung map -> recompute -> validate (old, new) -> commit with
//! `base_version` (retry on conflict) -> emit the receipt from the READBACK,
//! never from the intent. That readback is what makes the false-receipt family
//! (: `Undeferred` printed while the node stayed superseded)
//! unconstructible here.

use super::write_scope;
use crate::backlog::model::Priority;
use crate::backlog::row_facts::RowFacts;
use crate::graph_get::{default_graph_path, field_eq};
use crate::graph_store::{
    self, now_isoformat, recompute_statuses_within, MutateInput, StoreError, DEFAULT_LOCK_TIMEOUT,
    TERMINAL_RUNGS,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ten deferred kinds (`_constants.DEFERRED_KINDS`); a parity test pins this
/// table against the Python tuple, so the two vocabularies cannot drift.
pub const DEFERRED_KINDS: &[&str] = &[
    "expired",
    "blocked",
    "wont_do",
    "retracted",
    "superseded",
    "later",
    "contingent",
    "carveout",
    "internal_only",
    "junk",
];

/// Exact-string classifier: the machine-stamped reasons only, byte for byte.
/// THE table - the keeper's op and the door both classify through here. The
/// 30d row stays for rows stamped before the drain moved to 60 days.
pub fn classify_deferred_reason(reason: &str) -> Option<&'static str> {
    match reason {
        "stale >60d, drained by maintain" => Some("expired"),
        "stale >30d, drained by maintain" => Some("expired"),
        "stale-quarantine (guard)" => Some("expired"),
        _ => None,
    }
}

/// One parsed invocation of the patch door.
#[derive(Debug)]
pub struct PatchRequest {
    pub node: String,
    pub status: Option<String>,
    pub leave: Option<String>,
    /// Ordered `field=value` pairs; the literal `null` clears.
    pub sets: Vec<(String, String)>,
}

#[derive(Debug, serde::Serialize)]
pub struct Change {
    pub id: String,
    pub field: String,
    pub old: Value,
    pub new: Value,
}

#[derive(Debug, serde::Serialize)]
pub struct StatusPair {
    pub from: String,
    pub to: String,
}

#[derive(Debug, serde::Serialize)]
pub struct PatchReceipt {
    pub node: String,
    pub changes: Vec<Change>,
    pub status: StatusPair,
    pub version: String,
    pub unchanged: bool,
}

/// A refusal exits 2 with one stderr line; an error (unreadable store, lock
/// timeout) exits 1. `message` is the full line.
#[derive(Debug)]
pub struct PatchRefusal {
    pub message: String,
    pub exit: i32,
}

impl PatchRefusal {
    fn refused(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: 2,
        }
    }
    fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: 1,
        }
    }
}

// ---------------------------------------------------------------------------
// Field policy: every stored field maps to exactly one policy
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Text,
    PriorityWord,
    NodeType,
    SizeWord,
    Float,
    PositiveInteger,
    Flag,
    DeferredKind,
    ClearOnly,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Policy {
    /// Writable through `--set` with this value kind.
    Settable(Kind),
    /// Settable, and the lifecycle validators run on the result.
    StatusFact(Kind),
    /// Read-only; the string is the reason a caller sees in the refusal.
    Derived(&'static str),
    /// Another command or flag owns the write; the refusal names it.
    Owned(&'static str),
}

const BIRTH_RECORD: &str = "birth-record field, written once at node creation";

/// One row per stored field name: `CANONICAL_FIELD_ORDER` plus the model key
/// groups that live outside it (`CLAIM_KEYS` are all canonical; the extra
/// names here are the dispatch and think pairs). The coverage test asserts
/// every union name appears exactly once, so a new stored field cannot land
/// without a policy.
const FIELD_POLICY: &[(&str, Policy)] = &[
    ("title", Policy::Settable(Kind::Text)),
    ("priority", Policy::Settable(Kind::PriorityWord)),
    ("type", Policy::Settable(Kind::NodeType)),
    ("size", Policy::Settable(Kind::SizeWord)),
    ("rank", Policy::Settable(Kind::Float)),
    ("current_wave", Policy::Settable(Kind::PositiveInteger)),
    ("has_brief", Policy::Settable(Kind::Flag)),
    ("project", Policy::Settable(Kind::Text)),
    ("cwd", Policy::Settable(Kind::Text)),
    ("domain", Policy::Settable(Kind::Text)),
    ("details", Policy::Settable(Kind::Text)),
    ("batch", Policy::Settable(Kind::Text)),
    ("roadmap_id", Policy::Settable(Kind::Text)),
    ("vision_path", Policy::Settable(Kind::Text)),
    ("artifact_url", Policy::Settable(Kind::Text)),
    ("dispatch_command", Policy::Settable(Kind::Text)),
    ("dispatch_brief", Policy::Settable(Kind::Text)),
    ("model", Policy::Settable(Kind::Text)),
    ("share", Policy::Settable(Kind::Text)),
    ("epic_issue", Policy::Settable(Kind::Text)),
    ("deferred_reason", Policy::StatusFact(Kind::Text)),
    ("deferred_kind", Policy::StatusFact(Kind::DeferredKind)),
    ("id", Policy::Derived("ids are immutable")),
    (
        "status",
        Policy::Derived("status is derived from facts; use --status"),
    ),
    ("slug", Policy::Derived("slugs are immutable")),
    (
        "children",
        Policy::Derived(
            "children are derived from each child's parent; use parent=<id> on the child",
        ),
    ),
    (
        "blocked_reason",
        Policy::Derived("blocked is derived on read from blocked_by; use blocked_by+=<id>"),
    ),
    (
        "ownership_defect",
        Policy::Derived("an ownership diagnostic the derivation stamps and clears"),
    ),
    (
        "touched_at",
        Policy::Derived("the store stamps touched_at on every write"),
    ),
    (
        "created_at",
        Policy::Derived("created_at is written once at birth"),
    ),
    (
        "session_id",
        Policy::Derived(
            "mirror of the node:<id> claim; use fno agent claim acquire|release node:<id>",
        ),
    ),
    (
        "dep",
        Policy::Derived("legacy dependency field kept for old readers"),
    ),
    (
        "stub_against",
        Policy::Derived("the reconcile machinery writes stub_against"),
    ),
    (
        "contract_version",
        Policy::Derived("the reconcile contract stamps contract_version"),
    ),
    ("source", Policy::Derived(BIRTH_RECORD)),
    ("source_kind", Policy::Derived(BIRTH_RECORD)),
    ("source_project", Policy::Derived(BIRTH_RECORD)),
    ("source_session_id", Policy::Derived(BIRTH_RECORD)),
    ("source_harness", Policy::Derived(BIRTH_RECORD)),
    ("source_cwd", Policy::Derived(BIRTH_RECORD)),
    ("source_model", Policy::Derived(BIRTH_RECORD)),
    ("source_effort", Policy::Derived(BIRTH_RECORD)),
    ("source_parent_session", Policy::Derived(BIRTH_RECORD)),
    ("source_team", Policy::Derived(BIRTH_RECORD)),
    ("source_node_id", Policy::Derived(BIRTH_RECORD)),
    ("source_plan_path", Policy::Derived(BIRTH_RECORD)),
    ("source_inbox_msg", Policy::Derived(BIRTH_RECORD)),
    ("spawned_by_session", Policy::Derived(BIRTH_RECORD)),
    ("spawned_by_harness", Policy::Derived(BIRTH_RECORD)),
    ("spawned_by_cwd", Policy::Derived(BIRTH_RECORD)),
    ("request_origin", Policy::Derived(BIRTH_RECORD)),
    ("origin_evidence", Policy::Derived(BIRTH_RECORD)),
    ("think_session_id", Policy::Derived(BIRTH_RECORD)),
    ("think_output_path", Policy::Derived(BIRTH_RECORD)),
    (
        "locked_by",
        Policy::Derived(
            "projection of the node:<id> claim; use fno agent claim acquire|release node:<id>",
        ),
    ),
    (
        "locked_by_harness",
        Policy::Derived(
            "projection of the node:<id> claim; use fno agent claim acquire|release node:<id>",
        ),
    ),
    (
        "locked_by_harness_session",
        Policy::Derived(
            "projection of the node:<id> claim; use fno agent claim acquire|release node:<id>",
        ),
    ),
    (
        "locked_at",
        Policy::Derived(
            "projection of the node:<id> claim; use fno agent claim acquire|release node:<id>",
        ),
    ),
    (
        "completed_at",
        Policy::Owned("fno backlog done, or fno backlog reopen to leave done"),
    ),
    (
        "completion_note",
        Policy::Owned("fno backlog done, or fno backlog reopen to leave done"),
    ),
    (
        "deferred_at",
        Policy::Owned("--status deferred, or --leave deferred"),
    ),
    (
        "deferred_by",
        Policy::Owned("--status deferred, or --leave deferred"),
    ),
    ("plan_path", Policy::Owned("plan_path=<path>")),
    ("pr_number", Policy::Owned("pr_number=<n>")),
    ("pr_url", Policy::Owned("pr_number=<n>")),
    ("additional_prs", Policy::Owned("pr_number=<n>")),
    ("merge_status", Policy::Settable(Kind::ClearOnly)),
    ("parent", Policy::Owned("parent=<id>")),
    ("blocked_by", Policy::Owned("blocked_by+= / blocked_by-=")),
    ("related", Policy::Owned("related=<id>")),
    ("difficulty", Policy::Owned("difficulty=<band>")),
    ("sessions", Policy::Owned("fno backlog session")),
    ("progress_notes", Policy::Owned("fno backlog note")),
    ("encounters", Policy::Owned("fno backlog encounter")),
    ("queued_at", Policy::Owned("fno backlog queue")),
    ("queued_reason", Policy::Owned("fno backlog queue")),
    ("contained_in", Policy::Owned("fno backlog contain")),
    (
        "containment_surfaces",
        Policy::Owned("fno backlog contain --surface"),
    ),
    ("cost_usd", Policy::Owned("the execution ledger")),
    ("cost_sessions", Policy::Owned("the execution ledger")),
    (
        "collisions_acknowledged",
        Policy::Owned("collisions_acknowledged=<ids>"),
    ),
    (
        "supersedes",
        Policy::Owned("fno backlog supersede, or --leave superseded"),
    ),
    (
        "superseded_by",
        Policy::Owned("fno backlog supersede, or --leave superseded"),
    ),
    (
        "supersession",
        Policy::Owned("fno backlog supersede, or --leave superseded"),
    ),
];

/// Names the policy table covers beyond `CANONICAL_FIELD_ORDER` (the model
/// key groups' extra members). The coverage test keys on this; the table
/// itself is runtime code, so the list stays test-only.
#[cfg(test)]
const MODEL_EXTRA_KEYS: &[&str] = &[
    "current_wave",
    "dispatch_command",
    "dispatch_brief",
    "model",
    "think_session_id",
    "think_output_path",
    "share",
    "epic_issue",
];

fn policy_for(name: &str) -> Option<Policy> {
    FIELD_POLICY
        .iter()
        .find(|(field, _)| *field == name)
        .map(|(_, policy)| *policy)
}

fn settable_names() -> Vec<&'static str> {
    FIELD_POLICY
        .iter()
        .filter(|(_, p)| matches!(p, Policy::Settable(_) | Policy::StatusFact(_)))
        .map(|(name, _)| *name)
        .collect()
}

/// Coerce one `--set` raw value. The literal `null` clears text, floats,
/// flags, sizes and kinds; an enum word that cannot clear (priority) refuses.
fn coerce(id: &str, field: &str, kind: Kind, raw: &str) -> Result<Value, PatchRefusal> {
    let refused = |msg: String| PatchRefusal::refused(format!("refused: {id} {msg}"));
    if raw == "null" {
        return match kind {
            Kind::PriorityWord => Err(refused(format!(
                "priority is required; supply a word: --set {field}=<p0..p3>"
            ))),
            _ => Ok(Value::Null),
        };
    }
    Ok(match kind {
        Kind::PositiveInteger => Value::from(
            raw.parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| refused(format!("{field} must be a positive integer")))?,
        ),
        Kind::Text => Value::String(raw.to_string()),
        Kind::PriorityWord => {
            let word = Priority::parse(raw)
                .map_err(|_| {
                    refused(format!(
                        "priority must be one of p0, p1, p2, p3. Supply it with: --set {field}=<word>"
                    ))
                })?
                .as_str();
            Value::String(word.to_string())
        }
        Kind::NodeType => {
            if matches!(raw, "feature" | "epic" | "bug") {
                Value::String(raw.to_string())
            } else {
                return Err(refused(format!(
                    "type must be one of feature, epic, bug. Supply it with: --set {field}=<word>"
                )));
            }
        }
        Kind::SizeWord => {
            if matches!(raw, "S" | "M" | "L") {
                Value::String(raw.to_string())
            } else {
                return Err(refused(format!(
                    "size must be one of S, M, L. Supply it with: --set {field}=<word>"
                )));
            }
        }
        Kind::Float => {
            let n: f64 = raw.parse().map_err(|_| {
                refused(format!(
                    "rank must be a number. Supply it with: --set {field}=<n>"
                ))
            })?;
            json!(n)
        }
        Kind::Flag => match raw {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => {
                return Err(refused(format!(
                    "{field} must be true or false. Supply it with: --set {field}=<bool>"
                )))
            }
        },
        Kind::DeferredKind => {
            if DEFERRED_KINDS.contains(&raw) {
                Value::String(raw.to_string())
            } else {
                return Err(refused(format!(
                    "deferred_kind must be one of {}. Supply it with: --set {field}=<kind>",
                    DEFERRED_KINDS.join(", ")
                )));
            }
        }
        Kind::ClearOnly => {
            return Err(refused(format!(
                "merge_status is written from forge state by fno do pr merge and reconcile; only --set merge_status=null clears it"
            )));
        }
    })
}

// ---------------------------------------------------------------------------
// Status words and refusals
// ---------------------------------------------------------------------------

/// The `--status` vocabulary; `claimed` is the legacy spelling of
/// `in_progress` (the store migrates it on read).
fn normalize_status_word(word: &str) -> Option<&'static str> {
    match word {
        "idea" => Some("idea"),
        "design" => Some("design"),
        "ready" => Some("ready"),
        "deferred" => Some("deferred"),
        "superseded" => Some("superseded"),
        "done" => Some("done"),
        "in_review" => Some("in_review"),
        "in_progress" | "claimed" => Some("in_progress"),
        "blocked" => Some("blocked"),
        _ => None,
    }
}

/// The moves the door refuses and their owners (the design table): entering
/// superseded owns the chain refusal, done owns the gh merge cross-check,
/// in_review owns the gh resolver, in_progress lives in lockfiles, blocked is
/// derived on read.
fn target_owner(word: &str, id: &str) -> Option<String> {
    let owned = match word {
        "superseded" => format!(
            "fno backlog supersede <new-id> --replaces {id} --cause --surface --reason --covers"
        ),
        "done" => format!("fno backlog done {id}"),
        "in_review" => format!("fno backlog update {id} pr_number=<n>"),
        "in_progress" => format!("fno do target start {id}"),
        "blocked" => "derived on read from blocked_by; supply it with blocked_by+=<id>".to_string(),
        _ => return None,
    };
    Some(owned)
}

/// The first fact that would still hold a node out of a rung target, with the
/// flag or command that clears it.
fn holding_fact(entry: &Value, id: &str) -> Option<String> {
    let truthy = |key: &str| entry.get(key).map(|v| !v.is_null()).unwrap_or(false);
    if truthy("completed_at") {
        return Some(format!(
            "completed_at holds. Supply it with: fno backlog reopen {id}"
        ));
    }
    if truthy("superseded_by") {
        return Some(format!(
            "superseded_by holds. Supply it with: fno backlog update {id} --leave superseded"
        ));
    }
    if truthy("deferred_at") {
        return Some(format!(
            "deferred_at holds. Supply it with: fno backlog update {id} --leave deferred"
        ));
    }
    if truthy("pr_number") {
        return Some(format!(
            "pr_number holds. Supply it with: fno backlog update {id} pr_number=null"
        ));
    }
    if truthy("locked_by") {
        return Some(format!(
            "locked_by holds (a node:{id} claim). Release it with: fno agent claim release node:{id} --holder <holder>"
        ));
    }
    let open_do = entry
        .get("sessions")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .any(|r| r.get("ended_at").map(|v| v.is_null()).unwrap_or(false))
        })
        .unwrap_or(false);
    if open_do {
        return Some("an open do session row holds; end the session".to_string());
    }
    None
}

// ---------------------------------------------------------------------------
// The planner core
// ---------------------------------------------------------------------------

struct Planned {
    node_id: String,
    changes: Vec<Change>,
    old_status: String,
    rungs: BTreeMap<String, String>,
    working: Vec<Value>,
}

/// Match one token against `id` first, then `slug` (the read resolver's
/// contract), refusing ambiguity by name.
fn resolve_index(rows: &[Value], token: &str) -> Result<usize, PatchRefusal> {
    let id_hits: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, e)| field_eq(e, "id", token))
        .map(|(i, _)| i)
        .collect();
    if id_hits.len() == 1 {
        return Ok(id_hits[0]);
    }
    if id_hits.len() > 1 {
        return Err(PatchRefusal::refused(format!(
            "refused: {token} matches {n} nodes by id; name one",
            n = id_hits.len()
        )));
    }
    let slug_hits: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, e)| field_eq(e, "slug", token))
        .map(|(i, _)| i)
        .collect();
    match slug_hits.len() {
        1 => Ok(slug_hits[0]),
        0 => Err(PatchRefusal::refused(format!(
            "refused: no node resolves to '{token}'"
        ))),
        n => {
            let names: Vec<String> = slug_hits
                .iter()
                .filter_map(|&i| rows.get(i).and_then(RowFacts::id_of).map(str::to_string))
                .collect();
            Err(PatchRefusal::refused(format!(
                "refused: {token} matches {n} nodes by slug ({}). Name one by id",
                names.join(", ")
            )))
        }
    }
}

/// Record one key write, skipping no-ops (old == new). An absent key reads as
/// null.
fn put_key(
    obj: &mut Map<String, Value>,
    changes: &mut Vec<Change>,
    id: &str,
    field: &str,
    new: Value,
) {
    let old = obj.get(field).cloned().unwrap_or(Value::Null);
    if old == new {
        return;
    }
    if new.is_null() {
        obj.insert(field.to_string(), Value::Null);
    } else {
        obj.insert(field.to_string(), new.clone());
    }
    changes.push(Change {
        id: id.to_string(),
        field: field.to_string(),
        old,
        new,
    });
}

/// Clear the supersession facts and the replacer's `supersedes` backref (the
/// stale claim would keep the chain reading as live). The deferral triple is
/// NOT touched: `--leave superseded` may legally land on deferred.
pub(crate) fn clear_supersession_facts(rows: &mut [Value], idx: usize, changes: &mut Vec<Change>) {
    let id = rows
        .get(idx)
        .and_then(RowFacts::id_of)
        .unwrap_or_default()
        .to_string();
    let replacer = rows[idx]
        .get("superseded_by")
        .and_then(Value::as_str)
        .map(str::to_string);
    let obj = rows[idx].as_object_mut().unwrap();
    put_key(obj, changes, &id, "superseded_by", Value::Null);
    put_key(obj, changes, &id, "supersession", Value::Null);
    // The archive sweep takes a superseded node at any age, so a revived
    // one leaves archive residency too, or no default read would show it.
    if replacer.is_some() {
        put_key(obj, changes, &id, "archived_at", Value::Null);
    }
    if let Some(replacer) = replacer {
        if let Some(row) = rows.iter_mut().find(|r| field_eq(r, "id", &replacer)) {
            let rid = RowFacts::id_of(row).unwrap_or_default().to_string();
            if let Some(obj) = row.as_object_mut() {
                let trimmed = match obj.get("supersedes") {
                    Some(Value::Array(list)) => Value::Array(
                        list.iter()
                            .filter(|s| s.as_str() != Some(id.as_str()))
                            .cloned()
                            .collect(),
                    ),
                    _ => Value::Array(vec![]),
                };
                put_key(obj, changes, &rid, "supersedes", trimmed);
            }
        }
    }
}

/// Clear every park fact: the deferral triple plus the supersession pair and
/// its backref. This is the `--status <word>` clear - a live status means no
/// park survives the write.
fn clear_park_facts(rows: &mut [Value], idx: usize, changes: &mut Vec<Change>) {
    let id = rows
        .get(idx)
        .and_then(RowFacts::id_of)
        .unwrap_or_default()
        .to_string();
    let obj = rows[idx].as_object_mut().unwrap();
    put_key(obj, changes, &id, "deferred_at", Value::Null);
    put_key(obj, changes, &id, "deferred_by", Value::Null);
    put_key(obj, changes, &id, "deferred_reason", Value::Null);
    put_key(obj, changes, &id, "deferred_kind", Value::Null);
    // The borrow of rows[idx] ends here; the supersession clear re-enters
    // rows for the replacer's backref.
    clear_supersession_facts(rows, idx, changes);
}

/// Apply the `--set` pairs through the field policy. Unknown and read-only
/// names refuse before anything is written.
fn apply_sets(
    entry: &mut Value,
    id: &str,
    sets: &[(String, String)],
    changes: &mut Vec<Change>,
) -> Result<(), PatchRefusal> {
    for (field, raw) in sets {
        // The pre-rename spelling still writes dispatch_command, for one release.
        let field: &str = if field == super::model::LEGACY_DISPATCH_COMMAND_KEY {
            "dispatch_command"
        } else {
            field
        };
        let bare_field = match field {
            "done_means" | "audience" | "why" => Some(field),
            "context" => Some("details"),
            _ => None,
        };
        if let Some(bare_field) = bare_field {
            let reason = if field == "audience" {
                " 'why=<reason for the audience change>'"
            } else {
                ""
            };
            return Err(PatchRefusal::refused(format!(
                "refused: {field} uses a bare field. Omit --set and run\nfno backlog update {id} '{bare_field}=<text>'{reason}"
            )));
        }
        let policy = policy_for(field).ok_or_else(|| {
            PatchRefusal::refused(format!(
                "refused: {id} unknown field '{field}'. Settable fields: {}",
                settable_names().join(", ")
            ))
        })?;
        let value = match policy {
            Policy::Settable(kind) | Policy::StatusFact(kind) => coerce(id, field, kind, raw)?,
            Policy::Derived(why) => {
                return Err(PatchRefusal::refused(format!(
                    "refused: {id} '{field}' is read-only: {why}"
                )))
            }
            Policy::Owned(owner) => {
                return Err(PatchRefusal::refused(format!(
                    "refused: {id} '{field}' is owned by another door: {owner}"
                )))
            }
        };
        let obj = entry.as_object_mut().unwrap();
        // The clobber guard, door form: `--set details=` refuses a
        // replace dropping more than half the stored details. The door has no
        // --force in one call (the relay refuses the mix), so the refusal
        // names the native operator call that replaces deliberately.
        if field == "details" {
            if let Value::String(next) = &value {
                let before = crate::backlog::node_state::count_prose(
                    obj.get("details").and_then(Value::as_str).unwrap_or(""),
                );
                let after = crate::backlog::node_state::count_prose(next);
                if before > 0 && after * 2 < before {
                    return Err(PatchRefusal::refused(format!(
                        "refused: {id} details= would replace {before} chars with {after}: a \
                         shrink past half of the stored details. Replace deliberately with \
                         `fno backlog update {id} details=<text> --force`."
                    )));
                }
            }
        }
        put_key(obj, changes, id, field, value);
    }
    Ok(())
}

/// The `--status deferred` facts, shared with the keeper's defer op: stamp
/// `deferred_at`, clear the lock and completion facts. The reason must
/// already be present (via `--set`), and it is checked HERE so every defer
/// leg refuses a blank reason.
pub(crate) fn stamp_deferred(
    entry: &mut Value,
    id: &str,
    changes: &mut Vec<Change>,
) -> Result<(), PatchRefusal> {
    // F7: a session may not defer the node it holds. The holder deferring
    // its own node is exactly the self-cleanup that once left a stale-plan
    // node ownerless; the refusal names the routed step instead. A
    // lead (any other session, or an unattributed ambient) defers as
    // today.
    let (my_session, _) = crate::claims::resolve_identity();
    let holder_ids = [
        entry
            .get("locked_by_harness_session")
            .and_then(Value::as_str),
        entry.get("locked_by").and_then(Value::as_str),
    ];
    if let Some(me) = my_session.as_deref().filter(|s| !s.trim().is_empty()) {
        if holder_ids.iter().any(|h| *h == Some(me)) {
            return Err(PatchRefusal::refused(format!(
                "refused: a session may not defer the node it holds ({id}). Emit <help class=... reason=... evidence=...> and take the routed step."
            )));
        }
    }
    let reason_blank = entry
        .get("deferred_reason")
        .map(|v| v.as_str().map(str::trim).unwrap_or("").is_empty() || v.is_null())
        .unwrap_or(true);
    if reason_blank {
        return Err(PatchRefusal::refused(format!(
            "refused: {id} deferred_reason cannot be blank. Supply it with: --set deferred_reason=<why>"
        )));
    }
    let kind_now = super::workflows::text_at(entry, "deferred_kind");
    let reason_now = super::workflows::text_at(entry, "deferred_reason").unwrap_or("");
    if let Some(message) = resolved_reason_refusal(id, reason_now, kind_now) {
        return Err(PatchRefusal::refused(message));
    }
    let obj = entry.as_object_mut().unwrap();
    put_key(obj, changes, id, "locked_by", Value::Null);
    put_key(obj, changes, id, "locked_at", Value::Null);
    // Cleared PER NODE, not hoisted: the ladder is done > deferred, so a
    // skipped clear makes deferring a done node a silent no-op.
    put_key(obj, changes, id, "completed_at", Value::Null);
    put_key(obj, changes, id, "deferred_at", json!(now_isoformat()));
    put_key(
        obj,
        changes,
        id,
        "deferred_by",
        json!(my_session.filter(|s| !s.trim().is_empty())),
    );
    Ok(())
}

/// Words that say the work is finished or void. A node whose defer reason
/// says so is resolved, so it closes; deferred rows are never dispatched, so
/// a fixed node parked there only hides from the next reader.
const RESOLVED_REASON_WORDS: &[&str] = &["done", "fixed", "moot", "void", "duplicate"];

/// The refusal for a defer reason that says the work is resolved, else None.
/// A `blocked` or `retracted` kind names its own state, so a reason such as
/// "waits until x-1 is done" or "premise void" passes under it.
pub(crate) fn resolved_reason_refusal(
    node_id: &str,
    reason: &str,
    kind: Option<&str>,
) -> Option<String> {
    if matches!(kind, Some("blocked" | "retracted")) {
        return None;
    }
    // The circuit breaker's sentinel carries free-text error detail, which
    // can hold any of these words; the machine stamp is not a judgment.
    if reason.starts_with("auto-failure:") {
        return None;
    }
    let lowered = reason.to_lowercase();
    let word = lowered
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| RESOLVED_REASON_WORDS.contains(w))?;
    Some(format!(
        "refused: {node_id} deferred_reason says the work is {word}. A resolved node closes, it does not wait: run `fno backlog update {node_id} --status done` (or `--status superseded` with the superseding node). Defer only work that is still owed."
    ))
}

/// The done door's fact, not the derived column: `status: done` is also a
/// DERIVED status (the children rollup writes it), so the gate reads
/// completion. A stamped completed_at routes to reopen (the work is in
/// main). A status-done row with no stamp is a rollup write; the update
/// door owns leaving it only when the row holds against that rollup (own
/// plan work); otherwise reopen owns it and stamps the durable reopened_at
/// hold the derivation respects.
fn is_done_door_fact(row: &Value, status: &str) -> bool {
    if status != "done" {
        return false;
    }
    match row.get("completed_at").and_then(Value::as_str) {
        // Legacy defer sentinels are not completions; the derivation reads
        // them the same way.
        Some(stamp) => !stamp.starts_with("deferred:"),
        None => !crate::graph_store::has_own_plan_work(row),
    }
}

/// One planning pass over a full row set: resolve, patch a working copy,
/// recompute from the plan-rung map, and validate. No I/O, no commit.
fn plan(
    mut rows: Vec<Value>,
    within: Option<&std::collections::HashSet<String>>,
    req: &PatchRequest,
) -> Result<Planned, PatchRefusal> {
    if req.status.is_some() && req.leave.is_some() {
        return Err(PatchRefusal::refused(
            "refused: --status and --leave are different moves; run one per call",
        ));
    }
    // The stored status the node carries INTO this patch, read before the
    // derived normalization: the scoping gate compares the stored pre-image,
    // not the derived one a ready-rung node already reads.
    let idx = resolve_index(&rows, &req.node)?;
    let stored_status_before = rows
        .get(idx)
        .and_then(|row| crate::backlog::question_intake::str_field(row, "status"))
        .unwrap_or("")
        .to_string();
    // Normalize the pre-image: the door's old-vs-new verdicts and
    // leave no-op checks key on the DERIVED status, and a row whose stored
    // status drifted (a fixture, or a legacy writer) would else mislead.
    let id = rows
        .get(idx)
        .and_then(RowFacts::id_of)
        .unwrap_or_default()
        .to_string();
    let rungs = graph_store::plan_rungs(&rows, within, Some(&id));
    recompute_statuses_within(&mut rows, Some(&rungs), within);

    let old_status = rows[idx]
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let target = match &req.status {
        Some(word) => Some(normalize_status_word(word).ok_or_else(|| {
            PatchRefusal::refused(format!(
                "refused: {id} unknown status '{word}'. Status words: idea, design, ready, \
                 deferred, superseded, done, in_review, in_progress, blocked"
            ))
        })?),
        None => None,
    };
    let leave = match &req.leave {
        Some(word) => match word.as_str() {
            "deferred" | "superseded" => Some(word.as_str()),
            other => {
                return Err(PatchRefusal::refused(format!(
                    "refused: {id} --leave must be deferred or superseded, got '{other}'"
                )))
            }
        },
        None => None,
    };

    let mut changes: Vec<Change> = Vec::new();

    if let Some(word) = target {
        if let Some(owner) = target_owner(word, &id) {
            return Err(PatchRefusal::refused(format!(
                "refused: {id} --status {word} is owned by another door: {owner}"
            )));
        }
        if is_done_door_fact(&rows[idx], old_status.as_str()) {
            return Err(PatchRefusal::refused(format!(
                "refused: {id} is done; leaving done is owned by another door: fno backlog reopen {id}"
            )));
        }
        clear_park_facts(&mut rows, idx, &mut changes);
        apply_sets(&mut rows[idx], &id, &req.sets, &mut changes)?;
        if word == "deferred" {
            stamp_deferred(&mut rows[idx], &id, &mut changes)?;
        }
    } else if let Some(direction) = leave {
        // Not in the left status: a no-op, honestly receipted as unchanged.
        if old_status != direction {
            return Ok(Planned {
                node_id: id,
                changes: Vec::new(),
                old_status,
                rungs: BTreeMap::new(),
                working: rows,
            });
        }
        if direction == "deferred" {
            let obj = rows[idx].as_object_mut().unwrap();
            put_key(&mut *obj, &mut changes, &id, "deferred_at", Value::Null);
            put_key(&mut *obj, &mut changes, &id, "deferred_reason", Value::Null);
            put_key(&mut *obj, &mut changes, &id, "deferred_kind", Value::Null);
        } else {
            clear_supersession_facts(&mut rows, idx, &mut changes);
        }
        apply_sets(&mut rows[idx], &id, &req.sets, &mut changes)?;
    } else {
        apply_sets(&mut rows[idx], &id, &req.sets, &mut changes)?;
    }

    // The map holds every rung the derivation can read: a row absent from it
    // has no plan, or a fact that outranks its plan. The patch itself never
    // touches plan_path (it is owned), so the pre-image map stays valid.
    recompute_statuses_within(&mut rows, Some(&rungs), within);

    let new_status = rows[idx]
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    // The scoping gate (D3526): a move INTO ready is the move to ready, so
    // the node must carry its persona and its acceptance by then. The
    // comparison reads the stored pre-image, not the derived one: a
    // ready-rung node reads derived ready before this door runs, and an
    // unscoped node must still refuse its first ready landing. An
    // already-ready stored row takes ordinary field writes ungated; only the
    // transition refuses. Containers stay exempt: their ready comes from the
    // children rollup, which no scoping fact of their own feeds, so a
    // priority or details write on an epic with a ready child must land. A
    // move headed ELSEWHERE never gates: a park-facts clear can derive ready
    // as a side effect while the caller asked for idea, and the verdict that
    // caller needs is the rung mismatch naming plan_path=null, not scoping.
    let heads_to_ready = target.is_none() || target.as_deref() == Some("ready");
    if new_status == "ready"
        && stored_status_before != "ready"
        && heads_to_ready
        && container_children_summary(&rows, &id).is_none()
    {
        if let Some(row) = rows.get(idx) {
            if let Some(msg) = crate::backlog::audience::scoping_refusal(row, "the move to ready") {
                return Err(PatchRefusal::refused(format!("refused: {msg}")));
            }
        }
    }

    if let Some(word) = target {
        if new_status != word {
            return Err(status_mismatch(&rows, idx, &id, word, &new_status, &rungs));
        }
    }
    if let Some(direction) = leave {
        let landed_terminal = TERMINAL_RUNGS.contains(&new_status.as_str());
        if new_status == direction || landed_terminal {
            let why = holding_fact(&rows[idx], &id)
                .unwrap_or_else(|| format!("the derivation still reads {new_status}"));
            return Err(PatchRefusal::refused(format!(
                "refused: {id} --leave {direction} leaves the node {new_status}: {why}"
            )));
        }
    }

    Ok(Planned {
        node_id: id,
        changes,
        old_status,
        rungs,
        working: rows,
    })
}

/// A short "N done, N ready" summary of `id`'s children, or `None` when
/// `id` has no children (the leaf-node refusal case is unaffected).
pub(crate) fn container_children_summary(rows: &[Value], id: &str) -> Option<String> {
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut n = 0usize;
    for row in rows {
        if row.get("parent").and_then(Value::as_str) != Some(id) {
            continue;
        }
        n += 1;
        let status = row.get("status").and_then(Value::as_str).unwrap_or("idea");
        *counts.entry(status).or_insert(0) += 1;
    }
    if n == 0 {
        return None;
    }
    let parts: Vec<String> = counts.iter().map(|(s, c)| format!("{c} {s}")).collect();
    Some(parts.join(", "))
}

/// Why the derived status is not the requested word: name the holding fact
/// and the flag or command that supplies it (AC1-ERR, AC2-HP).
fn status_mismatch(
    rows: &[Value],
    idx: usize,
    id: &str,
    target: &str,
    derived: &str,
    rungs: &BTreeMap<String, String>,
) -> PatchRefusal {
    let entry = &rows[idx];
    let plan_path = entry
        .get("plan_path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty());
    if target == "idea" {
        if plan_path.is_some() {
            return PatchRefusal::refused(format!(
                "refused: {id} plan_path holds, so the rung derives {derived}. Supply it with: plan_path=null"
            ));
        }
    } else if matches!(target, "design" | "ready") {
        let rung = rungs.get(id).map(String::as_str).unwrap_or("none");
        match (plan_path, rung) {
            (None, _) => {
                if let Some(summary) = container_children_summary(rows, id) {
                    return PatchRefusal::refused(format!(
                        "refused: {id} is a container; its status rolls up from its children ({summary}), never from a direct write. Change a child's status instead of {id}'s."
                    ));
                }
                return PatchRefusal::refused(format!(
                    "refused: {id} has no plan_path. Supply it with: plan_path=<path to the plan>"
                ));
            }
            (_, rung) if rung != target => {
                return PatchRefusal::refused(format!(
                    "refused: {id} the plan reads rung {rung}, not {target}. Change the plan's own status line"
                ))
            }
            _ => {}
        }
    }
    let why = holding_fact(entry, id)
        .unwrap_or_else(|| format!("the derivation reads {derived}, not {target}"));
    PatchRefusal::refused(format!("refused: {id} {why}"))
}

// ---------------------------------------------------------------------------
// The commit cycle
// ---------------------------------------------------------------------------

/// The full door: plan, commit with a compare-and-swap version (retrying
/// contention up to 3 times), and read the receipt back from the committed
/// rows.
pub fn apply(graph: &Path, req: &PatchRequest) -> Result<PatchReceipt, PatchRefusal> {
    apply_with_timeout(graph, req, DEFAULT_LOCK_TIMEOUT)
}

/// `apply` with the lock deadline made explicit. Every contention kind
/// (version conflict, lock timeout) retries, then refuses; the timeout
/// parameter exists so the exhaustion path is testable in milliseconds.
pub fn apply_with_timeout(
    graph: &Path,
    req: &PatchRequest,
    lock_timeout: Duration,
) -> Result<PatchReceipt, PatchRefusal> {
    const ATTEMPTS: usize = 3;
    let ask = write_scope::ScopeAsk {
        node: &req.node,
        ..Default::default()
    };
    for attempt in 0..ATTEMPTS {
        // One read transaction returns the stamp and the rows, so the plan and
        // its pre-image come from the same instant.
        let (version, snapshot, planned) = write_scope::plan_over(
            graph,
            &ask,
            |rows, within| plan(rows, within, req),
            |e| PatchRefusal::error(format!("graph read failed: {e}")),
        )?;
        if planned.changes.is_empty() {
            return Ok(PatchReceipt {
                node: planned.node_id,
                changes: Vec::new(),
                status: StatusPair {
                    from: planned.old_status.clone(),
                    to: planned.old_status,
                },
                version,
                unchanged: true,
            });
        }
        // A scoped plan checks every row it read at the commit. A whole-graph
        // plan keeps the whole-graph version check on its first attempt, and
        // on each attempt for a parent or type change: its cycle and
        // epic-depth checks read rows the write does not touch.
        let reads_other_rows = snapshot.scope.is_none()
            && (attempt == 0
                || super::update_cli::reparents_or_retypes(
                    &snapshot.rows,
                    &planned.working,
                    &planned.node_id,
                ));
        let input = MutateInput {
            entries: planned.working,
            canonical_path: None,
            base_version: version,
            plan_rungs: Some(planned.rungs),
        };
        let published = if reads_other_rows {
            graph_store::locked_mutate(graph, input, lock_timeout)
        } else {
            graph_store::locked_mutate_snapshot(graph, input, snapshot, lock_timeout)
        };
        match published {
            Ok(outcome) => {
                // The receipt comes from the READBACK, never the intent: the
                // store's own recompute had the last word on status.
                let readback = outcome
                    .entries
                    .iter()
                    .find(|e| field_eq(e, "id", &planned.node_id));
                let status_to = readback
                    .and_then(|e| e.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                return Ok(PatchReceipt {
                    node: planned.node_id,
                    changes: planned.changes,
                    status: StatusPair {
                        from: planned.old_status,
                        to: status_to,
                    },
                    version: outcome.version,
                    unchanged: false,
                });
            }
            // Contention: re-read, re-plan, re-commit. A mid-flight writer
            // must surface as a retry, never as a lost write.
            Err(StoreError::Conflict | StoreError::LockTimeout(..)) if attempt + 1 < ATTEMPTS => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(StoreError::Conflict) => {
                return Err(PatchRefusal::refused(format!(
                    "refused: {} graph changed under the write after {ATTEMPTS} attempts",
                    planned.node_id
                )));
            }
            Err(StoreError::LockTimeout(..)) => {
                return Err(PatchRefusal::refused(format!(
                    "refused: {} the graph lock stayed busy across {ATTEMPTS} attempts",
                    planned.node_id
                )));
            }
            Err(e) => return Err(PatchRefusal::error(format!("graph write failed: {e}"))),
        }
    }
    unreachable!("every loop arm returns")
}

/// The defer leg the keeper's op shares: validate the reason and kind, then
/// stamp the same keys `fno backlog defer` has always written. Runs inside an
/// existing locked cycle; no I/O.
pub fn defer_facts(
    entries: &mut [Value],
    node_id: &str,
    reason: &str,
    kind: Option<&str>,
) -> Result<(), StoreError> {
    let idx = entries
        .iter()
        .position(|e| RowFacts::id_of(e) == Some(node_id))
        .ok_or_else(|| StoreError::Invalid(format!("no node resolves to '{node_id}'")))?;
    if reason.trim().is_empty() {
        return Err(StoreError::Invalid(format!(
            "refused: {node_id} deferred_reason cannot be blank. Supply it with: --reason <why>"
        )));
    }
    if let Some(kind) = kind {
        if !DEFERRED_KINDS.contains(&kind) {
            return Err(StoreError::Invalid(format!(
                "deferred_kind must be one of {}",
                DEFERRED_KINDS.join(", ")
            )));
        }
    }
    if let Some(message) = resolved_reason_refusal(node_id, reason, kind) {
        return Err(StoreError::Invalid(message));
    }
    let obj = entries[idx].as_object_mut().unwrap();
    obj.insert("locked_by".to_string(), Value::Null);
    obj.insert("locked_at".to_string(), Value::Null);
    obj.insert("completed_at".to_string(), Value::Null);
    obj.insert("deferred_at".to_string(), Value::String(now_isoformat()));
    obj.insert(
        "deferred_reason".to_string(),
        Value::String(reason.to_string()),
    );
    match kind {
        Some(k) => {
            obj.insert("deferred_kind".to_string(), Value::String(k.to_string()));
        }
        None => {
            obj.shift_remove("deferred_kind");
        }
    }
    Ok(())
}

/// The pure status door for the typed API's `node_update` status arm: the
/// planner plans against rows the caller already holds (inside its mutation
/// closure) and writes the derived facts. A refusal means success:false with
/// the store untouched.
pub(crate) fn plan_status_on_rows(
    rows: &mut Vec<Value>,
    token: &str,
    word: &str,
) -> Result<(), PatchRefusal> {
    // Single-row scope: the typed API writes ONLY the named row, so leaving
    // superseded (which drops the replacer's backref, a second-row edit)
    // refuses here and names its own door. The backlog-update door clears
    // the chain in the same write; the typed API must not do that silently.
    let old_status = rows
        .iter()
        .find(|e| field_eq(e, "id", token))
        .and_then(|e| e.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if old_status == "superseded" {
        return Err(PatchRefusal::refused(format!(
            "refused: {token} is superseded; leaving is owned by another door: fno backlog unsupersede {token}"
        )));
    }
    let req = PatchRequest {
        node: token.to_string(),
        status: Some(word.to_string()),
        leave: None,
        sets: Vec::new(),
    };
    plan(std::mem::take(rows), None, &req).map(|planned| {
        *rows = planned.working;
    })
}

// ---------------------------------------------------------------------------
// The native action
// ---------------------------------------------------------------------------

fn parse_args(args: &[String]) -> Result<(PatchRequest, Option<PathBuf>, bool), (i32, String)> {
    let mut req = PatchRequest {
        node: String::new(),
        status: None,
        leave: None,
        sets: Vec::new(),
    };
    let mut graph: Option<PathBuf> = None;
    let mut json_out = false;
    // `--flag=value` is the same flag as `--flag value`: the Python forward
    // condition admits the =-spelling, so the door parses it too.
    let mut flat: Vec<String> = Vec::with_capacity(args.len());
    for a in args {
        match a.split_once('=') {
            Some((f, v))
                if matches!(f, "--graph" | "--node" | "--status" | "--leave" | "--set") =>
            {
                flat.push(f.to_string());
                flat.push(v.to_string());
            }
            _ => flat.push(a.clone()),
        }
    }
    let mut i = 0;
    while i < flat.len() {
        match flat[i].as_str() {
            "--graph" => {
                i += 1;
                let v = flat.get(i).ok_or((1, "--graph needs a path".to_string()))?;
                graph = Some(PathBuf::from(v));
            }
            "--node" => {
                i += 1;
                req.node = flat
                    .get(i)
                    .ok_or((1, "--node needs an id".to_string()))?
                    .clone();
            }
            "--status" => {
                i += 1;
                req.status = Some(
                    flat.get(i)
                        .ok_or((1, "--status needs a word".to_string()))?
                        .clone(),
                );
            }
            "--leave" => {
                i += 1;
                req.leave = Some(
                    flat.get(i)
                        .ok_or((1, "--leave needs deferred or superseded".to_string()))?
                        .clone(),
                );
            }
            "--set" => {
                i += 1;
                let v = flat
                    .get(i)
                    .ok_or((1, "--set needs field=value".to_string()))?;
                let (field, value) = v
                    .split_once('=')
                    .ok_or((1, format!("--set needs field=value, got '{v}'")))?;
                req.sets.push((field.to_string(), value.to_string()));
            }
            "--json" | "-J" => json_out = true,
            other if other.starts_with('-') => {
                return Err((1, format!("unknown flag {other}")));
            }
            other => {
                if req.node.is_empty() {
                    req.node = other.to_string();
                } else {
                    return Err((1, format!("unexpected argument {other}")));
                }
            }
        }
        i += 1;
    }
    if req.node.is_empty() {
        return Err((1, "needs a node (--node <id-or-slug>)".to_string()));
    }
    Ok((req, graph, json_out))
}

fn value_word(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Text receipt: one line per changed key (`<id> <field>: <old> -> <new>`),
/// then the status line. Nothing changed: `<id> unchanged`.
pub fn render_text(receipt: &PatchReceipt) -> String {
    if receipt.unchanged {
        return format!("{} unchanged", receipt.node);
    }
    let mut lines: Vec<String> = receipt
        .changes
        .iter()
        .map(|c| {
            format!(
                "{} {}: {} -> {}",
                c.id,
                c.field,
                value_word(&c.old),
                value_word(&c.new)
            )
        })
        .collect();
    if receipt.status.from != receipt.status.to {
        lines.push(format!(
            "{} status: {} -> {}",
            receipt.node, receipt.status.from, receipt.status.to
        ));
    }
    lines.join("\n")
}

/// `fno-agent backlog update`: exit 0 applied or unchanged, 2 refused, 1
/// usage or store error.
pub fn run_update(args: &[String]) -> i32 {
    let (req, graph, json_out) = match parse_args(args) {
        Ok(parsed) => parsed,
        Err((code, message)) => {
            eprintln!("fno-agent backlog update: {message}");
            return code;
        }
    };
    let graph = graph.unwrap_or_else(default_graph_path);
    match apply(&graph, &req) {
        Ok(receipt) => {
            if json_out {
                crate::backlog::receipt::emit_line(
                    &serde_json::to_string(&receipt).unwrap_or_else(|_| "{}".into()),
                );
            } else {
                crate::backlog::receipt::emit_line(&render_text(&receipt));
            }
            0
        }
        Err(refusal) => {
            eprintln!("{refusal}", refusal = refusal.message);
            refusal.exit
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;
