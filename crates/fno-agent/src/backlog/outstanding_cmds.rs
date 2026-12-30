//! The native `fno inbox outstanding` subcommands: `mine`, `ask`, `clear`,
//! `snooze`, `reindex`.
//!
//! The deleted Python package (`cli/src/fno/outstanding/`) answered these
//! behind the native listing; this module is the one leg now. Everything the
//! shells resolved Python-side - identity, live law rows, storage root,
//! session id, the lane store, the mail delivery - resolves here, so the
//! front door can claim the spellings outright with no forward shell.
//!
//! Parity contract: every command spelling, refusal line and exit code
//! matches the deleted Python leg byte for byte; the characterization tests
//! pin the lines the operator or a script can be mid-read on.

use crate::graph_store::BoundedLock;
use crate::org_board::queues::parse_lane;
use crate::question_clear::Caveat;
use serde_json::{json, Value};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Route one `fno inbox outstanding <word>` tail. `None` is not a
/// subcommand: the caller falls through to the listing parse.
pub fn dispatch(word: &str, rest: &[String]) -> Option<i32> {
    match word {
        "mine" => Some(run_mine(rest)),
        "reindex" => Some(run_reindex(rest)),
        "clear" => Some(run_clear_cmd(rest)),
        "snooze" => Some(run_snooze(rest)),
        "ask" => Some(run_ask(rest)),
        "route" => Some(crate::user_question_route::run(rest)),
        "climb" => Some(crate::question_ladder::run_climb(rest)),
        "judge" => Some(crate::question_judge::run_cmd(rest)),
        _ => None,
    }
}

const SNOOZE_USAGE: &str = "usage: fno inbox outstanding snooze <qid>... --until <YYYY-MM-DD|RFC 3339|reply|now> [--quote \"<the user's words>\"]";

/// A refused `--until`: the one line the operator reads.
struct UntilError(String);

/// What `--until` resolved to: the word `reply` or one RFC 3339 instant.
/// `now` resolves to the current instant, which the fold reads as no snooze.
fn resolve_until(raw: &str, now: chrono::DateTime<chrono::Utc>) -> Result<String, UntilError> {
    use chrono::TimeZone;
    let raw = raw.trim();
    if raw == "reply" {
        return Ok("reply".to_string());
    }
    if raw == "now" {
        return Ok(now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    let at = if let Ok(t) = chrono::DateTime::parse_from_rfc3339(raw) {
        t.with_timezone(&chrono::Utc)
    } else if let Ok(day) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let local = day
            .and_hms_opt(9, 0, 0)
            .and_then(|t| chrono::Local.from_local_datetime(&t).single())
            .ok_or_else(|| {
                UntilError(format!(
                    "{raw} has no 09:00 local time; give an RFC 3339 time"
                ))
            })?;
        local.with_timezone(&chrono::Utc)
    } else {
        return Err(UntilError(format!(
            "--until {raw:?} is not a date (YYYY-MM-DD), an RFC 3339 time, reply or now"
        )));
    };
    if at <= now {
        return Err(UntilError(format!(
            "--until {raw} is in the past; give a later time, or --until now to end a snooze"
        )));
    }
    Ok(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// An ask row's `on_silence`, typed once at the boundary.
#[derive(serde::Deserialize)]
struct AskSilenceRow {
    #[serde(rename = "type")]
    kind: String,
    data: AskSilenceData,
}

#[derive(serde::Deserialize)]
struct AskSilenceData {
    question_id: String,
    #[serde(default)]
    context: AskSilenceContext,
}

#[derive(serde::Deserialize, Default)]
struct AskSilenceContext {
    on_silence: Option<String>,
}

/// The `on_silence` the question's last ask row carries, if any.
fn question_on_silence(index: &Path, qid: &str) -> Option<String> {
    crate::event_store::journal_text(index, &["operator_question"])
        .lines()
        .filter_map(|line| serde_json::from_str::<AskSilenceRow>(line).ok())
        .rfind(|row| row.kind == "operator_question" && row.data.question_id == qid)
        .and_then(|row| row.data.context.on_silence)
}

struct SnoozeArgs {
    ids: Vec<String>,
    until: String,
    quote: Option<String>,
}

/// Parse the command's tail. `Err` holds the exit code, after the refusal line
/// printed.
fn parse_snooze_args(args: &[String]) -> Result<SnoozeArgs, i32> {
    let mut ids: Vec<String> = Vec::new();
    let (mut until, mut quote) = (None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{SNOOZE_USAGE}");
                return Err(0);
            }
            flag @ ("--until" | "--quote") => {
                let Some(value) = it.next() else {
                    eprintln!("outstanding: {flag} needs a value");
                    return Err(2);
                };
                if flag == "--until" {
                    until = Some(value.clone());
                } else {
                    quote = Some(value.trim().to_string()).filter(|q| !q.is_empty());
                }
            }
            other if other.starts_with('-') => {
                eprintln!("outstanding: unknown argument {other:?}");
                return Err(2);
            }
            other => ids.push(other.to_string()),
        }
    }
    let Some(until) = until else {
        eprintln!(
            "outstanding: snooze needs --until <date|RFC 3339|reply|now>. Nothing was snoozed."
        );
        return Err(2);
    };
    if ids.is_empty() {
        eprintln!("{SNOOZE_USAGE}");
        return Err(2);
    }
    Ok(SnoozeArgs { ids, until, quote })
}

/// One `operator_question_snoozed` event. `quote` and `snoozed_by` ride only
/// when present.
fn snooze_event(qid: &str, until: &str, quote: Option<&str>, by: Option<&str>) -> Value {
    let mut data = serde_json::Map::new();
    data.insert("question_id".into(), json!(qid));
    data.insert("until".into(), json!(until));
    if let Some(q) = quote {
        data.insert("quote".into(), json!(crate::law_match::text_cap(q, 2000)));
    }
    if let Some(by) = by {
        data.insert("snoozed_by".into(), json!(by));
    }
    json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "operator_question_snoozed",
        "source": "target",
        "data": Value::Object(data),
    })
}

/// `fno inbox outstanding snooze`: park open questions until a time or until
/// the user answers. One `operator_question_snoozed` row per id lands in the
/// project journal and the question index, the two stores a close writes.
fn run_snooze(args: &[String]) -> i32 {
    let parsed = match parse_snooze_args(args) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let until = match resolve_until(&parsed.until, chrono::Utc::now()) {
        Ok(u) => u,
        Err(UntilError(e)) => {
            eprintln!("outstanding: {e}. Nothing was snoozed.");
            return 2;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let journal = crate::paths::events_path(&cwd);
    let index_path = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let open = match crate::outstanding::read_open_questions(&index_path) {
        Ok(open) => open,
        Err(e) => {
            eprintln!("outstanding: {e}. Nothing was snoozed.");
            return 1;
        }
    };
    // Dual read: a display number names its question through the table (one
    // primary pull behind a miss); a hash passes through. Writers still
    // write hashes in this wave.
    let ids: Vec<String> = parsed
        .ids
        .iter()
        .map(|qid| crate::numbers::resolve_with_pull('q', qid).unwrap_or_else(|| qid.clone()))
        .collect();
    // Validate every id before the first write, so a bad id leaves no row.
    for qid in &ids {
        if !open.iter().any(|q| &q.id == qid) {
            eprintln!(
                "outstanding: {} is not an open question. Nothing was snoozed.",
                crate::numbers::display(qid)
            );
            return 2;
        }
        if until == "reply"
            && question_on_silence(&index_path, qid).as_deref() == Some("take-recommended")
        {
            eprintln!(
                "outstanding: {} has a take-recommended default; snooze it to a date, not --until reply. Nothing was snoozed.",
                crate::numbers::display(qid)
            );
            return 2;
        }
    }
    let by = crate::outstanding::session_id(&cwd);
    let mut code = 0;
    for qid in &ids {
        let shown = crate::numbers::display(qid);
        let event = snooze_event(qid, &until, parsed.quote.as_deref(), by.as_deref());
        let wrote = crate::event_store::append_envelope(&journal, &event.to_string(), None)
            .map(|_| ())
            .map_err(|e| e.to_string())
            .and_then(|()| crate::provider_cap::append_questions_row(&index_path, &event));
        match wrote {
            Ok(()) if parsed.until.trim() == "now" => println!("unsnoozed {shown}"),
            Ok(()) => println!("snoozed {shown} until {}", shown_until(&until)),
            Err(e) => {
                eprintln!(
                    "outstanding: snooze for {shown} did not land ({e}); rerun the same snooze"
                );
                code = 1;
            }
        }
    }
    code
}

/// The receipt form of a snooze end: local time for an instant, the word
/// `reply` as is.
fn shown_until(until: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(until)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| until.to_string())
}

/// The delivery body's style-gate bypass: the answer is quoted decision text
/// passing through, not prose the sender authored.
const STYLE_EXCEPTION: &str = "operator answer verbatim: quoted decision text, not authored prose";

/// The system-sender arm the delivery mails from: a named `fno/<arm>` voice
/// the recipient can answer, ending the bare `unknown` stamp the Python leg
/// produced whenever no session resolved.
const DELIVERY_SENDER: &str = "fno/questions";

/// The caller replays an answer from a page or a `db/` row, so the decision
/// records as unproven. A clear without the flag answers in its own process.
pub(crate) const UNPROVEN_FLAG: &str = "--unproven";

const CLEAR_USAGE: &str = "usage: fno inbox outstanding clear <qid>... [--answer <text>] [--unproven] [--authority <source>] [--quote <words>] [--origin <origin>] [--expiry node|pr|date:<when>|never] [--supersedes d-x|D<n>] [--keep d-x|D<n>]...\n       fno inbox outstanding clear <qid>... --duplicate-of <qid>\n       fno inbox outstanding clear <qid>... --expired --evidence \"<what you checked>\"\nThe last two withdraw a question with no answer: its asker, the user, or a lead whose scope holds its node.";

/// The withdrawal the flags state, or the line that refuses them. A
/// withdrawal never rides with an answer.
fn withdraw_ground(
    duplicate_of: Option<String>,
    expired: bool,
    evidence: Option<String>,
    answers: bool,
) -> Result<Option<crate::question_clear::WithdrawGround>, &'static str> {
    use crate::question_clear::WithdrawGround;
    let evidence = evidence.filter(|text| !text.trim().is_empty());
    let ground = match (duplicate_of, expired, evidence) {
        (None, false, None) => return Ok(None),
        (Some(twin), false, None) => WithdrawGround::DuplicateOf(twin),
        (None, true, Some(text)) => WithdrawGround::Expired(text),
        (None, true, None) => return Err("--expired needs --evidence \"<what you checked>\""),
        (Some(_), true, _) => return Err("--duplicate-of and --expired are two grounds; pass one"),
        (_, false, Some(_)) => return Err("--evidence rides only with --expired"),
    };
    if answers {
        return Err("a withdrawal writes no answer; drop --answer, --authority and --quote");
    }
    Ok(Some(ground))
}

/// The clear arm: validate the authority claim, resolve provenance once,
/// close through the clear core, then deliver every answer to its asker.
pub(crate) fn run_clear_cmd(args: &[String]) -> i32 {
    let mut ids: Vec<String> = Vec::new();
    let mut answer_text: Option<String> = None;
    let mut authority: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut quote: Option<String> = None;
    let mut expiry: Option<String> = None;
    let mut supersedes: Option<String> = None;
    let mut keep: Vec<String> = Vec::new();
    let (mut duplicate_of, mut expired, mut evidence) = (None, false, None);
    let mut proven = true;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                println!("{CLEAR_USAGE}");
                return 0;
            }
            "--answer" => match args.get(index + 1) {
                Some(value) => {
                    answer_text = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --answer needs a value");
                    return 2;
                }
            },
            "--authority" => match args.get(index + 1) {
                Some(value) => {
                    authority = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --authority needs a value");
                    return 2;
                }
            },
            "--quote" => match args.get(index + 1) {
                Some(value) => {
                    quote = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --quote needs a value");
                    return 2;
                }
            },
            "--expired" => expired = true,
            UNPROVEN_FLAG => proven = false,
            flag @ ("--duplicate-of" | "--evidence") => match args.get(index + 1) {
                Some(value) => {
                    let slot = if flag == "--evidence" {
                        &mut evidence
                    } else {
                        &mut duplicate_of
                    };
                    *slot = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: {flag} needs a value");
                    return 2;
                }
            },
            flag @ ("--expiry" | "--supersedes" | "--keep") => match args.get(index + 1) {
                Some(value) => {
                    match flag {
                        "--expiry" => expiry = Some(value.clone()),
                        // Dual read: keep the hash the display number
                        // names; a hash passes through as typed.
                        "--supersedes" => {
                            supersedes = Some(
                                crate::numbers::resolve('d', value)
                                    .unwrap_or_else(|| value.clone()),
                            );
                        }
                        _ => {
                            keep.push(
                                crate::numbers::resolve('d', value)
                                    .unwrap_or_else(|| value.clone()),
                            );
                        }
                    }
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: {flag} needs a value");
                    return 2;
                }
            },
            "--origin" => match args.get(index + 1) {
                Some(value) => {
                    origin = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --origin needs a value");
                    return 2;
                }
            },
            other if other.starts_with('-') => {
                eprintln!("outstanding: unknown argument {other:?}");
                return 2;
            }
            other => ids.push(other.to_string()),
        }
        index += 1;
    }
    if ids.is_empty() {
        eprintln!("{CLEAR_USAGE}");
        return 2;
    }
    let answers = answer_text.is_some() || authority.is_some() || quote.is_some();
    let ground = match withdraw_ground(duplicate_of, expired, evidence, answers) {
        Ok(ground) => ground,
        Err(why) => {
            eprintln!("outstanding: {why}. Nothing was closed.");
            return 2;
        }
    };
    if let Some(source) = &authority {
        let allowed = crate::decision_index::AUTHORITY_SOURCES;
        if !allowed.contains(&source.as_str()) {
            eprintln!(
                "outstanding: --authority '{source}' is not one of {}. Nothing was closed.",
                allowed.join(", ")
            );
            return 2;
        }
    }
    let quote = quote
        .map(|q| q.trim().to_string())
        .filter(|q| !q.is_empty());
    let chat = authority.as_deref() == Some("chat_attested");
    if chat && (answer_text.is_none() || quote.is_none()) {
        eprintln!(
            "outstanding: --authority chat_attested needs --answer and --quote \"<the user's exact words>\". Nothing was closed."
        );
        return 2;
    }
    if !chat && quote.is_some() {
        eprintln!(
            "outstanding: --quote rides only with --authority chat_attested. Nothing was closed."
        );
        return 2;
    }
    if chat && crate::identity::ambient_agent_handle().is_none() {
        eprintln!(
            "outstanding: chat_attested records a session relaying the user's chat words, and this process has no session identity. At a terminal, answer with no --authority. Nothing was closed."
        );
        return 2;
    }
    // The truncation note rides stderr before anything is written; the clear
    // core cuts at the cap on its side.
    if let Some(text) = &answer_text {
        let chars = text.chars().count();
        let cap = crate::question_intake::QUESTION_CAP;
        if chars > cap {
            eprintln!(
                "outstanding: recorded truncated: the answer is {chars} characters, the event stores {cap}."
            );
        }
    }
    let provenance = match &answer_text {
        Some(_) => {
            let enforced_origin = crate::decide_door::enforce_origin_floor(
                origin.as_deref(),
                crate::decide_door::DecideIdentity::Ambient,
            );
            match crate::decide_door::resolve_decider_lanes(
                crate::decide_door::DecideIdentity::Ambient,
                None,
                authority.as_deref(),
                enforced_origin.as_deref(),
            ) {
                Ok(p) if chat => json!({
                    "decided_by": p.decided_by,
                    "authority_source": "chat_attested",
                    "attested_by": "user in chat",
                    "relayed_by": p.relayed_by,
                    "origin": enforced_origin,
                    "quote": quote.as_deref().map(|q| crate::law_match::text_cap(q, 2000)),
                }),
                Ok(p) => json!({
                    "decided_by": p.decided_by,
                    "authority_source": p.authority_source,
                    "attested_by": p.attested_by,
                    "relayed_by": p.relayed_by,
                    "origin": enforced_origin,
                }),
                Err(refusal) => {
                    let (kind, text, refused_origin) = provenance_refusal(refusal);
                    let remedy = provenance_remedy(&kind, refused_origin.as_deref().unwrap_or(""));
                    let mut line = format!(
                        "outstanding: refused: {text}. Nothing was closed; all {} question(s) stay open.",
                        ids.len()
                    );
                    if !remedy.is_empty() {
                        line.push('\n');
                        line.push_str(&remedy);
                    }
                    eprintln!("{line}");
                    return 3;
                }
            }
        }
        None => json!({}),
    };
    let mut provenance = provenance;
    if let Some(map) = provenance.as_object_mut() {
        if let Some(spec) = expiry {
            map.insert("expiry".into(), json!(spec));
        }
        if let Some(target) = supersedes {
            map.insert("supersedes".into(), json!(target));
        }
        if !keep.is_empty() {
            map.insert("keep".into(), json!(keep));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = crate::paths::AgentsHome::from_env();
    // While a call waits on a permission ask, it is answered at its approval or
    // stays open: no answer to a mailbox and no withdrawal closes it.
    let mut unanswered = 0;
    let text = answer_text.as_deref().filter(|_| ground.is_none());
    ids.retain(|id| {
        let Some(outcome) = super::permission_answer::answer(&home, id, text, proven) else {
            return true;
        };
        match outcome {
            Ok(receipt) => println!("outstanding: {id}: {receipt}"),
            Err(refusal) => {
                eprintln!("outstanding: {id} stays open: {refusal}");
                unanswered = 1;
            }
        }
        false
    });
    if ids.is_empty() {
        return unanswered;
    }
    let request = crate::question_clear::ClearRequest {
        ids,
        answer: answer_text.clone(),
        cap: crate::question_intake::QUESTION_CAP,
        provenance,
        closed_by: crate::outstanding::session_id(&cwd),
        closed_via_succession: None,
        ground,
        caller: None,
        home: Some(home.clone()),
        proven,
        journal_path: crate::paths::events_path(&cwd),
        index_path: crate::provider_cap::questions_path(&home),
        decisions_path: crate::decision_index::default_state_path("decisions.jsonl"),
        graph: crate::graph_get::default_graph_path(),
        repo_root: cwd,
    };
    let result = crate::question_clear::run_clear(&request);
    if !result.lines.is_empty() {
        println!("{}", result.lines.join("\n"));
    }
    // Delivery runs outside the close's own error path: the close is durable
    // before delivery starts, so one bad recipient never costs the count.
    let raw_answer = answer_text.unwrap_or_default();
    for delivery in &result.deliveries {
        eprintln!("{}", deliver(delivery, &raw_answer));
    }
    result.exit_code.max(unanswered)
}

/// Mail one close to its asker: the answer, or the notice a close with no
/// answer carries. Returns the posture line.
pub(crate) fn deliver(delivery: &crate::question_clear::Delivery, answer: &str) -> String {
    match &delivery.body {
        Some(body) => deliver_notice(delivery, body),
        None => deliver_answer(
            &delivery.qid,
            &delivery.question,
            &delivery.asker,
            delivery.session_id.as_deref(),
            &delivery.decision_id,
            answer,
            delivery.caveat,
            delivery.from_user,
        ),
    }
}

/// The notice mail. It is an agent's act, so it never claims the operator
/// origin an answer mail carries, and it writes no delivery row: nothing was
/// answered.
fn deliver_notice(delivery: &crate::question_clear::Delivery, body: &str) -> String {
    let shown = crate::numbers::display(&delivery.qid);
    let asker = &delivery.asker;
    let token = delivery.session_id.as_deref().unwrap_or(asker);
    let Some(session) = crate::mail_cli::send::resolve::resolve_reachable(token).hit else {
        return format!("outstanding: {shown}: {asker} has no stored session, nobody to tell.");
    };
    let to = if session.session_id.is_empty() {
        token.to_string()
    } else {
        session.session_id.clone()
    };
    let argv = [
        crate::mail_cli::send_raw::agents_binary(),
        "mail".to_string(),
        "send".to_string(),
        to,
        body.to_string(),
        "--style-exception".to_string(),
        "question withdrawal: quoted reason, not authored prose".to_string(),
        "--from-name".to_string(),
        DELIVERY_SENDER.to_string(),
    ];
    let (code, detail) = mail_send_captured(&argv);
    if send_is_unconfirmed(code) {
        return format!("outstanding: {shown}: sent to {asker}, not confirmed");
    }
    if code != 0 {
        return format!("outstanding: {shown}: the mail to {asker} failed ({detail})");
    }
    format!("outstanding: {shown}: told {asker}")
}

/// The remedy line a provenance refusal carries after its refusal sentence:
/// one named fix per kind, the refused origin quoted Python-repr style.
fn provenance_remedy(kind: &str, refused_origin: &str) -> String {
    match kind {
        "unknown-origin" => String::new(),
        "unattributed" => "This process has no session identity and no terminal, so it is not an agent and has no chat to compose in. Run it from an attended terminal, or from a real agent session, and answer again.".to_string(),
        "authority" => "An agent answers as agent or role. The superuser lane is not an agent's to claim. Drop --authority operator and answer again.".to_string(),
        "origin-authority" => format!(
            "The refusal is about the claimed --origin {}, not about who you are. Drop --origin (or drop --authority operator) and answer again.",
            crate::mail_cli::send_raw::py_repr(refused_origin)
        ),
        _ => String::new(),
    }
}

/// The refusal the provenance resolver raised, as the (kind, text, origin)
/// triple the remedy lines key on.
fn provenance_refusal(
    refusal: crate::decide_door::DecideRefusal,
) -> (String, String, Option<String>) {
    match refusal {
        crate::decide_door::DecideRefusal::UnknownOrigin(origin) => (
            "unknown-origin".to_string(),
            format!(
                "mail origin '{origin}' is unknown; use one of {}",
                crate::decide_door::MAIL_ORIGINS.join(", ")
            ),
            None,
        ),
        crate::decide_door::DecideRefusal::RefusedAuthority { agent, origin } => (
            if origin.is_some() {
                "origin-authority"
            } else {
                "authority"
            }
            .to_string(),
            match &origin {
                Some(o) => {
                    format!("agent {agent} cannot record under superuser authority from {o} origin")
                }
                None => format!("agent {agent} cannot record under superuser authority"),
            },
            origin,
        ),
        crate::decide_door::DecideRefusal::UnattributedAuthority => (
            "unattributed".to_string(),
            "the provenance resolver refused".to_string(),
            None,
        ),
    }
}

/// The posture line for one answered close. Never fails: every way delivery
/// cannot happen is a stated line, because the close is already durable and
/// one bad recipient must not cost the remaining count.
fn deliver_answer(
    qid: &str,
    question: &str,
    asker: &str,
    session_id: Option<&str>,
    decision_id: &str,
    answer: &str,
    caveat: Option<Caveat>,
    from_user: bool,
) -> String {
    // Every message names the question and its decision by their sequential
    // numbers; the hashes stay input forms.
    let shown = crate::numbers::display(qid);
    let did = if decision_id.is_empty() {
        "the decision record".to_string()
    } else {
        crate::numbers::display(decision_id)
    };
    let recovery = format!("Decision {did}; recover it via: fno inbox decisions");
    if asker.is_empty() {
        return format!(
            "outstanding: {shown} answered; no asker on record (lead escalation), nobody to wake. {recovery}"
        );
    }
    let full_id = match asker_session(&shown, &did, asker, session_id, from_user) {
        Asker::At(full_id) => full_id,
        Asker::Nobody(posture) => return posture,
    };
    // One copy, mid-turn: a pane asker takes the pane lane, whose typed
    // form a mid-turn claude absorbs with newlines kept; a paneless asker
    // takes the control.sock lane as one true line (the user's ruling for
    // exactly that shape). --force on a paneless session refuses outright,
    // so the asker's own registry row picks the flag.
    let transport = if registry_row_names_pane(&full_id, &registry_rows()) {
        "--force"
    } else {
        "--steer"
    };
    // The pass names the question, and the gate re-reads its stored answer.
    let answer_to = from_user.then_some(qid);
    let kept = keep_reason(&full_id, asker, answer_to);
    // The user's answer is sent live or not at all: nothing drains a kept one.
    if from_user && kept.is_some() {
        return not_sent(qid, &shown, &did, asker, session_id, &full_id);
    }
    let mut body = format!("Answer to your question {shown} \"{question}\": {answer}.");
    if let Some(caveat) = caveat {
        body.push(' ');
        body.push_str(caveat.note());
    }
    let mut argv = vec![
        crate::mail_cli::send_raw::agents_binary(),
        "mail".to_string(),
        "send".to_string(),
        full_id.clone(),
        body,
        "--style-exception".to_string(),
        STYLE_EXCEPTION.to_string(),
        "--from-name".to_string(),
        DELIVERY_SENDER.to_string(),
    ];
    if kept.is_none() {
        argv.push(transport.to_string());
    }
    // The operator origin tells the asker the user spoke.
    if caveat != Some(Caveat::Unproven) {
        argv.extend(["--origin".to_string(), "operator".to_string()]);
    }
    let (code, detail) = mail_send_answer(&argv, answer_to);
    // One send per answer: the pass is spent whatever the send did.
    if let Some(qid) = answer_to {
        crate::mail_hold::spend_answer_pass(qid);
    }
    let unconfirmed = send_is_unconfirmed(code);
    if code != 0 && !unconfirmed {
        tell_user(from_user, &did_not_arrive(&shown, asker, &detail));
        return format!(
            "outstanding: {shown} answered, but the answer did NOT reach asker {asker}: delivery failed ({detail}). Type the answer in that agent's own window, or retry: fno mail send {full_id} \"<the answer>\" --style-exception \"operator answer verbatim\""
        );
    }
    if let Some(why) = kept {
        crate::attention_reply::mark_endpoint_delivery(qid, "held", &why, session_id);
        return format!("outstanding: {shown} answered and kept: {why}. (decision {did})");
    }
    // The send is accepted by some lane, so the answer reaches the asker
    // exactly once through it: the terminal delivery row keeps the
    // attention ladder from adding its resume copy on top.
    crate::attention_reply::mark_endpoint_delivery(
        qid,
        "landed",
        &format!(
            "the answer endpoint's own send accepted ({})",
            detail
                .split_whitespace()
                .take(8)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        session_id,
    );
    if unconfirmed {
        return format!(
            "outstanding: {shown} answered; sent, not confirmed: look in the window first, before you type it again. Asker {asker} (decision {did})"
        );
    }
    let evidence = if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    };
    format!("outstanding: {shown} answered; mail to {asker}{evidence} (decision {did})")
}

/// The session an answer goes to, or the posture line that says why nobody
/// gets it.
enum Asker {
    At(String),
    Nobody(String),
}

fn asker_session(
    shown: &str,
    did: &str,
    asker: &str,
    session_id: Option<&str>,
    from_user: bool,
) -> Asker {
    let recovery = format!("Decision {did}; recover it via: fno inbox decisions");
    // Resolve by the full session id first, falling back to the eight-digit
    // handle: the full id was in hand at ask time and is unique by
    // construction.
    let token = session_id.filter(|s| !s.is_empty()).unwrap_or(asker);
    let reach = crate::mail_cli::send::resolve::resolve_reachable(token);
    if !reach.ambiguous.is_empty() {
        tell_user(
            from_user,
            &did_not_arrive(shown, asker, "the asker name is ambiguous"),
        );
        return Asker::Nobody(format!(
            "outstanding: {shown} answered; asker {asker} is ambiguous across {} stored sessions, not delivered (never guess). Decision {did}",
            reach.ambiguous.len()
        ));
    }
    let Some(session) = reach.hit else {
        tell_user(
            from_user,
            &did_not_arrive(shown, asker, "it has no stored session"),
        );
        return Asker::Nobody(format!(
            "outstanding: {shown} answered, but the answer did NOT reach asker {asker}: it has no stored session. Type the answer in that agent's own window. {recovery}"
        ));
    };
    let full_id = if session.session_id.is_empty() {
        token.to_string()
    } else {
        session.session_id.clone()
    };
    if crate::mail_cli::send::resolve::resolve_reachable(&full_id)
        .hit
        .is_none()
    {
        return Asker::Nobody(format!(
            "outstanding: {shown} answered; asker {asker} is not live, so nobody was woken. {recovery}"
        ));
    }
    Asker::At(full_id)
}

/// The user's answer that unsent text or a hold kept from the asker: the
/// delivery row reads failed, and the user is told how to hand it over.
fn not_sent(
    qid: &str,
    shown: &str,
    did: &str,
    asker: &str,
    session_id: Option<&str>,
    full_id: &str,
) -> String {
    let now = chrono::Utc::now();
    let why = if crate::mail_hold::holds_unsent_text(full_id, now) {
        "its prompt line holds unsent text. Send that line, then type the answer in that window"
    } else if crate::mail_hold::live_hold(full_id, now)
        .is_some_and(|hold| hold.set_by() == fno_mail::hold::SetBy::User)
    {
        "do-not-disturb is on for it. Type the answer in that window after do-not-disturb ends"
    } else {
        "a hold is on it. Type the answer in that window after the hold ends"
    };
    crate::attention_reply::mark_endpoint_delivery(qid, "failed", why, session_id);
    tell_user(true, &did_not_arrive(shown, asker, why));
    format!(
        "outstanding: {shown} answered, but the answer did NOT go in to asker {asker}: {why}. (decision {did})"
    )
}

/// Why the answer waits, or None to send it live. A hold, or unsent text in
/// the asker's prompt line, keeps it: the plain send queues it on the bus and
/// the hold's release drains it.
fn keep_reason(full_id: &str, asker: &str, answer_to: Option<&str>) -> Option<String> {
    let now = chrono::Utc::now();
    if crate::mail_hold::holds_unsent_text(full_id, now) {
        return Some(format!(
            "not delivered: {asker}'s prompt line holds unsent text, the answer is queued on the bus"
        ));
    }
    // Only a hold with an end keeps an answer. A bus-only row has none, and
    // the ladder's resume is still what reaches it.
    let verdict = crate::mail_hold::gate_with(full_id, None, now, answer_to);
    verdict.until.and(verdict.receipt)
}

/// The words for an answer that was not sent.
fn did_not_arrive(shown: &str, asker: &str, why: &str) -> String {
    format!("Your answer to {shown} did not arrive at {asker}: {why}")
}

/// Put one line in front of the user (the mux window when one is attached).
/// The fno window has already said "recorded, delivering", so a send that
/// failed or was held must say so here. An agent's clear tells no one.
fn tell_user(from_user: bool, body: &str) {
    if from_user {
        crate::operator_notice::notify_operator_confirmed("fno answer", body, None);
    }
}

/// Exits that leave the answer possibly with the asker: the send's durable or
/// typed copy with no landing proof, and a send killed at its time bound.
fn send_is_unconfirmed(code: u32) -> bool {
    code == crate::mail_receipt::NOT_LANDED_EXIT as u32 || code == 124
}

/// The registry rows behind the shared home, empty when the store cannot be
/// read. A read that fails reads as paneless: the one-line steer reaches
/// either way, while --force into a paneless session refuses outright.
fn registry_rows() -> Vec<Value> {
    let registry = crate::paths::AgentsHome::shared_registry_json();
    crate::client_commands::load_registry_entries(&registry).unwrap_or_default()
}

/// Whether any row names `session_id` hosting a mux pane (`mux.pane_id >= 1`).
fn registry_row_names_pane(session_id: &str, rows: &[Value]) -> bool {
    rows.iter().any(|r| {
        r.get("harness_session_id").and_then(Value::as_str) == Some(session_id)
            && r.get("mux")
                .and_then(|m| m.get("pane_id"))
                .and_then(Value::as_u64)
                .is_some_and(|p| p >= 1)
    })
}

/// One bounded `fno-agent mail send` with both pipes captured: the child's
/// stderr is the failure detail the posture lines quote, and its last stdout
/// line is the evidence the delivered posture leads with. Returns
/// `(code, detail)` with Python's failure codes: 124 timed out, 127 spawn.
pub(crate) fn mail_send_captured(argv: &[String]) -> (u32, String) {
    mail_send_answer(argv, None)
}

/// [`mail_send_captured`] for a send that may carry the user's own answer:
/// `answer_to` names the question whose stored answer passes the asker's
/// conversation hold.
fn mail_send_answer(argv: &[String], answer_to: Option<&str>) -> (u32, String) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command.env_remove(crate::mail_hold::USER_ANSWER_ENV);
    if let Some(to) = answer_to {
        command.env(crate::mail_hold::USER_ANSWER_ENV, to);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return (127, "fno-agent mail send could not be started".to_string()),
    };
    // Feed and close stdin so a prompt-reading child cannot hang the send.
    if let Some(stdin) = child.stdin.take() {
        drop(stdin);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(30.0);
    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = out.read_to_string(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });
    let mut code = 0u32;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code().unwrap_or(1).max(0) as u32;
                break;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => {
                code = 127;
                break;
            }
        }
    }
    let _ = stdout_handle;
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if timed_out {
        return (124, "mail send timed out after 30s".to_string());
    }
    if code != 0 {
        let first = stderr
            .lines()
            .chain(stdout.lines())
            .find(|l| !l.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "no detail".to_string());
        return (code, first);
    }
    // The child's own evidence line is the delivery truth; exit 0 alone
    // cannot tell a live landing from a durable park.
    let detail = stdout.trim().lines().last().unwrap_or("").to_string();
    (0, detail)
}

/// The reindex arm: fold every ask/close identity from graph-named project
/// journals into the machine index. A missing project journal degrades to
/// zero rows; the one fatal read is the machine index itself.
fn run_reindex(args: &[String]) -> i32 {
    if let Some(other) = args.iter().find(|a| !matches!(a.as_str(), "-h" | "--help")) {
        eprintln!("outstanding: unknown argument {other:?}");
        return 2;
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("usage: fno inbox outstanding reindex");
        return 0;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let src = crate::outstanding::sources(&cwd);
    let index = src.questions.clone();
    let journals: Vec<PathBuf> = crate::outstanding::capture_project_roots(&src)
        .iter()
        .map(|root| crate::outstanding::project_log(root, "events.jsonl"))
        .collect();
    match reindex_fold(&index, &journals, &mut |_| true) {
        Ok((added, already, total)) => println!(
            "{} event(s) added; {} already indexed; {} total",
            added, already, total
        ),
        Err(e) => {
            eprintln!("outstanding: failed to read: {e}");
            return 1;
        }
    }
    0
}

/// The fold behind the reindex arm: every ask/close identity from the named
/// journals lands in the machine index exactly once. Missing or unreadable
/// project journals degrade to zero rows; the machine index is the one store
/// a failed read refuses, because reporting an unreadable index as an empty
/// one would tell the operator the fold is current when it never ran.
pub(crate) fn reindex_fold(
    index: &std::path::Path,
    journals: &[PathBuf],
    admit: &mut dyn FnMut(&str) -> bool,
) -> Result<(usize, usize, usize), String> {
    let query = crate::event_store::EventQuery::of_types(&[
        "operator_question",
        "operator_question_closed",
    ]);
    let existing = crate::event_store::journal_text_checked(index, &query)?;
    let mut known: std::collections::HashSet<(String, String)> =
        existing.lines().filter_map(question_identity).collect();
    let preexisting = known.clone();
    let mut added = 0usize;
    let mut already: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
    for journal in journals {
        // The store beside the journal is the write boundary: a journal whose
        // bytes never landed still owns a readable store, so the dedupe key
        // stats the store when the live file is absent.
        let live = crate::event_store::live_journal(journal);
        let probe = if live.exists() {
            live
        } else {
            crate::event_store::store_path(journal)
        };
        let Ok(meta) = std::fs::metadata(&probe) else {
            continue;
        };
        let key = (meta.dev(), meta.ino());
        if !seen.insert(key) {
            continue;
        }
        let text = match crate::event_store::journal_text_checked(journal, &query) {
            Ok(text) => text,
            Err(_) => continue,
        };
        for line in text.lines() {
            let Some(identity) = question_identity(line) else {
                continue;
            };
            if known.contains(&identity) {
                if preexisting.contains(&identity) {
                    already.insert(identity);
                }
                continue;
            }
            if !admit(line) {
                continue;
            }
            if crate::event_store::append_envelope(index, line, None).is_err() {
                continue;
            }
            known.insert(identity);
            added += 1;
        }
    }
    Ok((added, already.len(), known.len()))
}

/// The ask/close identity one journal row folds into the dedupe set: the
/// event type plus the question id. Decision rows carry no identity here.
fn question_identity(line: &str) -> Option<(String, String)> {
    let rec: Value = serde_json::from_str(line).ok()?;
    let kind = rec.get("type").and_then(Value::as_str)?;
    if kind != "operator_question" && kind != "operator_question_closed" {
        return None;
    }
    let qid = rec
        .pointer("/data/question_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())?;
    Some((kind.to_string(), qid.to_string()))
}

/// The mine arm: list the operator's ranked lane, or apply one collapsed
/// mutation through `do`.
fn run_mine(args: &[String]) -> i32 {
    let path = lane_path();
    mine_at(&path, args)
}

/// The mine arm against one lane path; tests drive sandboxes through this
/// instead of moving the process cwd.
fn mine_at(path: &std::path::Path, args: &[String]) -> i32 {
    match args.split_first() {
        None => mine_list_at(path, false),
        Some((word, rest)) if word == "do" => mine_do_at(path, rest),
        Some((_, _)) => {
            let mut as_json = false;
            for a in args {
                match a.as_str() {
                    "--json" | "-J" => as_json = true,
                    "-h" | "--help" => {
                        println!("usage: fno inbox outstanding mine [--json|-J] | do add TEXT | do done N | do drop N | do link N NODE_ID");
                        return 0;
                    }
                    other => {
                        eprintln!("mine: unknown argument {other:?}");
                        return 2;
                    }
                }
            }
            mine_list_at(path, as_json)
        }
    }
}

/// The collapsed mutation door: `do add TEXT | done N | drop N | link N ID`.
/// One dispatched leaf instead of four: the CLI-surface ratchet caps total
/// registered leaves, and four commands doubled by the bare listing would
/// blow that budget.
fn mine_do_at(path: &std::path::Path, args: &[String]) -> i32 {
    let Some((action, rest)) = args.split_first() else {
        eprintln!("mine: failed: unknown action '' (add|done|drop|link)");
        return 2;
    };
    let want: usize = match action.as_str() {
        "add" | "done" | "drop" => 1,
        "link" => 2,
        other => {
            eprintln!(
                "mine: failed: unknown action {} (add|done|drop|link)",
                crate::mail_cli::send_raw::py_repr(other)
            );
            return 2;
        }
    };
    if rest.len() != want {
        eprintln!(
            "mine: failed: {action} takes {want} argument(s), got {}",
            rest.len()
        );
        return 2;
    }
    // Format validation runs before the lock, exactly as the Python leg did:
    // a malformed argument refuses without touching the file.
    match action.as_str() {
        "add" => {
            let text = &rest[0];
            if text.trim().is_empty() || text.contains('\n') || text.contains('\r') {
                eprintln!("mine: failed: item text must be one non-empty line");
                return 2;
            }
        }
        "done" | "drop" | "link" => {
            if parse_index(&rest[0]).is_none() {
                return 2;
            }
            if action == "link" && !is_node_id(&rest[1]) {
                eprintln!("mine: failed: invalid node id: {}", rest[1]);
                return 2;
            }
        }
        _ => unreachable!(),
    }
    match mutate_lane_at(path, action, rest) {
        Ok(count) => {
            println!("{count}");
            0
        }
        Err(err) => {
            eprintln!("mine: failed: {err}");
            1
        }
    }
}

fn parse_index(raw: &str) -> Option<usize> {
    match raw.parse::<usize>() {
        Ok(n) => Some(n),
        Err(_) => {
            eprintln!("mine: failed: not a number: {raw}");
            None
        }
    }
}

fn is_node_id(node: &str) -> bool {
    let body = crate::org_board::queues::NODE_ID_BODY;
    regex::Regex::new(&format!("^(?:{body})$"))
        .ok()
        .is_some_and(|re| re.is_match(node))
}

fn lane_path() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::org_board::scope::operator_lane_path(&cwd)
}

/// The one lock-and-rewrite transaction: parse, read raw, apply the line
/// change, atomic replace in the same directory, re-read. The bounded lock
/// holds the lane's sidecar `<lane>.lock` for ten seconds, the same budget.
fn mutate_lane_at(path: &std::path::Path, action: &str, rest: &[String]) -> Result<usize, String> {
    let path = path.to_path_buf();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot write operator lane {}: {e}", path.display()))?;
    }
    let _lock = BoundedLock::acquire(&path, std::time::Duration::from_secs(10))
        .map_err(|e| format!("cannot write operator lane {}: {e}", path.display()))?;
    let items = parse_lane(&path)?;
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read operator lane {}: {e}", path.display())),
    };
    let mut lines: Vec<String> = split_keepends(&content);
    match action {
        "add" => {
            let text = rest[0].trim();
            if let Some(last) = lines.last_mut() {
                if !last.ends_with(['\n', '\r']) {
                    last.push('\n');
                }
            }
            lines.push(format!("- [ ] {text}\n"));
        }
        "done" | "drop" | "link" => {
            let index = rest[0].parse::<usize>().unwrap_or(0);
            let Some(item) = items.get(index.wrapping_sub(1)) else {
                return Err(format!(
                    "mine item {index} does not exist; choose 1 through {}",
                    items.len()
                ));
            };
            let idx = item.line - 1;
            let raw = lines.get(idx).ok_or_else(|| {
                format!(
                    "cannot read operator lane {}: line {index} is gone",
                    path.display()
                )
            })?;
            let owned = raw.clone();
            match action {
                "done" => {
                    let mark = if item.done { " " } else { "x" };
                    let mut flipped = String::with_capacity(owned.len());
                    flipped.push_str(&owned[..3]);
                    flipped.push_str(mark);
                    flipped.push_str(&owned[4..]);
                    lines[idx] = flipped;
                }
                "drop" => {
                    let _ = lines.remove(idx);
                }
                _ => {
                    // A link rewrites the whole line, so a parked reason on it
                    // is lost - the same overwrite the Python leg performed.
                    let ending = line_ending(&owned);
                    let mark = if item.done { "x" } else { " " };
                    lines[idx] = format!("- [{}] {} -> {}{}", mark, item.text, rest[1], ending);
                }
            }
        }
        _ => unreachable!(),
    }
    atomic_replace(&path, &lines.join(""))?;
    // The post-write read is the proof: a lane that cannot parse after the
    // rewrite is a failed write, not a quiet one.
    let updated = parse_lane(&path)?;
    Ok(updated.len())
}

/// `content` split with line endings kept, the `splitlines(keepends=True)`
/// shape the mutation edits.
fn split_keepends(content: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for ch in content.chars() {
        current.push(ch);
        if ch == '\n' || ch == '\r' {
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// `\r\n`, `\n`, `\r`, or nothing: the ending the raw line carried.
fn line_ending(raw: &str) -> &str {
    if raw.ends_with("\r\n") {
        "\r\n"
    } else if raw.ends_with('\n') {
        "\n"
    } else if raw.ends_with('\r') {
        "\r"
    } else {
        ""
    }
}

/// Write through a same-directory temp file and rename: an interrupted
/// writer leaves the old lane, never a truncated one.
fn atomic_replace(path: &std::path::Path, content: &str) -> Result<(), String> {
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "lane".to_string());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, content)
        .map_err(|e| format!("cannot write operator lane {}: {e}", path.display()))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!(
                "cannot write operator lane {}: {e}",
                path.display()
            ))
        }
    }
}

/// The lane read for the list arms: missing file reads as empty; an
/// unreadable one fails with the parse error.
fn mine_list_at(path: &std::path::Path, as_json: bool) -> i32 {
    let items = match parse_lane(path) {
        Ok(items) => items,
        Err(e) => {
            eprintln!("mine: failed: {e}");
            return 1;
        }
    };
    if as_json {
        let rows: Vec<Value> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                json!({
                    "n": i + 1,
                    "text": item.text,
                    "done": item.done,
                    "node": item.node,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string(&json!({ "mine": rows })).unwrap_or_default()
        );
        return 0;
    }
    for (i, item) in items.iter().enumerate() {
        let mark = if item.done { "x" } else { " " };
        let node = item
            .node
            .as_deref()
            .map(|n| format!(" -> {n}"))
            .unwrap_or_default();
        println!("{}. [{}] {}{}", i + 1, mark, item.text, node);
    }
    0
}

// ---------------------------------------------------------------------------
// ask
// ---------------------------------------------------------------------------

/// The laws the intake's law gate matches against (d-0fa92eb9: no agent asks
/// a question the operator already settled): the live user-lane rows, read in
/// process from their owner. A failed read is fail-open by design - the
/// question is recorded anyway, with the failure named on stderr.
fn live_law_rows() -> Vec<crate::law_match::LawRow> {
    let rows = match crate::backlog::decisions_cli::live_user_rows() {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("outstanding: live-decision lookup failed ({e}); recording anyway");
            return Vec::new();
        }
    };
    rows.into_iter()
        .filter_map(|row| serde_json::from_value::<crate::law_match::LawRow>(row).ok())
        .collect()
}

/// The ask arm: every fact the deleted shim resolved Python-side - identity,
/// live law rows, storage root, session id, the user's stated name -
/// resolves here, then one intake runs and its answer echoes verbatim.
fn run_ask(args: &[String]) -> i32 {
    let mut question: Option<String> = None;
    let mut question_file: Option<String> = None;
    let mut ask: Option<String> = None;
    let mut options: Vec<String> = Vec::new();
    let mut blocks: Vec<String> = Vec::new();
    let mut node: Option<String> = None;
    let mut subject: Option<String> = None;
    let mut audience: Option<String> = None;
    let mut why: Option<String> = None;
    let mut jobs: Vec<String> = Vec::new();
    let mut images: Vec<PathBuf> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                println!("usage: fno inbox outstanding ask [QUESTION] [--scope internal|customers|customer:<persona>] [--why s] [--question-file <path>|-|template] [--ask <action>] [--option <choice>]... [--blocks <node>]... [--job <id>]... [--node <id>] [--subject <subject>] [--challenges <decision-id>] [--image <path>]...");
                println!("  ask files at one stage: --scope (alias --audience; the record's audience when no --node carries it) and --why are required at the ask itself; there is no later scoping stage.");
                return 0;
            }
            "--question-file" => match args.get(index + 1) {
                Some(value) => {
                    question_file = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --question-file needs a value");
                    return 2;
                }
            },
            "--ask" => match args.get(index + 1) {
                Some(value) => {
                    ask = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --ask needs a value");
                    return 2;
                }
            },
            "--option" => match args.get(index + 1) {
                Some(value) => {
                    options.push(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --option needs a value");
                    return 2;
                }
            },
            "--blocks" => match args.get(index + 1) {
                Some(value) => {
                    blocks.push(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --blocks needs a value");
                    return 2;
                }
            },
            "--node" => match args.get(index + 1) {
                Some(value) => {
                    node = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --node needs a value");
                    return 2;
                }
            },
            "--subject" => match args.get(index + 1) {
                Some(value) => {
                    subject = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --subject needs a value");
                    return 2;
                }
            },
            "--scope" | "--audience" => match args.get(index + 1) {
                Some(value) => {
                    audience = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --scope needs a value");
                    return 2;
                }
            },
            "--why" => match args.get(index + 1) {
                Some(value) => {
                    why = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --why needs a value");
                    return 2;
                }
            },
            "--job" => match args.get(index + 1) {
                Some(value) => {
                    jobs.push(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --job needs a value");
                    return 2;
                }
            },
            "--challenges" => match args.get(index + 1).map(|v| challenge_subject(v)) {
                Some(Ok(value)) => {
                    subject = Some(value);
                    index += 1;
                }
                Some(Err(e)) => {
                    eprintln!("outstanding: --challenges: {e}. Nothing was asked.");
                    return 2;
                }
                None => {
                    eprintln!("outstanding: --challenges needs a decision id");
                    return 2;
                }
            },
            "--image" => match args.get(index + 1) {
                Some(value) => {
                    images.push(PathBuf::from(value));
                    index += 1;
                }
                None => {
                    eprintln!("outstanding: --image needs a value");
                    return 2;
                }
            },
            other if other.starts_with('-') => {
                eprintln!("outstanding: unknown argument {other:?}");
                return 2;
            }
            other => {
                if question.is_some() {
                    eprintln!(
                        "error: got an extra argument: {other:?}. Provide the question once."
                    );
                    return 2;
                }
                question = Some(other.to_string());
            }
        }
        index += 1;
    }
    // 'template' rides --question-file: the flag surface is shrink-only.
    let template = question_file.as_deref() == Some("template");
    if template {
        question_file = None;
    }
    let text = match (&question, &question_file) {
        (Some(_), Some(_)) => {
            eprintln!("error: provide the question once - inline or as a file, not both");
            return 1;
        }
        // Template mode needs no text: nothing is recorded, the intake
        // ignores the field.
        (None, None) if !template => {
            eprintln!("error: provide the question - positionally or --question-file");
            return 2;
        }
        (None, None) => String::new(),
        (Some(q), None) => q.clone(),
        (None, Some(file)) => {
            if file == "-" {
                let mut buf = String::new();
                use std::io::Read;
                if std::io::stdin().read_to_string(&mut buf).is_err() {
                    eprintln!("error: cannot read -: stdin failed");
                    return 1;
                }
                buf
            } else {
                match std::fs::read_to_string(file) {
                    Ok(text) => text,
                    Err(e) => {
                        eprintln!("error: cannot read {file}: {e}");
                        return 1;
                    }
                }
            }
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let filing = AskFiling {
        text,
        template,
        ask,
        options,
        blocks,
        node,
        subject,
        audience,
        why,
        job: jobs,
        images,
    };
    file_ask(filing, &cwd).0
}

/// The subject a challenge files under: `challenge:<decision id>`, for a
/// decision that is live now. A D number or a short id resolves first.
fn challenge_subject(spec: &str) -> Result<String, crate::decision_index::SpecError> {
    use crate::decision_index::SpecError;
    let id =
        crate::numbers::resolve('d', spec.trim()).unwrap_or_else(|| spec.trim().to_lowercase());
    let index = crate::decision_index::default_store_live().map_err(SpecError)?;
    let live = index.rows.iter().any(|r| {
        r.get("decision_id")
            .and_then(Value::as_str)
            .is_some_and(|d| d.eq_ignore_ascii_case(&id))
    });
    if !live {
        return Err(SpecError(format!("{spec} is not a live decision")));
    }
    Ok(format!("{}{id}", crate::question_intake::CHALLENGE_PREFIX))
}

/// One parsed `fno inbox outstanding ask`.
/// The inputs of one generated question file. The intake refuses flag-only
/// options (they carry no What happens next), so an in-process asker that
/// knows its context writes the sections itself.
pub(crate) struct QuestionFile<'a> {
    pub question: &'a str,
    pub options: &'a [(&'a str, &'a str)],
    pub blocked_because: &'a str,
    pub rationale: &'a str,
    pub downside: &'a str,
    pub recommend: usize,
    pub recommend_why: &'a str,
    pub not_thought_through: &'a str,
    pub tried: &'a str,
    pub evidence: &'a str,
    pub reversible: &'static str,
    pub meanwhile: &'a str,
}

/// Render the file the intake validator accepts: frontmatter recommend,
/// numbered options with their what-happens-next, then the readiness
/// sections in the template's order.
pub(crate) fn question_file_text(f: QuestionFile) -> String {
    let mut out = format!(
        "---\nrecommend: {}\n---\n\n{}\n\n## Options\n",
        f.recommend, f.question
    );
    for (i, (choice, next)) in f.options.iter().enumerate() {
        out.push_str(&format!(
            "{}. {choice}.\n    What happens next: {next}\n",
            i + 1
        ));
    }
    out.push_str(&format!(
        "\n## Blocked because\n{}\n\n## Why these options\n{}\n\n## Downside\n{}\n\n## Recommendation\nOption {}, {}.\n\n## Not thought through\n{}\n\n## Tried\n{}\n\n## Evidence\n{}\n\n## Reversible\n{}\n\n## Meanwhile\n{}\n",
        f.blocked_because,
        f.rationale,
        f.downside,
        f.recommend,
        f.recommend_why,
        f.not_thought_through,
        f.tried,
        f.evidence,
        f.reversible,
        f.meanwhile,
    ));
    out
}

pub(crate) struct AskFiling {
    pub text: String,
    pub template: bool,
    pub ask: Option<String>,
    pub options: Vec<String>,
    pub blocks: Vec<String>,
    pub node: Option<String>,
    pub subject: Option<String>,
    pub audience: Option<String>,
    pub why: Option<String>,
    pub job: Vec<String>,
    pub images: Vec<PathBuf>,
}

/// File one ask from `cwd` through the intake, the ladder and the notify
/// table: the door `fno inbox outstanding ask` and in-process askers share.
/// Returns the exit code and the question id.
pub(crate) fn file_ask(filing: AskFiling, cwd: &Path) -> (i32, Option<String>) {
    file(filing, cwd, false)
}

/// [`file_ask`] for a thread's permission hold, which may have no node.
pub(crate) fn file_permission_hold(filing: AskFiling, cwd: &Path) -> (i32, Option<String>) {
    file(filing, cwd, true)
}

fn file(filing: AskFiling, cwd: &Path, permission_hold: bool) -> (i32, Option<String>) {
    let AskFiling {
        text,
        template,
        ask,
        options,
        blocks,
        node,
        subject,
        audience,
        why,
        job,
        images,
    } = filing;
    let cwd = cwd.to_path_buf();
    let home = crate::paths::AgentsHome::from_env();
    let ident = crate::spawn_context::resolve_self_identity(
        &|name| std::env::var(name).ok(),
        None,
        None,
        &home,
    );
    // The row's identity tier: the prover's harness session first - the
    // resumable id the registry keys and the reply ladder resumes - else the
    // manifest/env session. The manifest's `fno_id` is a target-run id the
    // manifest itself marks as NOT the harness session, so it never led.
    let session = ident
        .session_id
        .clone()
        .or_else(|| crate::outstanding::session_id(&cwd));
    // Outside a harness session the person at the terminal is the asker: the
    // door files no card without one.
    let asker = match (&ident.session_id, &ident.harness) {
        (Some(s), Some(_)) => Some(crate::identity::canonical_handle(s)),
        _ => Some(crate::identity::person_token()),
    };
    // A permission ask holds a worker's call for the user.
    let permission_ask = subject
        .as_deref()
        .is_some_and(|s| s.contains(crate::thread_permission::SUBJECT_MARK));
    // No law rows for a template, which records nothing, or a permission ask:
    // its shown command can name a law, which the intake would read as a
    // retraction and stamp over the permission subject.
    let laws = if template || permission_ask {
        Vec::new()
    } else {
        live_law_rows()
    };
    let who = crate::backlog::birth::display_name(&crate::paths::worktree_repo_root(&cwd));
    // Under the ladder the row sits with the asker's lead first; no lead with
    // a session to wake is the user rung, today's behavior. A permission ask
    // skips the ladder, so no lead's beat delays it.
    let parsed = crate::escalation::parse(&text);
    // Nobody is told of a blocker with no live lead: the daemon hands it to
    // the next one.
    let leads_only = crate::question_ladder::is_machine_blocker(
        subject.as_deref(),
        parsed.class.trim(),
        !options.is_empty() || !parsed.options.is_empty(),
    );
    let laddered = !template && !permission_ask && crate::question_ladder::ladder_on(&cwd);
    let placed = laddered.then(|| {
        let class = crate::question_ladder::class_word(&parsed.class);
        let session = ident.session_id.as_deref();
        crate::question_ladder::place_class(&cwd, node.as_deref(), session, class)
    });
    let machine_blocker = subject
        .as_deref()
        .is_some_and(|s| s.starts_with(crate::question_ladder::BLOCKER_SUBJECT));
    let rung = match placed {
        // A person's ask still lands on the board. A machine's blocker waits
        // for the leads to read: its raiser runs again on the next pass.
        Some(Err(error)) if machine_blocker => {
            eprintln!("outstanding: nothing was filed: {error}");
            return (1, None);
        }
        Some(Ok(rung)) => rung,
        Some(Err(_)) | None => None,
    };
    let wake_node = node.clone();
    let wake_question = text.clone();
    // Who and why have no default on a question either. A --node ask carries
    // the node's audience when the asker passed no --audience; template mode
    // records nothing and skips the checks the way it skips the law gates.
    if template {
        let request = crate::question_intake::IntakeRequest {
            question: text,
            template: true,
            ask,
            options,
            blocks,
            node,
            subject,
            audience: None,
            why: None,
            job: Vec::new(),
            session_id: session,
            harness: ident.harness.clone(),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            asker,
            laws: Vec::new(),
            rung: None,
            storage_root: crate::outstanding::storage_root(&cwd),
            index_path: Some(crate::provider_cap::questions_path(&home)),
            journal_path: Some(crate::paths::events_path(&cwd)),
            display_name: Some(who),
            render_cap: None,
            op: None,
            event: None,
            screens_dir: None,
            images,
        };
        let answer = crate::question_intake::run_intake(&request, &home);
        for line in &answer.lines {
            print!("{line}");
        }
        return (answer.exit_code, None);
    }
    let node_scope = audience.clone().or_else(|| {
        node.as_deref().and_then(|nid| {
            let graph = crate::backlog::settings::graph_path();
            crate::graph_store::read_rows(&graph).ok().and_then(|rows| {
                rows.iter()
                    .find(|r| crate::backlog::question_intake::str_field(r, "id") == Some(nid))
                    .and_then(|r| crate::backlog::question_intake::str_field(r, "audience"))
                    .map(String::from)
            })
        })
    });
    let project_id = crate::backlog::law_match::resolve_project(
        Some(&cwd),
        &crate::backlog::law_match::settings_sources(),
    )
    .unwrap_or_else(|_| "fno".into());
    let ask_scope: String = if node_scope.as_deref() == Some("ask") {
        "audience?".to_string()
    } else {
        match crate::backlog::audience::parse_audience_flag(
            node_scope.as_deref(),
            &project_id,
            "--audience",
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("ask: refused. {}. Nothing was asked.", e.0);
                return (2, None);
            }
        }
    };
    if why.as_deref().map(str::trim).unwrap_or("").is_empty() {
        eprintln!(
            "ask: refused. --why is required: the goal behind the ask, quoted from the user's words when the ask came from him. Nothing was asked."
        );
        return (2, None);
    }
    // A job names its persona's file: the same refusal the node and decision
    // doors run, so a typo'd job never lands on the question board.
    if ask_scope != "audience?" {
        if let Err(e) = crate::backlog::audience::validate_job(&ask_scope, &job, &project_id) {
            eprintln!("ask: refused. {}. Nothing was asked.", e.0);
            return (2, None);
        }
    }
    let request = crate::question_intake::IntakeRequest {
        question: text,
        template: false,
        ask,
        options,
        blocks,
        node,
        subject,
        audience: Some(ask_scope.clone()),
        why,
        job,
        session_id: session,
        harness: ident.harness.clone(),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        asker,
        laws,
        rung: rung.clone(),
        storage_root: crate::outstanding::storage_root(&cwd),
        index_path: Some(crate::provider_cap::questions_path(&home)),
        journal_path: Some(crate::paths::events_path(&cwd)),
        display_name: Some(who),
        render_cap: None,
        op: None,
        event: None,
        screens_dir: (!images.is_empty())
            .then(|| crate::escalation::questions_dir(&cwd).join("screens")),
        images,
    };
    let intake = if permission_hold {
        crate::question_intake::run_permission_hold_intake
    } else {
        crate::question_intake::run_intake
    };
    let answer = intake(&request, &home);
    for line in &answer.lines {
        eprintln!("{line}");
    }
    if answer.exit_code != 0 {
        return (answer.exit_code, None);
    }
    if let Some(qid) = &answer.qid {
        // The door answers with the sequential number; every door
        // resolves that number back to the row.
        println!("{}", crate::numbers::display(qid));
        if let Some(rung) = &answer.rung {
            crate::question_ladder::wake_holder(rung, qid, wake_node.as_deref(), &wake_question);
        }
        // A user-rung ask sits invisible until the user next looks at the
        // board: raise it through the notify table (mux clients first, then
        // the OS toast). A lead-rung ask woke its holder above, and stays
        // off the user's board unless the climb brings it there.
        if !leads_only && crate::question_ladder::rung_is_user(answer.rung.as_ref()) {
            let mut title = format!("Question {}", crate::numbers::display(qid));
            if let Some(s) = request.subject.as_deref().filter(|s| !s.is_empty()) {
                title.push_str(": ");
                title.push_str(s);
            }
            // A file ask carries frontmatter before the question line; the
            // toast reads the question, never the delimiter.
            let text = match wake_question.strip_prefix("---") {
                Some(rest) => match rest.split_once("\n---") {
                    Some((_, tail)) => tail,
                    None => rest,
                },
                None => &wake_question,
            };
            let body = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect::<String>();
            let _ = crate::notify_dispatch::send_notification(&title, &body, qid);
            // The mobile handoff rides the same gate as the toast: the
            // hook in hooks/ask-push.sh turns this line into exactly one
            // PushNotification from the filing session.
            let payload = crate::question_ladder::push_payload(
                qid,
                text,
                request.subject.as_deref(),
                &request.options,
            );
            println!("{}", crate::question_ladder::push_line(qid, &payload));
        }
    } else {
        // A queued ask has no id to wake or notify with; stdout says so in
        // the number's place.
        println!("{}", crate::numbers::mint::QUEUED);
    }
    (0, answer.qid)
}

#[cfg(test)]
#[path = "outstanding_cmds_tests.rs"]
mod tests;
