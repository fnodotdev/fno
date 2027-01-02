//! Turn provenance: which of a session's user-shaped transcript rows did a
//! person actually type?
//!
//! The classifier was promoted from [`crate::operator_turns`] (the inbox
//! queue's private skip rules) so a second consumer can share it:
//! `fno-agent intel` folds every transcript into per-session provenance
//! counters. The queue-facing [`classify`] keeps its exact signature and
//! reason names; [`classify_turn`] extends it with the bus join - a user turn
//! whose text equals a bus row body addressed to this session is relay, not
//! operator, which is the only rule that catches daemon nudges and raw slash
//! payloads injected without an `<fno_mail>` envelope.
//!
//! The harness contract also lives here: a [`TranscriptSource`] is a store
//! path, a session listing, and a turn reader, nothing more, so the fold
//! never branches on harness name after the source yields a turn.

use crate::mail_inject::contains_fno_mail_tag_anywhere;
use crate::provider::parse_command_token;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// `(prefix, reason)` matched against the reminder-stripped turn text, in
/// order. Every prefix is a harness-injected envelope a person cannot type.
/// A rule change here or in `classify_text` bumps `YOU_CACHE_VERSION`
/// (`backlog/you_threads.rs`): the You store caches classified turns.
pub(crate) const SKIP_RULES: &[(&str, &str)] = &[
    ("<command-name>", "command_invocation"),
    ("<command-message>", "command_invocation"),
    ("<local-command", "command_invocation"),
    ("<user_instructions>", "synthetic"),
    ("<environment_context>", "synthetic"),
    ("<task-notification>", "task_notification"),
    ("<bash-input>", "bash_echo"),
    ("<bash-stdout>", "bash_echo"),
    // Codex writes its stop-hook feedback, an invoked skill's body and a
    // `!` shell echo as user rows. Measured 2026-12-27 over a 30-day reach:
    // 5,607 hook rows, 283 skill bodies and 3 echoes walked as asks.
    ("<hook_prompt", "stop_hook"),
    ("<skill>", "skill_body"),
    ("<user_shell_command", "bash_echo"),
    ("[Request interrupted by user", "interrupt_marker"),
    (
        "This session is being continued from a previous conversation",
        "compaction_preamble",
    ),
    // When the summarized context held other people's artifact content, the
    // harness puts this tag and notice line ABOVE the continuation line, so
    // the rule above never sees its prefix. Measured: all 332 notice lines
    // across transcripts were followed by the continuation line.
    (
        "<artifact-content-authored-by-others/>",
        "compaction_preamble",
    ),
    (
        "The summarized conversation included Artifact content written by people other than you",
        "compaction_preamble",
    ),
    ("Another Claude session sent a message:", "teammate_message"),
    // The two provenance rules the queue never met: a cross-session message
    // is a teammate shape by another transport, and a keepalive ping is the
    // session's own cache warmer, not a person.
    ("<cross-session-message", "cross_session"),
    ("[cache-keepalive]", "keepalive"),
    // The daemon's restart notice, injected as a queued user row while the
    // session was away. Measured 29 of 29 occurrences verbatim across
    // transcripts, so the full boilerplate line is the prefix; a person
    // discussing the daemon never reproduces it.
    (
        "The claude daemon restarted to fix DNS. Continue your work from where you stopped.",
        "synthetic",
    ),
];

pub(crate) fn system_reminder_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?s)<system-reminder>.*?</system-reminder>").expect("valid pattern")
    })
}

/// The origin of a session record's `user_input`, `None` for any other row.
fn input_origin(obj: &Value) -> Option<&str> {
    if obj.get("type").and_then(Value::as_str) != Some("user_input") {
        return None;
    }
    obj.pointer("/data/origin").and_then(Value::as_str)
}

/// True for a row the transcript writes when a user (or mail) speaks: a claude
/// `type:"user"` row without a truthy `isMeta`, a codex payload message, or a
/// session record's `user_input` from the operator or mail.
pub(crate) fn is_user_turn(obj: &Value) -> bool {
    if obj.get("type").and_then(Value::as_str) == Some("user_input") {
        return matches!(input_origin(obj), Some("operator" | "mail"));
    }
    if obj.get("type").and_then(|v| v.as_str()) == Some("user") {
        return !json_truthy(obj.get("isMeta"));
    }
    match obj.get("payload") {
        Some(p) if p.is_object() => {
            p.get("type").and_then(|v| v.as_str()) == Some("message")
                && p.get("role").and_then(|v| v.as_str()) == Some("user")
        }
        _ => false,
    }
}

/// A claude `type:"user"` row carrying a truthy `isMeta`, or a `user_input`
/// record from a hook, skill or agent: user-shaped, but no person typed it.
pub(crate) fn is_meta_row(obj: &Value) -> bool {
    if obj.get("type").and_then(Value::as_str) == Some("user_input") {
        return !is_user_turn(obj);
    }
    obj.get("type").and_then(|v| v.as_str()) == Some("user") && json_truthy(obj.get("isMeta"))
}

pub(crate) fn json_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_none_or(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// The user-visible text of a row, `""` when it has none. Both content shapes
/// (string, block list) across the claude and codex row formats; a codex
/// payload wins when present. A `user_input` record's text is `data.text`.
pub(crate) fn turn_text(obj: &Value) -> String {
    if input_origin(obj).is_some() {
        return obj
            .pointer("/data/text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    let mut content = match obj.get("message") {
        Some(m) if m.is_object() => m.get("content"),
        _ => obj.get("content"),
    };
    if let Some(p) = obj.get("payload") {
        if p.is_object() {
            content = p.get("content");
        }
    }
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// A row's stamp as written: claude's `timestamp`, else a record's `ts`.
pub(crate) fn turn_stamp(obj: &Value) -> Option<&str> {
    ["timestamp", "ts"]
        .into_iter()
        .find_map(|k| obj.get(k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
}

/// RFC 3339 (Z or offset), else a naive stamp read as UTC: transcripts are
/// UTC by convention and a naive stamp must not skew by the local offset.
pub(crate) fn turn_ts_epoch(obj: &Value) -> Option<f64> {
    let t = turn_stamp(obj)?.trim();
    let secs = |ts: i64, micros: u32| ts as f64 + micros as f64 / 1_000_000.0;
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(t) {
        return Some(secs(dt.timestamp(), dt.timestamp_subsec_micros()));
    }
    if let Ok(nd) = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(secs(
            nd.and_utc().timestamp(),
            nd.and_utc().timestamp_subsec_micros(),
        ));
    }
    // A date-only stamp reads as midnight UTC, as Python's fromisoformat did.
    let date_only = chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))?;
    Some(secs(date_only.and_utc().timestamp(), 0))
}

/// A single-line slash command or `$fno:` command with flag-shaped args only.
/// A token ending in sentence punctuation means the turn carries prose, and
/// prose may carry a ruling. A filename dot is fine (over-counting is the
/// safe direction); `x-1.` is not.
pub(crate) fn is_bare_command(text: &str) -> bool {
    if text.contains('\n') {
        return false;
    }
    let mut parts = text.split_whitespace();
    let Some(first) = parts.next() else {
        return false;
    };
    if parse_command_token(first).is_none() {
        return false;
    }
    parts.all(is_arg_token)
}

fn is_arg_token(tok: &str) -> bool {
    if tok.is_empty() {
        return false;
    }
    let shaped = tok.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '.' | '_' | '/' | ':' | '@' | '%' | '+' | '=' | '~' | '-')
    });
    shaped
        && !matches!(
            tok.chars().last(),
            Some('.') | Some('?') | Some('!') | Some(';') | Some(',')
        )
}

/// What one turn text is: the cleaned operator text, an injected shape with
/// its reason name, or a bus row delivered into this session.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    Operator(String),
    Injected(&'static str),
    BusRow,
}

/// The text-level classifier both consumers share: mail envelopes first, then
/// the skip rules, then the bus join (before the bare-command check, because
/// the residual the join exists for IS raw slash payloads), then bare
/// commands. `bus` is `None` for the queue, which keeps today's behavior.
pub(crate) fn classify_text(text: &str, bus: Option<(&BusIndex, &str)>) -> Verdict {
    // Only a turn's FIRST line reads as a header (the locked design's
    // uncovered-case ruling): an operator quoting received mail must keep
    // counting as an operator turn. The injection door keeps the strict
    // any-line refusal; attribution and forgery are different contracts.
    let head = text.trim_start().lines().next().unwrap_or("");
    if contains_fno_mail_tag_anywhere(text)
        || crate::mail_header::is_header_line(head)
        || crate::mail_header::is_held_release_line(head)
    {
        return Verdict::Injected("fno_mail");
    }
    // The brevity trailer rides every fno spawn and dispatch prompt. A person
    // never types it, so a turn that carries it is machine input.
    if text.contains(crate::spawn_payload::BREVITY_MARKER) {
        return Verdict::Injected("relay_envelope");
    }
    let cleaned = system_reminder_re()
        .replace_all(text.trim(), "")
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return Verdict::Injected("no_user_text");
    }
    // A turn of pasted blocks with no typed words around them: pasted mail
    // hides its header behind the wrapper, and an empty block is no text.
    if let Some(reason) = paste_verdict(&cleaned) {
        return Verdict::Injected(reason);
    }
    if is_fno_relay(&cleaned) {
        return Verdict::Injected("relay_envelope");
    }
    for (prefix, reason) in SKIP_RULES {
        if cleaned.starts_with(prefix) {
            return Verdict::Injected(reason);
        }
    }
    if let Some((index, session)) = bus {
        if index.delivered_to(session, &cleaned) {
            return Verdict::BusRow;
        }
    }
    if is_bare_command(&cleaned) {
        return Verdict::Injected("bare_command");
    }
    Verdict::Operator(cleaned)
}

const PASTE_OPEN: &str = "<pasted_content";
const PASTE_CLOSE: &str = "</pasted_content";
const MAIL_CLOSES: [&str; 2] = ["</cross-session-message>", "</fno_mail>"];

/// A turn's pasted blocks and the text typed around them: `typed[i + 1]`
/// follows `pastes[i]`. The mux closes a block with its id
/// (`</pasted_content id="..">`), and an unclosed block runs to the end.
fn split_pastes(text: &str) -> (Vec<&str>, Vec<&str>, Vec<&str>) {
    let (mut pastes, mut typed, mut opens) = (Vec::new(), Vec::new(), Vec::new());
    let mut rest = text;
    while let Some(open) = rest.find(PASTE_OPEN) {
        typed.push(rest.get(..open).unwrap_or(""));
        let tag = rest.get(open..).unwrap_or("");
        let Some(body) = tag.find('>').and_then(|i| tag.get(i + 1..)) else {
            pastes.push("");
            opens.push("");
            return (pastes, typed, opens);
        };
        opens.push(
            tag.get(PASTE_OPEN.len()..tag.len() - body.len() - 1)
                .unwrap_or("")
                .trim(),
        );
        let Some(close) = body.find(PASTE_CLOSE) else {
            pastes.push(body);
            return (pastes, typed, opens);
        };
        pastes.push(body.get(..close).unwrap_or(""));
        let tail = body.get(close..).unwrap_or("");
        rest = tail.find('>').and_then(|i| tail.get(i + 1..)).unwrap_or("");
    }
    typed.push(rest);
    (pastes, typed, opens)
}

const MAIL_REPLY_LEAD: &str = "reply: fno mail reply --to ";

/// A header-format mail the mux cut into one or more pastes of one id: the
/// rest sits outside any block, and the whole ends on the reply line that
/// names the header's own mail id. Whitespace is ignored, because the cut
/// can fall inside that line.
fn is_split_header_mail(pastes: &[&str], opens: &[&str], tail: &str) -> bool {
    let Some(first) = pastes.first().map(|p| p.trim_start()) else {
        return false;
    };
    let head = first.lines().next().unwrap_or("");
    let same_id = opens
        .first()
        .is_some_and(|o| o.contains("id=") && opens.iter().all(|x| x == o));
    let squeeze = |s: &str| s.split_whitespace().collect::<String>();
    let whole = squeeze(&pastes.concat()) + &squeeze(tail);
    let reply_id = whole
        .rsplit_once(&squeeze(MAIL_REPLY_LEAD))
        .map(|(_, id)| id);
    same_id
        && crate::mail_header::is_header_line(head)
        && reply_id
            .is_some_and(|id| !id.is_empty() && head.split(['`', ' ']).any(|word| word == id))
}

fn is_pasted_mail(paste: &str) -> bool {
    let first = paste.trim_start().lines().next().unwrap_or("");
    crate::mail_header::is_header_line(first)
        || first.starts_with("<fno_mail")
        || first.starts_with("<cross-session-message")
}

/// Text after a mail paste the mux cut short (it caps a paste near 1 KiB):
/// the rest of the mail, ending on its close tag or a tail of it.
fn is_mail_overflow(typed: &str, paste: &str) -> bool {
    let typed = typed.trim_end();
    is_pasted_mail(paste)
        && MAIL_CLOSES.iter().any(|tag| {
            !paste.contains(tag)
                && (3..=tag.len()).any(|n| {
                    tag.get(tag.len() - n..)
                        .is_some_and(|end| typed.ends_with(end))
                })
        })
}

/// The skip reason for a turn of pasted blocks the operator typed no words
/// around: `pasted_mail` when a block is mail, `no_user_text` when every
/// block is empty. Typed words around any paste keep the turn.
fn paste_verdict(text: &str) -> Option<&'static str> {
    if !text.contains(PASTE_OPEN) {
        return None;
    }
    let (pastes, typed, opens) = split_pastes(text);
    let words = typed.iter().enumerate().any(|(i, t)| {
        let before = i.checked_sub(1).and_then(|p| pastes.get(p));
        let split_tail = i + 1 == typed.len() && is_split_header_mail(&pastes, &opens, t);
        !t.trim().is_empty()
            && !split_tail
            && !before.is_some_and(|paste| is_mail_overflow(t, paste))
    });
    if words {
        None
    } else if pastes.iter().any(|p| is_pasted_mail(p)) {
        Some("pasted_mail")
    } else if pastes.iter().all(|p| p.trim().is_empty()) {
        Some("no_user_text")
    } else {
        None
    }
}

/// fno's own words typed into a pane: a daemon arm's notice or retry
/// ("Automatic retry from the fno daemon pr-nudge arm, ...") and a lead's
/// `control:` handoff.
fn is_fno_relay(text: &str) -> bool {
    static DAEMON: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let daemon = DAEMON.get_or_init(|| {
        regex::Regex::new(r"^Automatic [a-z -]+ from the fno daemon\b").expect("valid pattern")
    });
    text.starts_with("control:") || daemon.is_match(text)
}

/// The queue-shaped verdict: the operator-shaped text of a turn, or its named
/// skip reason when it is not one. The skip reason names ARE the queue's
/// counters and must not drift.
pub(crate) fn classify(text: &str) -> Result<String, &'static str> {
    match classify_text(text, None) {
        Verdict::Operator(cleaned) => Ok(cleaned),
        Verdict::Injected(reason) => Err(reason),
        Verdict::BusRow => Err("bus_row"),
    }
}

/// Relay kinds: an agent or process speaking in a user-shaped row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) enum RelayKind {
    FnoMail,
    TeammateMessage,
    CrossSession,
    TaskNotification,
    BusRow,
    NativePeer,
}

impl RelayKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            RelayKind::FnoMail => "relay_fno_mail",
            RelayKind::TeammateMessage => "relay_teammate_message",
            RelayKind::CrossSession => "relay_cross_session",
            RelayKind::TaskNotification => "relay_task_notification",
            RelayKind::BusRow => "relay_bus_row",
            RelayKind::NativePeer => "relay_native_peer",
        }
    }
}

/// Harness kinds: the transcript's own machinery rendered user-shaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) enum HarnessKind {
    CommandInvocation,
    Synthetic,
    CompactionPreamble,
    BashEcho,
    InterruptMarker,
    StopHook,
    LoopWakeup,
    SkillBody,
}

impl HarnessKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            HarnessKind::CommandInvocation => "harness_command_invocation",
            HarnessKind::Synthetic => "harness_synthetic",
            HarnessKind::CompactionPreamble => "harness_compaction_preamble",
            HarnessKind::BashEcho => "harness_bash_echo",
            HarnessKind::InterruptMarker => "harness_interrupt_marker",
            HarnessKind::StopHook => "harness_stop_hook",
            HarnessKind::LoopWakeup => "harness_loop_wakeup",
            HarnessKind::SkillBody => "harness_skill_body",
        }
    }
}

/// The provenance of one user-shaped transcript row. Operator is witnessed:
/// the mux wrote an `operator_submit` row the fold bound to this turn.
/// Everything unshaped - a typed turn outside the mux, a seed prompt, a new
/// injected envelope - reads `unknown`, the residual's honest name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) enum Provenance {
    Operator,
    Relay(RelayKind),
    Harness(HarnessKind),
    Keepalive,
    Unknown,
}

impl Provenance {
    /// The counter name the fold reports; stable across runs and harnesses.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Provenance::Operator => "operator",
            Provenance::Relay(k) => k.label(),
            Provenance::Harness(k) => k.label(),
            Provenance::Keepalive => "keepalive",
            Provenance::Unknown => "unknown",
        }
    }

    /// Every counter the fold emits, including the ones that may stay zero.
    pub(crate) fn all_labels() -> Vec<&'static str> {
        let mut labels = vec![
            Provenance::Operator.label(),
            Provenance::Keepalive.label(),
            Provenance::Unknown.label(),
        ];
        labels.extend(
            [
                RelayKind::FnoMail,
                RelayKind::TeammateMessage,
                RelayKind::CrossSession,
                RelayKind::TaskNotification,
                RelayKind::BusRow,
                RelayKind::NativePeer,
            ]
            .into_iter()
            .map(RelayKind::label),
        );
        labels.extend(
            [
                HarnessKind::CommandInvocation,
                HarnessKind::Synthetic,
                HarnessKind::CompactionPreamble,
                HarnessKind::BashEcho,
                HarnessKind::InterruptMarker,
                HarnessKind::StopHook,
                HarnessKind::LoopWakeup,
                HarnessKind::SkillBody,
            ]
            .into_iter()
            .map(HarnessKind::label),
        );
        labels
    }
}

/// The provenance of one user-shaped transcript row, bus join included.
/// Callers pass only rows where [`is_user_turn`] or [`is_meta_row`] holds;
/// other row kinds are not turns.
pub(crate) fn classify_turn(obj: &Value, bus: &BusIndex, session: &str) -> Provenance {
    if !is_user_turn(obj) {
        return meta_kind(&turn_text(obj));
    }
    if obj
        .get("origin")
        .and_then(|o| o.get("kind"))
        .and_then(Value::as_str)
        == Some("peer")
        || input_origin(obj) == Some("mail")
    {
        // A native peer row (or a record's mail input) carries the verified
        // origin on the row itself; no chats row is ever minted for one, so it
        // cannot pass store-verified mail trust either. It is a teammate
        // speaking, never the operator.
        return Provenance::Relay(RelayKind::NativePeer);
    }
    match classify_text(&turn_text(obj), Some((bus, session))) {
        Verdict::Operator(_) => Provenance::Unknown,
        Verdict::Injected(reason) => kind_from_reason(reason),
        Verdict::BusRow => Provenance::Relay(RelayKind::BusRow),
    }
}

fn kind_from_reason(reason: &str) -> Provenance {
    match reason {
        "fno_mail" => Provenance::Relay(RelayKind::FnoMail),
        "teammate_message" => Provenance::Relay(RelayKind::TeammateMessage),
        "cross_session" => Provenance::Relay(RelayKind::CrossSession),
        "task_notification" => Provenance::Relay(RelayKind::TaskNotification),
        "keepalive" => Provenance::Keepalive,
        "bare_command" | "command_invocation" => {
            Provenance::Harness(HarnessKind::CommandInvocation)
        }
        "compaction_preamble" => Provenance::Harness(HarnessKind::CompactionPreamble),
        "bash_echo" => Provenance::Harness(HarnessKind::BashEcho),
        "interrupt_marker" => Provenance::Harness(HarnessKind::InterruptMarker),
        "stop_hook" => Provenance::Harness(HarnessKind::StopHook),
        "skill_body" => Provenance::Harness(HarnessKind::SkillBody),
        // synthetic, no_user_text, and any future reason: machine-shaped.
        _ => Provenance::Harness(HarnessKind::Synthetic),
    }
}

/// The kind of an `isMeta` row, read from its text prefix so the fold has a
/// counter for shapes `is_user_turn` drops today. They never count as
/// operator either way. Measured 2026-09-16 over 60 transcripts: stop-hook
/// feedback starts `Stop hook feedback:`, the loop self-wakeups say `lead
/// check-in` or `Check in on your territory`, skill bodies start `Base
/// directory for this skill`.
pub(crate) fn meta_kind(text: &str) -> Provenance {
    let t = text.trim_start();
    if t.starts_with("Stop hook feedback:") {
        Provenance::Harness(HarnessKind::StopHook)
    } else if t.starts_with("lead check-in") || t.starts_with("Check in on your territory") {
        Provenance::Harness(HarnessKind::LoopWakeup)
    } else if t.starts_with("Base directory for this skill") {
        Provenance::Harness(HarnessKind::SkillBody)
    } else {
        Provenance::Harness(HarnessKind::Synthetic)
    }
}

/// One bus row's join fields: the body a session receives, who sent it, and
/// the session it is addressed to (`meta.to_session`; the envelope `to` is a
/// mail handle, not a session id).
#[derive(Debug, Clone)]
pub(crate) struct BusRow {
    pub(crate) id: String,
    pub(crate) ts: String,
    pub(crate) from_session: Option<String>,
    pub(crate) to_session: Option<String>,
    pub(crate) body: String,
    pub(crate) words: usize,
}

/// The bus join index, built once per fold from `~/.fno/bus/messages.jsonl`
/// (or the `FNO_BUS_DIR` override, the one path bus readers share). An
/// unreadable or absent bus is an empty index: the join then matches nothing
/// and every row falls through to the text rules, which is today's behavior.
#[derive(Clone)]
pub(crate) struct BusIndex {
    rows: Vec<BusRow>,
}

impl BusIndex {
    /// A join-free index: fixtures and readers with no bus join (the wake
    /// meter classifies the lead's own transcript without one).
    pub(crate) fn empty() -> Self {
        BusIndex { rows: Vec::new() }
    }

    /// The live log plus every retained rotation segment
    /// (`messages.jsonl.1`, `.2`, ...): a relay row still inside the fold's
    /// window must not vanish because the bus rotated it out. Segments are
    /// read until one is missing, ten names max.
    pub(crate) fn load(path: &Path) -> Self {
        Self::load_segments(path, 10)
    }

    /// The live log plus at most `segments - 1` rotations: a reader that
    /// only joins recent turns reads the live segment alone.
    pub(crate) fn load_segments(path: &Path, segments: usize) -> Self {
        let mut raw = String::new();
        let mut missing = false;
        for suffix in ["", ".1", ".2", ".3", ".4", ".5", ".6", ".7", ".8", ".9"]
            .into_iter()
            .take(segments)
        {
            if missing {
                break;
            }
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("messages.jsonl");
            let segment = path
                .parent()
                .unwrap_or(Path::new("."))
                .join(format!("{file_name}{suffix}"));
            match std::fs::read_to_string(&segment) {
                Ok(text) => raw.push_str(&text),
                Err(_) => missing = true,
            }
        }
        let rows = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|row| {
                let body = row.get("body")?.as_str()?.to_string();
                if body.trim().is_empty() {
                    return None;
                }
                let to_session = row
                    .get("meta")
                    .and_then(|m| m.get("to_session"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let words = row
                    .get("word_count")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or_else(|| body.split_whitespace().count());
                Some(BusRow {
                    id: row
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    ts: row
                        .get("ts")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    from_session: row
                        .get("from_session")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    to_session,
                    body,
                    words,
                })
            })
            .collect();
        BusIndex { rows }
    }

    pub(crate) fn rows(&self) -> &[BusRow] {
        &self.rows
    }

    /// True when a row addressed to `session` has exactly this text as its
    /// body: the raw payload a transport typed into the pane on every
    /// harness, envelope or not.
    fn delivered_to(&self, session: &str, text: &str) -> bool {
        self.rows
            .iter()
            .any(|r| r.to_session.as_deref() == Some(session) && r.body.trim() == text.trim())
    }
}

/// One transcript file with its identity: the input a session listing hands
/// the fold. `session_id` is the id bus rows address (the claude filename
/// stem, the codex rollout uuid).
#[derive(Debug, Clone)]
pub(crate) struct SessionFile {
    pub(crate) path: PathBuf,
    pub(crate) session_id: String,
    pub(crate) mtime: u64,
    pub(crate) size: u64,
}

/// One user-shaped turn: the raw row (the classifier reads the envelope
/// shapes off it), its text, and its timestamp when the row carries one.
pub(crate) struct Turn {
    pub(crate) obj: Value,
    pub(crate) text: String,
    pub(crate) ts_epoch: Option<f64>,
}

/// The harness contract, explicit because the classifier must not know whose
/// file it reads: a harness is a store path, a session listing, and a turn
/// reader. No impl adds a classification rule: claude and footnote read
/// session records, codex reads its rollout rows, and pi, opencode and agy
/// render their stores as claude-shaped rows.
pub(crate) trait TranscriptSource {
    fn harness(&self) -> &'static str;
    /// Sessions whose transcript mtime falls inside the last `days` days;
    /// `days == 0` means no window.
    fn sessions(&self, days: u64) -> Vec<SessionFile>;
    /// One transcript's raw text: the default reads the file the listing
    /// named; a source whose store is not a plain file (opencode's sqlite)
    /// overrides it.
    fn read(&self, file: &SessionFile) -> String {
        std::fs::read_to_string(&file.path).unwrap_or_default()
    }
    /// The user-shaped turns (typed, meta, or relayed) of one transcript's
    /// raw text. Takes the raw bytes, not a path: the fold reads each file
    /// once and every parser works from that single read.
    fn turns(&self, raw: &str) -> Vec<Turn>;
    /// Tool calls the assistant made, in the harness's own row shape, from
    /// the same raw text.
    fn tool_uses(&self, raw: &str) -> usize;

    /// Activity counters (tokens, lines, tool errors, extensions, aborted
    /// turns, assistant timestamps) from the same raw text. A source with no
    /// parser returns `None`, and its report fields read null, never 0.
    fn activity(&self, _raw: &str) -> Option<crate::session_activity::Activity> {
        None
    }

    /// Whether this source's token counts are one running total (a codex
    /// token_count row replaces the previous total) instead of a per-pass
    /// sum a rollup merges additively.
    fn tokens_cumulative(&self) -> bool {
        false
    }
}

pub(crate) fn within_window(mtime: u64, days: u64, now: u64) -> bool {
    days == 0 || now.saturating_sub(mtime) <= days * 86_400
}

/// True when a session's recorded cwd sits under one of the project roots.
/// `None` roots is every project (true); `Some(roots)` is true only when the
/// cwd is present and component-wise under a root. A session with no cwd
/// reports only when every project is in scope.
pub(crate) fn in_roots(cwd: Option<&Path>, roots: Option<&[PathBuf]>) -> bool {
    match roots {
        None => true,
        Some(roots) => match cwd {
            Some(cwd) => roots.iter().any(|root| cwd.starts_with(root)),
            None => false,
        },
    }
}

/// The claude transcript store: `<projects>/<cwd-slug>/*.jsonl`. The
/// projects root is resolved once by the caller (via
/// [`crate::claude_drive::claude_projects_dir`]) and injected, so the fold
/// reads the store `resume`/`adopt` already resolve and tests never mutate
/// process env. `roots` scopes the listing to the requested projects and
/// their worktrees (every slug dir, then each transcript's own cwd row);
/// `None` reads every project.
pub(crate) struct ClaudeSource {
    pub(crate) projects_dir: PathBuf,
    pub(crate) roots: Option<Vec<PathBuf>>,
}

impl ClaudeSource {
    fn session_dirs(&self) -> Vec<PathBuf> {
        let base = self.projects_dir.clone();
        let Some(roots) = &self.roots else {
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            return dirs;
        };
        // Worktree sessions live in sibling slug dirs: the project's own
        // slug, that slug plus a suffix (`<slug>--claude-worktrees-*`), and
        // an external worktree root's slug. A dir matching any root's slug,
        // exactly or as a `-`-suffixed form, stays in the listing; the
        // transcript's own cwd row decides in `sessions`.
        let mut slugs: Vec<String> = roots
            .iter()
            .map(|root| crate::claude_ask::claude_cwd_slug(root))
            .collect();
        slugs.sort();
        slugs.dedup();
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                slugs.iter().any(|slug| {
                    name == slug.as_str()
                        || name.len() > slug.len() && name.starts_with(&format!("{slug}-"))
                })
            })
            .collect();
        dirs.sort();
        dirs
    }
}

impl TranscriptSource for ClaudeSource {
    fn harness(&self) -> &'static str {
        "claude"
    }

    fn sessions(&self, days: u64) -> Vec<SessionFile> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut out = Vec::new();
        for dir in self.session_dirs() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if !within_window(mtime, days, now) {
                    continue;
                }
                if let Some(roots) = &self.roots {
                    let row_cwd = first_cwd_row(&path);
                    let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    let keep = match row_cwd.as_deref() {
                        Some(cwd) => in_roots(Some(Path::new(cwd)), Some(roots)),
                        None => roots
                            .iter()
                            .any(|r| crate::claude_ask::claude_cwd_slug(r) == dir_name),
                    };
                    if !keep {
                        continue;
                    }
                }
                let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                out.push(SessionFile {
                    session_id: name.to_string(),
                    path: path.clone(),
                    mtime,
                    size: meta.len(),
                });
            }
        }
        out.sort_by(|a, b| b.mtime.cmp(&a.mtime));
        out
    }

    /// Read through the record adapter. Every user row names its type
    /// `"user"`, so lines without that word cannot hold a turn.
    fn turns(&self, raw: &str) -> Vec<Turn> {
        record_turns(crate::claude_records::records(
            raw.lines().filter(|l| l.contains("\"user\"")),
        ))
    }

    fn tool_uses(&self, raw: &str) -> usize {
        record_tool_uses(crate::claude_records::records(
            raw.lines().filter(|l| l.contains("\"tool_use\"")),
        ))
    }

    fn activity(&self, raw: &str) -> Option<crate::session_activity::Activity> {
        Some(crate::session_activity::claude_activity(raw))
    }
}

pub(crate) const SUBAGENT_DIR: &str = "subagents";

/// The claude subagent transcripts: `<projects>/<slug>/<session>/subagents/*.jsonl`.
/// Thousands pile up and finish within a day, so the listing keeps only files
/// touched inside `max_age_days`; the fold drops the cursor of a file that left it.
pub(crate) struct ClaudeSubagentSource {
    pub(crate) projects_dir: PathBuf,
    pub(crate) max_age_days: u64,
}

impl TranscriptSource for ClaudeSubagentSource {
    fn harness(&self) -> &'static str {
        "claude"
    }

    fn sessions(&self, days: u64) -> Vec<SessionFile> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let window = if days == 0 {
            self.max_age_days
        } else {
            days.min(self.max_age_days)
        };
        // `file_type` reads the directory entry itself, with no stat per child.
        let subdirs = |dir: &Path| -> Vec<PathBuf> {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect()
        };
        let mtime_of = |meta: &std::fs::Metadata| {
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0)
        };
        let mut out = Vec::new();
        for slug in subdirs(&self.projects_dir) {
            for session in subdirs(&slug) {
                let dir = session.join(SUBAGENT_DIR);
                // A file's creation bumps its directory's mtime, so a quiet
                // directory holds no new file. The fold stats the files that
                // still hold a cursor, which an append reaches without it.
                let Ok(dir_meta) = std::fs::metadata(&dir) else {
                    continue;
                };
                if !within_window(mtime_of(&dir_meta), window, now) {
                    continue;
                }
                let Ok(read) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in read.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                        continue;
                    }
                    let Ok(meta) = std::fs::metadata(&path) else {
                        continue;
                    };
                    let mtime = mtime_of(&meta);
                    let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if !within_window(mtime, window, now) {
                        continue;
                    }
                    out.push(SessionFile {
                        session_id: name.to_string(),
                        path: path.clone(),
                        mtime,
                        size: meta.len(),
                    });
                }
            }
        }
        out.sort_by(|a, b| b.mtime.cmp(&a.mtime));
        out
    }

    fn turns(&self, raw: &str) -> Vec<Turn> {
        record_turns(crate::claude_records::records(
            raw.lines().filter(|l| l.contains("\"user\"")),
        ))
    }

    fn tool_uses(&self, raw: &str) -> usize {
        record_tool_uses(crate::claude_records::records(
            raw.lines().filter(|l| l.contains("\"tool_use\"")),
        ))
    }
}

/// True for a transcript path the fold read from a subagent directory.
pub(crate) fn is_subagent_path(path: &str) -> bool {
    path.contains(&format!("/{SUBAGENT_DIR}/"))
}

/// The user-shaped turns of session records: every `user_input`, the row
/// the classifier reads as typed, relayed or meta by its origin.
pub(crate) fn record_turns(records: impl IntoIterator<Item = Value>) -> Vec<Turn> {
    records
        .into_iter()
        .filter(|r| input_origin(r).is_some())
        .map(|obj| {
            let text = turn_text(&obj);
            let ts_epoch = turn_ts_epoch(&obj);
            Turn {
                obj,
                text,
                ts_epoch,
            }
        })
        .collect()
}

/// Tool calls in session records: one `tool_call` each.
pub(crate) fn record_tool_uses(records: impl IntoIterator<Item = Value>) -> usize {
    records
        .into_iter()
        .filter(|r| r.get("type").and_then(Value::as_str) == Some("tool_call"))
        .count()
}

/// The user-shaped turns of a claude-shaped JSONL text: rows where
/// [`is_user_turn`] or [`is_meta_row`] holds. The pi, opencode and agy
/// sources render their stores into this shape so the classifier runs with
/// no new rule; claude and footnote read session records instead.
pub(crate) fn claude_shaped_turns(raw: &str) -> Vec<Turn> {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|obj| is_user_turn(obj) || is_meta_row(obj))
        .map(|obj| {
            let text = turn_text(&obj);
            let ts_epoch = turn_ts_epoch(&obj);
            Turn {
                obj,
                text,
                ts_epoch,
            }
        })
        .collect()
}

/// Tool calls in the claude row shape (`message.content[].type ==
/// "tool_use"`), shared with the opencode render.
pub(crate) fn claude_shaped_tool_uses(raw: &str) -> usize {
    raw.lines()
        .filter(|line| line.contains("\"tool_use\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|row| {
            row.get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array())
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use"))
                        .count()
                })
                .unwrap_or(0)
        })
        .sum()
}

/// The first JSONL row's string `cwd` field. The head of the file decides
/// which project a transcript belongs to; rows before the first cwd-carrying
/// row are skipped.
pub(crate) fn first_cwd_row(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    use std::io::BufRead;
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else {
            return None;
        };
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(cwd) = row
            .get("cwd")
            .or_else(|| row.pointer("/payload/cwd"))
            .and_then(|v| v.as_str())
        {
            return Some(cwd.to_string());
        }
    }
    None
}

/// The codex transcript store: `$CODEX_HOME/sessions` rollout files through
/// [`crate::codex_store`], the listing liveness already walks. `sessions_dir`
/// is the injected root (None resolves the env home); tests pin a fixture
/// directory instead of mutating process env. `roots` scopes the listing to
/// the requested projects (each rollout's session metadata cwd decides);
/// `None` reads every project, and a rollout whose session metadata carries
/// no cwd reports only then.
pub(crate) struct CodexSource {
    pub(crate) sessions_dir: Option<PathBuf>,
    pub(crate) roots: Option<Vec<PathBuf>>,
}

/// The user-shaped turns of one codex rollout's raw text, the free function
/// behind [`CodexSource::turns`] so the check-in's transcript readers fold
/// codex rows without constructing a source.
pub(crate) fn codex_shaped_turns(raw: &str) -> Vec<Turn> {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(is_user_turn)
        .map(|obj| {
            let text = turn_text(&obj);
            let ts_epoch = turn_ts_epoch(&obj);
            Turn {
                obj,
                text,
                ts_epoch,
            }
        })
        .collect()
}

/// The rollout uuid: the 36-char id after the last `-` in
/// `rollout-<ts>-<uuid>.jsonl`. A name that does not end in one falls back to
/// the whole stem, which still sorts and reports, just unjoinable to mail.
pub(crate) fn rollout_session_id(stem: &str) -> String {
    if stem.len() > 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.bytes().filter(|b| *b == b'-').count() == 4 {
            return tail.to_string();
        }
    }
    stem.to_string()
}

/// One rollout's session metadata, from its first line: the authoritative
/// session id and the cwd the session ran in. Codex treats the metadata row
/// as the identity, so a filename uuid that disagrees with it loses.
fn rollout_meta(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(file) = std::fs::File::open(path) else {
        return (None, None);
    };
    use std::io::BufRead;
    let first = std::io::BufReader::new(file)
        .lines()
        .next()
        .and_then(|l| l.ok());
    let Some(first) = first else {
        return (None, None);
    };
    let Ok(row) = serde_json::from_str::<Value>(&first) else {
        return (None, None);
    };
    let meta = row.get("payload");
    let id = meta
        .and_then(|p| p.get("session_id").or_else(|| p.get("id")))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let cwd = meta
        .and_then(|p| p.get("cwd"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (id, cwd)
}

impl TranscriptSource for CodexSource {
    fn harness(&self) -> &'static str {
        "codex"
    }

    fn sessions(&self, days: u64) -> Vec<SessionFile> {
        crate::codex_store::codex_sessions(self.sessions_dir.as_deref(), days)
            .into_iter()
            .filter_map(|s| {
                let (meta_id, meta_cwd) = rollout_meta(&s.path);
                if !in_roots(meta_cwd.as_deref().map(Path::new), self.roots.as_deref()) {
                    return None;
                }
                Some(SessionFile {
                    session_id: meta_id.unwrap_or(s.session_id),
                    path: s.path,
                    mtime: s.mtime_secs,
                    size: s.size,
                })
            })
            .collect()
    }

    fn turns(&self, raw: &str) -> Vec<Turn> {
        codex_shaped_turns(raw)
    }

    fn tool_uses(&self, raw: &str) -> usize {
        raw.lines()
            .filter(|line| line.contains("_call\""))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|row| {
                let t = row
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(|t| t.as_str());
                t == Some("function_call") || t == Some("custom_tool_call")
            })
            .count()
    }

    fn activity(&self, raw: &str) -> Option<crate::session_activity::Activity> {
        Some(crate::session_activity::codex_activity(raw))
    }

    fn tokens_cumulative(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "provenance_tests.rs"]
mod tests;
