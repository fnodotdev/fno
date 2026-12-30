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
    // re-arms on it. An ended record is removed by the read. Rows a release
    // already typed still print under a hold the conversation armed; a hold
    // the person set keeps them too.
    let held = crate::mail_hold::extend_hold(session);
    let armed_by_talk = || {
        crate::mail_hold::live_hold(session, chrono::Utc::now())
            .is_some_and(|h| h.set_by() == fno_mail::hold::SetBy::Conversation)
    };
    if held && !armed_by_talk() {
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
        !held,
    );
    if held {
        pending.keep_released(bus_dir, &msgs, session);
    }
    // The sent-unclaimed nag rides the same payload, as it did in the
    // Python body. The scan is outbox-shaped and early-returns before any
    // transcript read when nothing is unclaimed, so the no-mail path of a
    // session that only reads never pays for it.
    if let Some(line) = crate::mail_sent_env::nag_line(bus_dir, &handle).filter(|_| !held) {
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
    /// A live in-flight mark cut the scan short; a later pass must look again.
    pub(crate) blocked: bool,
}

impl Pending<'_> {
    /// Keep only the parked rows. One that sits past a held row waits, since
    /// the single cursor would take that row along with it.
    fn keep_released(&mut self, bus_dir: &Path, msgs: &[Value], session: &str) {
        let form = crate::spawn_context::session_identity_key(session);
        let parked = crate::mail_inflight::parked(&form);
        let at = |m: &Value| {
            let id = crate::bus_read::str_field(m, "id");
            msgs.iter()
                .position(|row| crate::bus_read::str_field(row, "id") == id)
        };
        let first_held = crate::mail_control_drain::unread_messages(bus_dir, msgs, &form)
            .first()
            .copied()
            .and_then(|m| at(m));
        self.rows.retain(|(m, _)| {
            parked.contains(crate::bus_read::str_field(m, "id"))
                && first_held.is_none_or(|held| at(*m).is_some_and(|p| p < held))
        });
        let to_render: Vec<&Value> = self
            .rows
            .iter()
            .filter(|(_, render)| *render)
            .map(|(m, _)| *m)
            .collect();
        self.lines = render_lines(&self.handle, &to_render);
    }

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

/// Add to `rows` the rows of `form` a release typed without proof, in log
/// order, so the prompt prints each once. Returns those the transcript's
/// digest already shows, which only need their ack.
pub(crate) fn add_parked<'a>(
    msgs: &'a [Value],
    session: &str,
    form: &str,
    rows: &mut Vec<&'a Value>,
) -> std::collections::HashSet<String> {
    let parked = crate::mail_inflight::parked(form);
    if parked.is_empty() {
        return Default::default();
    }
    for m in crate::bus_read::unread_listing(msgs, form, None) {
        if parked.contains(crate::bus_read::str_field(m, "id"))
            && !rows.iter().any(|r| std::ptr::eq(*r, m))
        {
            rows.push(m);
        }
    }
    rows.sort_by_key(|row| {
        let id = crate::bus_read::str_field(row, "id");
        msgs.iter()
            .position(|m| crate::bus_read::str_field(m, "id") == id)
    });
    let ids: Vec<String> = parked.into_iter().collect();
    crate::mail_cli::hold::typed_ids(session, &ids)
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
    let typed = add_parked(msgs, session, &forms[0], &mut collected);
    for m in &collected {
        let id = crate::bus_read::str_field(m, "id");
        form_by_id
            .entry(id.to_string())
            .or_insert_with(|| forms[0].clone());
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
    let mut unread = collected;
    // Stop before a row whose live copy is still in flight: it and the rows
    // after it wait, so the cursor never passes it.
    let cut = crate::mail_inflight::first_marked(&unread, session);
    let blocked = cut.is_some();
    unread.truncate(cut.unwrap_or(unread.len()));
    // The transcript can run to tens of MB: read it only when there is mail.
    let present = if unread.is_empty() {
        None
    } else {
        crate::mail_control_drain::present_mail_ids(projects_base, session)
    };
    let rows: Vec<(&Value, bool)> = unread
        .into_iter()
        .map(|m| {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            let seen = (!recovery_ids.contains(id)
                && present.as_ref().is_some_and(|p| p.contains(id)))
                || typed.contains(id)
                || landed.iter().any(|l| l == id);
            (m, !seen)
        })
        .collect();
    let to_render: Vec<&Value> = rows.iter().filter(|(_, r)| *r).map(|(m, _)| *m).collect();
    let lines = render_lines(&handle, &to_render);
    Pending {
        handle,
        rows,
        form_by_id,
        lines,
        blocked,
    }
}

/// The rendered block: whole mail first, then stored notices as one line per
/// sender. Empty when nothing renders.
fn render_lines(handle: &str, to_render: &[&Value]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if !to_render.is_empty() {
        lines.push(format!(
            "[fno mail] {} message(s) for {handle}:",
            to_render.len()
        ));
        // Stored notices trail the whole mail, one line per sender.
        let mut stored = Vec::new();
        for &m in to_render {
            let field = move |key| crate::bus_read::str_field(m, key);
            let row = crate::mail_header::StoredRow {
                from: field("from"),
                id: field("id"),
                ts: field("ts"),
                body: field("body"),
            };
            if m.get("routine").and_then(Value::as_bool) == Some(true) {
                stored.push(row);
                continue;
            }
            lines.push(format!(
                "\n--- from {} ({})  id:{} ---",
                row.from, row.ts, row.id
            ));
            lines.push(row.body.trim_end_matches('\n').to_string());
        }
        let any_whole = stored.len() < to_render.len();
        if !stored.is_empty() {
            lines.push(String::new());
            lines.extend(crate::mail_header::stored_lines(
                &stored,
                chrono::Local::now().fixed_offset(),
            ));
        }
        if any_whole {
            lines.push(
                "\n[fno mail] to answer one: fno mail reply --to <id> --body \"...\"".to_string(),
            );
        }
    }
    lines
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
        crate::mail_inflight::unpark(form, id);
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
}
