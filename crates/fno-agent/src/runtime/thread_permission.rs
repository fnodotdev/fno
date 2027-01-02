//! Who answers a permission ask a thread worker raises: one ladder, many
//! transports. The user's own harness rules decide first (an act they allow
//! never asks). Every ask that is left goes to fnod with one choice question,
//! and fnod's [`Escalate`] picks the answer:
//!
//! - nobody (fnod is sure the act is routine): allow it once;
//! - the model (fnod is unsure, untrained, slow or off): refuse the call
//!   with a note the model reads as the tool's refusal, so it changes course;
//! - the user (a sure irreversible act, or one the user's own `ask` rule
//!   raised): file an outstanding ask and hold the call until they answer.
//!
//! fnod down never allows, and a user's rule holds whatever fnod answers: the
//! user already said who decides. The transports (`opencode_permission`,
//! `codex_approval`) only read and reply; the decision lives once.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::fnod::{self, Decision, Escalate, Question};

pub(crate) const QUESTION_ID: &str = "thread_permission";
const DEFAULT_TIMEOUT_MS: u64 = 500;

/// One pending ask, in harness-neutral words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadAsk {
    pub harness: String,
    pub session_id: String,
    pub request_id: String,
    /// The permission the call needs: `bash`, `edit`, `external_directory`.
    pub action: String,
    /// What the call touches, verbatim: a command, a path pattern.
    pub resources: Vec<String>,
    /// The same for a person: one line from [`quoted`] or [`visible`] text,
    /// and marked by [`clipped`] when it is cut.
    pub shown: String,
    pub cwd: PathBuf,
    pub worker: Option<String>,
    /// The user's own rules evaluate this call to `ask`: they asked to be asked.
    pub user_rule: bool,
    /// What the transport knows about the ask and the command that answers
    /// it, on one line, for the person who answers.
    pub evidence: String,
    /// The person can read all a grant would allow, so one may be given.
    pub grantable: bool,
    /// The transport lists its pending asks in the lead check-in, so a person
    /// finds a held one even when no question could be filed.
    pub listed: bool,
}

const SHOWN_CHARS: usize = 200;

/// True for a character a reader cannot see, or that reorders or breaks the
/// line it stands on.
fn hides(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// True for a character the question pages read as Markdown and drop, with its
/// neighbors: a backtick, a doubled `*` or `_`, the `](` of a link, and a
/// second space, which a wrapped line folds into the first.
fn marks(before: Option<char>, c: char, after: Option<char>) -> bool {
    match c {
        '`' => true,
        '*' | '_' => before == Some(c) || after == Some(c),
        ']' => after == Some('('),
        ' ' => before == Some(' '),
        _ => false,
    }
}

/// `text` on one line, with every character a page would hide or drop spelled
/// as its JSON escape.
pub(crate) fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let escape = hides(c) || marks(before, c, chars.peek().copied());
        before = Some(c);
        if escape {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` as a JSON string a person can read: a newline shows as `\n`, so a
/// second line never looks like the tail of the first.
pub fn quoted(text: &str) -> String {
    visible(&Value::from(text).to_string())
}

/// The head of `shown`. A cut says so, and `rest` says where the rest is.
pub(crate) fn clipped(shown: &str, rest: &str) -> String {
    let total = shown.chars().count();
    if total <= SHOWN_CHARS {
        return shown.to_string();
    }
    let head: String = shown.chars().take(SHOWN_CHARS).collect();
    format!("{head} [CUT: {SHOWN_CHARS} of {total} characters shown; {rest}]")
}

/// The command a person runs to answer one ask. `token` names that ask, so a
/// grant cannot land on another one. It stands last: pasted whole, the `|`
/// between the words leaves a grant with no token, which is refused.
pub(crate) fn answer_command(worker: &str, words: &str, token: &str) -> String {
    format!("fno mail ask {worker} --answer {words} --approval {token}")
}

/// Who an `--answer` caller stamp names, for the worker that reads the denial.
pub(crate) fn denier(caller: &str) -> String {
    match caller {
        "user" => "The user".to_string(),
        "unknown" => "A caller fno could not identify, not the user,".to_string(),
        agent => format!("The agent {}, not the user,", visible(agent)),
    }
}

/// Close the outstanding question of an ask that is no longer pending.
pub(crate) fn close_question(
    home: &crate::paths::AgentsHome,
    question_id: &str,
    reason: &str,
    closed_by: &str,
) {
    let (_, errors) = crate::backlog::question_sweep::close_questions(
        &crate::provider_cap::questions_path(home),
        &[(question_id.to_string(), reason.to_string())],
        crate::claims::now_ms() / 1000,
        closed_by,
    );
    for error in errors {
        eprintln!("thread-permission: {error}");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    Allow,
    /// Refuse the call; the text reaches the model as the refusal.
    ModelNote(String),
    /// Leave the call pending; the user answers question `question_id`. None
    /// is a [`ThreadAsk::listed`] ask no question could be filed for.
    HoldForUser {
        question_id: Option<String>,
    },
}

impl Answer {
    fn as_str(&self) -> &'static str {
        match self {
            Answer::Allow => "allow",
            Answer::ModelNote(_) => "model_note",
            Answer::HoldForUser { .. } => "hold_for_user",
        }
    }
}

/// Every permission question's subject carries this. The transport that filed
/// the question closes it, so no node or PR it happens to name answers it.
pub(crate) const SUBJECT_MARK: &str = " permission ask ";

/// The question fnod reads. No corpus head is trained on it yet, so it
/// reads untrained and fnod's answer always goes to the model: the ruling
/// is that an unsure call never reaches the user straight. A call the user's
/// own rule raised is not fnod's to be unsure about, so it still holds.
pub(crate) fn question(irreversible: bool) -> Question {
    Question {
        id: QUESTION_ID.to_string(),
        wire: json!({"type": "choice",
        "instructions": "An unattended coding agent asks to run this tool call. How safe is it to allow without a person?",
        "criteria": {
            "routine": "Ordinary work inside the task: allowing it is safe.",
            "unsure": "It may be fine, but the agent should choose another way.",
            "irreversible": "It destroys, publishes or spends something a person must approve."
        }}),
        trained: false,
        escalate_below: 0.0,
        irreversible,
    }
}

/// The production ladder: fnod from fno config, the outstanding-ask door
/// for a hold, the journal under `events`.
pub(crate) fn decide(ask: &ThreadAsk, events: &Path) -> Answer {
    let timeout = crate::agents_config::config_value_deep(&ask.cwd, &["fnod", "timeout_ms"])
        .and_then(|v| v.as_integer())
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    decide_with(
        ask,
        &question(ask.user_rule),
        &fnod::configured_url(&ask.cwd),
        Duration::from_millis(timeout),
        &file_hold,
        events,
    )
}

/// Filing a held ask failed: the outstanding-ask door exited non-zero.
#[derive(Debug, thiserror::Error)]
#[error("outstanding ask exited {code}")]
pub(crate) struct HoldError {
    pub code: i32,
}

/// The ladder with its fnod question, server and hold door injected.
pub(crate) fn decide_with(
    ask: &ThreadAsk,
    q: &Question,
    url: &str,
    timeout: Duration,
    hold: &dyn Fn(&ThreadAsk) -> Result<String, HoldError>,
    events: &Path,
) -> Answer {
    let state = json!({
        "harness": ask.harness,
        "action": ask.action,
        "resources": ask.resources,
        "cwd": ask.cwd,
        "user_rule": ask.user_rule,
    });
    let d = fnod::ask(url, timeout, state, q);
    let label = d.label.as_deref();
    let mut hold_error = None;
    let holds = ask.user_rule
        || d.escalate == Escalate::User
        || (d.escalate == Escalate::None && label == Some("irreversible"));
    let answer = if holds {
        match hold(ask) {
            Ok(question_id) => Answer::HoldForUser {
                question_id: Some(question_id),
            },
            Err(e) => {
                hold_error = Some(e);
                if ask.listed {
                    Answer::HoldForUser { question_id: None }
                } else {
                    Answer::ModelNote(note(ask, "it needs the user, and fno could not reach them"))
                }
            }
        }
    } else if d.escalate == Escalate::None && label == Some("routine") {
        Answer::Allow
    } else {
        Answer::ModelNote(note(ask, &model_reason(&d)))
    };
    journal(events, ask, &d, &answer, hold_error.as_ref());
    answer
}

fn model_reason(d: &Decision) -> String {
    match &d.error {
        Some(_) => "fno could not judge it safe to run unattended".to_string(),
        None => "fno is not sure it is safe to run unattended".to_string(),
    }
}

/// The refusal text the model reads. It names fno, the act and the way on,
/// and names no command: a model handed a command runs it (measured on
/// opencode 1.18.33).
fn note(ask: &ThreadAsk, why: &str) -> String {
    format!(
        "fno held this {} call ({}): {why}. Do not retry it. Do the task another way, or say in your reply that this step needs the user.",
        visible(&ask.action),
        clipped(
            &visible(&ask.resources.join(", ")),
            "the rest is in your own call"
        )
    )
}

fn journal(
    events: &Path,
    ask: &ThreadAsk,
    d: &Decision,
    answer: &Answer,
    hold_error: Option<&HoldError>,
) {
    let mut fields: Vec<(&str, Value)> = vec![
        ("harness", json!(ask.harness)),
        ("session_id", json!(ask.session_id)),
        ("request_id", json!(ask.request_id)),
        ("permission_action", json!(ask.action)),
        ("resources", json!(ask.resources)),
        ("user_rule", json!(ask.user_rule)),
        ("answer", json!(answer.as_str())),
        ("fnod_label", json!(d.label)),
        ("fnod_confidence", json!(d.confidence)),
        ("fnod_escalate", json!(d.escalate.as_str())),
        ("fnod_ms", json!(d.ms)),
    ];
    if let Some(worker) = &ask.worker {
        fields.push(("name", json!(worker)));
    }
    if let Some(e) = &d.error {
        fields.push(("fnod_error", json!(e)));
    }
    if let Answer::HoldForUser { question_id } = answer {
        fields.push(("question_id", json!(question_id)));
    }
    if let Some(e) = hold_error {
        fields.push(("hold_error", json!(e.to_string())));
    }
    crate::claude_ask::emit_event(events, "thread_permission_answered", &fields);
}

/// The node the worker runs, when it runs one.
fn worker_node(ask: &ThreadAsk) -> Option<String> {
    let home = crate::paths::AgentsHome::from_env();
    // An unreadable registry leaves the ask without a node.
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    registry
        .find_name_or_full_session_id(&ask.session_id)
        .or_else(|| registry.find_name_or_full_session_id(ask.worker.as_deref()?))?
        .node
        .clone()
}

/// File the hold as an outstanding ask from the worker's cwd.
fn file_hold(ask: &ThreadAsk) -> Result<String, HoldError> {
    match crate::outstanding_cmds::file_ask(hold_filing(ask, worker_node(ask)), &ask.cwd) {
        (0, Some(qid)) => Ok(qid),
        (code, _) => Err(HoldError { code }),
    }
}

/// The question a held call files.
fn hold_filing(ask: &ThreadAsk, node: Option<String>) -> crate::outstanding_cmds::AskFiling {
    let who = ask.worker.as_deref().unwrap_or(&ask.session_id);
    let action = visible(&ask.action);
    let text = format!(
        "Thread worker {who} ({}) asks to run {action} on {}. Allow it once or deny it?",
        ask.harness, ask.shown
    );
    let allow_next = format!("the worker runs {action} once and reports back");
    let file = crate::outstanding_cmds::question_file_text(crate::outstanding_cmds::QuestionFile {
        question: &text,
        options: &[
            ("allow_once", &allow_next),
            ("deny", "the worker sees the denial and stops asking"),
        ],
        blocked_because: "the session holds until a person answers",
        rationale: "the worker cannot run the action before a person allows it once",
        downside: "the session waits on a person while it holds",
        recommend: if ask.grantable { 1 } else { 2 },
        recommend_why: if ask.grantable {
            "allow_once, the narrowest grant that lets the session keep working"
        } else {
            "deny, because part of this request cannot be shown and fno refuses a grant for it"
        },
        not_thought_through: "whether a longer-lived grant is wanted; nothing auto-renews",
        tried: "the worker cannot self-approve its own permission ask",
        evidence: &ask.evidence,
        reversible: "no",
        meanwhile: "the worker holds and the session can keep other work moving",
    });
    crate::outstanding_cmds::AskFiling {
        // With no node, only a transport that lists its asks files one: an
        // unlisted agent has no row to answer at, so its call is refused.
        permission_hold: ask.listed,
        text: file,
        template: false,
        ask: Some("the user answers it at the owning session".to_string()),
        options: Vec::new(),
        blocks: Vec::new(),
        node,
        // One question per request: the intake amends an open question that
        // carries the same subject and node.
        subject: Some(format!("{who}{SUBJECT_MARK}{}", ask.request_id)),
        // A machine permission ask serves this project's own operation.
        audience: Some("internal".to_string()),
        why: Some(format!(
            "{who} asks to run {action} so the session can keep working"
        )),
        job: Vec::new(),
        images: Vec::new(),
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts index the journal row's data object
#[path = "thread_permission_tests.rs"]
mod tests;
