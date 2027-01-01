//! The You-thread splitter: the operator's typed turns and the assistant's
//! replies to them, read from one claude transcript and classified by the
//! same provenance rules `fno-agent intel` folds with. This module is a
//! consumer of [`crate::provenance`], never a second classifier: a rule
//! change lands there once, and both readers move together.
//!
//! The walk's shape, settled on the live lead transcript `ed2248ff` (49400
//! rows): a typed user row (or a human `queued_command` attachment, the
//! mid-turn shape) OPENS an item; assistant `type:"text"` blocks EXTEND the
//! open item's reply; every machine-shaped row CLOSES the reply span, and
//! text after it joins no item until the next typed source. The measurement
//! behind the close rule: an assistant text block never directly follows a
//! machine row (0 of 49400), so closing at the machine row skips exactly the
//! text written in reply to injected mail - and a mixed tail a person's work
//! continues is dropped whole, which is the preferred failure (the node asks
//! to skip mail replies, not to risk misattributing them).
//!
//! Deliberately out: slash-command invocations (`HarnessKind::
//! CommandInvocation`). The attended guard counts them as a person acting,
//! but the row's `<command-name>` envelope renders poorly as a You item's
//! typed text; a later change can parse `command-args` and let them open
//! items.

use crate::harness::{AsHarness, Harness};
use crate::provenance::{
    classify_text, classify_turn, is_user_turn, turn_stamp, turn_text, BusIndex, HarnessKind,
    Provenance,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

/// One typed message with the assistant's visible reply to it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct YouItem {
    /// The typed row's stamp as written (claude `timestamp`).
    pub ts: String,
    /// What the person typed.
    pub typed_text: String,
    /// The assistant's visible text until the next typed source or the
    /// first machine row, whichever came first.
    pub reply_text: String,
    /// The ack-join id: the row's uuid/id, else the derived digest the
    /// queue's cursor folds (`operator_turns::turn_id`, same text, same
    /// absolute line index). Empty when the opener predates the field.
    #[serde(default)]
    pub turn_id: String,
    /// The end-of-turn reply: the claude row with `stop_reason: end_turn`,
    /// or the codex row with `phase: final_answer`. Empty when the reply
    /// never reached one before the span closed.
    #[serde(default)]
    pub end_reply: String,
    /// What arrived after this turn's span closed and before the next typed
    /// turn: worker mail, and the lead's end replies to it.
    #[serde(default)]
    pub gap: Vec<GapEntry>,
}

/// One row of a gap band. Only relay mail counts (fno mail, cross-session,
/// teammate, native peer, bus rows); a task notification or a harness row
/// is this session's own machinery and records nothing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum GapEntry {
    Mail {
        ts: String,
        sender: String,
        msg_id: String,
        summary: String,
    },
    /// The lead's end reply in a turn mail opened, cut to 400 chars.
    LeadUpdate { ts: String, text: String },
}

/// The gap entries one relay row carries: one per delivered header, else
/// one for the whole row (a legacy tag or a peer row with no header).
fn mail_entries(text: &str, ts: &str) -> Vec<GapEntry> {
    let headers = crate::mail_header::delivered_headers(text);
    if !headers.is_empty() {
        return headers
            .into_iter()
            .map(|h| GapEntry::Mail {
                ts: ts.to_string(),
                sender: h.sender,
                msg_id: h.id,
                summary: crate::mail_header::summary_of(&h.body),
            })
            .collect();
    }
    let open_end = text.find('>').map_or(0, |e| e + 1);
    let sender = ["from", "teammate_id", "from_session"]
        .iter()
        .find_map(|a| attr_value(&text[..open_end], a))
        .unwrap_or_else(|| "peer".to_string());
    let body = text.get(open_end..).unwrap_or(text);
    let body = body.split("</").next().unwrap_or(body);
    vec![GapEntry::Mail {
        ts: ts.to_string(),
        sender,
        msg_id: crate::mail_header::delivered_msg_id(text).unwrap_or_default(),
        summary: crate::mail_header::summary_of(body),
    }]
}

/// `name="value"` inside an open tag, with a boundary before the name.
fn attr_value(tag: &str, name: &str) -> Option<String> {
    let needle = format!(" {name}=\"");
    let at = tag.find(&needle)? + needle.len();
    let end = tag[at..].find('"')?;
    Some(tag[at..at + end].to_string()).filter(|v| !v.is_empty())
}

/// Relay kinds a band counts: another agent speaking.
fn is_worker_mail(p: Provenance) -> bool {
    matches!(
        p,
        Provenance::Relay(
            crate::provenance::RelayKind::FnoMail
                | crate::provenance::RelayKind::CrossSession
                | crate::provenance::RelayKind::TeammateMessage
                | crate::provenance::RelayKind::NativePeer
                | crate::provenance::RelayKind::BusRow
        )
    )
}

/// Where a gap entry lands: the open item, else the newest closed item,
/// else the suffix walk's `lead_gap`.
fn gap_sink<'a>(
    open: &'a mut Option<OpenItem>,
    items: &'a mut [YouItem],
    lead_gap: &'a mut Vec<GapEntry>,
) -> &'a mut Vec<GapEntry> {
    if let Some(o) = open.as_mut() {
        return &mut o.gap;
    }
    match items.last_mut() {
        Some(i) => &mut i.gap,
        None => lead_gap,
    }
}

/// Where a walk stopped: the trailing item's resume state. `item_start` is
/// the byte offset of the typed row that opened it, `consumed` the offset
/// through the last complete row (a partial trailing line is re-read next
/// time). Serialized into the cache entry, so field names are contract. The
/// reply is deliberately not carried: a resume re-reads from `item_start`
/// and rebuilds the reply from the same rows, so carrying it would double.
/// `item_line` is the opener row's absolute line index, the fold input a
/// derived turn id needs to survive a resumed walk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct WalkTail {
    pub item_start: u64,
    pub consumed: u64,
    pub ts: String,
    pub typed_text: String,
    #[serde(default)]
    pub item_line: u64,
    #[serde(default)]
    pub turn_id: String,
}

/// The person's own words in a turn. Mail delivered into the pane lands as
/// a user row, alone or glued after a typed line when the harness merges
/// queued input, and its header (or a held-mail release line) marks where
/// another agent's words begin.
/// `None` when nothing typed comes before the first header.
fn typed_part(text: &str) -> Option<String> {
    let mut cut = text.len();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if crate::mail_header::is_held_release_line(line.trim()) {
            cut = at;
            break;
        }
        if let Some(i) = line.find("`@") {
            if crate::mail_header::is_header_line(&line[i..]) {
                cut = at + i;
                break;
            }
        }
        at += line.len();
    }
    let typed = text[..cut].trim();
    (!typed.is_empty()).then(|| typed.to_string())
}

/// The item a walk holds open: the opener row's facts until a typed row
/// replaces it or a machine row closes it into `items`.
#[derive(Debug, Clone)]
struct OpenItem {
    ts: String,
    typed_text: String,
    turn_id: String,
    end_reply: Option<String>,
    gap: Vec<GapEntry>,
}

/// One walk's output: complete items plus the trailing item's resume state.
pub(crate) struct WalkOut {
    pub items: Vec<YouItem>,
    pub tail: Option<WalkTail>,
    /// Bytes consumed through the last complete row, absolute.
    pub consumed: u64,
    /// Absolute line index the consumed offset sits at, the base the next
    /// suffix walk needs so derived turn ids fold a stable row number.
    pub lines: u64,
    /// Gap entries read before the walk's first item: on a suffix walk they
    /// belong to the cached last item; on a full walk nothing holds them.
    pub lead_gap: Vec<GapEntry>,
}

/// Walk one transcript's text into You items. `base` is the absolute offset
/// `raw` starts at and `line_base` the absolute line index it starts at (the
/// count of newlines before `base`, carried by the cache across resumes so a
/// derived turn id folds one stable row number); `resume`, when set, re-opens
/// the trailing item the tail describes - the text then begins at that item's
/// typed row, which the walk re-reads as the same opener while the reply
/// rebuilds from the same rows.
pub(crate) fn walk(
    raw: &str,
    base: u64,
    line_base: u64,
    bus: &BusIndex,
    session: &str,
    resume: Option<WalkTail>,
    spawned: &HashSet<String>,
) -> WalkOut {
    let mut items: Vec<YouItem> = Vec::new();
    let mut open: Option<OpenItem> = None;
    let mut reply: Vec<String> = Vec::new();
    let mut item_start: Option<u64> = None;
    // The currently open item's opener row's absolute line index: the fold
    // input a derived turn id reports through the resume tail.
    let mut open_line: Option<u64> = None;
    let mut headless = false;
    let mut first_user_seen = false;
    let mut resuming = resume.is_some();
    let mut lead_gap: Vec<GapEntry> = Vec::new();
    // True from a worker-mail close until the lead's next end reply: that
    // reply answers the mail, so it is a lead update in the band.
    let mut mail_turn = false;
    if let Some(tail) = resume {
        // The reply is NOT seeded: the re-read from item_start rebuilds it
        // from the same rows, and seeding would offset every row number the
        // suffix fold computes.
        open = Some(OpenItem {
            ts: tail.ts,
            typed_text: tail.typed_text,
            turn_id: tail.turn_id,
            end_reply: None,
            gap: Vec::new(),
        });
        item_start = Some(tail.item_start);
        open_line = Some(tail.item_line);
    }

    let close = |open: &mut Option<OpenItem>,
                 reply: &mut Vec<String>,
                 item_start: &mut Option<u64>,
                 items: &mut Vec<YouItem>| {
        if let Some(o) = open.take() {
            items.push(YouItem {
                ts: o.ts,
                typed_text: o.typed_text,
                reply_text: reply.join("\n\n"),
                turn_id: o.turn_id,
                end_reply: o.end_reply.unwrap_or_default(),
                gap: o.gap,
            });
        }
        reply.clear();
        *item_start = None;
    };
    // A typed source arrives: push the previous item (or, on a resume, the
    // opener re-reads its own row and the reply rebuilds from scratch), then
    // open the new one.
    #[allow(clippy::too_many_arguments)]
    let open_new = |open: &mut Option<OpenItem>,
                    reply: &mut Vec<String>,
                    item_start: &mut Option<u64>,
                    open_line: &mut Option<u64>,
                    items: &mut Vec<YouItem>,
                    resuming: &mut bool,
                    ts: String,
                    text: String,
                    turn_id: String,
                    line_start: u64,
                    line_index: u64| {
        if *resuming {
            *resuming = false;
        } else if let Some(o) = open.take() {
            items.push(YouItem {
                ts: o.ts,
                typed_text: o.typed_text,
                reply_text: reply.join("\n\n"),
                turn_id: o.turn_id,
                end_reply: o.end_reply.unwrap_or_default(),
                gap: o.gap,
            });
        }
        reply.clear();
        *open = Some(OpenItem {
            ts,
            typed_text: text,
            turn_id,
            end_reply: None,
            gap: Vec::new(),
        });
        *item_start = Some(line_start);
        *open_line = Some(line_index);
    };

    let bytes = raw.as_bytes();
    let mut pos: usize = 0;
    let mut line_no = line_base;
    while pos < bytes.len() {
        let line_start = base + pos as u64;
        let line = match bytes[pos..].iter().position(|&b| b == b'\n') {
            Some(nl) => {
                let line = &raw[pos..pos + nl];
                pos += nl + 1;
                line
            }
            None => {
                // A complete final row may lack its terminator (the last
                // write of a closed transcript): parse it. A true partial
                // line fails the parse and waits for the next advance.
                let line = &raw[pos..];
                if serde_json::from_str::<Value>(line).is_err() {
                    break;
                }
                pos = bytes.len();
                line
            }
        };
        let opener_line = line_no;
        line_no += 1;
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue; // a row that does not parse is skipped, never fatal
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("attachment") => {
                let att = obj.get("attachment").cloned().unwrap_or(Value::Null);
                let is_human_queued = att.get("type").and_then(Value::as_str)
                    == Some("queued_command")
                    && att.pointer("/origin/kind").and_then(Value::as_str) == Some("human");
                if !is_human_queued {
                    // Hook context and the tool listings ride every typed
                    // turn before its reply: context, never a turn, so the
                    // span stays open.
                    continue;
                }
                let prompt = att.get("prompt").and_then(Value::as_str).unwrap_or("");
                let ts = turn_stamp(&obj).unwrap_or("");
                let Some(typed_prompt) = typed_part(prompt) else {
                    gap_sink(&mut open, &mut items, &mut lead_gap).extend(mail_entries(prompt, ts));
                    mail_turn = true;
                    close(&mut open, &mut reply, &mut item_start, &mut items);
                    continue;
                };
                let cleaned = match classify_text(prompt, Some((bus, session))) {
                    // The typed shape intel's corpus trusts. A bus-joined
                    // prompt is relay the person pasted into the pane; it
                    // closes the span like any machine row. The cleaned text
                    // is the id fold: the queue derives its digest from the
                    // same classify output.
                    crate::provenance::Verdict::Operator(cleaned) => cleaned,
                    crate::provenance::Verdict::BusRow => {
                        gap_sink(&mut open, &mut items, &mut lead_gap)
                            .extend(mail_entries(prompt, ts));
                        mail_turn = true;
                        close(&mut open, &mut reply, &mut item_start, &mut items);
                        continue;
                    }
                    _ => {
                        mail_turn = false;
                        close(&mut open, &mut reply, &mut item_start, &mut items);
                        continue;
                    }
                };
                mail_turn = false;
                open_new(
                    &mut open,
                    &mut reply,
                    &mut item_start,
                    &mut open_line,
                    &mut items,
                    &mut resuming,
                    turn_stamp(&obj).unwrap_or("").to_string(),
                    // argv-fence: exempt. A plain Rust call, not an argv
                    // build: open_new is the walk's own closure, no launcher
                    // parser touches this path. The .to_string() on the
                    // String is the element shape the fence-gate scanner
                    // reads; the marker keeps the site visible in its
                    // census, and the marker keeps the site visible in its census, and the exempt count floats.
                    typed_prompt.to_string(),
                    crate::operator_turns::turn_id(&obj, &cleaned, opener_line as usize),
                    line_start,
                    opener_line,
                );
            }
            Some("user") => {
                headless |= obj
                    .get("entrypoint")
                    .and_then(Value::as_str)
                    .is_some_and(|e| e.starts_with("sdk"));
                if crate::provenance::json_truthy(obj.get("isMeta")) {
                    mail_turn = false;
                    close(&mut open, &mut reply, &mut item_start, &mut items);
                    continue;
                }
                let Some(p) = classify_user_row(&obj, bus, session) else {
                    continue; // tool results and empty rows never touch the walk
                };
                // The dispatch seed: a headless session's first user row is
                // the machine's dispatch payload (intel_corpus.rs:840), and
                // so is the first row of a session the spawn registry names
                // with a parent edge - the lead's dispatch prompt ("Run the
                // slash command ...") is another agent's words, never the
                // operator's ask. The seed reads only a walk that can see
                // the session's first row (`base`/`line_base` at zero): a
                // suffix walk from a consumed offset never meets row 1, and
                // seeding there would drop a genuine follow-up ask. The
                // resume re-read of an opener is protected by `!resuming`
                // the same way.
                let seeded = headless || spawned.contains(session);
                let seed = base == 0
                    && line_base == 0
                    && !resuming
                    && !first_user_seen
                    && seeded
                    && p == Provenance::Unknown;
                first_user_seen |= matches!(p, Provenance::Unknown | Provenance::Operator);
                let typed = matches!(p, Provenance::Unknown | Provenance::Operator) && !seed;
                let ts = turn_stamp(&obj).unwrap_or("");
                if !typed {
                    mail_turn = is_worker_mail(p);
                    if mail_turn {
                        gap_sink(&mut open, &mut items, &mut lead_gap)
                            .extend(mail_entries(&turn_text(&obj), ts));
                    }
                    close(&mut open, &mut reply, &mut item_start, &mut items);
                    continue;
                }
                let full = turn_text(&obj);
                if full.trim().is_empty() {
                    continue;
                }
                let Some(text) = typed_part(&full) else {
                    gap_sink(&mut open, &mut items, &mut lead_gap).extend(mail_entries(&full, ts));
                    mail_turn = true;
                    close(&mut open, &mut reply, &mut item_start, &mut items);
                    continue;
                };
                // Mail the harness glued after the typed words arrived
                // before this turn: it joins the previous item's gap.
                let glued = &full[full.find(text.as_str()).map_or(0, |i| i + text.len())..];
                if !crate::mail_header::delivered_headers(glued).is_empty() {
                    gap_sink(&mut open, &mut items, &mut lead_gap).extend(mail_entries(glued, ts));
                }
                mail_turn = false;
                let cleaned = crate::provenance::classify(&turn_text(&obj)).unwrap_or_default();
                open_new(
                    &mut open,
                    &mut reply,
                    &mut item_start,
                    &mut open_line,
                    &mut items,
                    &mut resuming,
                    turn_stamp(&obj).unwrap_or("").to_string(),
                    text,
                    crate::operator_turns::turn_id(&obj, &cleaned, opener_line as usize),
                    line_start,
                    opener_line,
                );
            }
            Some("assistant") => {
                let text = turn_text(&obj);
                // The end-of-turn reply: the row the harness closed the turn
                // with (repeated_asks.rs reads the same two fields). A
                // sidechain's end_turn is another agent's work, never this
                // reply.
                let sidechain = obj.get("isSidechain").and_then(Value::as_bool) == Some(true);
                let ends = !sidechain
                    && obj
                        .get("message")
                        .and_then(|m| m.get("stop_reason"))
                        .and_then(Value::as_str)
                        == Some("end_turn")
                    && !text.trim().is_empty();
                if open.is_none() {
                    if ends && mail_turn {
                        mail_turn = false;
                        gap_sink(&mut open, &mut items, &mut lead_gap)
                            .push(lead_update(&text, turn_stamp(&obj).unwrap_or("")));
                    }
                    continue;
                }
                let Some(o) = open.as_mut() else {
                    continue;
                };
                if !text.trim().is_empty() {
                    reply.push(text.clone());
                }
                if o.end_reply.is_none() && ends {
                    o.end_reply = Some(text);
                }
            }
            Some("response_item") => {
                // The codex rollout leg: a payload user message opens an
                // item, an assistant message extends the reply, and the
                // `final_answer` phase is the turn's end reply. Every other
                // payload kind is the agent's plumbing.
                let payload = obj.get("payload").cloned().unwrap_or(Value::Null);
                if payload.get("type").and_then(Value::as_str) != Some("message") {
                    continue;
                }
                match payload.get("role").and_then(Value::as_str) {
                    Some("user") => {
                        let text = turn_text(&obj);
                        if text.trim().is_empty() {
                            continue;
                        }
                        let p = classify_turn(&obj, bus, session);
                        if matches!(p, Provenance::Harness(_) | Provenance::Relay(_)) {
                            mail_turn = is_worker_mail(p);
                            if mail_turn {
                                gap_sink(&mut open, &mut items, &mut lead_gap)
                                    .extend(mail_entries(&text, turn_stamp(&obj).unwrap_or("")));
                            }
                            close(&mut open, &mut reply, &mut item_start, &mut items);
                            continue;
                        }
                        mail_turn = false;
                        if crate::provenance::classify(&text).is_err() {
                            // Harness machinery (bare commands, skip rules):
                            // the queue refuses it, so no ack join exists.
                            close(&mut open, &mut reply, &mut item_start, &mut items);
                            continue;
                        }
                        // Codex harness context: the rollout opens with the
                        // machine's own instructions payload, which reads as
                        // a user message. No person asked it; it opens no
                        // item. The prefixes are the measured envelope
                        // shapes (sampled off a live 2-day rollout).
                        let trimmed = text.trim_start();
                        if [
                            "# AGENTS.md instructions",
                            "<INSTRUCTIONS>",
                            "<ENVIRONMENT_CONTEXT>",
                            "<user_instructions>",
                            "<turn_context>",
                        ]
                        .iter()
                        .any(|p| trimmed.starts_with(p))
                        {
                            close(&mut open, &mut reply, &mut item_start, &mut items);
                            continue;
                        }
                        let Some(text) = typed_part(&text).or_else(|| {
                            let t = text.trim();
                            (!t.is_empty()).then(|| t.to_string())
                        }) else {
                            close(&mut open, &mut reply, &mut item_start, &mut items);
                            continue;
                        };
                        let cleaned =
                            crate::provenance::classify(&turn_text(&obj)).unwrap_or_default();
                        open_new(
                            &mut open,
                            &mut reply,
                            &mut item_start,
                            &mut open_line,
                            &mut items,
                            &mut resuming,
                            turn_stamp(&obj).unwrap_or("").to_string(),
                            text,
                            crate::operator_turns::turn_id(&obj, &cleaned, opener_line as usize),
                            line_start,
                            opener_line,
                        );
                    }
                    Some("assistant") => {
                        let text = turn_text(&obj);
                        let ends = payload.get("phase").and_then(Value::as_str)
                            == Some("final_answer")
                            && !text.trim().is_empty();
                        if open.is_none() {
                            if ends && mail_turn {
                                mail_turn = false;
                                gap_sink(&mut open, &mut items, &mut lead_gap)
                                    .push(lead_update(&text, turn_stamp(&obj).unwrap_or("")));
                            }
                            continue;
                        }
                        let Some(o) = open.as_mut() else {
                            continue;
                        };
                        if !text.trim().is_empty() {
                            reply.push(text.clone());
                        }
                        if o.end_reply.is_none() && ends {
                            o.end_reply = Some(text);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    let consumed = base + pos as u64;
    let lines = line_no;
    let mut tail = None;
    if let Some(o) = open {
        items.push(YouItem {
            reply_text: reply.join("\n\n"),
            ts: o.ts.clone(),
            typed_text: o.typed_text.clone(),
            turn_id: o.turn_id.clone(),
            end_reply: o.end_reply.unwrap_or_default(),
            gap: o.gap,
        });
        tail = Some(WalkTail {
            item_start: item_start.unwrap_or(base),
            consumed,
            ts: o.ts,
            typed_text: o.typed_text,
            item_line: open_line.unwrap_or(0),
            turn_id: o.turn_id,
        });
    }
    WalkOut {
        items,
        tail,
        consumed,
        lines,
        lead_gap,
    }
}

fn lead_update(text: &str, ts: &str) -> GapEntry {
    GapEntry::LeadUpdate {
        ts: ts.to_string(),
        text: text.trim().chars().take(400).collect(),
    }
}

/// The trailing item's opener row's absolute line index. A resume re-reads
/// from `item_start`, so the opener is the suffix's first row and its index
/// is the newline count before `base`; on a non-resume walk the opener is
/// found by the same count from zero.
/// Classify one non-meta user row. `None` for shapes that never touch the
/// walk: tool results (a turn's own plumbing) and rows with no text.
fn classify_user_row(obj: &Value, bus: &BusIndex, session: &str) -> Option<Provenance> {
    if !is_user_turn(obj) {
        return None;
    }
    let text = turn_text(obj);
    if text.trim().is_empty() {
        return None;
    }
    let p = classify_turn(obj, bus, session);
    if matches!(p, Provenance::Harness(HarnessKind::CommandInvocation)) {
        // Out of scope by the module doc: the envelope renders poorly.
        return None;
    }
    Some(p)
}

/// The per-session cache behind the projection: what one transcript's walk
/// produced, kept beside intel's rollup cache under `<home>/intel/`. A
/// sibling file with its own VERSION, never a shared one: intel's version
/// bumps must not invalidate You entries and vice versa. Shape follows
/// `RollupEntry` (offset + head sample), advanced offset-anchored: an alive
/// entry re-walks only from the trailing item's start, replaces it, and
/// appends the rest.
#[derive(Debug, Default, Serialize, Deserialize)]
struct YouCache {
    version: u32,
    entries: BTreeMap<String, YouEntry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct YouEntry {
    /// Bytes consumed through the last complete row at cache time.
    offset: u64,
    /// Absolute line index `offset` sits at, the fold base for derived turn
    /// ids on the next suffix walk.
    #[serde(default)]
    lines: u64,
    head_sha: String,
    head_len: u64,
    items: Vec<YouItem>,
    /// The trailing item's resume state, `None` when the transcript ended on
    /// a machine row (the next advance reads only new bytes).
    open: Option<WalkTail>,
    /// Gap entries read before the transcript's first typed turn: no item
    /// holds them, so the projection names the count.
    #[serde(default)]
    gap_dropped: u64,
    /// The transcript's size and mtime (ns) at cache time: a file that
    /// still matches both is not opened again.
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime_ns: u64,
}

/// Bumped 2026-11-21 to 6: items carry the gap band, so a cached walk
/// computed before it holds no worker mail at all.
/// Bumped to 7: the dispatch seed drops a spawned session's first user row,
/// so entries computed before it carry an item the seeded walk never opens.
/// Bumped to 8: codex hook prompts, skill bodies and shell echoes, fno
/// daemon notices, `control:` relays and pasted mail read as machine rows,
/// so entries computed before it hold them as asks.
/// Bumped to 10: mail the mux cut into one paste reads as a machine row.
const YOU_CACHE_VERSION: u32 = 10;

/// The loaded cache plus its lock discipline. `save` is best effort: an
/// unwritable cache degrades the next projection to a full re-walk.
pub(crate) struct YouStore {
    path: PathBuf,
    cache: YouCache,
    /// Persisted on save; a contended lock runs advance read-only.
    persist: bool,
    /// The requests reach keeps only what an ask row reads: each reply cut
    /// to its head and tail, and drops a session this run did not advance
    /// once its newest item is older than `TRIM_KEEP_DAYS`, so a narrow
    /// `--since` run never evicts the wider window another read cached.
    trim: bool,
    visited: std::collections::HashSet<String>,
    /// The seeded sessions for this fold: see [`spawned_sessions`]. Empty
    /// keeps every first turn, the historical behavior.
    spawned: HashSet<String>,
    /// An entry changed since the last write; an unchanged store is not
    /// rewritten.
    dirty: bool,
}

/// A trimmed reply keeps its head, which the 200-char excerpt reads, and
/// its tail, which tells whether the reply ended on a question.
const TRIM_HEAD: usize = 600;
const TRIM_TAIL: usize = 40;
const TRIM_KEEP_DAYS: i64 = 60;

fn trim_reply(text: &mut String) {
    let n = text.chars().count();
    if n <= TRIM_HEAD + TRIM_TAIL {
        return;
    }
    let head: String = text.chars().take(TRIM_HEAD).collect();
    let tail: String = text.chars().skip(n - TRIM_TAIL).collect();
    *text = format!("{head}\u{2026}{tail}");
}

impl YouStore {
    pub(crate) fn open(path: PathBuf, persist: bool) -> Self {
        Self::open_with(path, persist, false)
    }

    /// The requests reach's own store: trimmed replies, pruned to the
    /// sessions one run advanced. It keys off the same version, so a reader
    /// change that clears the live cache clears this one too.
    pub(crate) fn open_trimmed(path: PathBuf, persist: bool) -> Self {
        Self::open_with(path, persist, true)
    }

    fn open_with(path: PathBuf, persist: bool, trim: bool) -> Self {
        let cache = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<YouCache>(&raw).ok())
            .filter(|c| c.version == YOU_CACHE_VERSION)
            .unwrap_or(YouCache {
                version: YOU_CACHE_VERSION,
                entries: Default::default(),
            });
        YouStore {
            path,
            cache,
            persist,
            trim,
            visited: Default::default(),
            spawned: Default::default(),
            dirty: false,
        }
    }

    /// The seeded sessions for this fold: the spawn registry's parent edges.
    /// Set once after `open`; the walk reads it on every advance.
    pub(crate) fn with_spawned(&mut self, spawned: HashSet<String>) {
        self.spawned = spawned;
    }

    /// One session's You items, oldest first, advancing the cache entry.
    pub(crate) fn advance(&mut self, path: &Path, session: &str, bus: &BusIndex) -> Vec<YouItem> {
        self.visited.insert(session.to_string());
        let Ok(meta) = std::fs::metadata(path) else {
            return self
                .cache
                .entries
                .get(session)
                .map(|e| e.items.clone())
                .unwrap_or_default();
        };
        let size = meta.len();
        let mtime_ns = mtime_ns(&meta);
        let entry = self.cache.entries.get(session);
        if let Some(e) = entry.filter(|e| (e.size, e.mtime_ns) == (size, mtime_ns) && mtime_ns > 0)
        {
            return e.items.clone();
        }
        let alive = entry.is_some_and(|e| {
            size >= e.offset
                && crate::transcript_activity::head_sample(path, e.head_len).as_deref()
                    == Some(e.head_sha.as_str())
        });
        let out = if alive {
            let e = entry.expect("checked");
            let (start, line_base) = match e.open.as_ref() {
                Some(t) => (t.item_start, t.item_line),
                None => (e.offset, e.lines),
            };
            match read_range(path, start, size) {
                // A resumed walk sees only the suffix, so the cached items
                // stay the prefix: drop exactly the open one it rebuilds,
                // or none when the previous entry closed cleanly.
                Ok(text) => {
                    let out = walk(
                        &text,
                        start,
                        line_base,
                        bus,
                        session,
                        e.open.clone(),
                        &self.spawned,
                    );
                    let keep = e.items.len().saturating_sub(usize::from(e.open.is_some()));
                    let mut items = e.items[..keep].to_vec();
                    // A suffix after a closed item opens mid-gap: what it
                    // read before its first opener belongs to that item.
                    let mut dropped = e.gap_dropped;
                    match items.last_mut() {
                        Some(last) => last.gap.extend(out.lead_gap),
                        None => dropped += out.lead_gap.len() as u64,
                    }
                    items.extend(out.items);
                    (
                        WalkOut {
                            items,
                            tail: out.tail,
                            consumed: out.consumed,
                            lines: out.lines,
                            lead_gap: Vec::new(),
                        },
                        dropped,
                    )
                }
                Err(_) => full_walk(path, bus, session, &self.spawned),
            }
        } else {
            full_walk(path, bus, session, &self.spawned)
        };
        let (mut out, gap_dropped) = out;
        if self.trim {
            for item in &mut out.items {
                trim_reply(&mut item.reply_text);
                trim_reply(&mut item.end_reply);
            }
        }
        let mut head_len = size.min(crate::transcript_activity::HEAD_SAMPLE_BYTES);
        let head_sha = crate::transcript_activity::head_sample(path, head_len).unwrap_or_default();
        if head_sha.is_empty() {
            // No head, no entry: the next advance retries fresh instead of
            // carrying a head that reads as replaced forever.
            head_len = 0;
        }
        self.cache.entries.insert(
            session.to_string(),
            YouEntry {
                offset: out.consumed,
                lines: out.lines,
                head_sha,
                head_len,
                items: out.items.clone(),
                open: out.tail,
                gap_dropped,
                size,
                mtime_ns,
            },
        );
        self.dirty = true;
        out.items
    }

    /// The gap entries the session's walk could hang on no item.
    pub(crate) fn gap_dropped(&self, session: &str) -> u64 {
        self.cache.entries.get(session).map_or(0, |e| e.gap_dropped)
    }

    /// Atomic save, mode 600. A read-only store (contended lock, no home)
    /// saves nothing, and neither does a run that changed no entry.
    pub(crate) fn save(&mut self) {
        if self.trim {
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(TRIM_KEEP_DAYS))
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string();
            let visited = &self.visited;
            let before = self.cache.entries.len();
            self.cache.entries.retain(|sid, e| {
                visited.contains(sid) || e.items.last().is_some_and(|i| i.ts >= cutoff)
            });
            self.dirty |= self.cache.entries.len() != before;
        }
        self.write();
    }

    /// A mid-walk save that prunes nothing: a read killed before its end
    /// (the boards bound it) keeps the entries it already walked.
    pub(crate) fn checkpoint(&mut self) {
        self.write();
    }

    fn write(&mut self) {
        if !self.persist || !self.dirty {
            return;
        }
        let Ok(doc) = serde_json::to_vec(&self.cache) else {
            return;
        };
        let Some(parent) = self.path.parent() else {
            return;
        };
        // The store copies the operator's words out of the transcript
        // store, so it keeps that store's modes: 0700 folder, 0600 file.
        use std::os::unix::fs::PermissionsExt;
        let private = std::fs::create_dir_all(parent).and_then(|()| {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
        });
        if private.is_err() {
            return;
        }
        // Named after the cache file: two stores share one directory.
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
        else {
            return;
        };
        if f.write_all(&doc).is_err() {
            return;
        }
        if std::fs::rename(&tmp, &self.path).is_ok() {
            self.dirty = false;
        }
    }
}

/// A file's mtime in ns since the epoch, 0 when the platform gives none.
fn mtime_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// A walk from byte zero, with the count of gap entries no item holds.
fn full_walk(
    path: &Path,
    bus: &BusIndex,
    session: &str,
    spawned: &HashSet<String>,
) -> (WalkOut, u64) {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut out = walk(&text, 0, 0, bus, session, None, spawned);
            let dropped = std::mem::take(&mut out.lead_gap).len() as u64;
            (out, dropped)
        }
        Err(_) => (
            WalkOut {
                items: Vec::new(),
                tail: None,
                consumed: 0,
                lines: 0,
                lead_gap: Vec::new(),
            },
            0,
        ),
    }
}

fn read_range(path: &Path, start: u64, end: u64) -> Result<String, std::io::Error> {
    if start >= end {
        return Ok(String::new());
    }
    let mut file = std::fs::File::open(path)?;
    file.seek(std::io::SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((end - start) as usize);
    file.take(end - start).read_to_end(&mut buf)?;
    String::from_utf8(buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// The freshness window: a session whose transcript mtime falls inside it
/// gets a You thread in the projection. Settled 2026-10-27 from the measured
/// cost ladder (2086 claude transcripts, 3.6 GB): the 2-day window held 19
/// files and 255 MB; the 7-day window held 173 files and 556 MB, too heavy
/// for a cold tab open.
const WINDOW_SECS: u64 = 2 * 86_400;

/// Everything the projection-facing walk needs, injectable so tests run
/// against fixtures instead of a live home.
pub(crate) struct YouInputs<'a> {
    pub registry: &'a [Value],
    pub projects_dir: PathBuf,
    /// The fno home (`~/.fno`): the bus log and the You cache resolve
    /// through it exactly as `journal_bus_path` builds them.
    pub home_root: PathBuf,
    pub cache_path: PathBuf,
    /// The operator-capture dir: the session enumerator (each
    /// `<session>.scan.json` names its transcript) and the ack-ledger home.
    pub capture_dir: PathBuf,
}

/// The registry's display-name join, typed once (R1): session id to name.
/// Rows missing either field drop out.
fn registry_names(registry: &[Value]) -> std::collections::HashMap<String, String> {
    registry
        .iter()
        .filter_map(|reg| {
            let row: RegistryName = serde_json::from_value(reg.clone()).ok()?;
            (!row.harness_session_id.is_empty() && !row.name.is_empty())
                .then(|| (row.harness_session_id, row.name))
        })
        .collect()
}

/// The two registry fields the display-name joins read.
#[derive(serde::Deserialize, Default)]
struct RegistryName {
    #[serde(default)]
    harness_session_id: String,
    #[serde(default)]
    name: String,
}

/// A claude chat's log: under its registry cwd's folder, else under the
/// folder that holds its id. A chat moved from another machine keeps the
/// old folder name.
pub(crate) fn claude_log(projects_dir: &Path, cwd: &str, sid: &str) -> Option<PathBuf> {
    let slug = crate::claude_ask::claude_cwd_slug(Path::new(cwd));
    let direct = projects_dir.join(slug).join(format!("{sid}.jsonl"));
    if direct.exists() {
        return Some(direct);
    }
    crate::claude_drive::find_transcript_in(projects_dir, sid)
}

/// One You row per session whose transcript carries typed turns inside the
/// window, newest first: every registry-named claude session, plus every
/// capture-dir session (`*.scan.json` names the transcript) the registry
/// misses - codex rollouts and sessions no mail ever named. Each item embeds
/// its `state` (`answered` / `pending` / `acked`) read from the end reply
/// and the session's ack ledger. The caller embeds the rows as the
/// projection's `you` section. Fail-open end to end: a missing bus, a
/// contended cache lock, a missing transcript, an unreadable capture dir or
/// a registry with no claude rows all read as fewer or empty rows, never an
/// error.
pub(crate) fn project_you(inputs: &YouInputs) -> Vec<Value> {
    let dot_fno = inputs.home_root.parent().unwrap_or(&inputs.home_root);
    let bus = BusIndex::load(&crate::mail_paths::bus_log_path(dot_fno));
    let lock =
        crate::gh_budget::FileLock::try_acquire(&crate::gh_budget::lock_path(&inputs.cache_path));
    let persist = lock.is_ok();
    let mut store = YouStore::open(inputs.cache_path.clone(), persist);
    store.with_spawned(spawned_sessions(inputs.registry));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Display names from the registry across every harness, keyed by session
    // id; the capture-dir leg falls back to the id's first eight chars.
    let names = registry_names(inputs.registry);
    // The walk list: registry claude rows first (the shape the Me rows have
    // always read), then capture-dir sessions the registry missed.
    let mut sessions: Vec<(String, PathBuf)> = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    for reg in inputs.registry {
        let harness = reg.get("harness").and_then(Value::as_str).unwrap_or("");
        let Some(sid) = reg
            .get("harness_session_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if harness.as_harness() != Harness::Claude {
            continue;
        }
        let cwd = reg.get("cwd").and_then(Value::as_str).unwrap_or("");
        // A chat with no log stays unseen, so the capture-dir leg can
        // still supply its path.
        let Some(transcript) = claude_log(&inputs.projects_dir, cwd, sid) else {
            continue;
        };
        if seen.insert(sid.to_string()) {
            sessions.push((sid.to_string(), transcript));
        }
    }
    for (sid, transcript) in capture_sessions(&inputs.capture_dir, now) {
        let may_read = crate::own_conversations::may_read(&inputs.home_root, &sid);
        if may_read && seen.insert(sid.clone()) {
            sessions.push((sid, transcript));
        }
    }
    let mut rows: Vec<Value> = Vec::new();
    for (sid, transcript) in sessions {
        let Ok(meta) = std::fs::metadata(&transcript) else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if now.saturating_sub(mtime) > WINDOW_SECS {
            continue;
        }
        let acked = crate::operator_turns::read_acked_turn_ids(
            &crate::operator_turns::ledger_path(&inputs.capture_dir, &sid),
        )
        .unwrap_or_default();
        let items = store.advance(&transcript, &sid, &bus);
        if items.is_empty() {
            continue;
        }
        let gap_dropped = store.gap_dropped(&sid);
        let items: Vec<Value> = items.iter().map(|i| item_json(i, &acked)).collect();
        rows.push(json!({
            "session_id": sid,
            "name": names
                .get(sid.as_str())
                .map(|n| n.to_string())
                .unwrap_or_else(|| sid.get(..8).unwrap_or(&sid).to_string()),
            "last_ts": items
                .last()
                .and_then(|i| i.get("ts").and_then(Value::as_str))
                .unwrap_or_default()
                .to_string(),
            "items": items,
            "gap_dropped": gap_dropped,
        }));
    }
    if persist {
        store.save();
    }
    rows.sort_by(|a, b| {
        b.get("last_ts")
            .and_then(Value::as_str)
            .cmp(&a.get("last_ts").and_then(Value::as_str))
    });
    rows
}

/// The spawn registry's parent edges: every session another agent started.
/// The first user row such a session sees is the dispatch payload, never a
/// person's ask, so the walk seeds it out the way it already seeds a
/// headless session's first row. The registry is the one authorship record
/// that survives: the transcript row carries the same origin shape as a
/// person's typed turn, so the row's own fields cannot tell a lead's
/// dispatch from an operator's ask in a bg session.
/// The registry row fields the seed reads, parsed once into a typed shape.
#[derive(Deserialize)]
struct SpawnEdgeRow {
    #[serde(default)]
    harness_session_id: Option<String>,
    #[serde(default)]
    spawned_by_session: Option<String>,
}

pub(crate) fn spawned_sessions(registry: &[Value]) -> HashSet<String> {
    registry
        .iter()
        .filter_map(|reg| serde_json::from_value::<SpawnEdgeRow>(reg.clone()).ok())
        .filter_map(
            |row| match (row.harness_session_id, row.spawned_by_session) {
                (Some(sid), Some(parent)) if !sid.is_empty() && !parent.is_empty() => Some(sid),
                _ => None,
            },
        )
        .collect()
}

/// Capture-dir sessions: each window-fresh `<session>.scan.json` names its
/// transcript, which is how codex rollouts and unregistered sessions enter.
/// A scan file that fails to parse or names a missing transcript is skipped.
fn capture_sessions(capture_dir: &Path, now: u64) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(capture_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(sid) = name.strip_suffix(".scan.json") else {
            continue;
        };
        if sid.is_empty() {
            continue;
        }
        let transcript = std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| {
                v.get("transcript")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
            });
        // The window reads the TRANSCRIPT's mtime, never the scan file's:
        // a session typed into today whose last queue read is three days
        // old would otherwise fall out of the view until its next hook
        // beat rewrites the scan.
        if let Some(transcript) = transcript {
            let fresh = std::fs::metadata(&transcript)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .is_some_and(|mtime| now.saturating_sub(mtime) <= WINDOW_SECS);
            if fresh {
                out.push((sid.to_string(), transcript));
            }
        }
    }
    out
}

/// One item's projection shape: the YouItem fields plus the state the ack
/// ledger and the reply text decide.
fn item_json(item: &YouItem, acked: &std::collections::HashSet<String>) -> Value {
    let mut v = serde_json::to_value(item).unwrap_or(Value::Null);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "state".into(),
            Value::String(item_state(item, acked).into()),
        );
        obj.insert(
            "asks_you".into(),
            Value::Bool(reply_asks_user(&item.end_reply)),
        );
    }
    v
}

/// True when the end reply hands the turn back with a question: its last
/// non-empty line, closing quotes and code marks trimmed, ends with `?`.
/// The one rule the You thread's "waiting on you" state and the requests
/// pass read.
pub(crate) fn reply_asks_user(end_reply: &str) -> bool {
    end_reply
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .is_some_and(|l| {
            l.trim_end_matches(['"', '\'', '`', '*', '_', ')', '\u{201d}', '\u{2019}'])
                .ends_with('?')
        })
}

/// An item's state: `acked` when its turn id sits in the session ledger;
/// else `pending` when the answer is empty or a deferral-only stub
/// ("Queued; I will report when it lands."); else `answered`. The deferral
/// flip rule the plan once sketched is deleted: measured on 133a419b (646
/// items), only two replies were deferral-shaped, neither a pure stub, and
/// the rule would read work text as a non-answer.
fn item_state(item: &YouItem, acked: &std::collections::HashSet<String>) -> &'static str {
    if acked.contains(&item.turn_id) {
        return "acked";
    }
    let text = if item.end_reply.trim().is_empty() {
        &item.reply_text
    } else {
        &item.end_reply
    };
    let t = text.trim();
    if t.is_empty() || is_deferral_only(t) {
        "pending"
    } else {
        "answered"
    }
}

/// A reply that is one short line opening with a deferral phrase and
/// carrying nothing else (AC3's "Queued; I will report when it lands.").
fn is_deferral_only(t: &str) -> bool {
    if t.contains('\n') || t.chars().count() > 120 {
        return false;
    }
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(queued|noted|on it|ack\w*|in progress)\b").expect("valid pattern")
    })
    .is_match(t)
}

/// The flat cross-session asks list behind `fno inbox user list --all`:
/// one row per item over every enumerated session, pending first, the rest
/// newest first. Row fields: `session_id`, `name`, `turn_id`, `ts`,
/// `typed_text`, `reply_excerpt`, `state`.
pub(crate) fn asks_rows(inputs: &YouInputs) -> Vec<Value> {
    let mut flat: Vec<Value> = project_you(inputs)
        .iter()
        .flat_map(|row| {
            let sid = row.get("session_id").and_then(Value::as_str).unwrap_or("");
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            row.get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            json!({
                                "session_id": sid,
                                "name": name,
                                "turn_id": item.get("turn_id").and_then(Value::as_str).unwrap_or(""),
                                "ts": item.get("ts").and_then(Value::as_str).unwrap_or(""),
                                "typed_text": item.get("typed_text").and_then(Value::as_str).unwrap_or(""),
                                "reply_excerpt": reply_excerpt(
                                    item.get("end_reply").and_then(Value::as_str).unwrap_or(""),
                                    item.get("reply_text").and_then(Value::as_str).unwrap_or(""),
                                ),
                                "state": item.get("state").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect();
    let state_rank = |v: &Value| match v.get("state").and_then(Value::as_str) {
        Some("pending") => 0,
        _ => 1,
    };
    fn row_ts(v: &Value) -> &str {
        v.get("ts").and_then(Value::as_str).unwrap_or("")
    }
    flat.sort_by(|a, b| {
        state_rank(a)
            .cmp(&state_rank(b))
            .then(row_ts(b).cmp(row_ts(a)))
    });
    flat
}

/// Every transcript a `--since` reach walks: claude sessions one level under
/// each project dir, and codex rollouts anywhere under `codex_dir`, whose
/// mtime is at or after `since_epoch`. Project dirs named `-private-*` hold
/// eval and probe fixtures whose scripted user rows are nobody's ask, so
/// they are skipped. A symlinked project dir lists the same files twice, so
/// a session id is kept once.
fn since_transcripts(
    projects_dir: &Path,
    codex_dir: &Path,
    since_epoch: u64,
) -> Vec<(String, PathBuf, String)> {
    let fresh = |p: &Path| {
        std::fs::metadata(p)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some_and(|d| d.as_secs() >= since_epoch)
    };
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(projects_dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();
    for dir in dirs {
        let project = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if project.starts_with("-private-") {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in rd.flatten().map(|e| e.path()) {
            let Some(sid) = path
                .extension()
                .filter(|x| *x == "jsonl")
                .and_then(|_| path.file_stem())
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if fresh(&path) && seen.insert(sid.clone()) {
                out.push((sid, path, project.clone()));
            }
        }
    }
    let mut stack = vec![codex_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in rd.flatten().map(|e| e.path()) {
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(stem) = path
                .extension()
                .filter(|x| *x == "jsonl")
                .and_then(|_| path.file_stem())
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            // `rollout-<stamp>-<uuid>`: the uuid is the session id.
            let sid = stem.get(stem.len().saturating_sub(36)..).unwrap_or(stem);
            if fresh(&path) && seen.insert(sid.to_string()) {
                out.push((sid.to_string(), path, "codex".to_string()));
            }
        }
    }
    out
}

/// One typed ask reached back by `--since`: the asks-list row fields, plus
/// whether the reply before it ended on a question (a short typed answer to
/// that question is a reply, not a request).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct AskTurn {
    pub session_id: String,
    pub name: String,
    pub turn_id: String,
    pub ts: String,
    pub typed_text: String,
    pub reply_excerpt: String,
    pub state: &'static str,
    pub project: String,
    pub transcript: String,
    #[serde(skip)]
    pub after_question: bool,
}

/// How often a long walk saves what it has: a cold 30-day reach measured
/// 63 s, past the boards' 30 s bound on the read.
const CHECKPOINT_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// The asks reached back to `since` (a `YYYY-MM-DD` date): every transcript
/// on disk touched since the date, through the same splitter, keeping items
/// stamped on or after it, oldest first. The walk advances a trimmed store
/// at `cache_path`, so a warm read re-walks only transcripts that grew; a
/// contended lock reads through without saving.
pub(crate) fn ask_turns_since(
    inputs: &YouInputs,
    codex_dir: &Path,
    cache_path: &Path,
    since: &str,
    since_epoch: u64,
) -> Vec<AskTurn> {
    let dot_fno = inputs.home_root.parent().unwrap_or(&inputs.home_root);
    let bus = BusIndex::load(&crate::mail_paths::bus_log_path(dot_fno));
    let lock = crate::gh_budget::FileLock::try_acquire(&crate::gh_budget::lock_path(cache_path));
    let persist = lock.is_ok();
    let mut store = YouStore::open_trimmed(cache_path.to_path_buf(), persist);
    // Display names from the registry, keyed by session id: a turn's name is
    // the session's registry handle, or empty when none stands - the id
    // never reads as a name.
    let names = registry_names(inputs.registry);
    store.with_spawned(spawned_sessions(inputs.registry));
    let mut turns: Vec<AskTurn> = Vec::new();
    let mut saved_at = std::time::Instant::now();
    for (sid, path, project) in since_transcripts(&inputs.projects_dir, codex_dir, since_epoch) {
        if !crate::own_conversations::may_read(&inputs.home_root, &sid) {
            continue;
        }
        if saved_at.elapsed() >= CHECKPOINT_EVERY {
            store.checkpoint();
            saved_at = std::time::Instant::now();
        }
        let acked = crate::operator_turns::read_acked_turn_ids(
            &crate::operator_turns::ledger_path(&inputs.capture_dir, &sid),
        )
        .unwrap_or_default();
        let turn_name = names.get(sid.as_str()).cloned().unwrap_or_default();
        let mut asked = false;
        for item in store.advance(&path, &sid, &bus) {
            let after_question = std::mem::replace(&mut asked, ends_on_question(&item));
            if item.ts.as_str() < since {
                continue;
            }
            turns.push(AskTurn {
                session_id: sid.clone(),
                name: turn_name.clone(),
                state: item_state(&item, &acked),
                reply_excerpt: reply_excerpt(&item.end_reply, &item.reply_text),
                turn_id: item.turn_id,
                ts: item.ts,
                typed_text: item.typed_text,
                project: project.clone(),
                transcript: path.display().to_string(),
                after_question,
            });
        }
    }
    store.save();
    turns.sort_by(|a, b| a.ts.cmp(&b.ts));
    turns
}

/// The reply a person answers next: the end reply when the turn reached
/// one, else the visible reply, read by the one "asks you" rule.
fn ends_on_question(item: &YouItem) -> bool {
    let text = if item.end_reply.trim().is_empty() {
        &item.reply_text
    } else {
        &item.end_reply
    };
    reply_asks_user(text)
}

/// The asks list reached back to `since` behind `fno inbox user list --all
/// --since`: [`ask_turns_since`] serialized, oldest first, so an audit reads
/// them in order. Rows carry the asks-list fields plus `project` (the claude
/// project dir, or `codex`) and `transcript`.
pub(crate) fn asks_since(
    inputs: &YouInputs,
    codex_dir: &Path,
    cache_path: &Path,
    since: &str,
    since_epoch: u64,
) -> Vec<Value> {
    ask_turns_since(inputs, codex_dir, cache_path, since, since_epoch)
        .iter()
        .map(|turn| serde_json::to_value(turn).unwrap_or(Value::Null))
        .collect()
}

/// One line of the reply an ask got: the end reply when the turn reached
/// one, else the visible reply; newline runs collapse so a row stays one
/// row; cut at 200 chars.
fn reply_excerpt(end_reply: &str, reply_text: &str) -> String {
    let text = if end_reply.trim().is_empty() {
        reply_text
    } else {
        end_reply
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(200).collect();
    if flat.chars().count() > 200 {
        out.push('\u{2026}');
    }
    out
}

#[cfg(test)]
#[path = "you_threads_tests.rs"]
mod tests;
