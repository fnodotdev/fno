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

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::paths::AgentsHome;
use crate::thread_permission::{Answer, ThreadAsk};

const SUMMARY_CHARS: usize = 200;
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
        }
    }
}

/// The answers `fno agent ask --answer` takes.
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
    pub answer: &'static str,
    /// The server emitted `serverRequest/resolved` for this id.
    pub resolved: bool,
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
    pub reason: Option<String>,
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
    #[serde(default)]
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
}

/// A server request this lane does not answer; it stays pending on the server.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FrameError {
    #[error("{method} is not an approval request")]
    NotAnApproval { id: Value, method: String },
    #[error("approval request did not parse: {0}")]
    Parse(#[from] serde_json::Error),
}

impl Approval {
    pub(crate) fn from_frame(frame: Value) -> Result<Self, FrameError> {
        let frame: Frame = serde_json::from_value(frame)?;
        let Some(kind) = ApprovalKind::from_method(&frame.method) else {
            return Err(FrameError::NotAnApproval {
                id: frame.id,
                method: frame.method,
            });
        };
        let params: Params = serde_json::from_value(frame.params)?;
        Ok(Self {
            request_id: frame.id,
            kind,
            thread_id: params.thread_id,
            turn_id: params.turn_id,
            item_id: params.item_id,
            approval_id: params.approval_id,
            command: params.command,
            reason: params.reason,
            // File-change and permission requests carry no list. One answer
            // and one refusal are what every request admits.
            available_decisions: params
                .available_decisions
                .unwrap_or_else(|| vec![json!("accept"), json!("decline")]),
            permissions: params.permissions,
            since_ms: crate::claims::now_ms(),
            question_id: None,
        })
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
        if self.offers("acceptForSession") {
            "allow_once|allow_always|deny"
        } else {
            "allow_once|deny"
        }
    }

    fn offers(&self, decision: &str) -> bool {
        self.available_decisions.iter().any(|d| d == decision)
    }

    /// What the call touches, on one line: the text lands in a question file
    /// whose sections are lines, and the model wrote the command.
    pub(crate) fn summary(&self) -> String {
        let text = self
            .command
            .as_deref()
            .or(self.reason.as_deref())
            .unwrap_or(&self.item_id);
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.chars().count() <= SUMMARY_CHARS {
            return line;
        }
        let head: String = line.chars().take(SUMMARY_CHARS).collect();
        format!("{head}...")
    }

    /// The JSON-RPC `result` for `choice`, or the refusal.
    fn reply(&self, choice: Choice) -> Result<Value, ApprovalError> {
        let wanted = match choice {
            Choice::AllowOnce => "accept",
            Choice::AllowAlways => "acceptForSession",
            Choice::Deny => "decline",
        };
        if choice.grants() && !self.offers(wanted) {
            return Err(ApprovalError::NotOffered {
                choice: choice.as_str(),
                wanted,
                offered: self.offered(),
            });
        }
        Ok(match self.kind {
            ApprovalKind::Permissions => {
                // The response type has no null members, the request type does.
                let granted: serde_json::Map<String, Value> = match &self.permissions {
                    Some(Value::Object(asked)) if choice.grants() => asked
                        .iter()
                        .filter(|(_, profile)| !profile.is_null())
                        .map(|(key, profile)| (key.clone(), profile.clone()))
                        .collect(),
                    _ => serde_json::Map::new(),
                };
                json!({"permissions": granted, "scope": "turn"})
            }
            ApprovalKind::Command | ApprovalKind::FileChange => json!({"decision": wanted}),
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
        ThreadAsk {
            harness: "codex".to_string(),
            session_id: approval.thread_id.clone(),
            request_id: approval.request_id.to_string(),
            action: approval.kind.word().to_string(),
            resources: vec![approval.summary()],
            cwd: self.cwd.clone(),
            worker: Some(self.worker.clone()),
            user_rule: self.user_rule,
            evidence: Some(format!(
                "codex thread {}, turn {}, item {}; command {}; available decisions {}; a person answers it with: fno agent ask {} --answer {}",
                approval.thread_id,
                approval.turn_id,
                approval.item_id,
                json!(approval.command),
                json!(approval.available_decisions),
                self.worker,
                approval.answers()
            )),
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

fn read_record(path: &Path) -> Option<Record> {
    // Absent is the normal case, and an unreadable record costs one repeated
    // question, never an answer.
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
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
    /// When the wait ends in a denial; none without a lane to decide it.
    deadline: Option<Instant>,
}

/// The approvals one thread actor is holding.
pub(crate) struct Desk {
    lane: Option<ApprovalLane>,
    thread_id: String,
    held: Vec<Held>,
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
        Some(record_dir(&lane.home).join(format!("{}.json", self.thread_id)))
    }

    /// Take one server request frame off the wire and start deciding it.
    pub(crate) fn receive(&mut self, frame: Value) {
        let mut approval = match Approval::from_frame(frame) {
            Ok(approval) => approval,
            Err(error) => {
                let id = match &error {
                    FrameError::NotAnApproval { id, .. } => id.clone(),
                    FrameError::Parse(_) => Value::Null,
                };
                self.journal_failure(&id, &error.to_string());
                return;
            }
        };
        if self.held.iter().any(|h| h.approval.same_ask(&approval)) {
            return;
        }
        if let Some(at) = self.prior.iter().position(|p| p.same_ask(&approval)) {
            let asked = self.prior.swap_remove(at);
            approval.since_ms = asked.since_ms;
            approval.question_id = asked.question_id;
        }
        let deadline = self.lane.as_ref().map(|lane| {
            let waited = crate::claims::now_ms().saturating_sub(approval.since_ms);
            let waited = Duration::from_millis(waited.try_into().unwrap_or(0));
            Instant::now() + lane.hold.saturating_sub(waited)
        });
        if approval.question_id.is_none() {
            self.start_deciding(&approval);
        }
        self.held.push(Held { approval, deadline });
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
                self.write_record();
            }
            None => {
                if let Some(question_id) = question_id {
                    self.close_question(&question_id, "answered before it was filed");
                }
            }
        }
    }

    pub(crate) fn find(&self, id: &Value) -> Option<&Approval> {
        self.held
            .iter()
            .map(|h| &h.approval)
            .find(|approval| approval.request_id == *id)
    }

    /// The approval a person's `--answer` goes to: the one waiting longest.
    pub(crate) fn oldest(&self) -> Option<&Approval> {
        self.held.first().map(|h| &h.approval)
    }

    pub(crate) fn response(&self, id: &Value, choice: Choice) -> Result<String, ApprovalError> {
        let approval = self.find(id).ok_or(ApprovalError::NothingPending)?;
        let result = approval.reply(choice)?;
        Ok(json!({"id": id, "result": result}).to_string())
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

    pub(crate) fn turn_ended(&mut self, turn_id: &str) {
        self.settle("the turn ended", |approval| approval.turn_id == turn_id);
    }

    /// The connection is closing: no answer can leave through it any more.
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
        let Some(lane) = &self.lane else {
            return;
        };
        let (_, errors) = crate::backlog::question_sweep::close_questions(
            &crate::provider_cap::questions_path(&lane.home),
            &[(question_id.to_string(), reason.to_string())],
            crate::claims::now_ms() / 1000,
            "fno/codex-thread",
        );
        for error in errors {
            eprintln!("codex-approval: {error}");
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

/// The reason a person's own denial carries.
pub(crate) fn denied_note(approval: &Approval) -> String {
    format!(
        "The user denied this {} ({}). Do not retry it.",
        approval.kind.word(),
        approval.summary()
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
