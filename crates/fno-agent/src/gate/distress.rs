//! The `<help>` distress side channel : parse the tag from the
//! stopping message, append the deduped `blocked` event row, and push it to
//! the parent spawn lineage. Deliberately separate from the stop DECISION -
//! a help tag never changes the verdict; it tells the parent the session is
//! stuck without stopping it - and named by the one question it answers, so
//! the transcript readers it needs live beside it instead of growing
//! loopcheck further.

use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::claims::append_event_line;
use crate::loopcheck::{
    bounded_read, log_bounded_read_error, loopcheck_fno_bin, now_rfc3339_utc, parse_xml_attr,
    try_flag_value,
};

/// Which distress vocabulary produced the row. `help` for the in-session
/// `<help>` tag, `result_blocked` for a `RESULT: BLOCKED` return-contract
/// line. Lands on the envelope as `data.kind`; the events `type` stays
/// `blocked` for both (the v1 protocol enum is additive-only).
#[derive(Debug, PartialEq)]
pub(crate) enum DistressKind {
    Help,
    ResultBlocked,
}

impl DistressKind {
    fn as_str(&self) -> &'static str {
        match self {
            DistressKind::Help => "help",
            DistressKind::ResultBlocked => "result_blocked",
        }
    }
}

/// Why the session is stuck, from the `<help class="...">` attribute. The
/// router (help_router.rs) routes on this class, so the parse is total:
/// a missing or unknown class reads Unclassified and still gets a route
/// (question at the next rung), never a silent skip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HelpClass {
    StalePlan,
    MissingPrereq,
    CiRed,
    Stuck,
    Held,
    Wait,
    EnvDenied,
    GateDeadlock,
    GateUnsatisfiable,
    Question,
    Budget,
    Unclassified,
}

impl HelpClass {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            HelpClass::StalePlan => "stale-plan",
            HelpClass::MissingPrereq => "missing-prereq",
            HelpClass::CiRed => "ci-red",
            HelpClass::Stuck => "stuck",
            HelpClass::Held => "held",
            HelpClass::Wait => "wait",
            HelpClass::EnvDenied => "env-denied",
            HelpClass::GateDeadlock => "gate-deadlock",
            HelpClass::GateUnsatisfiable => "gate-unsatisfiable",
            HelpClass::Question => "question",
            HelpClass::Budget => "budget",
            HelpClass::Unclassified => "unclassified",
        }
    }

    /// The inverse of `as_str`; anything unknown reads Unclassified so the
    /// router's exhaustive match stays total over a growing vocabulary.
    pub(crate) fn parse(s: &str) -> HelpClass {
        match s {
            "stale-plan" => HelpClass::StalePlan,
            "missing-prereq" => HelpClass::MissingPrereq,
            "ci-red" => HelpClass::CiRed,
            "stuck" => HelpClass::Stuck,
            "held" => HelpClass::Held,
            "wait" => HelpClass::Wait,
            "env-denied" => HelpClass::EnvDenied,
            "gate-deadlock" => HelpClass::GateDeadlock,
            "gate-unsatisfiable" => HelpClass::GateUnsatisfiable,
            "question" => HelpClass::Question,
            "budget" => HelpClass::Budget,
            _ => HelpClass::Unclassified,
        }
    }
}

/// A distress parsed from the stopping message: either a
/// `<help reason="..." evidence="...">` tag or a `RESULT: BLOCKED` return.
/// Deliberately NOT an `Intent` variant: a distress never changes the stop
/// decision; it fires a side channel that tells the parent spawn lineage the
/// session is stuck without stopping it.
#[derive(Debug, PartialEq)]
pub(crate) struct HelpDistress {
    reason: String,
    evidence: Option<String>,
    kind: DistressKind,
    class: HelpClass,
}

impl HelpDistress {
    /// The parsed class, read-only: the decision corpus labels on it.
    pub(crate) fn class(&self) -> HelpClass {
        self.class
    }
    /// The parsed `evidence` attribute, read-only: the watchdog's sandbox
    /// verdict matches on it without re-parsing the tag.
    pub(crate) fn evidence(&self) -> Option<&str> {
        self.evidence.as_deref()
    }
}

/// The one constructor for callers outside this module: the stuck row the
/// self-cancel path writes. The fields stay private to the emitter, so a
/// distress keeps its one shape at the door it is parsed at.
pub(crate) fn help_distress_stuck(reason: String, evidence: Option<String>) -> HelpDistress {
    HelpDistress {
        reason,
        evidence,
        kind: DistressKind::Help,
        class: HelpClass::Stuck,
    }
}

/// The held row the stop gate writes when the run is held on its own
/// dispatch: the spawn gate refused the node (share or provider cap) and
/// the node reads undispatched. Same shape as the parsed distresses; only
/// the door differs (built by the gate, not parsed from a message).
pub(crate) fn help_distress_held(reason: String, evidence: Option<String>) -> HelpDistress {
    HelpDistress {
        reason,
        evidence,
        kind: DistressKind::Help,
        class: HelpClass::Held,
    }
}

/// Copy `text` with every byte inside fenced code blocks and inline code
/// spans replaced by a space, so the scan that follows reads identical text
/// outside code and nothing at all inside it. A backtick-quoted `<help>` is
/// a worker talking about the protocol, not a distress; a fenced tag is a
/// quotation the same way. The copy is BYTE-length-preserving: a blanked
/// char becomes as many spaces as its UTF-8 length, so byte offsets into
/// the copy index the original and a caller can slice the raw text there.
pub(crate) fn blank_code_spans_and_fences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            for c in line.chars() {
                if c == '\n' {
                    out.push('\n');
                } else {
                    for _ in 0..c.len_utf8() {
                        out.push(' ');
                    }
                }
            }
            continue;
        }
        // A maximal run of n backticks is one inline-code delimiter, and the
        // next run of exactly n closes it, so a double-backtick span does
        // not cancel itself out. A run never crosses a line in the markdown
        // the transcripts carry, so the span state resets per line: one
        // unclosed run blanks only to the end of its line.
        let mut open_len = 0usize;
        let mut it = line.chars().peekable();
        while let Some(c) = it.next() {
            if c == '`' {
                let mut run = 1usize;
                while it.peek() == Some(&'`') {
                    it.next();
                    run += 1;
                }
                if open_len == 0 {
                    open_len = run;
                } else if run == open_len {
                    open_len = 0;
                }
                for _ in 0..run {
                    out.push('`');
                }
            } else if open_len > 0 && c != '\n' {
                for _ in 0..c.len_utf8() {
                    out.push(' ');
                }
            } else {
                out.push(c);
            }
        }
    }
    out
}

/// The opening tag must carry at least one `name=` attribute: the protocol
/// block always does, and a bare `<help>` in running text is prose naming
/// the protocol, not a distress.
pub(crate) fn carries_an_attribute(tag_body: &str) -> bool {
    tag_body
        .as_bytes()
        .windows(2)
        .any(|w| w[1] == b'=' && (w[0].is_ascii_alphanumeric() || w[0] == b'_'))
}

/// First `<help ...>` opening tag whose name is exactly `help` (a raw
/// `find("<help")` would also match `<helper>`), that carries at least one
/// attribute, and that sits outside inline code spans and fenced code
/// blocks: a tag a worker merely quotes or fences is prose, not a distress.
/// The closing `</help>` is optional - the wait directive's machine tag
/// ships without one and must still parse. An empty attribute VALUE still
/// parses (the events schema permits a reason-less blocked row); a bare
/// attribute-less tag does not.
pub(crate) fn extract_help_distress(text: &str) -> Option<HelpDistress> {
    let blanked = blank_code_spans_and_fences(text);
    let (start, tag_end) = find_help_tag(&blanked)?;
    let tag = &blanked[start..tag_end];
    Some(HelpDistress {
        reason: parse_xml_attr(tag, "reason").unwrap_or_default(),
        evidence: parse_xml_attr(tag, "evidence"),
        kind: DistressKind::Help,
        class: parse_xml_attr(tag, "class")
            .map(|c| HelpClass::parse(&c))
            .unwrap_or(HelpClass::Unclassified),
    })
}

/// The byte span `(start, past_gt)` of the first real help block's opening
/// tag, the same parse [`extract_help_distress`] runs. The code-blanking is
/// BYTE-length-preserving (a blanked char becomes as many spaces as its
/// UTF-8 length), so the span indexes the ORIGINAL text and a caller can
/// slice the raw block for display.
pub(crate) fn help_open_span(text: &str) -> Option<(usize, usize)> {
    if !text.contains("<help") {
        return None;
    }
    let blanked = blank_code_spans_and_fences(text);
    find_help_tag(&blanked)
}

/// The scan over already-blanked text: the first `<help` that opens a tag
/// (whitespace follows), carries at least one attribute, and is not prose.
fn find_help_tag(blanked: &str) -> Option<(usize, usize)> {
    let mut from = 0usize;
    while let Some(rel) = blanked[from..].find("<help") {
        let start = from + rel;
        let after = &blanked[start + "<help".len()..];
        let boundary = after.chars().next().is_some_and(|c| c.is_whitespace());
        if boundary {
            let tag_end = after.find('>')?;
            let end = start + "<help".len() + tag_end + 1;
            let tag = &blanked[start..end];
            if carries_an_attribute(&tag["<help".len()..tag.len() - 1]) {
                return Some((start, end));
            }
        }
        from = start + "<help".len();
    }
    None
}

/// The other half of the same distress vocabulary: a
/// `RESULT: BLOCKED` return, in either return-contract spelling - the plain
/// line grammar (`RESULT: BLOCKED`, reason on a following `REASON:` line)
/// and the preferred JSON object `{"result": "BLOCKED", ...}` in a fenced
/// block or a `<result>` wrapper, reason from its `summary`. A reason-less
/// return still parses; the distress itself is the signal.
pub(crate) fn extract_result_blocked(text: &str) -> Option<HelpDistress> {
    // The token must end the line or be followed by whitespace, so
    // RESULT: BLOCKEDX is prose, not a return.
    let is_blocked_line = |l: &str| -> bool {
        match l.trim_start().strip_prefix("RESULT: BLOCKED") {
            Some(rest) => rest.is_empty() || rest.starts_with(char::is_whitespace),
            None => false,
        }
    };
    for line in text.lines() {
        if is_blocked_line(line) {
            let reason = text
                .lines()
                .skip_while(|l| !is_blocked_line(l))
                .skip(1)
                .find_map(|l| {
                    l.trim_start()
                        .strip_prefix("REASON:")
                        .map(|r| r.trim().to_string())
                })
                .unwrap_or_default();
            return Some(HelpDistress {
                reason,
                evidence: None,
                kind: DistressKind::ResultBlocked,
                class: HelpClass::Unclassified,
            });
        }
    }
    extract_result_blocked_json(text)
}

/// The JSON twin: scan fenced ```json blocks and `<result>` wrappers for a
/// `{"result": "BLOCKED", ...}` object. Plain un-fenced `{...}` in prose is
/// deliberately not scanned: it is not a return-contract shape.
fn extract_result_blocked_json(text: &str) -> Option<HelpDistress> {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let closer = if trimmed.starts_with("```") {
            "```"
        } else if trimmed == "<result>" {
            "</result>"
        } else {
            i += 1;
            continue;
        };
        let mut body: Vec<&str> = Vec::new();
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim() != closer {
            body.push(lines[j]);
            j += 1;
        }
        let joined = body.join("\n");
        if let Ok(v) = serde_json::from_str::<Value>(joined.trim()) {
            if v.get("result").and_then(Value::as_str) == Some("BLOCKED") {
                return Some(HelpDistress {
                    reason: v
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    evidence: None,
                    kind: DistressKind::ResultBlocked,
                    class: HelpClass::Unclassified,
                });
            }
        }
        i = j + 1;
    }
    None
}

/// The stopping turn, read natively from the transcript tail: the assistant
/// entries since the newest user entry, their texts, and a turn key for the
/// dedup. This replaces the `newest-assistant-text` shell-out on the
/// distress path, so a help in an EARLIER assistant entry of the same turn
/// is found (the newest-entry-only read lost it), and no transcript reader
/// subprocess rides a stop fire. The claude shape (/message/role, content
/// blocks, top-level uuid) and the codex rollout shape (payload.role,
/// payload.content[].text, turn_id in the record metadata) both parse.
pub(crate) struct TurnRead {
    /// codex turn_id from the payload record, else the uuid of the newest
    /// assistant entry, else a hash of the turn text: the dedup key that
    /// keeps a re-fire on the SAME turn from writing a second row while a
    /// NEW turn with the same class climbs.
    pub turn_key: String,
    /// The newest assistant text in the turn that carries a distress, if
    /// any. Newest-first: the newest tag wins, mirroring the intent read.
    pub distress_text: Option<String>,
}

/// One transcript record's speaker and text, both harness shapes.
fn turn_role_and_text(val: &Value) -> (&str, String) {
    if let Some(role) = val.pointer("/payload/role").and_then(Value::as_str) {
        let text = val
            .pointer("/payload/content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        return (role, text);
    }
    let role = val
        .pointer("/message/role")
        .or_else(|| val.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("");
    (role, crate::loopcheck::extract_assistant_text(val))
}

/// True when the window already holds a user entry, so growing it further
/// cannot extend the turn.
fn turn_boundary_in_window(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        serde_json::from_str::<Value>(line.trim())
            .map(|val| turn_role_and_text(&val).0 == "user")
            .unwrap_or(false)
    })
}

/// The turn reader's ceiling: a real stopping turn fits far under this, and
/// a transcript with no user entry inside 8MB has no turn boundary worth
/// reading for distress - the stop hook p90 the router exists on top of
/// must not pay a 64MB tail for it.
const TURN_READ_MAX_WINDOW: u64 = 8 << 20;

/// Read the stopping turn. None when the transcript holds no parseable
/// lines (absent, empty, or unreadable): the caller keys its dedup on the
/// payload text alone, the best key a fire without a transcript has.
pub(crate) fn read_stopping_turn(transcript_path: &Path) -> Option<TurnRead> {
    // Growth loop: start at 1MB and grow only while the window has not yet
    // reached the user boundary, because a session transcript reaches
    // 135MB and the whole file is churn a stop fire cannot afford.
    let mut window_bytes: u64 = 1 << 20;
    let window = loop {
        let candidate = crate::loopcheck::read_tail_lines(transcript_path, window_bytes);
        if (candidate.len() >= 2 && turn_boundary_in_window(&candidate))
            || window_bytes >= TURN_READ_MAX_WINDOW
        {
            break candidate;
        }
        window_bytes *= 4;
    };
    if window.is_empty() {
        return None;
    }
    let mut texts_rev: Vec<String> = Vec::new();
    let mut turn_id: Option<String> = None;
    let mut entry_key: Option<String> = None;
    for line in window.iter().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if turn_id.is_none() {
            let tid = val
                .pointer("/payload/internal_chat_message_metadata_passthrough/turn_id")
                .or_else(|| val.pointer("/payload/turn_id"))
                .or_else(|| val.get("turn_id"))
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty());
            if let Some(tid) = tid {
                turn_id = Some(tid.to_string());
            }
        }
        match turn_role_and_text(&val) {
            ("assistant", text) if !text.is_empty() => {
                if entry_key.is_none() {
                    entry_key = val
                        .get("uuid")
                        .and_then(Value::as_str)
                        .filter(|u| !u.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            val.pointer("/payload/id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .or_else(|| val.get("id").and_then(Value::as_str).map(str::to_string));
                }
                texts_rev.push(text);
            }
            ("user", _) => break,
            _ => {}
        }
    }
    let distress_text = texts_rev.iter().find_map(|t| {
        extract_help_distress(t)
            .or_else(|| extract_result_blocked(t))
            .map(|_| t.clone())
    });
    let turn_key = turn_id.or(entry_key).unwrap_or_else(|| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for t in texts_rev.iter().rev() {
            t.hash(&mut h);
        }
        format!("hash-{:016x}", h.finish())
    });
    Some(TurnRead {
        turn_key,
        distress_text,
    })
}

/// The ids one session's rows can carry: the run id a caller hands in and
/// the harness session id. The stop hook's scan files a help under the
/// harness id and loop-check's under the manifest's run id, so a dedup keyed
/// on one of the two reads the other scan as a new event.
fn session_runs<'a>(run: &'a str, harness_session: Option<&'a str>) -> Vec<&'a str> {
    let mut runs = vec![run];
    if let Some(harness) = harness_session.map(str::trim).filter(|h| !h.is_empty()) {
        if !runs.contains(&harness) {
            runs.push(harness);
        }
    }
    runs
}

/// True when the project log already carries a `blocked` row for this run
/// with this class and this turn. The stop hook re-fires on every turn end,
/// so without this a session whose stopping turn still carries the same
/// distress would re-write a row on each fire. A later turn restating the
/// same reason is the help condition's call ([`help_quiet`]).
fn blocked_distress_already_emitted(
    project_events: &Path,
    runs: &[&str],
    class: HelpClass,
    turn_key: &str,
) -> bool {
    !blocked_rows_for(project_events, runs, |v| {
        v.pointer("/data/class").and_then(|x| x.as_str()) == Some(class.as_str())
            && v.pointer("/data/turn").and_then(|x| x.as_str()) == Some(turn_key)
    })
    .is_empty()
}

/// The help condition (`signal::HELP`): one open condition per node, else
/// per session, and class. Once the class's route has settled, the same
/// reason again is quiet: no row, no notice, no mail. A route still climbing
/// always writes, because the rung count is the climb. Two sessions on one
/// node share the key, so their repeats are one notice too.
fn help_quiet(
    cwd: &Path,
    sender: &str,
    node: Option<&str>,
    class: HelpClass,
    rung: u64,
    reason: &str,
) -> bool {
    let Some(store) = crate::signal::Store::from_env() else {
        return false;
    };
    let cond = crate::signal::condition(crate::signal::HELP, cwd);
    let scope = node
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(sender);
    let key = format!("help:{scope}:{}", class.as_str());
    let speaks = store.speak(&cond, &key, reason, "", crate::signal::now_epoch());
    !speaks && crate::help_router::settled(class, rung)
}

/// The first question id (`q-` plus hex) a help reason names.
fn question_id(reason: &str) -> Option<&str> {
    reason.match_indices("q-").find_map(|(at, _)| {
        if reason[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            return None;
        }
        let tail = &reason[at..];
        let hex = tail[2..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .count();
        (hex > 0).then(|| &tail[..2 + hex])
    })
}

/// A help naming a question id an earlier help on the node already named:
/// with a ruling on record the question is parked on its owner, so the
/// reworded repeat adds no row, climb or mail.
fn repeats_ruled_question(prior_reasons: &[String], reason: &str) -> bool {
    question_id(reason).is_some_and(|q| prior_reasons.iter().any(|p| question_id(p) == Some(q)))
}

/// Every committed `blocked` row for one session, narrowed by a predicate on
/// the parsed envelope. `runs` holds every id the session files under.
/// Committed rows, not journal bytes: the store commit
/// is the write boundary, so the dedup reads what a reader would see.
/// Import first: pre-cutover bytes beside the journal are part of the
/// history the dedup must see, and a read on an absent store is an honest
/// no.
fn blocked_rows_for(
    project_events: &Path,
    runs: &[&str],
    pred: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let _ = crate::event_store::import_all(project_events);
    let Ok(rows) = crate::event_store::query_events(
        project_events,
        &crate::event_store::EventQuery {
            types: vec!["blocked".to_string()],
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.line).ok())
        .filter(|v| {
            v.get("run")
                .and_then(|x| x.as_str())
                .is_some_and(|filed| runs.contains(&filed))
        })
        .filter(|v| pred(v))
        .collect()
}

/// Free-text cap shared with the emit CLI (`_PROTOCOL_DATA_STR_CAP`) and
/// finalize's run_summary cap, so a Rust-emitted reason can never outgrow the
/// rows every other producer writes.
const BLOCKED_DATA_STR_CAP: usize = 500;

/// Read the stopping message for a `<help>` tag and, on a hit, append the
/// blocked row - the read+emit chain shared by loop_check's manifest-bearing
/// stop, the stop hook's every-fire scan, and a pre-manifest
/// visitor-allowed exit, so there is one implementation and no second copy
/// to drift. `last_assistant_message` still wins for the distress TEXT when
/// present, but the turn read ALSO runs: it supplies the turn key and finds
/// a help in an earlier assistant entry of the same turn that the
/// newest-entry-only read lost. Returns the class and rung when a row was
/// written.
pub(crate) fn scan_and_emit(
    project_events: &Path,
    global_events: &Path,
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    harness: Option<&str>,
    transcript_path: &Path,
    last_assistant_message: Option<&str>,
    harness_session: Option<&str>,
) -> Option<(HelpClass, u64)> {
    // The payload parse leads; the turn read always runs for the key and
    // covers the payload miss. A fire with no transcript (loopcheck payloads
    // without transcript_path) keys on the payload text hash, the best key
    // it has, and still dedups an identical re-fire.
    let turn = read_stopping_turn(transcript_path);
    let payload_distress = last_assistant_message
        .and_then(|t| extract_help_distress(t).or_else(|| extract_result_blocked(t)));
    let distress = payload_distress.or_else(|| {
        turn.as_ref()
            .and_then(|t| t.distress_text.as_deref())
            .and_then(|t| extract_help_distress(t).or_else(|| extract_result_blocked(t)))
    });
    let Some(distress) = distress else {
        return None;
    };
    let turn_key = turn.map(|t| t.turn_key).unwrap_or_else(|| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        last_assistant_message.unwrap_or_default().hash(&mut h);
        format!("hash-{:016x}", h.finish())
    });
    let rung = emit_help_distress_blocked(
        project_events,
        global_events,
        cwd,
        run,
        node,
        harness,
        &distress,
        &turn_key,
        harness_session,
    )?;
    Some((distress.class, rung))
}

/// Emit the `blocked` event natively, route it, and push it to the
/// parent handle when the route goes off-session. The push leg and the emit-CLI auto-push shipped with zero
/// emitters (the advisory `--emit-boundary blocked` instruction demonstrably
/// never fires, so a lead got swept on a timeout instead of being told). The
/// stop hook is the one surface that mechanically reads every session's
/// message, which makes it the emitter that cannot be skipped. Envelope mirrors
/// finalize's run_summary; the push shells the same Python resolver finalize
/// shells, so lineage resolution lives in one place. Best-effort throughout: a
/// write or push failure logs one stderr note and never changes the verdict.
pub(crate) fn emit_help_distress_blocked(
    project_events: &Path,
    global_events: &Path,
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    harness: Option<&str>,
    distress: &HelpDistress,
    turn_key: &str,
    harness_session: Option<&str>,
) -> Option<u64> {
    let rung = match append_blocked_event(
        project_events,
        global_events,
        cwd,
        run,
        node,
        harness,
        distress,
        turn_key,
        harness_session,
    ) {
        Appended::Row(rung) => rung,
        Appended::Skip => return None,
        Appended::Quiet => {
            // A quiet wait outlived a full backoff: the timer stays armed at
            // the longest one, so the session still re-checks, and nothing
            // else speaks. The row files under the harness session id, so
            // the stop hook's and loop-check's reads of one turn share one
            // sweep key and wake once.
            let rung = crate::help_router::SETTLED_RUNG;
            let sender = session_runs(run, harness_session)
                .last()
                .copied()
                .unwrap_or(run);
            if let crate::help_router::Route::Timer { .. } =
                crate::help_router::route(distress.class, rung)
            {
                crate::help_router::route_emitted_distress(
                    cwd,
                    sender,
                    harness_session,
                    node,
                    distress.class,
                    &distress.reason,
                    distress.evidence.as_deref(),
                    rung,
                    turn_key,
                );
            }
            return None;
        }
    };
    let origin = match distress.kind {
        DistressKind::ResultBlocked => crate::friction::Origin::ResultBlocked,
        DistressKind::Help => crate::friction::Origin::Help,
    };
    let _ = crate::friction::record(
        &crate::friction::Sinks {
            project: project_events,
            global: global_events,
        },
        &crate::friction::FrictionInput {
            harness_session,
            node,
            harness,
            origin,
            key: distress.reason.chars().take(BLOCKED_DATA_STR_CAP).collect(),
            gate: None,
            pr: None,
            head_sha: None,
            stage: None,
            reason: &distress.reason,
            evidence: distress.evidence.as_deref().unwrap_or(&distress.reason),
        },
    );
    // Only an off-session route reaches the parent. An in-session block or a
    // timer wait keeps its events.jsonl row and nothing more, so a wait-class
    // help no longer mails the lead on every turn.
    if matches!(
        crate::help_router::route(distress.class, rung),
        crate::help_router::Route::OffSession { .. }
    ) {
        push_blocked_to_parent(cwd, run, node, &distress.reason);
    }
    crate::help_router::route_emitted_distress(
        cwd,
        run,
        harness_session,
        node,
        distress.class,
        &distress.reason,
        distress.evidence.as_deref(),
        rung,
        turn_key,
    );
    Some(rung)
}

/// What one stopping turn's distress did to the log.
#[derive(Debug, PartialEq)]
enum Appended {
    /// A row landed at this rung.
    Row(u64),
    /// The help condition is open with this reason and its route settled.
    Quiet,
    /// Already filed for this turn, or the durable append failed.
    Skip,
}

#[cfg(test)]
impl Appended {
    fn row(&self) -> Option<u64> {
        match self {
            Appended::Row(rung) => Some(*rung),
            _ => None,
        }
    }
}

/// Append the deduped `blocked` envelope to both logs. A failed durable
/// append is a Skip, and no push may ride it - AC1-FR ordering, same as the
/// emit CLI: a push with no durable record is the receipt-can-lie shape. The
/// dedup and the rung count rows filed under either of the session's ids.
#[allow(clippy::too_many_arguments)]
fn append_blocked_event(
    project_events: &Path,
    global_events: &Path,
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    harness: Option<&str>,
    distress: &HelpDistress,
    turn_key: &str,
    harness_session: Option<&str>,
) -> Appended {
    if crate::help_router::node_is_deferred(cwd, node) {
        return Appended::Skip;
    }
    let cap = |s: &str| -> String { s.chars().take(BLOCKED_DATA_STR_CAP).collect() };
    let reason = cap(&distress.reason);
    // A re-fire on the same turn writes nothing. A later turn restating the
    // same reason is the help condition's: quiet once its route settled. A
    // new reason writes a row and the rung count climbs. The stored row
    // carries the CAPPED reason and turn key, so comparisons join on stored
    // values.
    let runs = session_runs(run, harness_session);
    if blocked_distress_already_emitted(project_events, &runs, distress.class, turn_key) {
        return Appended::Skip;
    }
    let rung = blocked_rows_for(project_events, &runs, |v| {
        v.pointer("/data/class").and_then(|x| x.as_str()) == Some(distress.class.as_str())
    })
    .len() as u64;
    let sender = runs.last().copied().unwrap_or(run);
    if rung > 0 && crate::help_router::node_ruled(node) {
        let prior: Vec<String> = blocked_rows_for(project_events, &runs, |v| {
            v.pointer("/data/class").and_then(|x| x.as_str()) == Some(distress.class.as_str())
        })
        .iter()
        .filter_map(|v| v.pointer("/data/reason").and_then(|x| x.as_str()))
        .map(str::to_string)
        .collect();
        if repeats_ruled_question(&prior, &reason) {
            return Appended::Skip;
        }
    }
    if help_quiet(cwd, sender, node, distress.class, rung, &reason) {
        return Appended::Quiet;
    }
    let mut data = serde_json::json!({
        "reason": reason,
        "kind": distress.kind.as_str(),
        "class": distress.class.as_str(),
        "turn": cap(turn_key),
        "rung": rung,
    });
    if let Some(ev) = distress.evidence.as_deref() {
        data["evidence"] = serde_json::json!(cap(ev));
    }
    let mut env = serde_json::json!({
        "ts": now_rfc3339_utc(),
        "v": 1,
        "type": "blocked",
        "source": "target",
        "run": run,
        "data": data,
    });
    if let Some(n) = node {
        env["node"] = serde_json::json!(n);
    }
    if let Some(h) = harness {
        env["harness"] = serde_json::json!(h);
    }
    if let Err(error) = append_event_line(project_events, &env, std::time::Duration::from_secs(2)) {
        eprintln!(
            "loop-check: blocked write to {} failed (non-fatal): {error}",
            project_events.display()
        );
        return Appended::Skip;
    }
    if project_events != global_events {
        if let Err(error) =
            append_event_line(global_events, &env, std::time::Duration::from_secs(2))
        {
            eprintln!(
                "loop-check: blocked mirror to {} failed (non-fatal): {error}",
                global_events.display()
            );
        }
    }
    Appended::Row(rung)
}

/// Push leg, mirroring finalize's `push_run_summary_to_parent` (a missing
/// `fno` / no spawn lineage is a silent skip; the events.jsonl row already
/// landed independently). Routed through `bounded_read` - the one bounded
/// transport every `fno` child reachable from the stop decision uses - so a
/// wedged `fno` cannot hang the fire (self-review finding: an unbounded
/// `.output()` here had exactly that shape).
fn push_blocked_to_parent(cwd: &Path, run: &str, node: Option<&str>, reason: &str) {
    let mut args: Vec<&str> = vec![
        "doctor",
        "event",
        "push-parent",
        "--type",
        "blocked",
        "--run",
        run,
        "--reason",
        reason,
    ];
    if let Some(n) = node {
        args.push("--node");
        args.push(n);
    }
    match bounded_read(
        std::ffi::OsStr::new(&loopcheck_fno_bin()),
        &args,
        cwd,
        "blocked_parent_push",
        std::time::Duration::from_secs(15),
    ) {
        // The push's own exit status is not load-bearing (the resolver exits
        // 0 on a no-lineage skip), and a timeout means the push MAY have
        // fired - either way the durable row already landed, which is the
        // record every reader joins on.
        Ok(_) => {}
        Err(error) => log_bounded_read_error("blocked parent push skipped (non-fatal)", &error),
    }
}

const DISTRESS_SCAN_USAGE: &str = "\
usage: fno-agent distress-scan --transcript <path> --run <id> [--node <id>]
       [--harness <name>] [--harness-session <id>] [--cwd <dir>] [--events <p>]
       [--global-events <p>]

Reads a transcript for a <help> tag or a RESULT: BLOCKED return and, on a
hit, appends a blocked row, and a friction row when --harness-session names
the session -
the pre-manifest counterpart of the read loop_check runs inline. Best-effort
throughout: always exits 0. Prints 'distress: emitted <reason>' on a write,
'distress: none' otherwise (no tag, no --run, or a transcript that does not
exist).";

/// `fno-agent distress-scan --transcript <path> --run <id> [--node <id>]
/// [--harness <name>] [--cwd <dir>] [--events <p>] [--global-events <p>].
/// The pre-manifest counterpart of the inline read `loop_check`
/// runs: a stop hook that finds no manifest for the session has no
/// `last_assistant_message` binding to reuse, so it calls this instead of
/// inlining a second copy of the read. Event paths resolve the same way
/// `loop_check` resolves them (project path from cwd, global path under
/// `$HOME/.fno`), overridable for tests. Always exits 0: a failure here must
/// never turn into a stop-hook failure.
pub fn run_distress_scan(args: &[String]) -> i32 {
    let args = if args.first().map(String::as_str) == Some("distress-scan") {
        &args[1..]
    } else {
        args
    };
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{DISTRESS_SCAN_USAGE}");
        return 0;
    }
    let mut transcript: Option<PathBuf> = None;
    let mut run: Option<String> = None;
    let mut node: Option<String> = None;
    let mut harness: Option<String> = None;
    let mut harness_session: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut events_path: Option<PathBuf> = None;
    let mut global_events_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if let Some(val) = try_flag_value(&args[i], "--transcript", args, &mut i) {
            transcript = Some(PathBuf::from(val));
        } else if let Some(val) = try_flag_value(&args[i], "--run", args, &mut i) {
            run = Some(val);
        } else if let Some(val) = try_flag_value(&args[i], "--node", args, &mut i) {
            node = Some(val);
        } else if let Some(val) = try_flag_value(&args[i], "--harness", args, &mut i) {
            harness = Some(val);
        } else if let Some(val) = try_flag_value(&args[i], "--harness-session", args, &mut i) {
            harness_session = Some(val);
        } else if let Some(val) = try_flag_value(&args[i], "--cwd", args, &mut i) {
            cwd = Some(PathBuf::from(val));
        } else if let Some(val) = try_flag_value(&args[i], "--events", args, &mut i) {
            events_path = Some(PathBuf::from(val));
        } else if let Some(val) = try_flag_value(&args[i], "--global-events", args, &mut i) {
            global_events_path = Some(PathBuf::from(val));
        }
        i += 1;
    }
    let cwd = cwd.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let (Some(run), Some(transcript)) = (run, transcript) else {
        println!("distress: none");
        return 0;
    };
    if !transcript.exists() {
        println!("distress: none");
        return 0;
    }
    let turn = read_stopping_turn(&transcript);
    let Some(distress) = turn
        .as_ref()
        .and_then(|t| t.distress_text.as_deref())
        .and_then(|t| extract_help_distress(t).or_else(|| extract_result_blocked(t)))
    else {
        println!("distress: none");
        return 0;
    };
    let project_events = events_path.unwrap_or_else(|| crate::paths::events_path(&cwd));
    let global_events =
        global_events_path.unwrap_or_else(crate::loopcheck::default_global_events_path);
    // Already parsed above: call the emitter directly instead of
    // scan_and_emit, which would parse the same text for a <help> tag again.
    let reason = distress.reason.clone();
    let turn_key = turn.map(|t| t.turn_key).unwrap_or_default();
    let wrote = emit_help_distress_blocked(
        &project_events,
        &global_events,
        &cwd,
        &run,
        node.as_deref(),
        harness.as_deref(),
        &distress,
        &turn_key,
        harness_session.as_deref(),
    );
    if wrote.is_some() {
        println!("distress: emitted {reason}");
    } else {
        println!("distress: none");
    }
    0
}

/// `FNO_LOOPCHECK_FNO_BIN` is process-global; `cargo test` runs unit tests
/// on multiple threads by default, so two tests mutating it concurrently
/// (here and in loopcheck.rs) can hand each other's stub answer to the
/// wrong call. Every test that sets this var holds this lock across the
/// set/run/restore section.
/// F6: does the newest user entry of the transcript carry the cancel command?
/// The user-typed `/fno:cancel-target` (claude) or `$fno:cancel-target`
/// (codex) is the authoritative cancel; the session's own assistant write
/// is not. The newest user entry ends the walk; anything newer is assistant
/// text written after the user typed.
pub(crate) fn newest_user_entry_carries_cancel(transcript_path: &Path) -> bool {
    let mut window_bytes: u64 = 1 << 20;
    let window = loop {
        let candidate = crate::loopcheck::read_tail_lines(transcript_path, window_bytes);
        if (candidate.len() >= 2 && turn_boundary_in_window(&candidate))
            || window_bytes >= (64u64 << 20)
        {
            break candidate;
        }
        window_bytes *= 4;
    };
    for line in window.iter().rev() {
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            let (role, text) = turn_role_and_text(&val);
            if role == "user" {
                let trimmed = text.trim_start();
                return trimmed.starts_with("/fno:cancel-target")
                    || trimmed.starts_with("$fno:cancel-target");
            }
        }
    }
    false
}

#[cfg(test)]
pub(crate) fn fno_bin_env_test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(test)]
#[path = "distress_tests.rs"]
mod tests;
