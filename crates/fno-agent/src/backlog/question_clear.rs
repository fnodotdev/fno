#[cfg(test)]
#[path = "question_clear_tests.rs"]
mod tests;
use crate::backlog::api::{self, Store};
use crate::decision_index::{from_device, UNPROVEN};
use crate::decision_trace::{actor_kind_from_authority, Trace};
use crate::proc_table::ProcRow;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Who is at the clear door, resolved once per request. The gate reads the
/// handle; the team check is precomputed so a test can drive it without a
/// registry on disk.
#[derive(Clone, Debug, Default)]
pub struct ClearCaller {
    /// The agent handle the Rust ancestry prover resolved in this process.
    pub ancestry_handle: Option<String>,
    /// The full session id the harness process above this one records for
    /// itself. No env value and no flag sets it.
    pub process_session: Option<String>,
    /// The same record before the handle check: one that names another
    /// session disproves a copied id.
    pub process_record: Option<String>,
    /// Whether the caller's handle holds a live team.
    pub teamed: bool,
    /// The live teams the caller holds.
    pub teams: Vec<crate::territory::Team>,
    /// Test seam for the scope read; `None` compiles `teams` on first need.
    pub scope_nodes: Option<BTreeSet<String>>,
    /// Test seam for the asker-gone read; `None` reads session liveness.
    pub asker_gone: Option<fn(&str) -> bool>,
    /// Whether one of `teams` sits at the lowest level any live team holds:
    /// the top lead withdraws a row that names no node.
    pub top: bool,
    /// Test seam for the asker-live read; `None` reads session liveness.
    pub asker_live: Option<fn(&str) -> bool>,
    /// Test seam for the origin read; `None` asks the shared primary.
    pub origin_beats: Option<fn(&str) -> bool>,
}

/// Why a question closes with no answer: the ground `clear` was given.
/// Neither ground is an answer, so the deny classes bar neither.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawGround {
    /// The same question stands under this id, open or answered.
    DuplicateOf(String),
    /// The facts the question turned on are gone; the text says what was
    /// checked.
    Expired(String),
}

/// What a close with no answer records.
#[derive(Clone, Debug)]
struct Withdrawal {
    reason: String,
    /// The question that stands in for this one, for a duplicate.
    duplicate_of: Option<String>,
    /// The reason is a lead's ruling, sent from another machine.
    ruled: bool,
}

impl From<&str> for Withdrawal {
    fn from(reason: &str) -> Self {
        Self {
            reason: reason.into(),
            duplicate_of: None,
            ruled: false,
        }
    }
}

/// The question a wait on `id` stands on: the end of its duplicate chain.
/// `twin_of` names the twin a close recorded. A loop ends where it closes.
pub(crate) fn standing_twin(id: &str, twin_of: &dyn Fn(&str) -> Option<String>) -> String {
    let mut seen = vec![id.to_string()];
    let mut at = id.to_string();
    while let Some(next) = twin_of(&at).filter(|next| !seen.contains(next)) {
        seen.push(next.clone());
        at = next;
    }
    at
}

/// Why the door keeps a question open, in words the caller reads.
struct Refusal(String);

/// The predecessor term a question's rung named, when the closer is that
/// term's successor. Provenance on the close event: the ruling
/// reads under the successor, and names who it succeeded.
#[derive(Debug, Clone, PartialEq)]
pub struct SucceededRung {
    pub predecessor_name: String,
    pub predecessor_session: String,
    pub scope: String,
}

#[derive(Clone, Deserialize)]
pub struct ClearRequest {
    pub ids: Vec<String>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default = "default_cap")]
    pub cap: usize,
    #[serde(default)]
    pub provenance: Value,
    #[serde(default)]
    pub closed_by: Option<String>,
    /// The succession provenance when the closer succeeded the rung's
    /// original holder: the predecessor term the rung named.
    /// Resolved at the gate in-process; never on the wire.
    #[serde(skip)]
    pub closed_via_succession: Option<SucceededRung>,
    /// The ground of a withdrawal. It never rides with `answer`.
    #[serde(default)]
    pub ground: Option<WithdrawGround>,
    /// Caller facts resolved in-process. The binary transport never sets it;
    /// `None` means run_clear resolves from the process itself.
    #[serde(skip)]
    pub caller: Option<ClearCaller>,
    /// The home whose `questions.jsonl` is `index_path`: an answer on a copy
    /// records there. The binary transport never sets it; `None` means the
    /// process's own home.
    #[serde(skip)]
    pub home: Option<crate::paths::AgentsHome>,
    /// The answer comes from the user in this very process. A caller that
    /// replays a page or a `db/` row leaves it false, because a worker can
    /// write both, and the decision then records as unproven.
    #[serde(default)]
    pub proven: bool,
    pub journal_path: PathBuf,
    pub index_path: PathBuf,
    pub decisions_path: PathBuf,
    pub graph: PathBuf,
    pub repo_root: PathBuf,
}

/// Why an answer does less than the user's own answer on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Caveat {
    /// No lane proved that the user gave it.
    Unproven,
    /// The user gave it on a paired device, to a question that asks for a
    /// merge grant or a retraction.
    NeedsBoard,
}

impl Caveat {
    fn of(row: &Value) -> Option<Self> {
        if crate::decision_index::is_unproven(row) {
            Some(Self::Unproven)
        } else {
            needs_board(row).then_some(Self::NeedsBoard)
        }
    }

    /// What the asker does about it.
    pub(crate) fn note(self) -> &'static str {
        match self {
            Self::Unproven => "fno cannot prove that the user gave this answer, so it opens no gate. If a gate needs this answer, ask again and have the user answer on the board.",
            Self::NeedsBoard => "The user answered on a paired device, which cannot approve a merge or retract a ruling. Ask again and have the user answer on the board.",
        }
    }
}

/// The caveat on the live answer to `qid`.
pub(crate) fn answer_caveat(graph: &Path, qid: &str) -> Option<Caveat> {
    let connection = crate::backlog::open(graph).ok()?;
    let (_, _, data) = crate::backlog::decisions::live_answer(&connection, qid).ok()??;
    Caveat::of(&serde_json::from_str(&data).ok()?)
}

/// Whether a decision row is the user's own proven word. An agent's row reads
/// `agent` or `role`, a relayed chat answer reads `chat_attested`.
pub(crate) fn is_from_user(row: &Value) -> bool {
    crate::decision_index::authority_of(row) == "operator"
        && crate::decision_index::proof_note(row).is_none()
}

fn needs_board(row: &Value) -> bool {
    row.pointer("/needs_board").and_then(Value::as_bool) == Some(true)
}

/// The request with the authority it can prove. A replayed answer keeps its
/// words and the lane that read it, never the name or the authority of the
/// user, and it retires no other ruling.
fn provable(req: &ClearRequest) -> Cow<'_, ClearRequest> {
    if req.proven {
        return Cow::Borrowed(req);
    }
    let mut demoted = req.clone();
    if !demoted.provenance.is_object() {
        demoted.provenance = json!({});
    }
    if let Some(claims) = demoted.provenance.as_object_mut() {
        claims.insert("authority_source".into(), json!(UNPROVEN));
        claims.remove("supersedes");
        let named = claims.entry("decided_by").or_insert(Value::Null);
        if matches!(named.as_str(), None | Some("operator")) {
            *named = json!(crate::law_match::UNATTRIBUTED_CALLER);
        }
    }
    Cow::Owned(demoted)
}

/// Whether the request answers with an authority it could not prove.
fn is_replay(req: &ClearRequest) -> bool {
    req.provenance
        .pointer("/authority_source")
        .and_then(Value::as_str)
        == Some(UNPROVEN)
}

/// The agent handle at the door: the provenance resolver's stamp when it
/// names an agent authority, else the process's own ambient resolution. The
/// Python front resolves provenance only when `--answer` is set, so a
/// withdrawal leans on the ancestry prover here.
fn agent_handle(req: &ClearRequest, caller: &ClearCaller) -> Option<String> {
    let authority = req
        .provenance
        .get("authority_source")
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(authority, "agent" | "role" | "team" | "beastmode") {
        if let Some(decided_by) = req
            .provenance
            .get("decided_by")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            return Some(decided_by.to_string());
        }
    }
    caller.ancestry_handle.clone()
}

/// Why an agent may not answer the row: its class (stored, else the class
/// word why_user names) is in the asking project's questions.rules.deny,
/// or those rules cannot be read. The rules come from the question's own
/// cwd, never the closer's, and an unreadable config never reads as allow.
/// `pub(crate)`: the decide door reuses this exact read rather than a
/// second copy, so the two closers can never disagree on what "denied"
/// means.
pub(crate) fn denied_class(question_event: &Value) -> Option<String> {
    let data = question_event.get("data")?;
    let cwd = data
        .get("cwd")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let rules = match crate::question_ladder::rules_for(&cwd) {
        Ok(rules) => rules,
        Err(e) => {
            return Some(format!(
                "unknown (the asking project's rules are unreadable: {e})"
            ))
        }
    };
    [data.get("class"), data.get("why_user")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(crate::question_ladder::class_word)
        .find(|class| rules.user_only(class))
        .map(str::to_string)
}

#[derive(Deserialize)]
struct ProcessRecord {
    #[serde(rename = "sessionId")]
    session_id: String,
}

/// The session id of the nearest harness process at or above `pid`, read from
/// the record claude keeps per pid. The walk stops at that first harness: a
/// child harness with no record never borrows its parent's session. Only
/// claude keeps such a record, so another harness answers `None`.
fn process_session(
    table: &BTreeMap<u32, ProcRow>,
    mut pid: u32,
    dirs: &[PathBuf],
) -> Option<String> {
    for _ in 0..32 {
        let row = table.get(&pid)?;
        if let Some(harness) = crate::self_identity::harness_name_of_command(&row.command) {
            if harness != "claude" {
                return None;
            }
            return dirs.iter().find_map(|dir| {
                let text = std::fs::read_to_string(dir.join(format!("{pid}.json"))).ok()?;
                let record: ProcessRecord = serde_json::from_str(&text).ok()?;
                (!record.session_id.is_empty()).then_some(record.session_id)
            });
        }
        pid = row.ppid;
    }
    None
}

/// The asker's own question: the full session-id pair decides, the
/// eight-character handle is the backstop (two same-window codex sessions
/// can share it, identity.rs). The ask stores the session id in full
/// while a closer often carries only the handle, so the handle also
/// matches as a prefix of the stored id. The withdrawal gate and the
/// self-answer receipt read the one matcher. Attendance is never a
/// caller assertion: both sides come off the question row and the
/// process, never off a flag.
///
/// Inside a target worktree `closed_by` is the run id, never the session id
/// the ask stored, so the process's own session record also proves the asker.
fn is_own_ask(
    req: &ClearRequest,
    caller: &ClearCaller,
    asker: &str,
    asker_session: Option<&str>,
    agent: Option<&str>,
) -> bool {
    if asker_session.is_some() && caller.process_session.as_deref() == asker_session {
        return true;
    }
    // A record of another session disproves whatever id the request holds.
    if let (Some(record), Some(asker_id)) = (caller.process_record.as_deref(), asker_session) {
        if record != asker_id {
            return false;
        }
    }
    match (
        req.closed_by.as_deref().filter(|value| !value.is_empty()),
        asker_session,
    ) {
        (Some(closer_id), Some(asker_id)) => {
            closer_id == asker_id
                || closer_id == asker
                || (closer_id.len() == 8 && asker_id.starts_with(closer_id))
        }
        _ => agent == Some(asker),
    }
}

/// The user's own answer outranks a coordination row an agent wrote (agent,
/// team or beastmode authority): without this, an agent's
/// `decide --question-id` row makes the user's board answer refuse as "a
/// different answer". A live operator or chat_attested row keeps today's
/// refusal, and an agent caller never overrides. A proven answer replaces an
/// unproven one even in the same words, or the proof would be lost. The board
/// replaces a device answer the same way when the question needs the board.
fn override_coordination(
    req: &ClearRequest,
    caller: &ClearCaller,
    row: &Value,
    text: &str,
) -> bool {
    let agent = agent_handle(req, caller).is_some();
    if needs_board(row) {
        return operator_can_grant(req) && !agent;
    }
    if crate::decision_index::authority_of(row) == UNPROVEN {
        let chat = req
            .provenance
            .pointer("/authority_source")
            .and_then(Value::as_str)
            == Some("chat_attested");
        return chat || (operator_can_grant(req) && !agent);
    }
    if agent {
        return false;
    }
    if row.get("decision").and_then(Value::as_str) == Some(text) {
        return false;
    }
    matches!(
        row.get("authority_source").and_then(Value::as_str),
        Some("agent") | Some("role") | Some("team") | Some("beastmode")
    )
}

/// Production caller resolution: the ambient prover for the handle, the
/// registry for the team. A registry read error reads as not teamed
/// (fail closed).
fn resolve_clear_caller(req: &ClearRequest) -> ClearCaller {
    let ancestry_handle = crate::identity::ambient_agent_handle();
    let handle = agent_handle(
        req,
        &ClearCaller {
            ancestry_handle: ancestry_handle.clone(),
            ..ClearCaller::default()
        },
    );
    let live: Vec<crate::territory::Team> = handle
        .as_deref()
        .and_then(|_| {
            crate::territory::live_teams(&crate::paths::AgentsHome::from_env().registry_json()).ok()
        })
        .unwrap_or_default();
    let top_level = live.iter().map(|team| team.level).min();
    let teams: Vec<crate::territory::Team> = live
        .into_iter()
        .filter(|team| {
            handle
                .as_deref()
                .is_some_and(|handle| holds_team(std::slice::from_ref(team), handle))
        })
        .collect();
    let process_record = process_session(
        &crate::self_identity::ancestry_table(),
        std::os::unix::process::parent_id(),
        &crate::claude_ask::ClaudeHome::from_env().sessions_dirs(),
    );
    let process_session = process_record
        .clone()
        // A child harness the walk cannot name reaches the parent's record. Its
        // own session id then disagrees, so both reads must name one session.
        .filter(|id| ancestry_handle.as_deref() == Some(&*crate::identity::canonical_handle(id)));
    ClearCaller {
        ancestry_handle,
        process_session,
        process_record,
        teamed: !teams.is_empty(),
        top: teams.iter().any(|team| Some(team.level) == top_level),
        teams,
        ..ClearCaller::default()
    }
}

/// Whether `node` sits in a scope of a team the caller holds. A scope that
/// does not compile holds nothing (fail closed).
fn scope_holds(req: &ClearRequest, caller: &ClearCaller, node: &str) -> bool {
    if let Some(seam) = &caller.scope_nodes {
        return seam.contains(node);
    }
    caller.teams.iter().any(|team| {
        crate::lead_answers::scope_node_ids(
            &req.graph,
            &req.repo_root,
            &team.scope,
            Some(i64::from(team.level)),
        )
        .is_ok_and(|ids| ids.contains(node))
    })
}

/// A newer ask in the same head-scoped subject family on the same node
/// supersedes this one (the sweep's supersede rule at needs.rs
/// settled_questions, widened to closed siblings: an answered family
/// retires the stale head all the same). The older head can no longer be
/// approved or refused, so the ask is moot whichever way the asker's
/// liveness reads. Returns the superseding ask's id.
fn superseding_ask(
    asked: &Map<String, Value>,
    qid: &str,
    subject: Option<&str>,
    node: Option<&str>,
    ts: &str,
) -> Option<String> {
    let (family, head) = crate::question_sweep::head_scoped(subject?)?;
    let node = node?;
    asked
        .iter()
        .filter(|(other, _)| other.as_str() != qid)
        .filter_map(|(other, row)| {
            if crate::question_intake::str_field(row, "node")? != node {
                return None;
            }
            let (other_family, other_head) = crate::question_sweep::head_scoped(
                crate::question_intake::str_field(row, "subject")?,
            )?;
            if other_family != family || crate::question_sweep::same_head(other_head, head) {
                return None;
            }
            let other_ts = crate::question_intake::str_field(row, "ts").unwrap_or_default();
            (other_ts > ts).then(|| other.clone())
        })
        .next()
}

/// What bars the moot withdrawal a scope lead may make for a worker's
/// question, or `None` when nothing does: the caller holds a live team whose
/// scope holds the question's node, and the asker is gone (its session reads
/// absent), the node is done, a newer ask in the same head family supersedes
/// the ask, or a recorded decision answers it (the board copy is then a
/// parallel duplicate). Unresolved liveness never counts as gone.
fn lead_withdraw_bar(
    req: &ClearRequest,
    caller: &ClearCaller,
    asker_session: Option<&str>,
    node: Option<&str>,
    superseded: bool,
) -> Option<String> {
    if !caller.teamed {
        return Some("this session holds no live team".into());
    }
    let Some(node) = node else {
        return Some("the question names no node".into());
    };
    // Only a worker's question: an identity-less ask stays the user's.
    let Some(asker_session) = asker_session else {
        return Some("the question names no asking session".into());
    };
    if !scope_holds(req, caller, node) {
        return Some(format!("no scope this session holds contains {node}"));
    }
    // The newer ask carries the subject; the asker's liveness is moot.
    if superseded {
        return None;
    }
    let asker_gone = match caller.asker_gone {
        Some(seam) => seam(asker_session),
        None => crate::claim_commands::session_is_absent(asker_session),
    };
    let moot = asker_gone
        || api::node(&Store::new(&req.graph), node).is_ok_and(|found| {
            found.is_some_and(|node| {
                matches!(
                    node.status,
                    crate::backlog::model::Status::Done | crate::backlog::model::Status::Superseded
                )
            })
        });
    (!moot).then(|| {
        format!("the asking session {asker_session} is not proven gone and {node} is not done")
    })
}

/// The stored id `typed` names on this machine. An id this machine holds wins
/// over a number with the same spelling, and a copy from another machine is
/// stored under `q-1234abcd@host`.
fn stored_id(asked: &Map<String, Value>, closed: &HashSet<String>, typed: &str) -> Option<String> {
    if asked.contains_key(typed) || closed.contains(typed) {
        return Some(typed.to_string());
    }
    let resolved = crate::numbers::resolve_with_pull('q', typed)?;
    let copy = (!asked.contains_key(&resolved))
        .then(|| {
            asked
                .keys()
                .find(|id| crate::numbers::canonical(id) == resolved)
                .cloned()
        })
        .flatten();
    Some(copy.unwrap_or(resolved))
}

/// Whether the caller can withdraw the question on a stated ground: its
/// asker, the user, a lead whose scope holds its node, or the top lead when
/// it names no node.
#[allow(clippy::indexing_slicing)]
fn check_withdrawer(
    req: &ClearRequest,
    caller: &ClearCaller,
    question_event: &Value,
    closer: Option<&str>,
    own_ask: bool,
) -> Result<(), Refusal> {
    let field =
        |key| crate::question_intake::str_field(question_event, key).filter(|v| !v.is_empty());
    let Some(agent) = closer.filter(|_| !own_ask) else {
        return Ok(());
    };
    if !caller.teamed {
        return Err(Refusal(format!(
            "only its asker or a lead withdraws it, and agent {agent} holds no live team"
        )));
    }
    // The rung holder closes the row placed on it, whatever its scope holds.
    let rung_holder = crate::question_ladder::holder(&question_event["data"]);
    if rung_holder.is_some() && req.closed_by.as_deref() == rung_holder {
        return Ok(());
    }
    match field("node") {
        Some(node) if !scope_holds(req, caller, node) => {
            return Err(Refusal(format!(
                "no scope this session holds contains its node {node}"
            )))
        }
        None if !caller.top => {
            return Err(Refusal(
                "it names no node, so only the top lead withdraws it".into(),
            ))
        }
        _ => {}
    }
    if field("asker").or_else(|| field("session_id")).is_none() {
        return Err(Refusal("it names no asker, so it stays the user's".into()));
    }
    Ok(())
}

/// The twin check of `--duplicate-of`: a different question on the same node
/// that still carries the subject, open here or answered. A twin that closed
/// with no answer, or is itself on its way out, would lose the question.
fn check_twin(
    req: &ClearRequest,
    asked: &Map<String, Value>,
    closed: &HashSet<String>,
    qid: &str,
    typed: &str,
) -> Result<Withdrawal, Refusal> {
    let Some(twin) = stored_id(asked, closed, typed) else {
        return Err(Refusal(crate::numbers::unresolved(typed)));
    };
    let shown = crate::numbers::display(&twin);
    if twin == qid {
        return Err(Refusal(
            "--duplicate-of names the question itself".to_string(),
        ));
    }
    let Some(twin_event) = asked.get(&twin) else {
        return Err(Refusal(format!(
            "--duplicate-of names {shown}, which this machine does not know"
        )));
    };
    let node = |event| crate::question_intake::str_field(event, "node").filter(|n| !n.is_empty());
    let (own, other) = (asked.get(qid).and_then(node), node(twin_event));
    if own != other {
        return Err(Refusal(format!(
            "{shown} is on {} and this question is on {}",
            other.unwrap_or("no node"),
            own.unwrap_or("no node")
        )));
    }
    if closed.contains(&twin) {
        if !answered(req, &twin) {
            return Err(Refusal(format!("{shown} is closed with no answer")));
        }
    } else if crate::question_bus::relays(&req.index_path, &twin)
        .iter()
        .any(|relay| matches!(relay, crate::question_bus::Relay::Withdraw { .. }))
    {
        return Err(Refusal(format!("{shown} is being withdrawn too")));
    }
    Ok(Withdrawal {
        reason: format!("duplicate of {shown}"),
        duplicate_of: Some(twin),
        ruled: false,
    })
}

/// Whether a closed question carries an answer: a live decision, or a close
/// row that holds its text.
fn answered(req: &ClearRequest, qid: &str) -> bool {
    matches!(live_decision(req, qid), Ok(Some(_)))
        || crate::event_store::journal_text(&req.index_path, &["operator_question_closed"])
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|close| {
                close.pointer("/data/question_id").and_then(Value::as_str) == Some(qid)
                    && close
                        .pointer("/data/answer")
                        .and_then(Value::as_str)
                        .is_some_and(|answer| !answer.is_empty())
            })
}

/// The withdrawal reason a stated ground earns, or the check that failed.
fn ground_reason(
    req: &ClearRequest,
    caller: &ClearCaller,
    (asked, closed): (&Map<String, Value>, &HashSet<String>),
    qid: &str,
    ground: &WithdrawGround,
    closer: Option<&str>,
) -> Result<Withdrawal, Refusal> {
    if req.answer.is_some() {
        return Err(Refusal("a withdrawal carries no --answer".into()));
    }
    let Some(question_event) = asked.get(qid) else {
        return Err(Refusal("this machine does not know it".into()));
    };
    let field = |key| crate::question_intake::str_field(question_event, key);
    let asker = field("asker").unwrap_or_default();
    let session = field("session_id").filter(|id| !id.is_empty());
    let own_ask = is_own_ask(req, caller, asker, session, closer);
    check_withdrawer(req, caller, question_event, closer, own_ask)?;
    let mut why = match ground {
        WithdrawGround::DuplicateOf(typed) => check_twin(req, asked, closed, qid, typed)?,
        WithdrawGround::Expired(evidence) if evidence.trim().is_empty() => {
            return Err(Refusal("--expired needs --evidence".into()))
        }
        WithdrawGround::Expired(evidence) => {
            // The asking machine repeats this read for a copy: only it can
            // tell whether its session still runs.
            let live = |session: &str| match caller.asker_live {
                Some(seam) => seam(session),
                None => matches!(
                    crate::claim_commands::session_witness(session),
                    crate::claims::SessionLiveness::Live(_)
                ),
            };
            if let Some(session) = session.filter(|session| !own_ask && live(session)) {
                return Err(Refusal(format!(
                    "its asker {session} is live and still owns it; ask that session to withdraw it"
                )));
            }
            Withdrawal::from(format!("expired: {}", cut(evidence.trim(), req.cap)).as_str())
        }
    };
    let by = match closer {
        _ if own_ask => "withdrawn by asker".to_string(),
        Some(agent) => format!("withdrawn by lead {agent}"),
        None => "withdrawn".to_string(),
    };
    why.reason = format!("{by}: {}", why.reason);
    Ok(why)
}

/// The provenance a chat answer carries to the asking machine.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ChatProvenance {
    authority_source: Option<String>,
    decided_by: Option<String>,
    relayed_by: Option<String>,
    quote: Option<String>,
}

/// Where a chat answer or a withdrawal on another machine's question went.
enum CopyAct {
    /// The asking machine closes it within a beat.
    Sent(String),
    /// The asking machine no longer beats, so the copy closes here.
    ClosesHere(String),
}

/// Carry a withdrawal, or the user's answer given in chat, to the machine
/// that asked. `None` for every other close: the user's board answer keeps
/// its own lane, and an agent's answer never travels.
#[allow(clippy::indexing_slicing)]
fn act_on_copy(
    req: &ClearRequest,
    caller: &ClearCaller,
    qid: &str,
    question_event: &Value,
    withdrawn: Option<&Withdrawal>,
    ruled_by: Option<&str>,
) -> Option<Result<CopyAct, Refusal>> {
    let machine = crate::question_bus::peer_origin(question_event)?;
    let given: ChatProvenance = Deserialize::deserialize(&req.provenance).unwrap_or_default();
    let quote = given.quote.filter(|quote| !quote.trim().is_empty());
    let chat = given.authority_source.as_deref() == Some("chat_attested");
    let relay = match (withdrawn, req.answer.as_deref(), quote) {
        (None, Some(text), _) if ruled_by.is_some() => {
            if question_event["data"][crate::question_bus::TAKES_RULING] != json!(true) {
                return Some(Err(Refusal(
                    "the asking machine's build takes no ruling; answer it there".into(),
                )));
            }
            crate::question_bus::Relay::Withdraw {
                reason: format!(
                    "ruled by {}: {}",
                    ruled_by.unwrap_or("a lead"),
                    cut(text, req.cap)
                ),
                duplicate_of: None,
                expired: false,
                by_session: req.closed_by.clone(),
                ruling: Some(crate::question_bus::ruled_digest(&question_event["data"])),
            }
        }
        (Some(withdrawn), _, _) => crate::question_bus::Relay::Withdraw {
            reason: withdrawn.reason.clone(),
            duplicate_of: withdrawn
                .duplicate_of
                .as_deref()
                .map(|twin| crate::numbers::canonical(twin).to_string()),
            expired: matches!(req.ground, Some(WithdrawGround::Expired(_))),
            by_session: req.closed_by.clone(),
            ruling: None,
        },
        (None, Some(text), Some(quote)) if chat => crate::question_bus::Relay::Chat {
            answer: cut(text, req.cap),
            quote,
            decided_by: given.decided_by,
            relayed_by: given.relayed_by.or_else(|| req.closed_by.clone()),
        },
        _ => return None,
    };
    let host = question_event["data"]["host"]
        .as_str()
        .unwrap_or("another machine");
    let shown = crate::numbers::display(qid);
    let beats = match caller.origin_beats {
        Some(seam) => seam(machine),
        None => crate::question_bus::origin_beats(machine),
    };
    // A copy closed here alone would lose the ruling.
    if !beats && ruled_by.is_some() {
        return Some(Err(Refusal(
            "the asking machine no longer beats, so a ruling cannot reach it".into(),
        )));
    }
    Some(if beats {
        send_to_origin(req, qid, question_event, &relay)
            .map(|note| CopyAct::Sent(format!("outstanding: {shown} was asked on {host}; {note}")))
    } else {
        Ok(CopyAct::ClosesHere(format!(
            "outstanding: {shown} was asked on {host}, which no longer beats, so only the copy here closes."
        )))
    })
}

/// Record the relay row the bus publishes. Returns what the caller reads.
fn send_to_origin(
    req: &ClearRequest,
    qid: &str,
    question_event: &Value,
    relay: &crate::question_bus::Relay,
) -> Result<String, Refusal> {
    let chat = matches!(relay, crate::question_bus::Relay::Chat { .. });
    if let crate::question_bus::Relay::Chat { answer, .. } = relay {
        let knobs = ClearKnobs::of(&req.provenance);
        if knobs.supersedes.is_some() || knobs.expiry.is_some() || !knobs.keep.is_empty() {
            return Err(Refusal(
                "--expiry, --supersedes and --keep do not travel to the asking machine; answer without them".into(),
            ));
        }
        // The asking machine runs the same check, but its refusal comes a
        // beat later.
        let mut runner = |cmd: &str, root: &Path| crate::evidence::shell_run(cmd, root, 20);
        crate::evidence::check_ruling_evidence(answer, &[], &req.repo_root, &mut runner)
            .map_err(|error| Refusal(error.message))?;
    }
    let home = req
        .home
        .clone()
        .unwrap_or_else(crate::paths::AgentsHome::from_env);
    match crate::attention_arm::append_relay_row(&home, qid, relay) {
        Ok(true) if chat && merge_grant_subject(question_event).is_some() => Ok(
            "the user's chat answer goes there and closes it within a minute. A chat answer mints no merge grant."
                .into(),
        ),
        Ok(true) if chat => {
            Ok("the user's chat answer goes there and closes it on every machine within a minute.".into())
        }
        Ok(true) if matches!(relay, crate::question_bus::Relay::Withdraw { ruling: Some(_), .. }) => Ok(
            "your ruling goes there. It stays open here until that machine closes it, and it \
             records no decision and grants no merge."
                .into(),
        ),
        Ok(true) => Ok("the withdrawal goes there and closes it with no answer within a minute.".into()),
        Ok(false) => Err(Refusal(
            "an answer or a withdrawal already went to the asking machine, and the first one stands"
                .into(),
        )),
        Err(error) => Err(Refusal(format!("nothing was written ({})", error.0))),
    }
}

/// The one mail a withdrawn question's asker gets.
fn withdrawal_notice(
    qid: &str,
    question_event: &Value,
    withdrawn: &Withdrawal,
) -> Option<Delivery> {
    let field = |key| crate::question_intake::str_field(question_event, key).unwrap_or_default();
    let (asker, session) = (field("asker"), field("session_id"));
    if asker.is_empty() && session.is_empty() {
        return None;
    }
    Some(Delivery {
        qid: qid.to_string(),
        question: question_text(question_event),
        asker: asker.to_string(),
        session_id: (!session.is_empty()).then(|| session.to_string()),
        decision_id: String::new(),
        from_user: false,
        caveat: None,
        body: Some(match withdrawn.duplicate_of.as_deref() {
            _ if withdrawn.ruled => format!(
                "Your question {} was {}. No decision was recorded and it grants no merge.",
                crate::numbers::display(qid),
                withdrawn.reason
            ),
            Some(twin) => format!(
                "Your question {} closed with no answer: {}. {twin} stands for both. If you \
                 wait on the answer, do not go on without it: end your turn with `<watching \
                 reason=\"person\" on=\"{twin}\">`.",
                crate::numbers::display(qid),
                withdrawn.reason,
                twin = crate::numbers::display(twin)
            ),
            None => format!(
                "Your question {} closed with no answer: {}. Ask again if you still need it.",
                crate::numbers::display(qid),
                withdrawn.reason
            ),
        }),
    })
}

/// Close this machine's own question as withdrawn for a lead on another
/// machine. The close carries no answer and no decision row is written.
pub(crate) fn withdraw_for_peer(
    req: &ClearRequest,
    qid: &str,
    question_event: &Value,
    reason: &str,
    duplicate_of: Option<String>,
    ruled: bool,
) -> Result<Option<Delivery>, api::ApiError> {
    let withdrawn = Withdrawal {
        reason: reason.to_string(),
        duplicate_of,
        ruled,
    };
    let (close, line) = close_event(req, qid, None, Some(&withdrawn), None);
    append_close(&req.journal_path, &line, qid).map_err(api::ApiError)?;
    crate::provider_cap::append_questions_row(&req.index_path, &close).map_err(api::ApiError)?;
    Ok(withdrawal_notice(qid, question_event, &withdrawn))
}

/// Whether the closer is the CURRENT holder of the rung's scope and the
/// rung names a predecessor term of that holder. The registry's
/// `predecessor_session_ids` is the recorded succession: a same-name
/// stranger or an unrecorded handover never reads as succession. Returns
/// the provenance the close event stamps.
fn rung_succeeded(
    rung: &Value,
    closed_by: Option<&str>,
    home: Option<&crate::paths::AgentsHome>,
) -> Option<SucceededRung> {
    let rung_holder = rung["holder_session"].as_str()?;
    let scope = rung["scope"].as_str().filter(|s| !s.is_empty())?;
    let closed_by = closed_by.filter(|s| !s.is_empty())?;
    let home = home
        .cloned()
        .unwrap_or_else(crate::paths::AgentsHome::from_env);
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let canon = crate::territory::canonical_scope(scope);
    let holder_row = registry.entries.iter().find(|row| {
        row.role_scope
            .as_deref()
            .is_some_and(|s| crate::territory::canonical_scope(s) == canon)
            && !crate::lead_state::is_terminal(row)
    })?;
    if crate::territory::row_session_id(holder_row) != closed_by {
        return None;
    }
    if !holder_row
        .predecessor_session_ids
        .iter()
        .any(|p| p == rung_holder)
    {
        return None;
    }
    Some(SucceededRung {
        predecessor_name: rung["holder_name"].as_str().unwrap_or("").to_string(),
        predecessor_session: rung_holder.to_string(),
        scope: canon,
    })
}

/// Whether `handle` holds a live team: the team-name store binds by session
/// id (law d-e952ed19), so the holder's canonical handle is what compares.
/// Pure, so tests drive it without a registry.
pub(crate) fn holds_team(teams: &[crate::territory::Team], handle: &str) -> bool {
    teams.iter().any(|team| {
        team.holder_session
            .as_deref()
            .is_some_and(|session| crate::identity::canonical_handle(session) == handle)
    })
}

const LEAD_WITHDRAW_LINE: &str = "A lead whose live team scope holds the question's node withdraws it once the asker is gone, the node is done, a newer ask on the node supersedes it, or a recorded decision answers it, with --answer naming the ruling. It also withdraws one with --duplicate-of <id>, or with --expired --evidence \"<what you checked>\"; neither writes an answer.";

fn default_cap() -> usize {
    crate::question_intake::QUESTION_CAP
}

#[derive(Serialize)]
pub struct ClearAnswer {
    pub exit_code: i32,
    pub lines: Vec<String>,
    pub closed: Vec<ClosedQuestion>,
    pub deliveries: Vec<Delivery>,
}

#[derive(Serialize)]
pub struct ClosedQuestion {
    pub qid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_event: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

#[derive(Serialize)]
pub struct Delivery {
    pub qid: String,
    pub question: String,
    pub asker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub decision_id: String,
    /// The user's own proven answer: not an agent's clear, not a relay.
    pub from_user: bool,
    /// Why this answer does less than one on the board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caveat: Option<Caveat>,
    /// The whole mail, for a close that carries no answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

impl ClearAnswer {
    fn new() -> Self {
        Self {
            exit_code: 0,
            lines: Vec::new(),
            closed: Vec::new(),
            deliveries: Vec::new(),
        }
    }
}

/// The binary transport: request on stdin, answer on stdout. The verdict
/// lives in `exit_code`, so a computed refusal still exits successfully.
pub fn run_question_clear() -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("fno-agent question-clear: could not read stdin");
        return 2;
    }
    let req: ClearRequest = match serde_json::from_str(&input) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("fno-agent question-clear: bad request: {error}");
            return 2;
        }
    };
    let answer = run_clear(&req);
    match serde_json::to_string(&answer) {
        Ok(line) => println!("{line}"),
        Err(error) => {
            eprintln!("fno-agent question-clear: could not serialize answer: {error}");
            return 1;
        }
    }
    0
}

#[allow(clippy::indexing_slicing)]
pub fn run_clear(req: &ClearRequest) -> ClearAnswer {
    let provable = match req.answer {
        Some(_) => provable(req),
        None => Cow::Borrowed(req),
    };
    let req: &ClearRequest = &provable;
    let caller = req
        .caller
        .clone()
        .unwrap_or_else(|| resolve_clear_caller(req));
    let closer = agent_handle(req, &caller);
    let (asked, mut closed_ids) = crate::question_intake::question_rows(&req.index_path);
    let mut answer = ClearAnswer::new();
    let mut newly_closed = 0usize;
    let mut resumed = 0usize;
    let mut already_closed = 0usize;
    let mut unknown = 0usize;
    let mut refused = 0usize;

    for typed in &req.ids {
        let Some(stored) = stored_id(&asked, &closed_ids, typed) else {
            unknown += 1;
            answer.lines.push(format!(
                "outstanding: {}",
                crate::numbers::unresolved(typed)
            ));
            continue;
        };
        let qid = &stored;
        let shown = crate::numbers::display(qid);
        if closed_ids.contains(qid) {
            already_closed += 1;
            answer.lines.push(format!(
                "outstanding: {shown} was already closed; nothing written"
            ));
            continue;
        }
        let Some(question_event) = asked.get(qid) else {
            unknown += 1;
            answer.lines.push(format!(
                "outstanding: {shown} is not a question id this machine knows"
            ));
            continue;
        };
        // The clear door is the user's answer lane: an agent session never
        // answers or withdraws a question asked of the user. The asker
        // always withdraws its own question, whatever why_user says; a
        // teamed asker answers its own ask with the wire value the flag
        // accepts (--authority role). This gate runs before
        // make_decision, so the only agent session that reaches
        // operator_can_grant below is a role on its own ask, whose
        // authority never grants a merge there.
        let asker = question_event
            .get("data")
            .and_then(|data| data.get("asker"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let asker_session = question_event
            .get("data")
            .and_then(|data| data.get("session_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let node = question_event
            .get("data")
            .and_then(|data| data.get("node"))
            .and_then(Value::as_str);
        // A scope lead's moot withdrawal names its ruling in --answer and
        // closes as coordination: no decision row, no answer mail.
        let mut lead_reason: Option<Withdrawal> = None;
        // Who ruled a copy, when the ruling goes to the machine that asked.
        let mut ruled_by: Option<String> = None;
        // The succession provenance when the closer succeeded the rung's
        // original holder; stamped on the close event in every close arm.
        let mut succession: Option<SucceededRung> = None;
        // A board writes its answer row and then its decision under one lock.
        // A replay that read between the two would record the user's own
        // answer as unproven, so it waits for the lock.
        if is_replay(req) {
            let home = req
                .home
                .clone()
                .unwrap_or_else(crate::paths::AgentsHome::from_env);
            if let Err(error) = crate::attention_arm::lock_answers(&home) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: nothing was written for {shown} ({error})"
                ));
                break;
            }
        }
        // The reconciliation lane: a live user-kind decision
        // answering this question turns the close into bookkeeping. An
        // agent may finish it, and a bare close records the answer, not a
        // withdrawal. Coordination rows never count: an agent's own ruling
        // is not the user's. Read once before the gate, so the lane can
        // outrank the rung and the deny classes. Any live decision row
        // (a lead's role ruling included) leaves the board copy a
        // parallel duplicate: the moot-withdraw door reads it below.
        let decided = match live_decision(req, qid) {
            Ok(Some((row, _, _))) => Some(row),
            _ => None,
        };
        let user_answered = decided.clone().filter(|row| {
            matches!(
                row.get("authority_source").and_then(Value::as_str),
                Some("operator" | "chat_attested" | UNPROVEN)
            ) && row
                .get("decision")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
        });
        if let Some(ground) = &req.ground {
            let board = (&asked, &closed_ids);
            match ground_reason(req, &caller, board, qid, ground, closer.as_deref()) {
                Ok(reason) => lead_reason = Some(reason),
                Err(Refusal(why)) => {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} stays open: {why}. Nothing was closed."
                    ));
                    continue;
                }
            }
        }
        if let Some(agent) = closer.as_deref().filter(|_| req.ground.is_none()) {
            let own_ask = is_own_ask(req, &caller, asker, asker_session, closer.as_deref());
            let authority = req
                .provenance
                .get("authority_source")
                .and_then(Value::as_str);
            let quoted = req
                .provenance
                .get("quote")
                .and_then(Value::as_str)
                .is_some_and(|quote| !quote.trim().is_empty());
            // The user's own words passed on, never the agent's ruling.
            let chat_quoted = authority == Some("chat_attested") && quoted;
            // A moot withdrawal outranks the rung: it closes as coordination,
            // never as an answer, so the deny classes do not bar it. The
            // lead's own moot withdrawal keeps priority over the
            // reconciliation lane too.
            let superseded_by = superseding_ask(
                &asked,
                qid,
                crate::question_intake::str_field(question_event, "subject"),
                node,
                crate::question_intake::str_field(question_event, "ts").unwrap_or_default(),
            );
            let bar = (!own_ask && req.answer.is_some()).then(|| {
                lead_withdraw_bar(
                    req,
                    &caller,
                    asker_session,
                    node,
                    superseded_by.is_some() || decided.is_some(),
                )
            });
            let lead_withdraw = matches!(bar, Some(None));
            let barred = bar.flatten().map_or_else(String::new, |why| {
                format!(" It is not withdrawn as moot either: {why}.")
            });
            let user_lane = (user_answered.is_some()
                || req
                    .answer
                    .as_deref()
                    .is_some_and(|text| standing_answer(req, qid).records(text, req.cap)))
                && !lead_withdraw;
            // The rung holder answers the row the ladder placed on it,
            // unless the class is one only the user rules. A successor of
            // the rung's original holder answers too: the current
            // holder of the rung's scope, closing a rung that names a
            // recorded predecessor term.
            let rung = question_event.pointer("/data/rung").unwrap_or(&Value::Null);
            let holds_rung = !lead_withdraw
                && match crate::question_ladder::holder(&question_event["data"]) {
                    Some(holder) if req.closed_by.as_deref() == Some(holder) => true,
                    Some(_) => {
                        succession =
                            rung_succeeded(rung, req.closed_by.as_deref(), req.home.as_ref());
                        succession.is_some()
                    }
                    None => false,
                };
            let denied = denied_class(question_event);
            // A titled lead rules a reversible question inside its scope,
            // the asker's liveness aside. The deny classes stay the user's,
            // and so does a head-pinned approval, which only its asker moots.
            let scope_lead = !own_ask
                && !lead_withdraw
                && req.answer.is_some()
                && authority == Some("role")
                && caller.teamed
                && crate::question_intake::str_field(question_event, "subject")
                    .is_none_or(|subject| crate::question_sweep::head_scoped(subject).is_none())
                && node.is_some_and(|node| scope_holds(req, &caller, node));
            if (holds_rung || scope_lead) && req.answer.is_some() && !user_lane && !chat_quoted {
                if let Some(class) = &denied {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} is class {class}, and the asking project's questions.rules.deny keeps it from agents. Nothing was closed. Climb it: fno inbox outstanding climb {shown} --evidence \"<what you checked>\".{barred} {LEAD_WITHDRAW_LINE}"
                    ));
                    continue;
                }
            }
            let allowed = (if req.answer.is_some() {
                chat_quoted
                    || (own_ask && authority == Some("role") && caller.teamed)
                    || scope_lead
                    || (holds_rung && matches!(authority, Some("role") | Some("agent")))
            } else {
                own_ask
            }) || user_lane;
            // A lead that passes this gate on a copy rules it there.
            // A lead that passes on the user's chat answer rules nothing.
            let ruling_on_copy = allowed
                && matches!(authority, Some("role") | Some("agent"))
                && !user_lane
                && !own_ask
                && (holds_rung || scope_lead)
                && req.answer.is_some()
                && crate::question_bus::peer_origin(question_event).is_some();
            if ruling_on_copy {
                // A rung names who was asked; the role must still be live.
                if !caller.teamed {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} takes a ruling from a live lead, and this \
                         session holds no live role. Nothing was sent."
                    ));
                    continue;
                }
                if crate::question_ladder::needs_user_here(&question_event["data"]) {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} is the user's to rule. Nothing was sent."
                    ));
                    continue;
                }
                let name = rung["holder_name"].as_str().filter(|_| holds_rung);
                ruled_by = Some(name.unwrap_or(agent).to_string());
            }
            if !allowed && lead_withdraw {
                if let Some(ruling) = req.answer.as_deref() {
                    let reason = format!("withdrawn by lead {agent}: {}", cut(ruling, req.cap));
                    lead_reason = Some(Withdrawal::from(reason.as_str()));
                }
            }
            if !allowed && lead_reason.is_none() {
                refused += 1;
                answer.lines.push(if req.answer.is_some() {
                    format!(
                        "outstanding: refused: {shown} asks the user, and this session is agent {agent}. Nothing was closed; the question stays open. {} A teamed asker answers its own question, and a lead whose live scope holds the question's node rules it, with --authority role unless the class is user-only.{barred} {LEAD_WITHDRAW_LINE}",
                        chat_answer_line(qid)
                    )
                } else {
                    let asker_shown = if asker.is_empty() { "the user" } else { asker };
                    format!(
                        "outstanding: refused: {shown} was asked by {asker_shown}, and this session is agent {agent}. Only the asker withdraws a question. Nothing was closed; the user answers it on the question board (fno-agent state path questions). {LEAD_WITHDRAW_LINE}"
                    )
                });
                continue;
            }
        }
        // A copy of a question another machine asked closes only through
        // that machine's door, which records the decision and wakes the
        // asker. The user's answer rides the bus there. That door records
        // under its own daemon's authority, so nothing but the user's answer
        // may travel: an agent's would land there as the user's. The user's
        // lane here is the same trust floor operator_can_grant reads: the
        // no-identity clear caller IS the user's board, and a resolved
        // session handle is an agent.
        // The user's answer given in chat and a withdrawal travel as what
        // they are, never as the user's board answer.
        let mut from_peer = crate::question_bus::peer_origin(question_event).is_some();
        match act_on_copy(
            req,
            &caller,
            qid,
            question_event,
            lead_reason.as_ref(),
            ruled_by.as_deref(),
        ) {
            Some(Ok(CopyAct::Sent(line))) => {
                answer.lines.push(line);
                continue;
            }
            Some(Ok(CopyAct::ClosesHere(line))) => {
                answer.lines.push(line);
                from_peer = false;
            }
            Some(Err(Refusal(why))) => {
                refused += 1;
                answer.lines.push(format!(
                    "outstanding: refused: {shown} stays open: {why}. Nothing was closed."
                ));
                continue;
            }
            None => {}
        }
        if from_peer {
            let host = question_event["data"]["host"]
                .as_str()
                .unwrap_or("another machine");
            let origin_id = question_event["data"]["origin_question_id"]
                .as_str()
                .unwrap_or(qid);
            let authority = req.provenance["authority_source"].as_str();
            let by_user = matches!(authority, None | Some("") | Some("operator"))
                && agent_handle(req, &caller).is_none();
            let Some(text) = req.answer.as_deref().filter(|_| by_user) else {
                refused += 1;
                answer.lines.push(if req.answer.is_some() {
                    format!(
                        "outstanding: refused: {shown} was asked on {host}, and only the user's answer travels there. Nothing was closed; the user answers the copy here, or {} on {host}.",
                        crate::numbers::display(origin_id)
                    )
                } else {
                    format!(
                        "outstanding: refused: {shown} was asked on {host}, and only that machine withdraws it. Nothing was closed; answer the copy here with --answer, or withdraw {} on {host}.",
                        crate::numbers::display(origin_id)
                    )
                });
                continue;
            };
            let recorded = crate::attention_arm::append_answer_row_stamped(
                &req.home
                    .clone()
                    .unwrap_or_else(crate::paths::AgentsHome::from_env),
                qid,
                "terminal",
                &crate::attention_file::FileAnswer::Words(cut(text, req.cap)),
                None,
                "sink",
                "question_clear",
                "terminal",
                None,
                crate::attention_arm::Lane::Proven,
            );
            match recorded {
                Ok((_, false)) => answer.lines.push(format!(
                    "outstanding: {shown} was asked on {host}; the answer goes there and closes it on every machine within a minute."
                )),
                Ok((_, true)) => {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} already has an answer on this machine, and the first answer stands. Nothing changed."
                    ));
                }
                Err(error) => {
                    answer.exit_code = 1;
                    answer
                        .lines
                        .push(format!("outstanding: nothing was written for {shown} ({error})"));
                    break;
                }
            }
            continue;
        }
        if let Some(text) = req.answer.as_deref().filter(|_| lead_reason.is_none()) {
            let text = cut(text, req.cap);
            let current = match live_decision(req, qid) {
                Ok(current) => current,
                Err(error) => {
                    answer.exit_code = 1;
                    answer.lines.push(format!(
                        "outstanding: nothing was written for {shown} (could not read decisions: {error})"
                    ));
                    break;
                }
            };
            let (event, line, decision_id, was_resumed) = match current {
                Some((row, event, line)) if !override_coordination(req, &caller, &row, &text) => {
                    let id = row
                        .get("decision_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    // A grant stores the gate's words and keeps the user's own
                    // beside them, so either one is the same answer.
                    let same = ["/decision", "/rationale"]
                        .iter()
                        .any(|at| row.pointer(at).and_then(Value::as_str) == Some(text.as_str()));
                    if !same {
                        refused += 1;
                        answer.lines.push(format!(
                            "outstanding: {shown} already has decision {id} with a different answer; close it with no --answer, or retract {id} first"
                        ));
                        continue;
                    }
                    (event, line, id, true)
                }
                None if standing_answer(req, qid).bars(&text, req.cap) => {
                    // The first answer stands, so another text writes
                    // nothing. A peer's answer bars its own text too: the
                    // machine that answered owns the ruling, and before the
                    // share delivers it this row is the only record.
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: {shown} already has an answer on this machine, and the first answer stands. Nothing changed."
                    ));
                    continue;
                }
                None if is_replay(req) && crate::numbers::mint::answer_waits(&req.graph, qid) => {
                    refused += 1;
                    answer.lines.push(format!(
                        "outstanding: refused: the answer to {shown} waits for its number. Nothing changed; the next pass closes it."
                    ));
                    continue;
                }
                _ => {
                    let authority = req
                        .provenance
                        .get("authority_source")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !matches!(authority, "operator" | UNPROVEN) {
                        let mut runner =
                            |cmd: &str, root: &Path| crate::evidence::shell_run(cmd, root, 20);
                        if let Err(error) = crate::evidence::check_ruling_evidence(
                            &text,
                            &[],
                            &req.repo_root,
                            &mut runner,
                        ) {
                            refused += 1;
                            answer.lines.push(format!(
                                "outstanding: refused: {}. Nothing was closed; this question stays open.",
                                error.message
                            ));
                            continue;
                        }
                    }
                    let user = Some(authority)
                        .filter(|a| !a.is_empty())
                        .or(Some("operator"));
                    if let Some(refusal) = crate::trust_store::ruling_refusal(user) {
                        refused += 1;
                        answer.lines.push(format!(
                            "outstanding: refused: {refusal}. This question stays open."
                        ));
                        continue;
                    }
                    let event = match make_decision(req, qid, question_event, &text) {
                        Ok(event) => event,
                        Err(error) => {
                            answer.exit_code = 1;
                            answer.lines.push(format!(
                                "outstanding: nothing was written for {shown} ({error})"
                            ));
                            break;
                        }
                    };
                    let id = event["data"]["decision_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let written = if id.is_empty() {
                        let after = queued_retraction(req, question_event, &text);
                        queue_answer(req, event.clone(), after)
                    } else {
                        api::decision_record(&Store::new(&req.graph), event.clone()).map(drop)
                    };
                    if let Err(error) = written {
                        answer.exit_code = 1;
                        answer.lines.push(format!(
                            "outstanding: nothing was written for {shown} (decision record failed: {})",
                            error.0
                        ));
                        break;
                    }
                    if !id.is_empty() {
                        crate::trust_store::record_ruling(&event);
                    }
                    let line = match serde_json::to_string(&event) {
                        Ok(line) => line,
                        Err(error) => {
                            answer.exit_code = 1;
                            answer.lines.push(format!(
                                "outstanding: decision {id} is recorded; its journal mirror failed ({error}); rerun the same clear to finish"
                            ));
                            break;
                        }
                    };
                    (event, line, id, false)
                }
            };
            // A queued answer is mirrored by the drain that numbers it.
            let queued = decision_id.is_empty();
            if !queued {
                if let Err(error) = append_decision_mirror(&req.journal_path, &line, &decision_id) {
                    answer.exit_code = 1;
                    answer.lines.push(format!(
                        "outstanding: decision {decision_id} is recorded; its project journal mirror failed ({error}); rerun the same clear to finish"
                    ));
                    break;
                }
                if let Err(error) = append_decision_mirror(&req.decisions_path, &line, &decision_id)
                {
                    answer.exit_code = 1;
                    answer.lines.push(format!(
                        "outstanding: decision {decision_id} is recorded; its decision index mirror failed ({error}); rerun the same clear to finish"
                    ));
                    break;
                }
            }
            let named = if queued {
                crate::numbers::mint::QUEUED.to_string()
            } else {
                format!("decision {decision_id}")
            };
            let node = question_event
                .get("data")
                .and_then(|data| data.get("node"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let (close, close_line) = close_event(req, qid, Some(&text), None, succession.as_ref());
            if let Err(error) = append_close(&req.journal_path, &close_line, qid) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: {named}: the answer is kept; the close did not land ({error}); rerun the same clear to finish"
                ));
                break;
            }
            if let Err(error) = crate::provider_cap::append_questions_row(&req.index_path, &close) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: {named}: the answer and project close are kept; the index close did not land ({error}); rerun the same clear to finish"
                ));
                break;
            }
            let label = if was_resumed { "resumed" } else { "recorded" };
            answer.lines.push(if queued {
                format!("outstanding: closed {shown} ({named})")
            } else {
                format!("outstanding: closed {shown} ({named} {label})")
            });
            let from_user = event.pointer("/data").is_some_and(is_from_user);
            let caveat = event.pointer("/data").and_then(Caveat::of);
            if let Some(caveat) = caveat {
                answer
                    .lines
                    .push(format!("outstanding: {shown}: {}", caveat.note()));
            }
            // The page closes in this step. The arm's later beat finds it
            // already answered; a lost beat no longer leaves it open.
            let vault = crate::paths::canonical_repo_root(&req.repo_root)
                .unwrap_or_else(|| req.repo_root.clone());
            let by = req
                .provenance
                .get("decided_by")
                .and_then(Value::as_str)
                .unwrap_or("terminal");
            if let Err(error) = crate::attention_arm::close_open_page(
                &crate::escalation::questions_dir(&vault),
                qid,
                &text,
                by,
            ) {
                answer.lines.push(format!(
                    "outstanding: the question page for {} stays open ({error}); the board closes it on its next beat",
                    crate::numbers::display(qid)
                ));
            }
            // A replay finishes what a proven board answer started.
            let by_user = operator_can_grant(req)
                || event
                    .pointer("/data")
                    .is_some_and(|row| is_from_user(row) && !from_device(row));
            if let Some(subject) = merge_grant_subject(question_event) {
                if !by_user
                    && req
                        .provenance
                        .get("authority_source")
                        .and_then(Value::as_str)
                        == Some("chat_attested")
                {
                    answer.lines.push(format!(
                        "outstanding: chat answers do not mint a merge grant; the user answers {subject} on the board"
                    ));
                }
                if by_user {
                    answer.lines.push(if queued {
                        format!(
                            "outstanding: the answer at {subject} binds nothing until the primary numbers it"
                        )
                    } else if merge_answer_grants(question_event, &text) {
                        format!(
                            "outstanding: operator merge grant recorded at {subject} (binds this head only)"
                        )
                    } else {
                        format!(
                            "outstanding: decision recorded at {subject} grants nothing; the gate grants only \"{}\"",
                            crate::merge_grant::MERGE_GRANT_DECISION
                        )
                    });
                }
            }
            let stamped = retraction_subject(question_event).is_some();
            if let Some((subject, target_id)) = retraction_subject(question_event)
                .or_else(|| retraction_fallback(question_event))
                .filter(|_| by_user)
            {
                if queued {
                    answer.lines.push(format!(
                        "outstanding: the answer at {subject} retracts nothing until the primary numbers it"
                    ));
                } else if retraction_answer_grants(question_event, &text, stamped) {
                    // The validate gate decides, first pass or resumed
                    // repair alike: a live target writes now, an already
                    // retired target receipts its refusal, and a partial
                    // clear's rerun performs the retraction it once
                    // promised.
                    match validate_live_law_target(&target_id) {
                        Err(reason) => answer.lines.push(format!("outstanding: {reason}")),
                        Ok(()) => {
                            perform_retraction(&mut answer, &qid, &subject, &target_id, &text)
                        }
                    }
                } else {
                    answer.lines.push(format!(
                        "outstanding: decision recorded at {subject} retracts nothing; the board retracts only on an affirmative retraction answer"
                    ));
                }
            }
            answer.closed.push(ClosedQuestion {
                qid: qid.clone(),
                decision_id: (!queued).then(|| decision_id.clone()),
                decision_event: (!queued).then_some(event),
                node,
            });
            if was_resumed {
                resumed += 1;
            }
            newly_closed += 1;
            closed_ids.insert(qid.clone());
            let asker = question_event
                .get("data")
                .and_then(|data| data.get("asker"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            // A self-answer (the closer is the asker) mails nobody: the
            // deliver door transports whatever deliveries names, so push a
            // receipt line instead and Python has nothing to send. The
            // gate's one matcher decides here too, so the gate that let the
            // close through and the receipt that skips the mail can never
            // disagree.
            let self_answer = is_own_ask(req, &caller, asker, asker_session, closer.as_deref());
            if !asker.is_empty() && self_answer {
                answer.lines.push(format!(
                    "outstanding: {shown} answered by its own asker {asker}; no answer mail sent"
                ));
            } else {
                answer.deliveries.push(Delivery {
                    qid: qid.clone(),
                    question: question_text(question_event),
                    asker: asker.to_string(),
                    session_id: question_event
                        .get("data")
                        .and_then(|data| data.get("session_id"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    decision_id,
                    from_user,
                    caveat,
                    body: None,
                });
            }
        } else if let Some(row) = user_answered.filter(|_| lead_reason.is_none()) {
            // The reconciliation close: the recorded user answer IS
            // the answer. The close carries it; the receipt names the
            // decision. No new decision row, no retraction or grant lanes,
            // no delivery: the CLI holds no answer text to mail, and the
            // board reads the close.
            let answer_text = row
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let decision_id = row
                .get("decision_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (close, close_line) =
                close_event(req, qid, Some(answer_text), None, succession.as_ref());
            if let Err(error) = append_close(&req.journal_path, &close_line, qid) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: nothing was written for {shown} (close failed: {error})"
                ));
                break;
            }
            if let Err(error) = crate::provider_cap::append_questions_row(&req.index_path, &close) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: the project close for {shown} is recorded; the index close did not land ({error}); rerun the same clear to finish"
                ));
                break;
            }
            answer.lines.push(format!(
                "outstanding: closed {shown} (answered by recorded decision {})",
                crate::numbers::display(&decision_id)
            ));
            answer.closed.push(ClosedQuestion {
                qid: qid.clone(),
                decision_id: Some(decision_id),
                decision_event: None,
                node: question_event
                    .get("data")
                    .and_then(|data| data.get("node"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
            newly_closed += 1;
            closed_ids.insert(qid.clone());
        } else {
            // The reason names who retired it: the asker's own withdrawal
            // is moot; the user's reads plainly "withdrawn".
            let withdrawn = if let Some(reason) = lead_reason.clone() {
                reason
            } else if is_own_ask(req, &caller, asker, asker_session, closer.as_deref()) {
                Withdrawal::from("withdrawn by asker: moot")
            } else {
                Withdrawal::from("withdrawn")
            };
            let (close, close_line) =
                close_event(req, qid, None, Some(&withdrawn), succession.as_ref());
            if let Err(error) = append_close(&req.journal_path, &close_line, qid) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: nothing was written for {shown} (close failed: {error})"
                ));
                break;
            }
            if let Err(error) = crate::provider_cap::append_questions_row(&req.index_path, &close) {
                answer.exit_code = 1;
                answer.lines.push(format!(
                    "outstanding: the project close for {shown} is recorded; the index close did not land ({error}); rerun the same clear to finish"
                ));
                break;
            }
            answer.lines.push(format!(
                "outstanding: closed {shown} ({})",
                withdrawn.reason
            ));
            if req.ground.is_some()
                && !is_own_ask(req, &caller, asker, asker_session, closer.as_deref())
            {
                answer
                    .deliveries
                    .extend(withdrawal_notice(qid, question_event, &withdrawn));
            }
            answer.closed.push(ClosedQuestion {
                qid: qid.clone(),
                decision_id: None,
                decision_event: None,
                node: question_event
                    .get("data")
                    .and_then(|data| data.get("node"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
            newly_closed += 1;
            closed_ids.insert(qid.clone());
        }
    }

    answer.lines.push(format!(
        "outstanding: closed {newly_closed} (resumed {resumed}), already closed {already_closed}, unknown {unknown}, refused {refused}"
    ));
    if answer.exit_code == 0 {
        answer.exit_code = if refused > 0 {
            3
        } else if unknown > 0 {
            4
        } else {
            0
        };
    }
    answer
}

/// The first answer recorded for a question on this machine.
enum Standing {
    None,
    /// A local lane read it; its decision may still be missing.
    Here(String),
    /// Another machine took it and records the decision.
    Peer,
}

impl Standing {
    /// The caller finishes this same answer.
    fn records(&self, text: &str, cap: usize) -> bool {
        matches!(self, Self::Here(stands) if cut(stands, cap) == cut(text, cap))
    }

    fn bars(&self, text: &str, cap: usize) -> bool {
        !matches!(self, Self::None) && !self.records(text, cap)
    }
}

fn standing_answer(req: &ClearRequest, qid: &str) -> Standing {
    match applied_answer(req, qid) {
        None => Standing::None,
        Some((sink, _)) if sink.starts_with("peer:") => Standing::Peer,
        Some((_, text)) => Standing::Here(text),
    }
}

fn applied_answer(req: &ClearRequest, qid: &str) -> Option<(String, String)> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        data: Answer,
    }
    #[derive(serde::Deserialize)]
    struct Answer {
        item_id: String,
        #[serde(default)]
        sink: String,
        superseded: Option<bool>,
        option: Option<u64>,
        words: Option<String>,
        done: Option<bool>,
    }
    let raw = crate::event_store::journal_text(&req.index_path, &["attention_answer"]);
    let answer = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Envelope>(line).ok())
        .find(|row| row.data.item_id == qid && row.data.superseded != Some(true))?
        .data;
    let (asked, _) = crate::question_intake::question_rows(&req.index_path);
    let item = asked
        .get(qid)
        .and_then(|row| crate::attention::question_item(row.pointer("/data")?, ""));
    let text = crate::attention_reply::render_answer_text(
        item.as_ref(),
        answer.option,
        answer.words.as_deref().unwrap_or_default(),
        answer.done == Some(true),
    );
    (!text.is_empty()).then_some((answer.sink, text))
}

fn live_decision(req: &ClearRequest, qid: &str) -> Result<Option<(Value, Value, String)>, String> {
    let connection = crate::backlog::open(&req.graph)?;
    let Some((ts, source, data)) = crate::backlog::decisions::live_answer(&connection, qid)? else {
        return Ok(None);
    };
    let data: Value = serde_json::from_str(&data).map_err(|error| error.to_string())?;
    let row = data.clone();
    let id = row
        .get("decision_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some((event, line)) =
        find_decision(&req.journal_path, id).or_else(|| find_decision(&req.decisions_path, id))
    {
        return Ok(Some((row, event, line)));
    }
    let event = json!({
        "ts": ts,
        "type": "operator_decision",
        "source": source.unwrap_or_else(|| "target".to_string()),
        "data": data,
    });
    let line = serde_json::to_string(&event).map_err(|error| error.to_string())?;
    Ok(Some((row, event, line)))
}

fn find_decision(path: &Path, decision_id: &str) -> Option<(Value, String)> {
    crate::event_store::journal_text(path, &["operator_decision"])
        .lines()
        .find_map(|line| {
            let event: Value = serde_json::from_str(line).ok()?;
            (event.get("data")?.get("decision_id")?.as_str()? == decision_id)
                .then(|| (event, line.to_string()))
        })
}

pub(crate) fn append_decision_mirror(
    path: &Path,
    line: &str,
    decision_id: &str,
) -> Result<(), String> {
    // A recovery-annotated read re-mirrors only its raw stored envelope: the
    // mirror row must stay byte-identical to the first append, so identity
    // hashes the stored bytes, never the annotated render.
    let line = crate::event_store::raw_stored_line(path, line)?;
    let event_id = stored_event_id(path, &line)?.unwrap_or_else(|| decision_id.to_string());
    crate::event_store::append_envelope(path, &line, Some(&event_id))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Hold an answer the primary could not number. The question still closes
/// now; the drain writes the decision.
fn queue_answer(
    req: &ClearRequest,
    event: Value,
    after: crate::numbers::mint::After,
) -> Result<(), api::ApiError> {
    let queued = crate::numbers::mint::Queued::Decision {
        event,
        journal: req.journal_path.clone(),
        index: req.decisions_path.clone(),
        graph: req.graph.clone(),
        sign: false,
        after,
    };
    crate::numbers::mint::queue(&queued).map_err(|e| api::ApiError(e.to_string()))
}

/// Record one built decision event everywhere the door writes it: the graph
/// store, the trust store for a proven answer, the project journal, and the
/// decisions index. The caller owns the error text. Returns the decision id,
/// empty when the answer queued.
pub(crate) fn record_decision_row(req: &ClearRequest, event: Value) -> Result<String, String> {
    let line = serde_json::to_string(&event).map_err(|e| e.to_string())?;
    let id = event["data"]["decision_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if id.is_empty() {
        let after = crate::numbers::mint::After::Nothing;
        return queue_answer(req, event, after)
            .map(|()| id)
            .map_err(|e| e.0);
    }
    api::decision_record(&Store::new(&req.graph), event.clone()).map_err(|e| e.0)?;
    crate::trust_store::record_ruling(&event);
    append_decision_mirror(&req.journal_path, &line, &id)?;
    append_decision_mirror(&req.decisions_path, &line, &id)?;
    Ok(id)
}

fn stored_event_id(path: &Path, line: &str) -> Result<Option<String>, String> {
    let store = crate::event_store::store_path(path);
    if !store.exists() {
        return Ok(None);
    }
    let mut connection = crate::store_conn::open_write(&store)?;
    crate::event_store::ensure_schema(&mut connection, &store)?;
    let hash = Sha256::digest(line.trim().as_bytes()).to_vec();
    let stored: Option<(String, String)> = connection
        .query_row(
            "SELECT event_id, line FROM events WHERE row_hash = ?1",
            params![hash],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| format!("{}: {error}", store.display()))?;
    match stored {
        Some((event_id, existing)) if existing == line.trim() => Ok(Some(event_id)),
        Some(_) => Err(format!(
            "{}: row hash matched a different decision envelope",
            store.display()
        )),
        None => Ok(None),
    }
}

/// The decision settings a clear carries in its provenance, read once.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct ClearKnobs {
    supersedes: Option<String>,
    keep: Vec<String>,
    expiry: Option<String>,
}

impl ClearKnobs {
    fn of(provenance: &Value) -> Self {
        serde::Deserialize::deserialize(provenance).unwrap_or_default()
    }
}

/// An agent answer near a live ruling names it first, the way every write
/// door does. The user's own board answer is the ruling: it never refuses,
/// it warns and supersedes the near ruling on its own subject instead. An
/// unproven or a device answer does neither: its question must close, and it
/// may retire no ruling.
/// Returns the refusal.
fn name_near_ruling(
    req: &ClearRequest,
    knobs: &ClearKnobs,
    subject: &str,
    answer: &str,
    decision: &mut Map<String, Value>,
) -> Option<String> {
    if is_replay(req) || from_device(&req.provenance) {
        return None;
    }
    let named = if operator_can_grant(req) {
        knobs.supersedes.clone().or_else(|| {
            let (id, warning) =
                crate::law_reach::door_user_supersede(subject, answer, "global", &knobs.keep);
            if let Some(warning) = warning {
                eprintln!("{warning}");
            }
            id
        })
    } else {
        let supersedes = knobs.supersedes.as_deref();
        if let Some(message) =
            crate::law_reach::door_near_refusal(subject, answer, "global", supersedes, &knobs.keep)
        {
            return Some(message);
        }
        knobs.supersedes.clone()
    };
    if let Some(target) = named {
        decision.insert("supersedes".into(), json!(target));
    }
    None
}

pub(crate) fn make_decision(
    req: &ClearRequest,
    qid: &str,
    question_event: &Value,
    answer: &str,
) -> Result<Value, String> {
    let provable = provable(req);
    let req: &ClearRequest = &provable;
    let data = question_event.get("data").unwrap_or(question_event);
    let node = data
        .get("node")
        .and_then(Value::as_str)
        .filter(|node| !node.trim().is_empty());
    // A merge-grant question's answer IS the operator's ruling on that exact
    // head, so the row lands at the head-scoped subject the merge gate reads
    // (`merge-grant:<repo>#<pr>@<sha>`), never at the node: a row at the node
    // subject is invisible to `head_grant_status`, so a board-approved head
    // used to read absent at the gate. Operator law only: a session that
    // resolves an agent authority can no more mint the grant through the
    // clear door than through decide.
    let grant_subject = merge_grant_subject(question_event).filter(|_| operator_can_grant(req));
    let retraction = retraction_subject(question_event)
        .or_else(|| retraction_fallback(question_event))
        .filter(|_| operator_can_grant(req));
    let affirmative = grant_subject.is_some() && merge_answer_grants(question_event, answer);
    let decision_text = if affirmative {
        crate::merge_grant::MERGE_GRANT_DECISION.to_string()
    } else {
        answer.to_string()
    };
    let refusal_subject = review_refusal_subject(question_event).filter(|_| {
        operator_can_grant(req)
            || crate::decision_index::authority_of(&req.provenance) == "chat_attested"
    });
    let subject = match (
        grant_subject.as_ref().or(refusal_subject.as_ref()),
        &retraction,
    ) {
        (Some(subject), _) => subject.clone(),
        (None, Some((subject, _))) => subject.clone(),
        // The asker typed the node and a gate reads its rulings by subject,
        // so a lane that may not grant lands only at a real node id.
        (None, None) => node
            .filter(|node| operator_can_grant(req) || crate::backlog::node_ref::names_a_node(node))
            .map(str::to_string)
            .unwrap_or_else(|| format!("question:{qid}")),
    };
    let mut decision = Map::new();
    // The answer takes its question's number. With the primary away it has
    // no id, and the caller queues it.
    let did = crate::numbers::mint::answer_key(&req.graph, qid).map_err(|e| e.to_string())?;
    if let Some(id) = &did {
        decision.insert("decision_id".into(), json!(id));
    }
    // The answer span: the decision row IS the span, span_id = decision_id,
    // parented at the question it answers, traced to the question's node.
    let actor_kind = actor_kind_from_authority(
        req.provenance
            .get("authority_source")
            .and_then(Value::as_str),
    );
    decision.insert(
        "trace".into(),
        serde_json::to_value(&Trace {
            trace_id: node.unwrap_or("none").to_string(),
            span_id: did.unwrap_or_default(),
            parent_span_id: Some(qid.to_string()),
            // actor_session carries a canonical harness session only: a
            // user-kind decision's decided_by is an attested human name, not
            // a session, so the trace keeps it absent for the attended
            // terminal (decision-record.md, "Which field a reader can
            // trust").
            actor_session: if matches!(actor_kind, "user" | "sweep") {
                None
            } else {
                req.provenance
                    .get("decided_by")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            },
            actor_kind,
            comms: "question",
            recipient_session: None,
            recipient_kind: Some("user"),
        })
        .unwrap_or_default(),
    );
    decision.insert("decision".into(), json!(decision_text));
    decision.insert("subject".into(), json!(subject));
    decision.insert("question_id".into(), json!(qid));
    decision.insert(
        "question".into(),
        json!(cut(&question_text(question_event), req.cap)),
    );
    if let Some(asked_by) = data
        .get("asker")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| data.get("session_id").and_then(Value::as_str))
        .filter(|value| !value.is_empty())
    {
        decision.insert("asked_by".into(), json!(asked_by));
    }
    if let Some(asked_at) = question_event
        .get("ts")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        decision.insert("asked_at".into(), json!(asked_at));
    }
    for key in [
        "decided_by",
        "attested_by",
        "relayed_by",
        "origin",
        "authority_source",
        "quote",
    ] {
        if let Some(value) = req.provenance.get(key).filter(|value| !value.is_null()) {
            decision.insert(key.into(), value.clone());
        }
    }
    let authority = req
        .provenance
        .get("authority_source")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !authority.is_empty()
        && authority != UNPROVEN
        && !crate::decision_index::AUTHORITY_SOURCES.contains(&authority)
    {
        return Err(format!(
            "authority {authority:?} is not one of {}",
            crate::decision_index::AUTHORITY_SOURCES.join(", ")
        ));
    }
    // The board answer carries the operator's authority onto the row: the
    // gate honors only `operator` rows, and the answer came from the
    // operator's own surface. Every user-lane answer stamps operator, not
    // just grants and retractions: a plain scope answer used to keep the
    // unattributed row, and hold-release refuses anything but a
    // superuser-lane ruling. `decided_by` is corrected only where the
    // no-identity path resolved "unattributed-caller", which must not sit
    // on an operator law row; an attended path already resolves "operator",
    // and an explicit decider stays.
    if operator_can_grant(req) {
        decision
            .entry("authority_source")
            .or_insert(json!("operator"));
        if decision.get("decided_by").and_then(Value::as_str)
            == Some(crate::law_match::UNATTRIBUTED_CALLER)
        {
            decision.insert("decided_by".into(), json!("operator"));
        }
        decision
            .entry("attested_by")
            .or_insert(json!("question-board"));
        if affirmative {
            // The row carries the canonical decision the gate reads; the
            // user's exact words stay on it as rationale.
            decision.insert("rationale".into(), json!(answer));
        }
    }
    crate::decision_index::stamp_proof(&mut decision);
    if from_device(&req.provenance)
        && (merge_grant_subject(question_event).is_some()
            || retraction_subject(question_event).is_some()
            || retraction_fallback(question_event).is_some())
    {
        decision.insert("needs_board".into(), json!(true));
    }
    let knobs = ClearKnobs::of(&req.provenance);
    let subject_now = decision
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(refusal) = name_near_ruling(req, &knobs, &subject_now, answer, &mut decision) {
        return Err(refusal);
    }
    // An answer ends with its subject by default, whoever gave it: the node
    // when one exists, else the PR a door subject names. `--expiry` states
    // another end, and `never` keeps the answer as a standing decision.
    if let Some(spec) = knobs.expiry.as_deref() {
        let base = match node {
            Some(node) if !spec.starts_with("pr") => node,
            _ => subject_now.as_str(),
        };
        let stated = crate::decision_index::parse_expiry(spec, base)?;
        decision.insert("expiry_ref".into(), stated);
    } else if let Some(pr) = crate::decision_index::pr_expiry_ref(Some(&subject_now)) {
        decision.insert("expiry_ref".into(), pr);
    } else {
        if let Some(node) = node {
            let connection = crate::backlog::open(&req.graph)?;
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM nodes WHERE id = ?1)",
                    [node],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if exists {
                decision.insert(
                    "expiry_ref".into(),
                    json!({"kind": "node", "node_id": node}),
                );
            }
        }
    }
    crate::identity::stamp_person(&mut decision);
    Ok(json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "operator_decision",
        "source": "target",
        "data": decision,
    }))
}

/// Operator law only. States 2/3 of the provenance resolver (no harness
/// identity: the question board, the attention arm, an operator terminal)
/// and an explicit `--authority operator` are the two shapes allowed to mint
/// the grant row; a resolved agent authority never is, and neither is a
/// paired device.
fn operator_can_grant(req: &ClearRequest) -> bool {
    !from_device(&req.provenance)
        && matches!(
            req.provenance
                .get("authority_source")
                .and_then(Value::as_str),
            None | Some("") | Some("operator")
        )
}

/// The closed set of board answers that read as the affirmative grant.
/// Exact-match polarity like the gate's own constant check: free prose never
/// parses, so an answer outside the set still records law at the subject
/// (the gate reads it as a conflict and refuses) but grants nothing.
fn is_affirmative_merge_answer(answer: &str) -> bool {
    let normalized = answer
        .trim()
        .trim_end_matches(['.', '!', '?', ';', ',', ':'])
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "merge it now"
            | "merge now"
            | "merge it"
            | "merge"
            | "merge authorized for this head"
            | "yes"
            | "y"
            | "approve"
            | "approved"
            | "lgtm"
            | "ship it"
            | "go ahead"
            | "do it"
    )
}

/// The question's merge-grant subject, when it is one.
fn merge_grant_subject(question_event: &Value) -> Option<String> {
    let subject = question_event
        .get("data")
        .and_then(|data| data.get("subject"))
        .and_then(Value::as_str)?;
    crate::merge_grant::parse_head_grant_subject(subject).map(|_| subject.to_string())
}

/// The branch whose refused review record this question asks about. The merge
/// door reads the user's answer there, from the board or from chat.
fn review_refusal_subject(question_event: &Value) -> Option<String> {
    crate::question_intake::str_field(question_event, "subject")
        .filter(|subject| crate::review_refusal::is_subject(subject))
        .map(str::to_string)
}

/// The subject prefix a retraction question carries:
/// `law-retract:<decision-id>`. One namespace beside `merge-grant:`, so the
/// board answer door can name the operator action its answer performs.
const LAW_RETRACT_SUBJECT: &str = "law-retract";

/// The retraction target a question subject names, when it is one:
/// `(subject, target_decision_id)`. One parser for the format, mirroring
/// `parse_head_grant_subject`; the id casefolds, the way every decision-id
/// read compares.
fn retraction_subject(question_event: &Value) -> Option<(String, String)> {
    let subject = question_event
        .get("data")
        .and_then(|data| data.get("subject"))
        .and_then(Value::as_str)?;
    let id = subject
        .strip_prefix(LAW_RETRACT_SUBJECT)?
        .strip_prefix(':')?
        .trim();
    // The stamped subject is lowercased; a number key is uppercase.
    let number = id.to_ascii_uppercase();
    if crate::numbers::is_label_key(&number) {
        return Some((subject.to_string(), number));
    }
    let hex = id.strip_prefix("d-")?;
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((subject.to_string(), id.to_lowercase()))
}

/// The text fallback for questions asked before the retraction subject
/// existed: the same detector the ask gate routes on (`cites_retraction`'s
/// intent word) plus exactly one cited live law id in the question text.
/// Reads the decision store only after the cheap intent check fires, and
/// the minted subject is the shape a stamped ask lands at.
fn retraction_fallback(question_event: &Value) -> Option<(String, String)> {
    let lower = question_text(question_event).to_lowercase();
    if !["retract", "repeal", "rescind", "revoke", "overturn"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return None;
    }
    let (rows, _) = crate::law_match::all_decision_rows().ok()?;
    let retired = crate::decision_index::retirement_map(&rows);
    let is_live = |id: &str| {
        rows.iter()
            .filter(|r| !crate::law_match::is_retraction_row(r))
            .find(|r| crate::law_match::row_id(r).eq_ignore_ascii_case(id))
            .is_some_and(|row| {
                crate::decision_index::is_law(row) && !retired.contains_key(&id.to_lowercase())
            })
    };
    let mut cited: Vec<String> = Vec::new();
    for word in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        let id = word.to_ascii_uppercase();
        if crate::numbers::is_label_key(&id) && !cited.contains(&id) && is_live(&id) {
            cited.push(id);
        }
    }
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find("d-") {
        let abs = from + pos + 2;
        let end = lower[abs..]
            .find(|c: char| !c.is_ascii_hexdigit())
            .map(|p| abs + p)
            .unwrap_or(lower.len());
        let hex = &lower[abs..end];
        // The id shape every minter produces: `d-` plus 4 to 8 hex (the
        // spawn-name scan's bound, which keeps "d-" inside a longer hex run
        // from reading as a decision).
        if (4..=8).contains(&hex.len()) {
            let id = format!("d-{hex}");
            if !cited.contains(&id) && is_live(&id) {
                cited.push(id);
            }
        }
        from = abs;
    }
    // One cited live law is the fallback's whole contract: an ambiguous
    // question names no single target and retracts nothing.
    if cited.len() != 1 {
        return None;
    }
    let id = cited.into_iter().next()?;
    Some((format!("{LAW_RETRACT_SUBJECT}:{id}"), id))
}

/// Does this answer on a merge-grant question record the grant? Two shapes:
/// the closed terminal set above, or picking the question's recommended
/// option when that option reads affirmative.
fn merge_answer_grants(question_event: &Value, answer: &str) -> bool {
    is_affirmative_merge_answer(answer)
        || picks_recommended_option(question_event, answer, MERGE_OPTION_LEADS)
}

/// True when an answer on a retraction question reads as the affirmative
/// retraction. `stamped` distinguishes the machine subject from the text
/// fallback: the subject names the action, free text must.
fn retraction_answer_grants(question_event: &Value, answer: &str, stamped: bool) -> bool {
    if stamped {
        return is_affirmative_retraction_answer(answer)
            || picks_recommended_option(question_event, answer, RETRACT_OPTION_LEADS);
    }
    // The fallback asks the free text to name the action: a bare yes on a
    // status-phrased question ("was d-X retracted?") answers the question
    // and retracts nothing. The action word is the intent.
    retraction_intent_lead(answer)
        || picks_recommended_option(question_event, answer, RETRACT_OPTION_LEADS)
}

/// The intent-lead rule: an affirmative reads only when the answer opens
/// with a retraction action word and no negation follows it. Shared by both
/// polarity paths; the generic tail below is the stamped path's extra.
fn retraction_intent_lead(answer: &str) -> bool {
    let normalized = answer
        .trim()
        .trim_end_matches(['.', '!', '?', ';', ',', ':'])
        .to_lowercase();
    const NEGATIONS: [&str; 8] = [
        "no", "not", "never", "don't", "dont", "nothing", "none", "neither",
    ];
    const INTENT: [&str; 5] = ["retract", "repeal", "rescind", "revoke", "overturn"];
    for lead in INTENT {
        if let Some(rest) = normalized.strip_prefix(lead) {
            let rest = rest
                .trim_start()
                .trim_start_matches(['?', '!', '.', ',', ';', ':'])
                .trim_start();
            let negated = rest.starts_with("n't")
                || NEGATIONS
                    .iter()
                    .any(|n| rest == *n || rest.starts_with(&format!("{n} ")));
            if !negated {
                return true;
            }
        }
    }
    false
}

/// The closed retraction vocabulary. The intent words lead the way the ask
/// gate's `cites_retraction` words the action; a negation right after the
/// lead word ("retract nothing", "retract? no") never reads affirmative, and the
/// generic tail is the merge set minus the merge-only words.
fn is_affirmative_retraction_answer(answer: &str) -> bool {
    let normalized = answer
        .trim()
        .trim_end_matches(['.', '!', '?', ';', ',', ':'])
        .to_lowercase();
    retraction_intent_lead(answer)
        || matches!(
            normalized.as_str(),
            "yes" | "y" | "approve" | "approved" | "go ahead" | "do it"
        )
}

/// The subject path validates its target the way the retract door does: a
/// live law row must exist for the id, or the answer records law at the
/// subject and retracts nothing. A subject can name anything; the store
/// decides what the retraction may land on.
fn validate_live_law_target(target_id: &str) -> Result<(), String> {
    let (rows, _) = crate::law_match::all_decision_rows().map_err(|e| {
        format!("{target_id} names no verifiable target (the decision store is unreadable: {e}); nothing retracted")
    })?;
    let row = rows
        .iter()
        .filter(|r| !crate::law_match::is_retraction_row(r))
        .find(|r| {
            r.get("decision_id")
                .and_then(Value::as_str)
                .map(|v| v.eq_ignore_ascii_case(target_id))
                == Some(true)
        })
        .ok_or_else(|| format!("{target_id} names no live decision; nothing retracted"))?;
    if !crate::decision_index::is_law(row) {
        return Err(format!(
            "{target_id} is not a standing decision; nothing retracted"
        ));
    }
    if crate::decision_index::retirement_map(&rows).contains_key(target_id) {
        return Err(format!(
            "{target_id} is already retired; nothing to retract"
        ));
    }
    Ok(())
}

/// The retraction a queued answer owes once it has its number.
fn queued_retraction(
    req: &ClearRequest,
    question_event: &Value,
    text: &str,
) -> crate::numbers::mint::After {
    let stamped = retraction_subject(question_event).is_some();
    retraction_subject(question_event)
        .or_else(|| retraction_fallback(question_event))
        .filter(|_| operator_can_grant(req))
        .filter(|_| retraction_answer_grants(question_event, text, stamped))
        .map_or(crate::numbers::mint::After::Nothing, |(subject, target)| {
            crate::numbers::mint::After::Retract { subject, target }
        })
}

/// The drain's half of [`queued_retraction`]: the same gate and write, now
/// that the answer is recorded. The migration can have renamed the target.
pub(crate) fn after_retraction(qid: &str, subject: &str, target: &str, reason: &str) {
    let target = crate::numbers::resolve('d', target).unwrap_or_else(|| target.to_string());
    let mut answer = ClearAnswer::new();
    match validate_live_law_target(&target) {
        Err(error) => answer.lines.push(format!("outstanding: {error}")),
        Ok(()) => perform_retraction(&mut answer, qid, subject, &target, reason),
    }
    for line in &answer.lines {
        eprintln!("{line}");
    }
}

/// The board answer's retraction: write through the shared writer, receipt
/// the outcome. Each partial stage names its own remedy, matching the
/// retract door's contract: the journal is the durable floor, the index
/// failure names `fno backlog decide-reindex`, the graph refusal says the
/// retraction is durable in the journal and the index.
fn perform_retraction(
    answer: &mut ClearAnswer,
    qid: &str,
    subject: &str,
    target_id: &str,
    reason: &str,
) {
    let outcome = crate::law_match::write_retraction_event(&crate::law_match::RetractWrite {
        target_decision_id: target_id.to_string(),
        subject: subject.to_string(),
        reason: reason.to_string(),
        retracted_by: "operator".to_string(),
        authority_source: "operator".to_string(),
        attested_by: Some("question-board".to_string()),
        relayed_by: None,
        quote: None,
    });
    // The receipt names both ids by their sequential numbers; the hashes
    // stay input forms.
    let shown_q = crate::numbers::display(qid);
    let shown_target = crate::numbers::display(target_id);
    match outcome {
        crate::law_match::RetractOutcome::Done => answer.lines.push(format!(
            "outstanding: operator retraction recorded for {shown_target} (the decision reads RETRACTED)"
        )),
        crate::law_match::RetractOutcome::JournalFailed(e) => {
            answer.exit_code = 1;
            answer.lines.push(format!(
                "outstanding: the decision for {shown_q} is recorded, but the retraction of {shown_target} did not land (journal write failed: {e}); the question closed, do not re-answer"
            ));
        }
        crate::law_match::RetractOutcome::IndexFailed(e) => {
            answer.exit_code = 1;
            answer.lines.push(format!(
                "outstanding: {shown_target} is retracted to the machine journal, but the recall index write failed ({e}); run `fno backlog decide-reindex`, do not re-answer"
            ));
        }
        crate::law_match::RetractOutcome::GraphRefused(e) => answer.lines.push(format!(
            "outstanding: {shown_target} is retracted, but the graph store refused ({e}); the retraction is durable in the journal and the index. {}",
            crate::decide_door::GRAPH_RETRY
        )),
    }
}

/// The affirmative LEADS a board option's text may open with. Exact match is
/// unavailable here (the option text is its own sentence), so the lead set is
/// closed and conservative: an option that opens any other way never reads as
/// the grant, whatever the recommendation says. Per-action: the merge leads
/// speak the merge vocabulary, the retraction leads the retraction one.
const MERGE_OPTION_LEADS: &[&str] = &[
    "yes", "y", "merge", "grant", "approve", "approved", "lgtm", "ship it", "go ahead", "do it",
];
const RETRACT_OPTION_LEADS: &[&str] = &[
    "yes", "y", "retract", "repeal", "rescind", "revoke", "overturn", "approve", "go ahead",
    "do it",
];

/// Whether a board option's text opens with one of the action's affirmative
/// leads. Per-action lead sets: see `MERGE_OPTION_LEADS` / `RETRACT_OPTION_LEADS`.
fn is_affirmative_option_text(text: &str, leads: &[&str]) -> bool {
    let normalized = text.trim().to_lowercase();
    leads.iter().any(|lead| {
        normalized == *lead
            || normalized.starts_with(&format!("{lead} "))
            || normalized.starts_with(&format!("{lead},"))
    })
}

/// True when the answer picks the question's recommended option and that
/// option reads affirmative. The board words lane delivers the echoed option
/// line ("1. Yes, merge PR 2911 at 5bf16e0bed. - notes: ..."), which the
/// closed exact-match set can never admit; the recommendation intake
/// validated is the asker's own affirmative, so picking it IS the grant.
/// A recommendation whose text is not affirmative (a hold) never grants.
fn picks_recommended_option(question_event: &Value, answer: &str, leads: &[&str]) -> bool {
    let data = question_event.get("data").unwrap_or(question_event);
    let Some(recommended) = data
        .get("context")
        .and_then(|context| context.get("recommendation"))
        .and_then(|rec| rec.get("option"))
        .and_then(Value::as_u64)
        .filter(|n| *n >= 1)
    else {
        return false;
    };
    let Some(options) = data.get("options").and_then(Value::as_array) else {
        return false;
    };
    // File options carry an explicit `n` (1-based); flag options are bare
    // strings whose order is the option number.
    let text = options
        .iter()
        .enumerate()
        .find(|(i, o)| {
            o.get("n")
                .and_then(Value::as_u64)
                .is_some_and(|n| n == recommended)
                || o.get("n").is_none() && (*i as u64) + 1 == recommended
        })
        .and_then(|(_, o)| {
            o.get("text")
                .and_then(Value::as_str)
                .or_else(|| o.as_str())
                .map(str::to_string)
        })
        .filter(|text| !text.is_empty());
    let Some(text) = text else {
        return false;
    };
    if !is_affirmative_option_text(&text, leads) {
        return false;
    }
    let norm = |s: &str| {
        s.trim()
            .trim_end_matches(['.', '!', '?', ';', ',', ':'])
            .to_lowercase()
    };
    let answer_norm = norm(answer);
    if answer_norm.is_empty() {
        return false;
    }
    let text_norm = norm(&text);
    if answer_norm == text_norm || answer_norm.starts_with(&text_norm) {
        return true;
    }
    // The echoed number: "1", "1. Yes, ...", "1) Yes", "1: yes". The
    // boundary check keeps "10." from reading as option 1.
    let num = recommended.to_string();
    match answer_norm.strip_prefix(&num) {
        Some(rest) => rest.is_empty() || rest.starts_with(['.', ')', ':', ' ']),
        None => false,
    }
}

fn close_event(
    req: &ClearRequest,
    qid: &str,
    answer: Option<&str>,
    withdrawn: Option<&Withdrawal>,
    succession: Option<&SucceededRung>,
) -> (Value, String) {
    close_event_for(
        &req.journal_path,
        qid,
        answer,
        withdrawn,
        req.closed_by.as_deref(),
        req.cap,
        succession,
    )
}

fn close_event_for(
    journal: &Path,
    qid: &str,
    answer: Option<&str>,
    withdrawn: Option<&Withdrawal>,
    closed_by: Option<&str>,
    cap: usize,
    succession: Option<&SucceededRung>,
) -> (Value, String) {
    if let Some((event, line)) =
        crate::event_store::journal_text(journal, &["operator_question_closed"])
            .lines()
            .find_map(|line| {
                let event: Value = serde_json::from_str(line).ok()?;
                (event["data"]["question_id"].as_str() == Some(qid))
                    .then(|| (event, line.to_string()))
            })
    {
        return (event, line);
    }
    let mut data = json!({"question_id": qid});
    if let Some(answer) = answer {
        data["answer"] = json!(cut(answer, cap));
    }
    if let Some(withdrawn) = withdrawn {
        // The asker's bare withdrawal is a moot close: the question's own
        // asker retired it, nobody ruled on the merits. The user's reads
        // plainly "withdrawn".
        if let Some(fields) = data.as_object_mut() {
            fields.insert("reason".into(), json!(withdrawn.reason));
            if let Some(twin) = &withdrawn.duplicate_of {
                fields.insert("duplicate_of".into(), json!(twin));
            }
        }
    }
    if let Some(closed_by) = closed_by {
        data["closed_by"] = json!(closed_by);
    }
    if let Some(succession) = succession {
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "closed_via_succession".into(),
                json!({
                    "predecessor_name": succession.predecessor_name,
                    "predecessor_session": succession.predecessor_session,
                    "scope": succession.scope,
                }),
            );
        }
    }
    let event = json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "operator_question_closed",
        "source": "target",
        "data": data,
    });
    let line = serde_json::to_string(&event).expect("close event serializes");
    (event, line)
}

/// What closing one question with a recorded answer found. `Closed` wrote
/// the close to the journal and the index; every other variant wrote
/// nothing, so the caller renders its own door's note.
#[derive(Debug)]
pub(crate) enum AnsweredClose {
    Closed,
    AlreadyClosed,
    Unknown,
    Peer(String),
}

/// Close one open question with an already-recorded decision's text: the
/// answered close the decide door writes beside its ruling, so the
/// check-in that printed the answer command reads the question closed.
/// Same close shape the clear door writes, so every reader of
/// `operator_question_closed` folds the two doors identically. Unknown,
/// already-closed and peer-copy ids report without writing; a write
/// failure is the caller's receipt, never a lost ruling.
pub(crate) fn close_with_recorded_answer(
    journal_path: &Path,
    index_path: &Path,
    qid: &str,
    answer: &str,
    closed_by: Option<&str>,
    cap: usize,
) -> Result<AnsweredClose, String> {
    let (asked, closed) = crate::question_intake::question_rows(index_path);
    // The bare original names the copy a peer's bus pull stored: a question
    // asked on another machine closes through the peer door, never as
    // unknown, and never as a local close.
    let stored = if asked.contains_key(qid) {
        qid.to_string()
    } else {
        asked
            .keys()
            .find(|id| crate::numbers::canonical(id) == crate::numbers::canonical(qid))
            .cloned()
            .unwrap_or_else(|| qid.to_string())
    };
    let qid = stored.as_str();
    let Some(question_event) = asked.get(qid) else {
        return Ok(AnsweredClose::Unknown);
    };
    if closed.contains(qid) {
        return Ok(AnsweredClose::AlreadyClosed);
    }
    if let Some(host) = crate::question_bus::peer_origin(question_event) {
        return Ok(AnsweredClose::Peer(host.to_string()));
    }
    let (close, close_line) =
        close_event_for(journal_path, qid, Some(answer), None, closed_by, cap, None);
    append_close(journal_path, &close_line, qid)?;
    crate::provider_cap::append_questions_row(index_path, &close)?;
    Ok(AnsweredClose::Closed)
}

fn append_close(journal: &Path, line: &str, qid: &str) -> Result<(), String> {
    // Same recovery rule as the decision mirror: a close read back through
    // journal_text re-appends only as its raw stored envelope.
    let line = crate::event_store::raw_stored_line(journal, line)?;
    let event_id = stored_event_id(journal, &line)?.unwrap_or_else(|| format!("close:{qid}"));
    crate::event_store::append_envelope(journal, &line, Some(&event_id))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn question_text(question: &Value) -> String {
    question
        .get("data")
        .and_then(|data| data.get("question"))
        .or_else(|| question.get("question"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// The one line every relayed string uses to send an agent to the user:
/// ask in chat, then record the user's own words through the clear door.
pub(crate) fn chat_answer_line(qid: &str) -> String {
    format!(
        "Ask the user in chat. When they answer, record their exact words: fno inbox outstanding clear {} --answer \"<their answer>\" --authority chat_attested --quote \"<their words>\". They can also answer on the question board or /command.",
        crate::numbers::display(qid)
    )
}

fn cut(text: &str, cap: usize) -> String {
    text.chars().take(cap).collect()
}
