//! The codex transport for thread permission asks. The shared app-server
//! sends an approval as a JSON-RPC REQUEST on the driver's own connection, so
//! this module reads that frame, holds it while somebody decides, and builds
//! the response. The decision is [`crate::thread_permission`]'s.
//!
//! Measured on codex-cli 0.177.4:
//!
//! - Server request ids are small integers from 0, so they collide with the
//!   ids fno gives its own requests. The `method` key tells the two apart.
//! - A pending request is replayed, same id and item, to a connection that
//!   resumes the thread. [`Desk`] keeps its question across that replay
//!   through a record file instead of filing a second one.
//! - `decline` is accepted though `availableDecisions` does not list it, and
//!   the turn goes on. `cancel` ends the turn as `interrupted`. So a denial is
//!   `decline`, which the protocol's response type always admits.
//! - A `turn/steer` is acked while an approval is pending, and the model reads
//!   it with the denial. That is how a refusal carries its reason.
//!
//! fno never answers with an exec-policy amendment: that writes a rule, and
//! the user owns the rules.
//!
//! A grant is bound to what the person read. [`Approval::token`] is a digest of
//! the request and of its whole shown scope, every printed command carries it,
//! and a grant whose token is not pending is refused. A request whose scope
//! cannot be shown takes no grant.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::paths::AgentsHome;
use crate::thread_permission::{
    answer_command, clipped, denier, quoted, visible, Answer, ThreadAsk,
};

const TOKEN_CHARS: usize = 16;
/// A whole scope longer than this stays in the record: a file change carries
/// its diffs, and a question is not the place for a megabyte of them.
const EVIDENCE_CHARS: usize = 8000;
/// The server replays a pending request right after the resume answer, so a
/// recorded approval that has not come back by now was settled meanwhile.
const REPLAY_GRACE: Duration = Duration::from_secs(30);

/// What the server asks to approve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    Command,
    FileChange,
    Permissions,
    /// A server request fno cannot read or answer: a tool input form, an MCP
    /// elicitation, or a frame that did not parse. A person sees it wait, and
    /// it takes only a denial.
    Other,
}

impl ApprovalKind {
    fn from_method(method: &str) -> Option<Self> {
        match method {
            "item/commandExecution/requestApproval" => Some(Self::Command),
            "item/fileChange/requestApproval" => Some(Self::FileChange),
            "item/permissions/requestApproval" => Some(Self::Permissions),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::FileChange => "file change",
            Self::Permissions => "permissions",
            Self::Other => "request",
        }
    }
}

/// The answers `fno mail ask --answer` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    AllowOnce,
    AllowAlways,
    Deny,
}

impl Choice {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "allow_once" => Some(Self::AllowOnce),
            "allow_always" => Some(Self::AllowAlways),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowAlways => "allow_always",
            Self::Deny => "deny",
        }
    }

    pub fn grants(self) -> bool {
        self != Self::Deny
    }
}

/// Why an approval was not answered. Nothing was sent on any of these.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalError {
    #[error("--answer takes allow_once, allow_always or deny, not {0:?}")]
    BadChoice(String),
    #[error("codex did not offer {wanted} for this request, so {choice} is refused (offered: {offered})")]
    NotOffered {
        choice: &'static str,
        wanted: &'static str,
        offered: String,
    },
    #[error("no approval is pending on this codex thread")]
    NothingPending,
    #[error(
        "a grant names the approval it is for: add --approval <token>. Pending now: {pending}"
    )]
    TokenMissing { pending: String },
    #[error("approval {token} is not pending: it was answered, it lapsed or it changed. Nothing was sent. Pending now: {pending}")]
    TokenNotPending { token: String, pending: String },
    #[error("fno is reattaching to this thread and codex has not repeated the request yet; run the same command again in a moment")]
    Reattaching,
    #[error("codex sent no scope fno can show for this request, so a grant is refused; deny it, or answer it in the codex viewer")]
    ScopeHidden,
    #[error("the approval was answered by another client first")]
    AnsweredElsewhere,
    #[error("the approval response was not written: {0}")]
    Write(String),
    #[error("codex thread actor is gone")]
    ActorGone,
}

/// What was sent for one approval.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnswerReceipt {
    pub request_id: Value,
    pub turn_id: String,
    pub item_id: String,
    /// The approval this answered, and everything it covered.
    pub approval: String,
    pub scope: String,
    pub answer: &'static str,
    /// The server emitted `serverRequest/resolved` for this id. It does not say
    /// whose answer it took: a viewer can answer in the same instant.
    pub resolved: bool,
}

/// A person's answer, with the approval they read and who they proved to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonAnswer {
    pub choice: Choice,
    /// The token the printed command carried. A grant needs it. A denial
    /// without one goes to the approval waiting longest.
    pub approval: Option<String>,
    /// The client's caller stamp: `user`, an agent's name, or `unknown`.
    pub caller: String,
}

/// One approval request, as the server sent it and as the record keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub request_id: Value,
    pub kind: ApprovalKind,
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    /// Distinguishes several callbacks under one item.
    pub approval_id: Option<String>,
    pub command: Option<String>,
    /// Everything the request covers, escaped and whole. None when the server
    /// sent nothing that says what a grant would allow.
    pub scope: Option<String>,
    /// Names this request and this scope; see [`Approval::sign`].
    pub token: String,
    /// The server's list verbatim: a word, or an object keyed by one.
    pub available_decisions: Vec<Value>,
    pub permissions: Option<Value>,
    pub since_ms: i64,
    /// The outstanding question filed for it, once the ladder held it.
    pub question_id: Option<String>,
}

#[derive(Deserialize)]
struct Frame {
    id: Value,
    method: String,
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    thread_id: String,
    turn_id: String,
    item_id: String,
    approval_id: Option<String>,
    command: Option<String>,
    reason: Option<String>,
    available_decisions: Option<Vec<Value>>,
    permissions: Option<Value>,
    kind: Option<String>,
    cwd: Option<String>,
    grant_root: Option<String>,
    network_approval_context: Option<Value>,
    /// What this build does not know. It is shown, so a field a later server
    /// adds cannot widen a grant in silence.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// Request fields that widen nothing: a parse of the command for display, the
/// amendments fno never sends, and a clock.
const NO_SCOPE: [&str; 4] = [
    "commandActions",
    "proposedExecpolicyAmendment",
    "proposedNetworkPolicyAmendments",
    "startedAtMs",
];

/// One file of a `fileChange` item.
#[derive(Debug, Clone, Deserialize)]
struct FileChange {
    path: String,
    kind: Value,
    diff: String,
}

/// The file changes the running turns announced, by item id. A file-change
/// request names only its item; `item/started` is what says which files.
type Changes = HashMap<String, (String, Vec<FileChange>)>;

#[derive(Deserialize)]
#[serde(tag = "type")]
enum StartedItem {
    #[serde(rename = "fileChange")]
    FileChange {
        id: String,
        changes: Vec<FileChange>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartedParams {
    turn_id: String,
    item: StartedItem,
}

#[derive(Deserialize)]
struct StartedFrame {
    params: StartedParams,
}

impl Params {
    /// The non-null permission profiles: what a grant hands back.
    fn asked_permissions(&self) -> Map<String, Value> {
        match &self.permissions {
            Some(Value::Object(asked)) => granted(asked),
            _ => Map::new(),
        }
    }

    /// Everything a grant would allow, escaped, the act first. None when
    /// nothing in the request says what the act is.
    fn scope(&self, kind: ApprovalKind, changes: Option<&Vec<FileChange>>) -> Option<String> {
        let mut parts = Vec::new();
        match kind {
            ApprovalKind::Command => {
                // `writeStdin` sends text to a running terminal, and the
                // request does not say which text.
                if !matches!(self.kind.as_deref(), None | Some("command")) {
                    return None;
                }
                if let Some(command) = self.command.as_deref().filter(|c| !c.trim().is_empty()) {
                    parts.push(quoted(command));
                }
            }
            ApprovalKind::FileChange => {
                let changes = changes.filter(|c| !c.is_empty())?;
                let files: Vec<String> = changes
                    .iter()
                    .map(|c| format!("{} {}", quoted(&c.path), visible(&c.kind.to_string())))
                    .collect();
                parts.push(format!("files {}", files.join(", ")));
                parts.extend(
                    changes
                        .iter()
                        .map(|c| format!("diff of {} {}", quoted(&c.path), quoted(&c.diff))),
                );
            }
            ApprovalKind::Permissions => {}
            ApprovalKind::Other => return None,
        }
        let asked = self.asked_permissions();
        if !asked.is_empty() {
            let asked = Value::Object(asked).to_string();
            parts.push(format!("permissions {}", visible(&asked)));
        }
        if let Some(network) = &self.network_approval_context {
            parts.push(format!("network access {}", visible(&network.to_string())));
        }
        if parts.is_empty() {
            return None;
        }
        // Ahead of the diffs, so a long one cannot push it out of the headline.
        if let Some(root) = &self.grant_root {
            parts.insert(
                0,
                format!("writes under {} for the rest of the session", quoted(root)),
            );
        }
        if let Some(cwd) = &self.cwd {
            parts.push(format!("in {}", quoted(cwd)));
        }
        for (key, value) in &self.rest {
            if !value.is_null() && !NO_SCOPE.contains(&key.as_str()) {
                parts.push(format!("{} {}", visible(key), visible(&value.to_string())));
            }
        }
        if let Some(reason) = &self.reason {
            parts.push(format!("the agent's reason: {}", quoted(reason)));
        }
        Some(parts.join("; "))
    }
}

/// The response type has no null members, the request type does.
fn granted(asked: &Map<String, Value>) -> Map<String, Value> {
    asked
        .iter()
        .filter(|(_, profile)| !profile.is_null())
        .map(|(key, profile)| (key.clone(), profile.clone()))
        .collect()
}

/// A server request this lane does not answer; it stays pending on the server.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FrameError {
    #[error("{method} is not an approval request")]
    NotAnApproval { method: String },
    #[error("approval request did not parse: {0}")]
    Parse(#[from] serde_json::Error),
}

impl Approval {
    /// The stand-in for a request [`Approval::from_frame`] refused. Its id
    /// keeps two of them apart, since nothing else in it is known.
    fn unread(frame: &Value, thread_id: &str) -> Self {
        let text = |at: &str| frame.pointer(at).and_then(Value::as_str).unwrap_or("");
        let request_id = frame.pointer("/id").cloned().unwrap_or(Value::Null);
        Self {
            kind: ApprovalKind::Other,
            thread_id: thread_id.to_string(),
            turn_id: text("/params/turnId").to_string(),
            item_id: text("/method").to_string(),
            approval_id: Some(request_id.to_string()),
            request_id,
            command: None,
            scope: None,
            token: String::new(),
            available_decisions: Vec::new(),
            permissions: None,
            since_ms: crate::claims::now_ms(),
            question_id: None,
        }
        .sign()
    }

    fn from_frame(frame: &Value, changes: &Changes) -> Result<Self, FrameError> {
        let frame = Frame::deserialize(frame)?;
        let Some(kind) = ApprovalKind::from_method(&frame.method) else {
            return Err(FrameError::NotAnApproval {
                method: frame.method,
            });
        };
        let params: Params = serde_json::from_value(frame.params)?;
        let scope = params.scope(kind, changes.get(&params.item_id).map(|(_, files)| files));
        Ok(Self {
            request_id: frame.id,
            kind,
            thread_id: params.thread_id,
            turn_id: params.turn_id,
            item_id: params.item_id,
            approval_id: params.approval_id,
            command: params.command,
            scope,
            token: String::new(),
            // File-change and permission requests carry no list. One answer
            // and one refusal are what every request admits.
            available_decisions: params
                .available_decisions
                .unwrap_or_else(|| vec![json!("accept"), json!("decline")]),
            permissions: params.permissions,
            since_ms: crate::claims::now_ms(),
            question_id: None,
        }
        .sign())
    }

    /// Stamp the token: a digest of which request this is and of every
    /// character of its scope. The server's request id is left out, because a
    /// replay may renumber it.
    fn sign(mut self) -> Self {
        let named = json!([
            self.thread_id,
            self.turn_id,
            self.item_id,
            self.approval_id,
            self.scope
        ]);
        let digest = format!("{:x}", Sha256::digest(named.to_string().as_bytes()));
        self.token = digest.chars().take(TOKEN_CHARS).collect();
        self
    }

    /// The same ask, whatever id this connection gave it.
    fn same_ask(&self, other: &Self) -> bool {
        self.thread_id == other.thread_id
            && self.turn_id == other.turn_id
            && self.item_id == other.item_id
            && self.approval_id == other.approval_id
    }

    /// The offered decisions by name, for a person to read.
    pub(crate) fn offered(&self) -> String {
        self.available_decisions
            .iter()
            .filter_map(|decision| match decision {
                Value::String(word) => Some(word.as_str()),
                Value::Object(map) => map.keys().next().map(String::as_str),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The `--answer` words this request takes.
    pub(crate) fn answers(&self) -> &'static str {
        if self.scope.is_none() {
            "deny"
        } else if self.offers("acceptForSession") {
            "allow_once|allow_always|deny"
        } else {
            "allow_once|deny"
        }
    }

    fn offers(&self, decision: &str) -> bool {
        self.available_decisions.iter().any(|d| d == decision)
    }

    /// What a grant would allow, on one line. A cut names the command that
    /// prints all of it from the record under `home`.
    pub(crate) fn headline(&self, home: &AgentsHome) -> String {
        let Some(scope) = &self.scope else {
            return format!(
                "item {} with no scope fno can show, so it takes no grant",
                visible(&self.item_id)
            );
        };
        let rest = format!(
            "read all of it: jq -r '.pending[] | select(.token == \"{}\") | .scope' '{}'",
            self.token,
            record_path(home, &self.thread_id).display()
        );
        clipped(scope, &rest)
    }

    /// The command that answers this approval and no other.
    pub(crate) fn answer_command(&self, worker: &str) -> String {
        answer_command(worker, self.answers(), &self.token)
    }

    /// The JSON-RPC response for `choice`, or the refusal. fno does not know
    /// the result shape of an unread request, so its denial is an error.
    fn response(&self, choice: Choice) -> Result<Value, ApprovalError> {
        let result = self.reply(choice)?;
        Ok(if self.kind == ApprovalKind::Other {
            json!({"id": self.request_id, "error": {
                "code": -32000, "message": "fno cannot answer this request, and nobody allowed it"
            }})
        } else {
            json!({"id": self.request_id, "result": result})
        })
    }

    /// The JSON-RPC `result` for `choice`, or the refusal.
    fn reply(&self, choice: Choice) -> Result<Value, ApprovalError> {
        let wanted = match choice {
            Choice::AllowOnce => "accept",
            Choice::AllowAlways => "acceptForSession",
            Choice::Deny => "decline",
        };
        if choice.grants() && self.scope.is_none() {
            return Err(ApprovalError::ScopeHidden);
        }
        if choice.grants() && !self.offers(wanted) {
            return Err(ApprovalError::NotOffered {
                choice: choice.as_str(),
                wanted,
                offered: self.offered(),
            });
        }
        Ok(match self.kind {
            ApprovalKind::Permissions => {
                let granted = match &self.permissions {
                    Some(Value::Object(asked)) if choice.grants() => granted(asked),
                    _ => Map::new(),
                };
                json!({"permissions": granted, "scope": "turn"})
            }
            ApprovalKind::Command | ApprovalKind::FileChange | ApprovalKind::Other => {
                json!({"decision": wanted})
            }
        })
    }
}

/// How one thread's approvals are decided and recorded.
pub(crate) struct ApprovalLane {
    pub worker: String,
    pub cwd: PathBuf,
    /// The thread was started under an approval policy that asks: whoever
    /// named it wants the question, so it holds for the user.
    pub user_rule: bool,
    pub home: AgentsHome,
    pub hold: Duration,
    pub decide: Arc<dyn Fn(&ThreadAsk, &Path) -> Answer + Send + Sync>,
}

impl ApprovalLane {
    fn ask(&self, approval: &Approval) -> ThreadAsk {
        let whole = match &approval.scope {
            Some(scope) if scope.chars().count() <= EVIDENCE_CHARS => scope.clone(),
            _ => approval.headline(&self.home),
        };
        ThreadAsk {
            harness: "codex".to_string(),
            session_id: approval.thread_id.clone(),
            request_id: approval.request_id.to_string(),
            action: approval.kind.word().to_string(),
            resources: vec![approval
                .command
                .clone()
                .or_else(|| approval.scope.clone())
                .unwrap_or_else(|| approval.item_id.clone())],
            shown: approval.headline(&self.home),
            grantable: approval.scope.is_some(),
            cwd: self.cwd.clone(),
            worker: Some(self.worker.clone()),
            user_rule: self.user_rule,
            evidence: format!(
                "codex thread {}, turn {}, item {}; the whole request: {}; available decisions {}; a person answers it with: {}",
                approval.thread_id,
                approval.turn_id,
                approval.item_id,
                whole,
                visible(&json!(approval.available_decisions).to_string()),
                approval.answer_command(&self.worker)
            ),
            listed: true,
        }
    }
}

/// One thread's pending approvals on disk, for the lead check-in and for the
/// actor that resumes the thread after a daemon restart.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub worker: String,
    pub thread_id: String,
    pub pending: Vec<Approval>,
}

fn record_dir(home: &AgentsHome) -> PathBuf {
    home.root().join("codex-approvals")
}

fn record_path(home: &AgentsHome, thread_id: &str) -> PathBuf {
    record_dir(home).join(format!("{thread_id}.json"))
}

/// `worker`'s thread has an approval on record.
pub(crate) fn is_waiting(home: &AgentsHome, worker: &str) -> bool {
    pending(home).iter().any(|r| r.worker == worker)
}

/// Drop what `worker`'s thread still waits on: the thread is being ended, and
/// no actor is left to settle it.
pub(crate) fn abandon(home: &AgentsHome, worker: &str) {
    for record in pending(home).into_iter().filter(|r| r.worker == worker) {
        let path = record_path(home, &record.thread_id);
        if let Err(error) = std::fs::remove_file(&path) {
            eprintln!("codex-approval: record {}: {error}", path.display());
        }
        for question in record.pending.iter().filter_map(|p| p.question_id.as_ref()) {
            close_question(home, question, "the thread was ended");
        }
    }
}

fn close_question(home: &AgentsHome, question_id: &str, reason: &str) {
    crate::thread_permission::close_question(home, question_id, reason, "fno/codex-thread");
}

fn read_record(path: &Path) -> Option<Record> {
    // Absent is the normal case, and an unreadable record costs one repeated
    // question, never an answer.
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Whether [`pending`]'s own directory read could be trusted this call.
/// `pending` swallows a read failure into an empty `Vec` (so one bad read
/// never blanks every thread's approval), which a caller needing to tell
/// "nothing pending" from "could not read" must check separately. A missing
/// directory (nothing has ever recorded an approval) still counts as a
/// trustworthy empty read; only a real I/O error does not.
pub(crate) fn pending_reachable(home: &AgentsHome) -> bool {
    match std::fs::read_dir(record_dir(home)) {
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Every thread with a pending approval.
pub(crate) fn pending(home: &AgentsHome) -> Vec<Record> {
    let mut records: Vec<Record> = std::fs::read_dir(record_dir(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|file| read_record(&file.path()))
        .collect();
    records.sort_by(|a, b| a.worker.cmp(&b.worker));
    records
}

struct Held {
    approval: Approval,
    /// The ladder gave this call to a person, with or without a question.
    asked_user: bool,
    /// When the wait ends in a denial; none without a lane to decide it.
    deadline: Option<Instant>,
}

/// The approvals one thread actor is holding.
pub(crate) struct Desk {
    lane: Option<ApprovalLane>,
    thread_id: String,
    held: Vec<Held>,
    changes: Changes,
    /// What the previous actor of this thread had already asked about.
    prior: Vec<Approval>,
    prior_until: Option<Instant>,
    verdict_tx: mpsc::UnboundedSender<(Value, Answer)>,
    pub(crate) verdicts: mpsc::UnboundedReceiver<(Value, Answer)>,
    /// The id whose `serverRequest/resolved` the actor waits on.
    pub(crate) awaiting: Option<Value>,
}

impl Desk {
    pub(crate) fn new(lane: Option<ApprovalLane>, thread_id: &str) -> Self {
        let (verdict_tx, verdicts) = mpsc::unbounded_channel();
        let mut desk = Self {
            lane,
            thread_id: thread_id.to_string(),
            held: Vec::new(),
            changes: Changes::new(),
            prior: Vec::new(),
            prior_until: None,
            verdict_tx,
            verdicts,
            awaiting: None,
        };
        if let Some(record) = desk.record_path().as_deref().and_then(read_record) {
            desk.prior = record.pending;
            desk.prior_until = Some(Instant::now() + REPLAY_GRACE);
        }
        desk
    }

    fn record_path(&self) -> Option<PathBuf> {
        let lane = self.lane.as_ref()?;
        Some(record_path(&lane.home, &self.thread_id))
    }

    /// Keep the files an `item/started` frame announces, for the request that
    /// asks to write them.
    pub(crate) fn note_started(&mut self, frame: &Value) {
        if frame.pointer("/method").and_then(Value::as_str) != Some("item/started") {
            return;
        }
        // Any other item shape is not a file change, and a file change that
        // does not parse leaves its request with no scope, which takes no grant.
        let Ok(StartedFrame { params }) = StartedFrame::deserialize(frame) else {
            return;
        };
        if let StartedItem::FileChange { id, changes } = params.item {
            self.changes.insert(id, (params.turn_id, changes));
        }
    }

    /// Take one server request frame off the wire and start deciding it.
    pub(crate) fn receive(&mut self, frame: Value) {
        let mut approval = match Approval::from_frame(&frame, &self.changes) {
            Ok(approval) => approval,
            Err(error) => {
                let unread = Approval::unread(&frame, &self.thread_id);
                self.journal_failure(&unread.request_id, &error.to_string());
                unread
            }
        };
        if self.held.iter().any(|h| h.approval.same_ask(&approval)) {
            return;
        }
        if let Some(at) = self.prior.iter().position(|p| p.same_ask(&approval)) {
            let asked = self.prior.swap_remove(at);
            approval.since_ms = asked.since_ms;
            if approval.kind == ApprovalKind::FileChange && approval.scope.is_none() {
                // A replay repeats the request and not the item it names.
                approval.scope = asked.scope;
                approval = approval.sign();
            }
            if approval.token == asked.token {
                approval.question_id = asked.question_id;
            } else if let Some(question) = &asked.question_id {
                // It shows a scope that is no longer the one asked for.
                self.close_question(question, "codex repeated the request with another scope");
            }
        }
        let deadline = self.lane.as_ref().map(|lane| {
            let waited = crate::claims::now_ms().saturating_sub(approval.since_ms);
            let waited = Duration::from_millis(waited.try_into().unwrap_or(0));
            Instant::now() + lane.hold.saturating_sub(waited)
        });
        // The ladder judges an act, and an unread request names none. It waits
        // in the check-in for a viewer or a denial.
        if approval.question_id.is_none() && approval.kind != ApprovalKind::Other {
            self.start_deciding(&approval);
        }
        let asked_user = approval.question_id.is_some();
        self.held.push(Held {
            approval,
            asked_user,
            deadline,
        });
        self.write_record();
    }

    /// The ladder asks fnod and may file a question, so it runs off the actor.
    fn start_deciding(&self, approval: &Approval) {
        let Some(lane) = &self.lane else {
            return;
        };
        let ask = lane.ask(approval);
        let events = lane.home.events_jsonl();
        let decide = Arc::clone(&lane.decide);
        let verdicts = self.verdict_tx.clone();
        let id = approval.request_id.clone();
        tokio::task::spawn_blocking(move || {
            let answer = decide(&ask, &events);
            // The actor ended while this ran; nothing is left to answer.
            drop(verdicts.send((id, answer)));
        });
    }

    /// The ladder held `id` under `question_id`. When the approval is already
    /// answered the question is moot and closes at once.
    pub(crate) fn hold(&mut self, id: &Value, question_id: Option<String>) {
        match self.held.iter_mut().find(|h| h.approval.request_id == *id) {
            Some(held) => {
                held.approval.question_id = question_id;
                held.asked_user = true;
                self.write_record();
            }
            None => {
                if let Some(question_id) = question_id {
                    self.close_question(&question_id, "answered before it was filed");
                }
            }
        }
    }

    /// A held approval waits on a person: the ladder gave it to one, or nothing
    /// judges it. One still being judged does not count.
    pub(crate) fn user_waits(&self) -> bool {
        self.held
            .iter()
            .any(|h| h.asked_user || h.approval.kind == ApprovalKind::Other)
    }

    pub(crate) fn find(&self, id: &Value) -> Option<&Approval> {
        self.held
            .iter()
            .map(|h| &h.approval)
            .find(|approval| approval.request_id == *id)
    }

    /// The approval a person's answer goes to. A grant goes only to the one its
    /// token names. A denial with no token goes to the one waiting longest.
    pub(crate) fn pick(&self, answer: &PersonAnswer) -> Result<&Approval, ApprovalError> {
        let held = || self.held.iter().map(|h| &h.approval);
        let replaying = |token: &String| self.prior.iter().any(|p| p.token == *token);
        match &answer.approval {
            Some(token) => held().find(|a| a.token == *token).ok_or_else(|| {
                if replaying(token) {
                    ApprovalError::Reattaching
                } else {
                    ApprovalError::TokenNotPending {
                        token: visible(token),
                        pending: self.listing(),
                    }
                }
            }),
            None if self.held.is_empty() && !self.prior.is_empty() => {
                Err(ApprovalError::Reattaching)
            }
            None if answer.choice.grants() && !self.held.is_empty() => {
                Err(ApprovalError::TokenMissing {
                    pending: self.listing(),
                })
            }
            None => held().next().ok_or(ApprovalError::NothingPending),
        }
    }

    /// What is pending, for a refusal: each scope with its own token.
    fn listing(&self) -> String {
        if self.held.is_empty() {
            return "nothing".to_string();
        }
        self.held
            .iter()
            .map(|h| match &self.lane {
                Some(lane) => format!("{} = {}", h.approval.token, h.approval.headline(&lane.home)),
                None => h.approval.token.clone(),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub(crate) fn response(&self, id: &Value, choice: Choice) -> Result<String, ApprovalError> {
        let approval = self.find(id).ok_or(ApprovalError::NothingPending)?;
        Ok(approval.response(choice)?.to_string())
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.held
            .iter()
            .filter_map(|h| h.deadline)
            .chain(self.prior_until)
            .min()
    }

    /// The approval whose wait is over, with its deadline cleared so a denial
    /// that fails to send is not retried in a loop.
    pub(crate) fn take_expired(&mut self) -> Option<Approval> {
        let now = Instant::now();
        if self.prior_until.is_some_and(|at| at <= now) {
            self.forget_prior("settled while fno was away");
        }
        let held = self
            .held
            .iter_mut()
            .find(|h| h.deadline.is_some_and(|at| at <= now))?;
        held.deadline = None;
        Some(held.approval.clone())
    }

    fn forget_prior(&mut self, reason: &str) {
        self.prior_until = None;
        let prior = std::mem::take(&mut self.prior);
        if prior.is_empty() {
            return;
        }
        self.write_record();
        for question in prior.iter().filter_map(|p| p.question_id.as_ref()) {
            self.close_question(question, reason);
        }
    }

    /// Drop every approval `gone` names: answered here, answered in a viewer,
    /// or ended with its turn.
    fn settle(&mut self, reason: &str, gone: impl Fn(&Approval) -> bool) {
        let (settled, held): (Vec<Held>, Vec<Held>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|h| gone(&h.approval));
        self.held = held;
        if settled.is_empty() {
            return;
        }
        self.write_record();
        for question in settled
            .iter()
            .filter_map(|h| h.approval.question_id.as_ref())
        {
            self.close_question(question, reason);
        }
    }

    pub(crate) fn answered(&mut self, id: &Value, choice: Choice) {
        self.awaiting = Some(id.clone());
        self.settle(choice.as_str(), |approval| approval.request_id == *id);
    }

    pub(crate) fn resolved(&mut self, id: &Value) {
        if self.awaiting.as_ref() == Some(id) {
            self.awaiting = None;
        }
        self.settle("answered in the codex viewer", |approval| {
            approval.request_id == *id
        });
    }

    /// The turn of an approval this thread waits on. After a reattach it is the
    /// only sign of the turn codex still runs.
    pub(crate) fn waiting_turn(&self) -> Option<String> {
        self.held
            .iter()
            .map(|h| &h.approval)
            .chain(&self.prior)
            .map(|a| a.turn_id.clone())
            .find(|turn| !turn.is_empty())
    }

    pub(crate) fn turn_ended(&mut self, turn_id: &str) {
        self.changes.retain(|_, (turn, _)| turn != turn_id);
        self.settle("the turn ended", |approval| approval.turn_id == turn_id);
    }

    /// The thread is being ended: nobody will answer through it any more. A
    /// lost connection is not this case. The server keeps the request, so the
    /// record stays for the actor that reattaches.
    pub(crate) fn close(&mut self) {
        self.forget_prior("the thread connection closed");
        self.settle("the thread connection closed", |_| true);
    }

    fn write_record(&self) {
        let (Some(lane), Some(path)) = (&self.lane, self.record_path()) else {
            return;
        };
        let written = if self.held.is_empty() {
            std::fs::remove_file(&path).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })
        } else {
            let record = Record {
                worker: lane.worker.clone(),
                thread_id: self.thread_id.clone(),
                pending: self.held.iter().map(|h| h.approval.clone()).collect(),
            };
            crate::state::write_json_atomic(&path, &record)
                .map_err(|e| std::io::Error::other(e.to_string()))
        };
        if let Err(error) = written {
            eprintln!("codex-approval: record {}: {error}", path.display());
        }
    }

    fn close_question(&self, question_id: &str, reason: &str) {
        if let Some(lane) = &self.lane {
            close_question(&lane.home, question_id, reason);
        }
    }

    /// The ask stays pending on the server; say so where the ladder journals.
    pub(crate) fn journal_failure(&self, request_id: &Value, error: &str) {
        let Some(lane) = &self.lane else {
            return;
        };
        crate::claude_ask::emit_event(
            &lane.home.events_jsonl(),
            "thread_permission_reply_failed",
            &[
                ("harness", json!("codex")),
                ("session_id", json!(self.thread_id)),
                ("request_id", request_id.clone()),
                ("error", json!(error)),
            ],
        );
    }
}

/// The reason a denial carries when nobody answered inside the hold window.
pub(crate) fn lapsed_note(approval: &Approval) -> String {
    let question = approval
        .question_id
        .as_deref()
        .map(|id| format!(" (question {id})"))
        .unwrap_or_default();
    format!(
        "fno held this {} for the user{question} and nobody answered in time. Do not retry it. Do the task another way, or say in your reply that this step needs the user.",
        approval.kind.word()
    )
}

/// The reason an `--answer deny` carries, naming who denied it.
pub(crate) fn denied_note(approval: &Approval, caller: &str) -> String {
    let scope = approval.scope.as_deref().unwrap_or(&approval.item_id);
    format!(
        "{} denied this {} ({}). Do not retry it.",
        denier(caller),
        approval.kind.word(),
        clipped(scope, "the rest is in your own call")
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedParams {
    request_id: Value,
}

#[derive(Deserialize)]
struct ResolvedFrame {
    method: String,
    params: ResolvedParams,
}

/// The id a `serverRequest/resolved` notification names.
pub(crate) fn resolved_request_id(frame: &Value) -> Option<Value> {
    let frame = ResolvedFrame::deserialize(frame).ok()?;
    (frame.method == "serverRequest/resolved").then_some(frame.params.request_id)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts index the fake server's recorded frames
#[path = "codex_approval_tests.rs"]
mod tests;
