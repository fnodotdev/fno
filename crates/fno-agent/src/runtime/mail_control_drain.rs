//! Control-mail landing at the tool boundary: the `mail-inject
//! --control-drain` mode.
//!
//! The recipient-side half of the control lane. A control body that demoted
//! durable waits on `notify-self`, which fires only at a prompt boundary; a
//! worker holding one long turn never reaches one. The PreToolUse hook runs
//! this command at every tool call instead, gated on the sender-stamped pending
//! flags so a clean tool call pays three stat calls.
//!
//! The scan ports the Python bus read semantics it replaces
//! (`fno.bus.log.is_deliverable`, `withdrawn_ids`, the `scan_unread` cursor
//! position, the transcript-presence dedup, and the defang): a control row
//! (withdraw tombstone, landed receipt) is never inbox content; a hosted or
//! typed row is bytes already delivered and drains as a skip; a tombstone
//! retracts its target only when both came from the same sender to the same
//! address; a transcript read failure prints everything rather than risking
//! a drop. Ordinary mail is untouched: the lane positions at its own
//! `control:<form>` cursors and advances nothing the prompt boundary reads.

use serde_json::{json, Value};
use std::io::BufRead as _;
use std::path::{Path, PathBuf};

pub(crate) use crate::bus_read::{
    deliverable, landed_ids, read_cursor_file, withdrawn_ids, WITHDRAW_KIND,
};

pub struct DrainArgs {
    pub bus_dir: PathBuf,
    pub session: String,
}

pub fn parse_args(rest: &[String]) -> Result<DrainArgs, String> {
    let mut bus_dir: Option<PathBuf> = None;
    let mut session: Option<String> = None;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bus-dir" => {
                bus_dir = Some(PathBuf::from(
                    it.next().ok_or("--bus-dir needs a path")?.as_str(),
                ))
            }
            "--session" => {
                session = Some(it.next().ok_or("--session needs an id")?.clone());
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(DrainArgs {
        bus_dir: bus_dir.ok_or("--bus-dir is required")?,
        session: session.ok_or("--session is required")?,
    })
}

/// The mailbox form one session answers to: its full id. A short head two
/// sessions can share never drains here.
fn address_forms(session: &str) -> Vec<String> {
    vec![crate::spawn_context::session_identity_key(session)]
}

fn flag_path(bus_dir: &Path, form: &str) -> PathBuf {
    bus_dir.join("control-pending").join(format!("{form}.flag"))
}

/// Stamp `recipient`'s pending-control flag so the PreToolUse hook's cheap
/// gate (`tool_boundary_due`, `drain`'s own check) finds something to drain
/// at the next tool call, same contract the Python `mark_control_pending`
/// carried before the mail-send door moved to Rust. Best-effort: a write
/// failure degrades to prompt-boundary delivery, never a loss, so it is
/// swallowed.
pub(crate) fn mark_control_pending(bus_dir: &Path, recipient: &str) {
    for form in address_forms(recipient) {
        let path = flag_path(bus_dir, &form);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, b"").ok();
    }
}

fn cursor_path(bus_dir: &Path, form: &str) -> PathBuf {
    bus_dir.join("cursors").join(format!("control:{form}.json"))
}

fn read_cursor(bus_dir: &Path, form: &str) -> Option<String> {
    let text = std::fs::read_to_string(cursor_path(bus_dir, form)).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("last_seen_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Unread, deliverable mail addressed to `name`, oldest first, positioned
/// after `name`'s main cursor (`bus.cursor.scan_unread`; the cursor filename
/// IS the address). An absent, corrupt or rotated-out cursor rescans the
/// whole retained log.
pub(crate) fn unread_messages<'a>(bus_dir: &Path, msgs: &'a [Value], name: &str) -> Vec<&'a Value> {
    unread_messages_excluding(bus_dir, msgs, name, &[])
}

/// The same scan with `scan_unread`'s sender exclusion: a `to_kind=project`
/// broadcast read drops rows whose `from` name or `from_session` matches, so
/// a project member never drains its own broadcast back.
pub(crate) fn unread_messages_excluding<'a>(
    bus_dir: &Path,
    msgs: &'a [Value],
    name: &str,
    exclude_from: &[String],
) -> Vec<&'a Value> {
    let cursor = std::fs::read_to_string(bus_dir.join("cursors").join(format!("{name}.json")))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| {
            v.get("last_seen_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    // Hosted-send parity with `bus.cursor.scan_unread`: a hosted receipt
    // supersedes the staged twin sharing its id (the receipt proves the
    // inject confirmed, so the transcript already carries the body), and
    // rows dedupe one per id, first in log order wins, before the cursor
    // walk. A typed receipt never supersedes: pane bytes are not proven
    // consumed, so the staged row stays the recovery path.
    let superseded: std::collections::HashSet<&str> = msgs
        .iter()
        .filter(|m| m.get("delivery").and_then(Value::as_str) == Some("hosted"))
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .collect();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let deduped: Vec<&Value> = msgs
        .iter()
        .filter(|m| {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            seen.insert(id)
        })
        .collect();
    let after = cursor.and_then(|id| {
        deduped
            .iter()
            .position(|m| m.get("id").and_then(Value::as_str) == Some(id.as_str()))
    });
    let withdrawn = withdrawn_ids(msgs);
    deduped
        .iter()
        .enumerate()
        .filter(|(i, m)| {
            after.is_none_or(|pos| *i > pos)
                && m.get("to").and_then(Value::as_str) == Some(name)
                && deliverable(m)
                && m.get("id").and_then(Value::as_str).is_some_and(|id| {
                    !id.is_empty() && !withdrawn.contains(id) && !superseded.contains(id)
                })
                && !excluded_sender(m, exclude_from)
        })
        .map(|(_, m)| *m)
        .collect()
}

/// The `scan_unread` exclusion: a row is dropped when its `from` name or its
/// `from_session` matches the set (a direct address is never a self-echo, so
/// by-name reads pass an empty set).
fn excluded_sender(m: &Value, exclude_from: &[String]) -> bool {
    if exclude_from.is_empty() {
        return false;
    }
    let from = m.get("from").and_then(Value::as_str);
    let session = m.get("from_session").and_then(Value::as_str);
    exclude_from
        .iter()
        .any(|x| Some(x.as_str()) == from || Some(x.as_str()) == session)
}

pub(crate) fn unread_count(bus_dir: &Path, msgs: &[Value], name: &str) -> usize {
    unread_messages(bus_dir, msgs, name).len()
}

fn write_cursor(bus_dir: &Path, form: &str, msg_id: &str) {
    let path = cursor_path(bus_dir, form);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = json!({"last_seen_id": msg_id, "ts": crate::graph_store::now_isoformat()});
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, format!("{payload}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub(crate) fn is_control(body: &str) -> bool {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|first| first.to_lowercase().starts_with("control:"))
}

/// Every delivered-mail id in the session's own transcript - the middle
/// token of a header line, or the `id` of an old `<fno_mail id="...">` tag -
/// or None when the transcript cannot be resolved or read (print-everything
/// posture).
#[derive(serde::Deserialize)]
struct TranscriptRecord {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    payload: Option<TranscriptPart>,
    #[serde(default)]
    attachment: Option<TranscriptPart>,
}

#[derive(serde::Deserialize)]
struct TranscriptPart {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

struct TranscriptEvidence {
    ids: std::collections::HashSet<String>,
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
}

fn transcript_path(projects_base: &Path, session: &str) -> Option<PathBuf> {
    crate::claude_drive::find_transcript_in(projects_base, session)
        .or_else(|| crate::codex_store::codex_rollout_path(None, session))
}

/// A line's `"timestamp":"..."` value read by substring, not a full parse:
/// the non-strict scan's whole point is one string search per line, and
/// this keeps that bound while still giving the bounded-tail caller below
/// the window's earliest moment.
fn line_timestamp(line: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let rest = line.split_once("\"timestamp\":\"")?.1;
    let value = rest.split('"').next()?;
    chrono::DateTime::parse_from_rfc3339(value).ok()
}

fn scan_transcript(path: &Path, limit: Option<u64>, strict: bool) -> Option<TranscriptEvidence> {
    use std::io::{Seek, SeekFrom};
    let file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let offset = limit.map_or(0, |n| length.saturating_sub(n));
    let mut reader = std::io::BufReader::new(file);
    reader.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::new();
    if offset > 0 {
        reader.read_until(b'\n', &mut bytes).ok()?;
    }
    let mut evidence = TranscriptEvidence {
        ids: Default::default(),
        since: None,
    };
    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes).ok()? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&bytes);
        // Non-strict tracks the window's earliest moment from every line
        // (matched or not): `present_mail_ids_since` below needs it
        // regardless of match, to know how far back it has read. Strict
        // mode already deserializes every row, so it keeps reading the
        // field off that parse rather than a second, looser pass over the
        // same bytes.
        if !strict && evidence.since.is_none() {
            evidence.since = line_timestamp(&line);
        }
        let (reached, developer) = if strict {
            let record = serde_json::from_str::<TranscriptRecord>(&line).ok()?;
            if evidence.since.is_none() {
                evidence.since = record
                    .timestamp
                    .as_deref()
                    .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
            }
            let developer = record.kind == "response_item"
                && record
                    .payload
                    .as_ref()
                    .is_some_and(|p| p.role.as_deref() == Some("developer"));
            let reached = record.kind == "user"
                || (record.kind == "attachment"
                    && record.attachment.as_ref().is_some_and(|p| {
                        matches!(
                            p.kind.as_deref(),
                            Some("hook_additional_context" | "queued_command")
                        )
                    }))
                || (matches!(record.kind.as_str(), "response_item" | "event_msg")
                    && record.payload.as_ref().is_some_and(|p| {
                        p.role.as_deref() == Some("user")
                            || p.kind.as_deref() == Some("user_message")
                    }));
            (reached, developer)
        } else {
            if !line.contains("<fno_mail")
                && !line.contains("--- from ")
                && !line.contains(" · ")
                && !line.contains(", ids ")
            {
                continue;
            }
            (true, false)
        };
        if !reached && !developer {
            continue;
        }
        for seg in line.split(['\n', '"']).flat_map(|s| s.split("\\n")) {
            let id = if developer {
                rendered_id(seg)
            } else {
                crate::mail_header::delivered_msg_id(seg).or_else(|| rendered_id(seg))
            };
            if let Some(id) = id {
                evidence.ids.insert(id);
            }
            for id in crate::mail_header::held_release_fold_ids(seg) {
                evidence.ids.insert(id);
            }
        }
        if reached && line.contains("<fno_mail") {
            let unescaped = line.replace("\\\"", "\"");
            let mut rest = unescaped.as_str();
            while let Some(pos) = rest.find("<fno_mail") {
                rest = rest.get(pos..)?;
                let end = rest
                    .find('>')
                    .map(|e| e.min(400))
                    .unwrap_or(400)
                    .min(rest.len());
                let (tag, tail) = rest.split_at_checked(end)?;
                if let Some(id) = tag.split("id=\"").nth(1).and_then(|s| s.split('"').next()) {
                    evidence.ids.insert(id.to_string());
                }
                rest = tail;
            }
        }
    }
    Some(evidence)
}

pub(crate) fn model_present_mail_ids(
    projects_base: &Path,
    session: &str,
) -> Option<std::collections::HashSet<String>> {
    scan_transcript(&transcript_path(projects_base, session)?, None, true).map(|e| e.ids)
}

/// The initial tail window `present_mail_ids_since` reads, doubled on a
/// miss: a transcript can grow past 400 MB on a long session, and an
/// unbounded whole-file read of it can take tens of seconds -- longer than
/// a hook has to answer, so the read is cut off before it ever prints or
/// acknowledges and mail queues up unread.
const PRESENT_IDS_INITIAL_TAIL_BYTES: u64 = 2 * 1024 * 1024;

/// Hard byte cap on how far the window widens. An oldest-unread `since`
/// days old can sit past any real doubling bound, and falling back to a
/// full scan there is the exact unbounded cost this function exists to
/// avoid. Past this cap the scan stops and reports whatever it found: a
/// message older than the cap's reach reads as not-yet-seen and may render
/// again, which is the safe direction -- a mail shown twice costs a repeat,
/// a mail never shown costs a lost reply.
const PRESENT_IDS_MAX_TAIL_BYTES: u64 = 32 * 1024 * 1024;

/// `present_mail_ids`, bounded to the window that could possibly hold a
/// delivery of mail no older than `since` (normally the oldest still-unread
/// message's own `ts`): nothing can be delivered before it was sent, so a
/// window whose earliest line already reads at or before `since` is
/// complete for this purpose. Starts at [`PRESENT_IDS_INITIAL_TAIL_BYTES`]
/// and doubles until that holds, the whole file has been read, or
/// [`PRESENT_IDS_MAX_TAIL_BYTES`] is reached -- whichever comes first.
/// `since: None` keeps the unbounded read, for a caller with no timestamp
/// to bound by.
pub(crate) fn present_mail_ids_since(
    projects_base: &Path,
    session: &str,
    since: Option<&str>,
) -> Option<std::collections::HashSet<String>> {
    let path = crate::claude_drive::find_transcript_in(projects_base, session)?;
    let Some(since) = since.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else {
        return scan_transcript(&path, None, false).map(|e| e.ids);
    };
    let length = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let mut tail = PRESENT_IDS_INITIAL_TAIL_BYTES;
    loop {
        if tail >= length {
            return scan_transcript(&path, None, false).map(|e| e.ids);
        }
        let evidence = scan_transcript(&path, Some(tail), false)?;
        if evidence.since.is_some_and(|earliest| earliest <= since) {
            return Some(evidence.ids);
        }
        if tail >= PRESENT_IDS_MAX_TAIL_BYTES {
            return Some(evidence.ids);
        }
        tail = tail.saturating_mul(2).min(PRESENT_IDS_MAX_TAIL_BYTES);
    }
}

/// The earliest `ts` across `msgs`, parsed as RFC3339: the bound
/// `present_mail_ids_since` needs, since nothing can show as already
/// delivered before the oldest message a caller still needs to check.
pub(crate) fn earliest_ts<'a>(msgs: impl IntoIterator<Item = &'a Value>) -> Option<String> {
    msgs.into_iter()
        .map(|m| crate::bus_read::str_field(m, "ts"))
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|dt| (dt, s.to_string()))
        })
        .min_by_key(|(dt, _)| *dt)
        .map(|(_, s)| s)
}

/// Hosted receipts are retried only after a bounded transcript proves absence.
pub(crate) fn recoverable_hosted<'a>(
    bus_dir: &Path,
    msgs: &'a [Value],
    session: &str,
    projects_base: &Path,
) -> Vec<&'a Value> {
    #[derive(serde::Deserialize)]
    struct Receipt {
        #[serde(default)]
        meta: Option<ReceiptMeta>,
    }
    #[derive(serde::Deserialize)]
    struct ReceiptMeta {
        #[serde(default)]
        to_session: Option<String>,
    }
    let empty = Vec::new();
    if !session
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return empty;
    }
    let path = bus_dir
        .join("cursors")
        .join(format!("{session}.hosted-recovery-start"));
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return empty;
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        use std::io::Write as _;
        if file
            .write_all(chrono::Utc::now().to_rfc3339().as_bytes())
            .is_err()
        {
            return empty;
        }
    }
    let Some(start) = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.trim()).ok())
    else {
        return empty;
    };
    let hosted: std::collections::HashSet<&str> = msgs
        .iter()
        .filter(|m| {
            if crate::bus_read::str_field(m, "delivery") != "hosted" {
                return false;
            }
            crate::bus_read::str_field(m, "to") == session
                || serde_json::from_value::<Receipt>(Value::clone(m))
                    .ok()
                    .and_then(|r| r.meta)
                    .and_then(|m| m.to_session)
                    .as_deref()
                    == Some(session)
        })
        .map(|m| crate::bus_read::str_field(m, "id"))
        .collect();
    if hosted.is_empty() {
        return empty;
    }
    let Some(evidence) = transcript_path(projects_base, session)
        .and_then(|p| scan_transcript(&p, Some(4 * 1024 * 1024), true))
    else {
        return empty;
    };
    let Some(since) = evidence.since else {
        return empty;
    };
    let old_enough = chrono::Utc::now() - chrono::Duration::minutes(10);
    let withdrawn = withdrawn_ids(msgs);
    let mut seen = std::collections::HashSet::new();
    msgs.iter()
        .filter(|m| {
            let id = crate::bus_read::str_field(m, "id");
            let ts = chrono::DateTime::parse_from_rfc3339(crate::bus_read::str_field(m, "ts")).ok();
            deliverable(m)
                && !id.is_empty()
                && hosted.contains(id)
                && !withdrawn.contains(id)
                && !evidence.ids.contains(id)
                && ts.is_some_and(|t| t >= start && t >= since && t <= old_enough)
                && seen.insert(id)
        })
        .collect()
}

/// The id of a `--- from <sender> (<ts>)  id:<id> ---` line, the header
/// both drains render above each body.
fn rendered_id(seg: &str) -> Option<String> {
    let inner = seg.trim().strip_prefix("--- from ")?.strip_suffix(" ---")?;
    let (_, id) = inner.rsplit_once("  id:")?;
    (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| crate::numbers::mail_hash(id))
}

/// The defang `mail.landed._defang_reminder` applies: a body cannot close
/// the reminder wrapper early. Ports `<\s*(/?)\s*system-reminder\s*>`
/// (case-folded) to a `[`-bracketed literal.
pub(crate) fn defang(s: &str) -> String {
    const TAG: &str = "system-reminder";
    let lower = s.to_lowercase();
    let skip_ws = |j: usize| -> usize {
        let mut k = j;
        for (off, c) in lower[k..].char_indices() {
            if c.is_whitespace() {
                k += off + c.len_utf8();
            } else {
                break;
            }
        }
        k
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(lt) = lower[i..].find('<') {
        let start = i + lt;
        let mut j = skip_ws(start + 1);
        let mut slash = false;
        if lower[j..].starts_with('/') {
            slash = true;
            j = skip_ws(j + 1);
        }
        if lower[j..].starts_with(TAG) {
            let k = skip_ws(j + TAG.len());
            if lower[k..].starts_with('>') {
                out.push_str(&s[i..start]);
                out.push('[');
                if slash {
                    out.push('/');
                }
                out.push_str(TAG);
                out.push(']');
                i = k + 1;
                continue;
            }
        }
        // No match: emit through the '<' and keep scanning after it.
        out.push_str(&s[i..=start]);
        i = start + 1;
    }
    out.push_str(&s[i..]);
    out
}

pub fn run(args: &[String]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("mail-inject --control-drain: {e}");
            return 2;
        }
    };
    let ordinary = std::env::current_dir().is_ok_and(|cwd| {
        crate::agents_config::config_value_deep(&cwd, &["inbox", "tool_boundary_ordinary"])
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    });
    tool_boundary(
        &parsed.bus_dir,
        &parsed.session,
        ordinary,
        &crate::claude_drive::claude_projects_dir(),
        &mut std::io::stdout(),
    );
    0
}

/// The tool-boundary pass as `hook gate` runs it in process: the stat gate
/// the shell hook ran (a pending control flag, or a bus log newer than this
/// session's stamp), then one pass. Answers the PreToolUse payload, if any.
pub(crate) fn tool_boundary_hook(session: &str, cwd: &Path) -> Option<String> {
    let valid = session.len() >= 16 && session.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !valid {
        return None;
    }
    let Some(bus_dir) = crate::mail_paths::state_bus_dir_opt() else {
        // A door miss is a no-answer, never a guessed path: one row says so.
        let events = crate::state_path::resolve("events", cwd)
            .unwrap_or_else(|| crate::paths::events_path(cwd));
        let row = json!({
            "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "type": "mail_notify_self_missed",
            "data": {"rc": 1, "stderr_tail": "bus dir unresolved"},
            "source": "hook"
        });
        if let Err(e) =
            crate::claims::append_event_line(&events, &row, std::time::Duration::from_secs(2))
        {
            eprintln!("tool-boundary drain: miss row not written: {e}");
        }
        return None;
    };
    if !tool_boundary_due(&bus_dir, session) {
        return None;
    }
    let ordinary =
        crate::agents_config::config_value_deep(cwd, &["inbox", "tool_boundary_ordinary"])
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let mut out = Vec::new();
    tool_boundary(
        &bus_dir,
        session,
        ordinary,
        &crate::claude_drive::claude_projects_dir(),
        &mut out,
    );
    let text = String::from_utf8_lossy(&out).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The cheap gate in front of a pass: a pending control flag for any
/// address form, or a bus log newer than this session's stamp.
fn tool_boundary_due(bus_dir: &Path, session: &str) -> bool {
    let flagged = address_forms(session)
        .iter()
        .any(|f| flag_path(bus_dir, f).exists());
    let modified = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let bus_newer = match (
        modified(bus_dir.join("messages.jsonl")),
        modified(stamp_path(bus_dir, session)),
    ) {
        (Some(bus), Some(stamp)) => bus > stamp,
        (Some(_), None) => true,
        _ => false,
    };
    flagged || bus_newer
}

/// How far ahead the stamp is set when the ordinary lane did not read the
/// bus (key off, or a live hold): the hook's `-nt` gate then skips the command
/// until this passes, so an off session pays one run per window, not one
/// per bus append, and still sees a later key change.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(300);

/// The per-session file the hook's `[[ messages.jsonl -nt stamp ]]` gate
/// reads.
pub(crate) fn stamp_path(bus_dir: &Path, session: &str) -> PathBuf {
    bus_dir
        .join("tool-boundary")
        .join(format!("{session}.stamp"))
}

fn set_stamp(path: &Path, at: std::time::SystemTime) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(f) = std::fs::File::create(path) {
        let _ = f.set_modified(at);
    }
}

/// One tool-boundary pass: control rows behind their pending flags, then,
/// with `inbox.tool_boundary_ordinary` on and no live hold, unread ordinary
/// mail through the prompt-boundary renderer. Writes at most one PreToolUse
/// payload; ordinary rows are acknowledged only after it is flushed.
pub(crate) fn tool_boundary(
    bus_dir: &Path,
    session: &str,
    ordinary: bool,
    projects_base: &Path,
    out: &mut impl std::io::Write,
) {
    use crate::mail_notify_self as notify;
    // The mtime is read BEFORE the bus: a row appended during the read
    // leaves the bus newer than the stamp, so the next call drains it.
    let seen = std::fs::metadata(bus_dir.join("messages.jsonl"))
        .and_then(|m| m.modified())
        .ok();
    let control = drain(bus_dir, session);
    let live = ordinary && !notify::held(session);
    let msgs = if live {
        notify::read_drain_bus(
            bus_dir,
            &crate::spawn_context::session_identity_key(session),
        )
    } else {
        Vec::new()
    };
    // A control row this pass already landed is not rendered twice.
    let landed: Vec<String> = control.iter().flat_map(|c| c.ids.clone()).collect();
    let pending =
        live.then(|| notify::pending(bus_dir, &msgs, session, projects_base, &landed, false));
    let mut parts: Vec<String> = control.into_iter().map(|c| c.context).collect();
    let mut system = None;
    if let Some(p) = pending.as_ref().filter(|p| !p.lines.is_empty()) {
        parts.push(notify::context(&p.lines));
        system = Some(p.summary());
    }
    if !parts.is_empty() {
        let payload = notify::envelope("PreToolUse", &parts.join("\n"), system);
        if notify::write_flushed(out, &payload).is_err() {
            return;
        }
    }
    if let Some(p) = &pending {
        notify::acknowledge(bus_dir, &msgs, p);
    }
    let until = if live {
        seen
    } else {
        Some(std::time::SystemTime::now() + RECHECK)
    };
    if let Some(at) = until {
        set_stamp(&stamp_path(bus_dir, session), at);
    }
}

/// What one control pass landed: the `<system-reminder>` text and its ids.
#[derive(Debug, PartialEq)]
pub struct Landed {
    pub context: String,
    pub ids: Vec<String>,
}

/// One control pass over the bus for one session. `None` is a clean no-op.
pub fn drain(bus_dir: &Path, session: &str) -> Option<Landed> {
    let forms = address_forms(session);
    // Cheap gate: no pending flag, nothing to land; today's prompt-boundary
    // delivery still owns the body.
    if !forms.iter().any(|f| flag_path(bus_dir, f).exists()) {
        return None;
    }
    // One read of the whole bus log; the filters mirror scan_unread.
    let msgs = crate::mail_notify_self::read_bus(bus_dir);
    let retracted = withdrawn_ids(&msgs);

    // Per-form controls first, so the transcript scan below can be bounded
    // to the oldest one: a flag revived (mark_control_pending) means this
    // gate now fires on every tool call in a session with a pending control,
    // and the unbounded present_mail_ids it used to call can outlive the
    // hook's SIDE_LEG_WAIT budget on a large transcript, leaving the flag up
    // and every later tool call paying the same stall for nothing landed.
    let mut per_form: Vec<(String, Vec<&Value>)> = Vec::new();
    for form in &forms {
        let cursor = read_cursor(bus_dir, form);
        let mut controls: Vec<&Value> = msgs
            .iter()
            .filter(|m| {
                if m.get("to").and_then(Value::as_str) != Some(form.as_str()) {
                    return false;
                }
                if !deliverable(m) {
                    return false;
                }
                let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() || retracted.contains(id) {
                    return false;
                }
                m.get("body")
                    .and_then(Value::as_str)
                    .is_some_and(is_control)
            })
            .collect();
        if let Some(last_seen) = &cursor {
            if let Some(pos) = msgs
                .iter()
                .position(|m| m.get("id").and_then(Value::as_str) == Some(last_seen.as_str()))
            {
                controls.retain(|m| {
                    let idx = msgs
                        .iter()
                        .position(|x| std::ptr::eq(x, *m))
                        .unwrap_or(usize::MAX);
                    idx > pos
                });
            }
        }
        per_form.push((form.clone(), controls));
    }
    let since = earliest_ts(
        per_form
            .iter()
            .filter_map(|(_, controls)| controls.first().copied()),
    );
    let present = per_form.iter().any(|(_, c)| !c.is_empty()).then(|| {
        present_mail_ids_since(
            &crate::claude_drive::claude_projects_dir(),
            session,
            since.as_deref(),
        )
    });
    let present = present.flatten();

    let mut rendered: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for (form, controls) in &per_form {
        if controls.is_empty() {
            continue;
        }
        for m in controls {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            if present.as_ref().is_some_and(|p| p.contains(id)) {
                continue;
            }
            let from = m.get("from").and_then(Value::as_str).unwrap_or("");
            let ts = m.get("ts").and_then(Value::as_str).unwrap_or("");
            let body = m.get("body").and_then(Value::as_str).unwrap_or("");
            rendered.push(format!(
                "\n--- from {from} ({ts})  id:{} ---\n{}",
                crate::numbers::mail_token(id),
                body.trim_end_matches('\n')
            ));
            ids.push(id.to_string());
        }
        let last_id = controls
            .last()
            .and_then(|m| m.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !last_id.is_empty() {
            write_cursor(bus_dir, form, &last_id);
        }
    }
    for form in &forms {
        let _ = std::fs::remove_file(flag_path(bus_dir, form));
    }
    if ids.is_empty() {
        return None;
    }
    let joined = rendered.join("\n");
    let defanged = defang(&joined);
    let context = format!(
        "<system-reminder>\n[fno mail] CONTROL delivery (tool boundary):{defanged}\n</system-reminder>"
    );
    Some(Landed { context, ids })
}

#[cfg(test)]
#[path = "mail_control_drain_tests.rs"]
mod tests;
