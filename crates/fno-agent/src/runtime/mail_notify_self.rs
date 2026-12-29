//! Prompt-boundary mail delivery as a native command:
//! `mail-notify-self --bus-dir <bus> --session <sid>`.
//!
//! The UserPromptSubmit hook used to shell out to the Python `fno
//! mail notify-self`, whose interpreter start alone outran its hook budget
//! on a loaded machine: every run was cancelled, so nothing ever delivered. The
//! shell layer is a cheap gate now and this command owns scan, cursors, dedup,
//! and rendering, dispatched from client.rs before the tokio runtime builds
//! so a fire answers in microseconds.
//!
//! Ports the Python body (`mail.hold.cmd_notify_self`, nag included): a
//! live hold means the turn is busy, so neither render nor ack; otherwise
//! unread mail and the sent-unclaimed nag line render as one
//! UserPromptSubmit payload, then acknowledge. The envelope flushes to
//! stdout BEFORE the cursor
//! moves, so a crash in between re-renders (at-least-once), never drops.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// Entry behind the client.rs early-dispatch arm.
pub fn run(args: &[String]) -> i32 {
    let parsed = match crate::mail_control_drain::parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("mail-notify-self: {e}");
            return 2;
        }
    };
    notify(&parsed.bus_dir, &parsed.session)
}

/// One prompt-boundary pass over the bus for one session. Always 0: a
/// notification failure never blocks the turn it rode in on.
pub fn notify(bus_dir: &Path, session: &str) -> i32 {
    notify_to(bus_dir, session, &mut std::io::stdout())
}

/// `notify` against any sink; the stdout split exists so tests can read the
/// rendered envelope bytes.
pub(crate) fn notify_to(bus_dir: &Path, session: &str, out: &mut impl std::io::Write) -> i32 {
    let handle = crate::identity::canonical_handle(session);

    // Busy mode: the hook fires on every prompt, and a live idle hold
    // re-arms on it. An ended record is removed by the read.
    if crate::mail_hold::extend_hold(session) {
        return 0;
    }

    let msgs = read_drain_bus(
        bus_dir,
        &crate::spawn_context::session_identity_key(session),
    );
    let mut pending = pending(
        bus_dir,
        &msgs,
        session,
        &crate::claude_drive::claude_projects_dir(),
        &[],
        true,
    );
    // The sent-unclaimed nag rides the same payload, as it did in the
    // Python body. The scan is outbox-shaped and early-returns before any
    // transcript read when nothing is unclaimed, so the no-mail path of a
    // session that only reads never pays for it.
    if let Some(line) = crate::mail_sent_env::nag_line(bus_dir, &handle) {
        pending.lines.push(line);
    }
    if pending.lines.is_empty() {
        acknowledge(bus_dir, &msgs, &pending);
        return 0;
    }
    let payload = envelope("UserPromptSubmit", &context(&pending.lines), None);
    if write_flushed(out, &payload).is_err() {
        return 0;
    }
    // Acknowledge only after the bytes are out: a crash before the cursor
    // moves re-renders at the next boundary instead of dropping.
    acknowledge(bus_dir, &msgs, &pending);
    0
}

/// Whether a mail hold is live for `session`, read without re-arming it.
/// The prompt boundary re-arms through `extend_hold`; a tool call is not a
/// prompt, so it only reads.
pub(crate) fn held(session: &str) -> bool {
    crate::mail_hold::live_hold(session, chrono::Utc::now()).is_some()
}

/// Every parseable row of the bus log, oldest first.
pub(crate) fn read_bus(bus_dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(bus_dir.join("messages.jsonl"))
        .map(|text| {
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The rows one drain pass scans for `form`: the live log, plus the retained
/// segments when `form`'s ack cursor is absent or names a row the live log no
/// longer holds. The second shape is a drain that was down across a rotation:
/// its unread rows live in the older segments now, and a live-only read
/// silently never reaches them. Healthy sessions read the live log only.
pub(crate) fn read_drain_bus(bus_dir: &Path, form: &str) -> Vec<Value> {
    let msgs = read_bus(bus_dir);
    let (cursor, _) =
        crate::bus_read::read_cursor_file(&bus_dir.join("cursors").join(format!("{form}.json")));
    let rotated_out = cursor.as_deref().is_some_and(|id| {
        !msgs
            .iter()
            .any(|m| m.pointer("/id").and_then(Value::as_str) == Some(id))
    });
    if cursor.is_none() || rotated_out {
        fno_mail::log::read_bus_segments(&bus_dir.join("messages.jsonl"))
    } else {
        msgs
    }
}

/// Unread ordinary mail for one session: each row paired with whether it
/// renders (false = its id is already in the transcript), plus the render.
pub(crate) struct Pending<'a> {
    handle: String,
    rows: Vec<(&'a Value, bool)>,
    /// The bus address form each row was read under; a message has one `to`,
    /// so it matches exactly one kept form. The cursor and the drain marker
    /// are per form.
    form_by_id: HashMap<String, String>,
    pub(crate) lines: Vec<String>,
}

impl Pending<'_> {
    /// The one line the person sees: `mail: N message(s) from a, b`.
    pub(crate) fn summary(&self) -> String {
        let mut senders: Vec<&str> = Vec::new();
        for (m, _) in self.rows.iter().filter(|(_, render)| *render) {
            let from = m.get("from").and_then(Value::as_str).unwrap_or("?");
            if !senders.contains(&from) {
                senders.push(from);
            }
        }
        let n = self.rows.iter().filter(|(_, render)| *render).count();
        format!("mail: {n} message(s) from {}", senders.join(", "))
    }
}

/// Messages one `pending` pass renders and acknowledges. A backlog that
/// grew large while delivery was stuck (the transcript scan it depends on
/// can itself run slow) stays capped per pass rather than building one
/// envelope sized to the whole backlog; the rest stays unread for the next
/// pass.
const PENDING_RENDER_BATCH: usize = 20;

/// One session's unread ordinary mail, deduped across its address forms and,
/// with hosted recovery, chronologically resorted: each form's cursor scan
/// and a recovery sweep behind a shared id dedup, which is also how
/// `form_by_id` (each row's owning address form, for the per-form ack) gets
/// built.
fn collect_unread<'a>(
    bus_dir: &Path,
    msgs: &'a [Value],
    session: &str,
    projects_base: &Path,
    recover_hosted: bool,
) -> (
    Vec<&'a Value>,
    HashMap<String, String>,
    std::collections::HashSet<String>,
) {
    let forms = [crate::spawn_context::session_identity_key(session)];
    let mut form_by_id: HashMap<String, String> = HashMap::new();
    let mut collected: Vec<&Value> = Vec::new();
    let mut recovery_ids = std::collections::HashSet::new();
    for form in &forms {
        let unread = crate::mail_control_drain::unread_messages(bus_dir, msgs, form);
        let recovery = if recover_hosted {
            crate::mail_control_drain::recoverable_hosted(bus_dir, msgs, form, projects_base)
        } else {
            Vec::new()
        };
        recovery_ids.extend(
            recovery
                .iter()
                .map(|m| crate::bus_read::str_field(m, "id").to_string()),
        );
        for m in unread.into_iter().chain(recovery) {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            if form_by_id.insert(id.to_string(), form.clone()).is_none() {
                collected.push(m);
            }
        }
    }
    if !recovery_ids.is_empty() {
        let mut positions = HashMap::new();
        for (index, row) in msgs.iter().enumerate() {
            positions
                .entry(crate::bus_read::str_field(row, "id"))
                .or_insert(index);
        }
        collected.sort_by_key(|row| {
            positions
                .get(crate::bus_read::str_field(row, "id"))
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    (collected, form_by_id, recovery_ids)
}

/// The render text for one pass: the message-count line, each rendered
/// message's header and body, the reply hint, and the one-line remaining
/// count. Empty when nothing in `rows` renders.
fn render_lines(handle: &str, rows: &[(&Value, bool)], remaining: usize) -> Vec<String> {
    let to_render: Vec<&Value> = rows.iter().filter(|(_, r)| *r).map(|(m, _)| *m).collect();
    let mut lines: Vec<String> = Vec::new();
    if !to_render.is_empty() {
        lines.push(format!(
            "[fno mail] {} message(s) for {handle}:",
            to_render.len()
        ));
        for m in &to_render {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            let from = m.get("from").and_then(Value::as_str).unwrap_or("");
            let ts = m.get("ts").and_then(Value::as_str).unwrap_or("");
            let body = m.get("body").and_then(Value::as_str).unwrap_or("");
            lines.push(format!(
                "\n--- from {from} ({ts})  id:{} ---",
                crate::numbers::mail_token(id)
            ));
            lines.push(body.trim_end_matches('\n').to_string());
        }
        lines.push(
            "\n[fno mail] to answer one: fno mail reply --to <id> --body \"...\"".to_string(),
        );
        if remaining > 0 {
            lines.push(format!("[fno mail] {remaining} more message(s) wait."));
        }
    }
    lines
}

/// Scan, dedup and render one session's unread ordinary mail. `landed`
/// names ids this same pass already delivered by another lane. A transcript
/// read failure dedups nothing: print everything rather than risk a drop.
///
/// The scan reads rows addressed to the full session id only: two
/// same-window codex ids share the first-eight head, so a head-addressed row
/// would render the sibling's mail at this session's prompt.
pub(crate) fn pending<'a>(
    bus_dir: &Path,
    msgs: &'a [Value],
    session: &str,
    projects_base: &Path,
    landed: &[String],
    recover_hosted: bool,
) -> Pending<'a> {
    let handle = crate::identity::canonical_handle(session);
    let (unread, form_by_id, recovery_ids) =
        collect_unread(bus_dir, msgs, session, projects_base, recover_hosted);
    // Oldest-first (the scans above return it that way): nothing in `unread`
    // could have landed in the transcript before this one was sent, so it
    // bounds how far back `present_mail_ids_since` must read.
    let since_ts = unread
        .first()
        .map(|m| crate::bus_read::str_field(m, "ts"))
        .filter(|ts| !ts.is_empty())
        .map(str::to_string);
    // The transcript can run to hundreds of MB: read it only when there is
    // mail, and only as far back as the oldest unread message could need.
    let present = if unread.is_empty() {
        None
    } else {
        crate::mail_control_drain::present_mail_ids_since(
            projects_base,
            session,
            since_ts.as_deref(),
        )
    };
    let seen_of = |m: &Value| -> bool {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("");
        (!recovery_ids.contains(id) && present.as_ref().is_some_and(|p| p.contains(id)))
            || landed.iter().any(|l| l == id)
    };
    // The render cap counts only rows that actually render: an already-seen
    // row (landed by another lane) costs nothing to skip, so it is
    // acknowledged along with the batch, in front of it, rather than eating
    // into the cap -- a cap applied before this split once let a run of
    // already-seen rows push a genuinely new message back by a whole pass
    // for every PENDING_RENDER_BATCH of them.
    let mut rows: Vec<(&Value, bool)> = Vec::new();
    let mut rendered_count = 0usize;
    for m in &unread {
        let seen = seen_of(*m);
        if !seen && rendered_count >= PENDING_RENDER_BATCH {
            break;
        }
        if !seen {
            rendered_count += 1;
        }
        rows.push((*m, !seen));
    }
    // How many mails still wait after this pass: the deferred tail can hold
    // already-seen rows too (acked next pass for free, same as this one),
    // and those are not mail anyone is waiting on.
    let mut remaining = 0usize;
    for m in unread.iter().skip(rows.len()) {
        if !seen_of(*m) {
            remaining += 1;
        }
    }
    let lines = render_lines(&handle, &rows, remaining);
    Pending {
        handle,
        rows,
        form_by_id,
        lines,
    }
}

/// Move each read form's cursor to that form's last unread id and write one
/// receipt per id. Callers run it only after the render is flushed, or when
/// nothing renders.
pub(crate) fn acknowledge(bus_dir: &Path, msgs: &[Value], pending: &Pending) {
    let mut last_by_form: Vec<(String, String)> = Vec::new();
    for (m, _) in &pending.rows {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("");
        let form = pending
            .form_by_id
            .get(id)
            .cloned()
            .unwrap_or_else(|| pending.handle.clone());
        if let Some(slot) = last_by_form.iter_mut().find(|(f, _)| f == &form) {
            slot.1 = id.to_string();
        } else {
            last_by_form.push((form, id.to_string()));
        }
    }
    for (form, last_id) in &last_by_form {
        advance_main_cursor(bus_dir, msgs, form, last_id);
    }
    for (m, render) in &pending.rows {
        let reason = if *render {
            "printed"
        } else {
            "skipped-duplicate"
        };
        let id = m.get("id").and_then(Value::as_str).unwrap_or("");
        let form = pending
            .form_by_id
            .get(id)
            .map(String::as_str)
            .unwrap_or(&pending.handle);
        emit_marker(form, m, reason);
    }
}

pub(crate) fn write_flushed(out: &mut impl std::io::Write, payload: &str) -> std::io::Result<()> {
    out.write_all(payload.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// The joined render as one `<system-reminder>`, defanged so a body cannot
/// close the wrapper early.
pub(crate) fn context(lines: &[String]) -> String {
    format!(
        "<system-reminder>\n{}\n</system-reminder>",
        crate::mail_control_drain::defang(&lines.join("\n"))
    )
}

/// The hook envelope the shell relays through fd 3. The model reads
/// `additionalContext`; `system_message` is the one line the person sees.
pub(crate) fn envelope(event: &str, context: &str, system_message: Option<String>) -> String {
    let mut v = json!({
        "hookSpecificOutput": {
            "hookEventName": event,
            "additionalContext": context,
        }
    });
    if let Some(line) = system_message {
        v["systemMessage"] = Value::String(line);
    }
    v.to_string()
}

/// Forward-only reposition of the main cursor (`bus.cursor.advance_cursor`):
/// when both positions are known, an older or equal target never moves the
/// cursor, so a re-ack of a drained id is a no-op; an absent, corrupt or
/// rotated-out cursor reseeds freely.
pub(crate) fn advance_main_cursor(bus_dir: &Path, msgs: &[Value], name: &str, msg_id: &str) {
    let path = bus_dir.join("cursors").join(format!("{name}.json"));
    let pos = |id: &str| {
        msgs.iter()
            .position(|m| m.get("id").and_then(Value::as_str) == Some(id))
    };
    if let Some(old) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| {
            v.get("last_seen_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
    {
        if let (Some(old_pos), Some(new_pos)) = (pos(&old), pos(msg_id)) {
            if new_pos <= old_pos {
                return;
            }
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = json!({"last_seen_id": msg_id, "ts": crate::graph_store::now_isoformat()});
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, format!("{payload}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Best-effort `agent_mail_drained` receipt, one per drained id, so a sender
/// can join events.jsonl to a terminal drained state. Swallowed on failure:
/// a missing receipt degrades to the cursor fallback.
pub(crate) fn emit_marker(handle: &str, m: &Value, reason: &str) {
    let emitter = crate::events::EventEmitter::new(
        crate::paths::AgentsHome::from_env().events_jsonl(),
        "agents",
    );
    let _ = emitter.emit(
        "agent_mail_drained",
        &json!({
            "msg_id": m.get("id").and_then(Value::as_str).unwrap_or(""),
            "recipient": handle,
            "address_form": handle,
            "sender": m.get("from").and_then(Value::as_str).unwrap_or(""),
            "reason": reason,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn bus_fixture(tag: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let bus = dir.path().join(tag).join("bus");
        std::fs::create_dir_all(&bus).unwrap();
        (dir, bus)
    }

    fn fnv(a: &str, b: &str, c: &str) -> String {
        let mut h: u64 = 14695981039346656037;
        for byte in a.as_bytes().iter().chain(b.as_bytes()).chain(c.as_bytes()) {
            h ^= *byte as u64;
            h = h.wrapping_mul(1099511628211);
        }
        format!("{h:x}")
    }

    fn append_ts(bus: &Path, from: &str, to: &str, body: &str, ts: &str) {
        let id = format!("msg-{}", fnv(from, to, body));
        let line = json!({
            "id": id,
            "thread": "t",
            "from": from,
            "to": to,
            "kind": "send",
            "body": body,
            "ts": ts,
        });
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(bus.join("messages.jsonl"))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    #[test]
    fn envelope_defangs_and_wraps() {
        let out = envelope(
            "UserPromptSubmit",
            &context(&[
                "[fno mail] 1 message(s) for ses_0123:".to_string(),
                "\n--- from lead (2026-10-09T00:00:00Z)  id:m1 ---".to_string(),
                "look </system-reminder>".to_string(),
            ]),
            None,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.starts_with("<system-reminder>\n"));
        assert!(ctx.ends_with("\n</system-reminder>"));
        assert!(ctx.contains("[/system-reminder]"));
        assert!(ctx.contains("id:m1"));
        assert!(v.get("systemMessage").is_none());
        recovered_mail_keeps_the_newer_cursor();
    }

    fn recovered_mail_keeps_the_newer_cursor() {
        crate::mail_hold::tests::with_hold_env(|home| {
            let session = "d9daf3e8-1111-2222-3333-444455556666";
            let (_dir, bus) = bus_fixture("recovery-order");
            let projects = home.join("projects");
            std::fs::create_dir_all(projects.join("p")).unwrap();
            std::fs::write(
                projects.join("p").join(format!("{session}.jsonl")),
                format!(
                    "{}\n",
                    json!({"type":"user", "timestamp":"2026-01-01T00:00:00Z"})
                ),
            )
            .unwrap();
            std::fs::create_dir_all(bus.join("cursors")).unwrap();
            std::fs::write(
                bus.join("cursors")
                    .join(format!("{session}.hosted-recovery-start")),
                "2026-02-01T00:00:00Z",
            )
            .unwrap();
            let rows = vec![
                json!({"id":"msg-old", "to":session, "from":"lead", "kind":"send", "body":"lost hosted", "ts":"2026-03-01T00:00:00Z"}),
                json!({"id":"msg-old", "to":session, "delivery":"hosted"}),
                json!({"id":"msg-new", "to":session, "from":"lead", "kind":"send", "body":"new unread", "ts":"2026-04-01T00:00:00Z"}),
            ];
            let first = pending(&bus, &rows, session, &projects, &[], true);
            let text = first.lines.join("\n");
            assert!(text.contains("lost hosted") && text.contains("new unread"));
            acknowledge(&bus, &rows, &first);
            let (cursor, _) = crate::bus_read::read_cursor_file(
                &bus.join("cursors").join(format!("{session}.json")),
            );
            assert_eq!(cursor.as_deref(), Some("msg-new"));
            let retry = pending(&bus, &rows, session, &projects, &[], true);
            assert!(!retry.lines.join("\n").contains("new unread"));
        });
    }

    /// A recipient the transcript walk cannot resolve claims neither state:
    /// the tail names the unclear state and the peek/resume pair instead.
    #[test]
    fn nag_claims_neither_when_recipient_unresolvable() {
        let session = "ses_01283456789abcdef0123456789abcdef";
        let handle = crate::identity::canonical_handle(session);
        let ts = (chrono::Utc::now() - chrono::Duration::hours(1))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        crate::mail_hold::tests::with_hold_env(|_home| {
            let (_dir, bus) = bus_fixture("nag-unknown");
            append_ts(&bus, &handle, "peer", "ping", &ts);
            let mut out = Vec::new();
            assert_eq!(notify_to(&bus, session, &mut out), 0);
            let out = String::from_utf8(out).unwrap();
            assert!(out.contains("handed"), "no nag line in {out}");
            assert!(out.contains("state unclear"), "no unclear wording in {out}");
            assert!(
                out.contains("fno agent session peek"),
                "no peek command in {out}"
            );
            assert!(
                out.contains("fno agent session resume"),
                "no wake command in {out}"
            );
            assert!(
                !out.contains("ESC to steer"),
                "red when ESC-claim or dropped commands in {out}"
            );
        });
        a_rotated_row_drains_at_the_next_boundary();
        a_live_cursor_target_keeps_the_segments_off();
        pending_caps_a_backlog_to_one_batch_per_pass();
    }

    /// A row the cursor never judged that landed in a retained segment
    /// still drains at the prompt boundary: the drain was down across a
    /// rotation, and the segments carry the rows after the cursor target.
    /// Rows up to the cursor stay judged. Runs its own with_hold_env
    /// (never call from inside one: the test env lock is not reentrant).
    fn a_rotated_row_drains_at_the_next_boundary() {
        let session = "d9daf3e8-1111-2222-3333-444455556666";
        crate::mail_hold::tests::with_hold_env(|_home| {
            let (_dir, bus) = bus_fixture("rotated-drain");
            // The older segment holds the judged rows and the stranded
            // unread row; the live log holds a newer row. The cursor names
            // the segment's middle row.
            let judged = format!(
                "{{\"id\":\"msg-judged\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"predates the cursor\",\
                \"ts\":\"2026-11-25T04:55:54Z\"}}\n"
            );
            let cursor_row = format!(
                "{{\"id\":\"msg-cursor\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"cursor target\",\
                \"ts\":\"2026-11-25T05:00:00Z\"}}\n"
            );
            let stranded = format!(
                "{{\"id\":\"msg-stranded\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"from the rotated segment\",\
                \"ts\":\"2026-11-25T06:00:00Z\"}}\n"
            );
            let fresh = format!(
                "{{\"id\":\"msg-fresh\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"from the live log\",\
                \"ts\":\"2026-11-26T12:00:00Z\"}}\n"
            );
            std::fs::write(
                bus.join("messages.jsonl.1"),
                format!("{judged}{cursor_row}{stranded}"),
            )
            .unwrap();
            std::fs::write(bus.join("messages.jsonl"), &fresh).unwrap();
            let form = crate::spawn_context::session_identity_key(session);
            let cursors = bus.join("cursors");
            std::fs::create_dir_all(&cursors).unwrap();
            std::fs::write(
                cursors.join(format!("{form}.json")),
                "{\"last_seen_id\":\"msg-cursor\"}\n",
            )
            .unwrap();
            let mut out = Vec::new();
            assert_eq!(notify_to(&bus, session, &mut out), 0);
            let out = String::from_utf8(out).unwrap();
            assert!(
                out.contains("from the rotated segment"),
                "stranded row not drained: {out}"
            );
            assert!(out.contains("from the live log"), "live row missing: {out}");
            assert!(
                !out.contains("predates the cursor"),
                "judged row relitigated: {out}"
            );
            let (cursor, _) =
                crate::bus_read::read_cursor_file(&cursors.join(format!("{form}.json")));
            assert_eq!(
                cursor.as_deref(),
                Some("msg-fresh"),
                "cursor did not advance"
            );
        });
    }

    /// A cursor target the live log still holds keeps the drain on the live
    /// log: an older segment row predates the cursor's last judgment, so a
    /// second scan would relitigate it.
    fn a_live_cursor_target_keeps_the_segments_off() {
        let session = "d9daf3e8-1111-2222-3333-444455556666";
        crate::mail_hold::tests::with_hold_env(|_home| {
            let (_dir, bus) = bus_fixture("live-cursor");
            let judged = format!(
                "{{\"id\":\"msg-judged\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"already judged\",\
                \"ts\":\"2026-11-24T00:00:00Z\"}}\n"
            );
            let cursor_row = format!(
                "{{\"id\":\"msg-cursor\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"cursor target\",\
                \"ts\":\"2026-11-25T05:00:00Z\"}}\n"
            );
            let fresh = format!(
                "{{\"id\":\"msg-fresh\",\"thread\":\"t\",\"from\":\"peer\",\
                \"to\":\"{session}\",\"kind\":\"send\",\"body\":\"from the live log\",\
                \"ts\":\"2026-11-26T12:00:00Z\"}}\n"
            );
            std::fs::write(bus.join("messages.jsonl.1"), &judged).unwrap();
            std::fs::write(bus.join("messages.jsonl"), format!("{cursor_row}{fresh}")).unwrap();
            let form = crate::spawn_context::session_identity_key(session);
            let cursors = bus.join("cursors");
            std::fs::create_dir_all(&cursors).unwrap();
            std::fs::write(
                cursors.join(format!("{form}.json")),
                "{\"last_seen_id\":\"msg-cursor\"}\n",
            )
            .unwrap();
            let mut out = Vec::new();
            assert_eq!(notify_to(&bus, session, &mut out), 0);
            let out = String::from_utf8(out).unwrap();
            assert!(
                !out.contains("already judged"),
                "segment row relitigated despite a live cursor: {out}"
            );
            assert!(
                out.contains("from the live log"),
                "live row not drained: {out}"
            );
        });
    }

    /// A backlog past the per-pass cap renders and acknowledges only the
    /// cap's worth, oldest first; the rest stays unread for the next pass
    /// to pick up, never one envelope sized to the whole backlog.
    fn pending_caps_a_backlog_to_one_batch_per_pass() {
        let session = "d9daf3e8-1111-2222-3333-444455556666";
        let (_dir, bus) = bus_fixture("render-batch-cap");
        let projects = _dir.path().join("projects");
        let total = PENDING_RENDER_BATCH + 5;
        let rows: Vec<Value> = (0..total)
            .map(|i| {
                json!({
                    "id": format!("msg-{i:03}"),
                    "to": session,
                    "from": "lead",
                    "kind": "send",
                    "body": format!("item {i}"),
                    "ts": format!("2026-01-01T00:{i:02}:00Z"),
                })
            })
            .collect();
        let first = pending(&bus, &rows, session, &projects, &[], false);
        let rendered = first.rows.iter().filter(|(_, r)| *r).count();
        assert_eq!(rendered, PENDING_RENDER_BATCH, "one pass renders one batch");
        assert!(first.lines.join("\n").contains("item 0"), "oldest first");
        assert!(
            !first
                .lines
                .join("\n")
                .contains(&format!("item {}", total - 1)),
            "the overflow must not render in the same pass"
        );
        assert!(
            first.lines.join("\n").contains("5 more message(s) wait"),
            "a capped pass must say in one line how many mails still wait: {:?}",
            first.lines
        );
        acknowledge(&bus, &rows, &first);
        let second = pending(&bus, &rows, session, &projects, &[], false);
        let rendered_second = second.rows.iter().filter(|(_, r)| *r).count();
        assert_eq!(rendered_second, 5, "the remainder renders on the next pass");
        assert!(second
            .lines
            .join("\n")
            .contains(&format!("item {}", total - 1)));
        pending_skips_already_seen_rows_without_spending_the_cap();
    }

    /// An already-seen row (landed by another lane this same pass) must not
    /// spend the render cap: a run of them ahead of a genuinely new message
    /// used to push that message back by one pass for every
    /// `PENDING_RENDER_BATCH` of them, because the old cap truncated the
    /// backlog before splitting seen from new. The fix separates the two:
    /// seen rows are acknowledged for free, in front of the capped batch.
    fn pending_skips_already_seen_rows_without_spending_the_cap() {
        let session = "d9daf3e8-1111-2222-3333-444455556667";
        let (_dir, bus) = bus_fixture("render-batch-seen-skip");
        let projects = _dir.path().join("projects");
        let seen_count = 2 * PENDING_RENDER_BATCH;
        let new_count = 5;
        let rows: Vec<Value> = (0..seen_count + new_count)
            .map(|i| {
                json!({
                    "id": format!("msg-{i:03}"),
                    "to": session,
                    "from": "lead",
                    "kind": "send",
                    "body": format!("item {i}"),
                    "ts": format!("2026-01-01T00:{i:02}:00Z"),
                })
            })
            .collect();
        let landed: Vec<String> = (0..seen_count).map(|i| format!("msg-{i:03}")).collect();
        let pass = pending(&bus, &rows, session, &projects, &landed, false);
        let rendered = pass.rows.iter().filter(|(_, r)| *r).count();
        assert_eq!(
            rendered, new_count,
            "the new rows must render in this same pass, not two passes later"
        );
        assert!(
            pass.lines
                .join("\n")
                .contains(&format!("item {}", seen_count + new_count - 1)),
            "a run of already-seen rows must not block the new ones behind the cap"
        );
        assert_eq!(
            pass.rows.len(),
            seen_count + new_count,
            "the seen rows must still be acknowledged, not left for a later pass"
        );
    }
}
