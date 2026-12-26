//! The `mail reply` front leaf (Python `mail.cli.cmd_reply`, now a forward
//! leaf): reply to a message id, routed by the answered message's lane.
//!
//! Routing contract (docs/architecture/mail-reply-routing.md): the id resolves
//! against the durable bus FIRST and answers name/session/node mail back at
//! its original sender; an id absent from the bus is recovered off THIS
//! session's transcript (the live-injected envelope), with the chats index as
//! the first receipt read; only an id absent from both is a hard error. A bus
//! row addressed to a project falls to the chats-store thread reply / orphan
//! self-note. The cross-host branch runs before any of that:
//! `reply_cross_host` owns foreign-host senders, exactly as it did when the
//! front claimed the command for the remote lane.
//!
//! The delivery rungs are the send leaf's shared choke points
//! (`name_lane_send`, `write_durable_thread`, `reply_parent`); this
//! module owns reply's routing, refusals and transcript reads only. Goldens
//! captured from the Python command through tests/capture/mail_reply_capture.py
//! freeze the bytes.

use crate::harness::{AsHarness, Harness};
use serde_json::{json, Value};
use std::path::PathBuf;

use crate::mail_cli::ack::load_messages;
use crate::mail_cli::send;
use crate::mail_cli::send::lanes::{name_lane_send, NameLane, NameLaneArgs};
use crate::mail_cli::send::resolve::{
    is_full_session_id, registry_has_name, resolve_reachable, ReachResult,
};

/// Valid `--kind` values.
const VALID_KINDS: [&str; 4] = ["fyi", "heads-up", "question", "send"];

/// Removed kinds name their replacement.
fn deprecated_kind_replacement(kind: &str) -> Option<&'static str> {
    match kind {
        "notification" => Some("fyi"),
        "lesson" => Some("fyi"),
        "answer" => Some("fyi --reply-to <msg-id>  (or any kind with --reply-to)"),
        "complete" => Some("fyi --reply-to <msg-id>"),
        _ => None,
    }
}

/// The retired `<harness>-<hex6+>` address form.
/// Kept only so a pre-flip record's sender can be migrated and answered;
/// never an accepted address, never generated.
fn is_legacy_handle(token: &str) -> bool {
    let Some((harness, rest)) = token.split_once('-') else {
        return false;
    };
    crate::provider::KNOWN_HARNESSES.contains(&harness)
        && (6..=64).contains(&rest.len())
        && rest.chars().all(|c| c.is_ascii_hexdigit())
}

/// typer's usage block for this command; every parameter refusal rides it.
fn usage_error(detail: &str) -> i32 {
    eprintln!("Usage: fno mail reply [OPTIONS] [BODY_ARG]");
    eprintln!("Try 'fno mail reply --help' for help.");
    eprintln!();
    eprintln!("Error: {detail}");
    2
}

/// The two reply forms, spelled the way a corrected command prints them.
const REPLY_FORMS: &str = "Reply forms: fno mail reply --to <msg-id> <body>, or \
     fno mail reply <msg-id> <body>";

/// The msg-id shapes this leaf answers (`fmail-` minted today, `msg-` the
/// pre-widening ids still resolving off migrated chats rows). A leading
/// positional carrying one names the target without `--to`.
fn looks_like_msg_id(token: &str) -> bool {
    (token.starts_with("fmail-") || token.starts_with("msg-"))
        && !token.contains(char::is_whitespace)
}

/// Every flag this leaf parses, so an unknown flag that merely misspells one
/// (`--from-name` for send's `--from`) names its neighbor instead of a bare
/// refusal. Longest-first: a prefix hit picks the closest spelling.
const KNOWN_FLAGS: [&str; 12] = [
    "--style-exception",
    "--source-mission",
    "--sender-session",
    "--ref-mission",
    "--cascade-of",
    "--body-file",
    "--body",
    "--from",
    "--kind",
    "--json",
    "--help",
    "--to",
];

/// The one known flag the unknown token extends, if any (`--from-name`
/// extends `--from`). An exact match never lands here (the parse matched).
fn suggest_flag(token: &str) -> Option<&'static str> {
    KNOWN_FLAGS
        .iter()
        .filter(|f| token.starts_with(**f) && token.len() > f.len())
        .max_by_key(|f| f.len())
        .copied()
}

fn display_arg(a: &str) -> String {
    if a.contains(' ') {
        format!("'{a}'")
    } else {
        a.to_string()
    }
}

/// The refusal for a `-`-prefixed token the parse does not know: it names a
/// close spelling when one exists and prints the whole command re-spelled
/// with it, so the agent's next call is a copy-paste, not a re-derivation.
fn unknown_arg_error(token: &str, args: &[String]) -> i32 {
    match suggest_flag(token) {
        Some(flag) => {
            let mut corrected: Vec<String> = vec!["fno mail reply".to_string()];
            for a in args {
                corrected.push(if a == token {
                    flag.to_string()
                } else {
                    display_arg(a)
                });
            }
            usage_error(&format!(
                "Unknown argument: '{token}'. Did you mean '{flag}'?\nCorrected: {}",
                corrected.join(" ")
            ))
        }
        None => usage_error(&format!(
            "Unknown argument: '{token}'. 'fno mail reply --help' lists the flags."
        )),
    }
}

#[derive(Debug)]
struct ReplyArgs {
    to: Option<String>,
    kind: String,
    kind_seen: bool,
    body: Option<String>,
    body_file: Option<PathBuf>,
    positional: Option<String>,
    positionals: Vec<String>,
    ref_mission: Option<String>,
    source_mission: Option<String>,
    cascade_of: Option<String>,
    from_project: Option<String>,
    json_out: bool,
    sender_session: Option<String>,
    style_exception: Option<String>,
}

fn parse_args(args: &[String]) -> Result<ReplyArgs, i32> {
    let mut out = ReplyArgs {
        to: None,
        kind: "fyi".to_string(),
        kind_seen: false,
        body: None,
        body_file: None,
        positional: None,
        positionals: Vec::new(),
        ref_mission: None,
        source_mission: None,
        cascade_of: None,
        from_project: None,
        json_out: false,
        sender_session: None,
        style_exception: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut flag_value = |name: &str| match it.next() {
            Some(v) => Ok(v.clone()),
            None => Err(usage_error(&format!(
                "Option '{name}' requires an argument."
            ))),
        };
        match a.as_str() {
            "--to" => out.to = Some(flag_value("--to")?),
            "--kind" => {
                out.kind = flag_value("--kind")?;
                out.kind_seen = true;
            }
            "--body" => out.body = Some(flag_value("--body")?),
            "--body-file" => out.body_file = Some(PathBuf::from(flag_value("--body-file")?)),
            "--ref-mission" => out.ref_mission = Some(flag_value("--ref-mission")?),
            "--source-mission" => out.source_mission = Some(flag_value("--source-mission")?),
            "--cascade-of" => out.cascade_of = Some(flag_value("--cascade-of")?),
            "--from" => out.from_project = Some(flag_value("--from")?),
            "--json" | "-J" => out.json_out = true,
            "--sender-session" => out.sender_session = Some(flag_value("--sender-session")?),
            "--style-exception" => out.style_exception = Some(flag_value("--style-exception")?),
            other => {
                if other.starts_with('-') && other.len() > 1 {
                    return Err(unknown_arg_error(other, args));
                }
                out.positionals.push(other.to_string());
            }
        }
    }
    fold_positionals(out)
}

/// The raw positionals fold into named fields: a msg-id-shaped leading token
/// names the target without `--to` (the form agents reach for unaided: the
/// observed refusals were `reply <id> "body"` and `reply <id> --body`),
/// everything else stays the body. `--to` plus an id positional names the
/// message twice: an explicit conflict, never a precedence rule.
fn fold_positionals(mut out: ReplyArgs) -> Result<ReplyArgs, i32> {
    let mut body: Option<String> = None;
    match out.positionals.len() {
        0 => {}
        1 => {
            let p = out.positionals.remove(0);
            if looks_like_msg_id(&p) {
                if let Some(to) = &out.to {
                    return Err(usage_error(&format!(
                        "Got two reply targets: --to '{to}' and positional '{p}'. \
                         Name the message once."
                    )));
                }
                out.to = Some(p);
            } else {
                body = Some(p);
            }
        }
        2 => {
            let first = out.positionals.remove(0);
            let second = out.positionals.remove(0);
            if !looks_like_msg_id(&first) {
                return Err(usage_error(&format!(
                    "Got more than one positional value: '{first}' is not a msg-id. \
                     The reply target must lead. {REPLY_FORMS}."
                )));
            }
            if let Some(to) = &out.to {
                return Err(usage_error(&format!(
                    "Got two reply targets: --to '{to}' and positional '{first}'. \
                     Name the message once."
                )));
            }
            out.to = Some(first);
            body = Some(second);
        }
        n => {
            return Err(usage_error(&format!(
                "Got {n} positional values; at most two (msg-id then body). {REPLY_FORMS}."
            )));
        }
    }
    out.positional = body;
    Ok(out)
}

/// The body from whichever one of the three forms was
/// used; two at once is an explicit error, never a precedence rule. File
/// reads (and `-` for stdin) mirror `read_text_arg`.
fn resolve_body(args: &ReplyArgs) -> Result<String, i32> {
    let supplied = [
        args.positional.is_some(),
        args.body.is_some(),
        args.body_file.is_some(),
    ]
    .iter()
    .filter(|used| **used)
    .count();
    if supplied > 1 {
        eprintln!(
            "error: provide the body once - as a positional argument, --body, or --body-file"
        );
        return Err(1);
    }
    if let Some(path) = &args.body_file {
        if path.as_os_str() == "-" {
            use std::io::Read;
            let mut buf = String::new();
            match std::io::stdin().read_to_string(&mut buf) {
                Ok(_) => return Ok(buf),
                Err(_) => {
                    eprintln!("error: could not read the body from stdin");
                    return Err(1);
                }
            }
        }
        return match std::fs::read_to_string(path) {
            Ok(text) => Ok(text),
            Err(e) => {
                eprintln!("error: could not read {}: {e}", path.display());
                Err(1)
            }
        };
    }
    if let Some(body) = &args.body {
        return Ok(body.clone());
    }
    if let Some(pos) = &args.positional {
        return Ok(pos.clone());
    }
    eprintln!("error: provide a body - as a positional argument, --body, or --body-file");
    Err(1)
}

/// Valid kinds pass; removed kinds hint at their
/// replacement; anything else refuses naming the valid set.
fn validate_kind(kind: &str) -> Result<String, i32> {
    if VALID_KINDS.contains(&kind) {
        return Ok(kind.to_string());
    }
    if let Some(replacement) = deprecated_kind_replacement(kind) {
        eprintln!(
            "error: kind '{kind}' was removed in the 2026-05 inbox redesign. \
             Use --kind {replacement} instead. Valid kinds: fyi, heads-up, question, send"
        );
        return Err(1);
    }
    eprintln!("error: unknown kind '{kind}'. Valid kinds: fyi, heads-up, question, send");
    Err(1)
}

pub fn run(args: &[String]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let Some(to_msg) = parsed.to.as_deref().map(crate::numbers::mail_hash) else {
        return usage_error(&format!("Missing option '--to'. {REPLY_FORMS}."));
    };
    let body_text = match resolve_body(&parsed) {
        Ok(text) => text,
        Err(code) => return code,
    };

    // The cross-host branch first: a foreign-host sender is a cross-host
    // send, and the flags the store lane cannot carry are refused there
    // naming each. Everything else falls through to the local command.
    let mut extra: Vec<String> = Vec::new();
    if parsed.json_out {
        extra.push("--json".to_string());
    }
    for (seen, name) in [
        (&parsed.from_project, "--from"),
        (&parsed.sender_session, "--sender-session"),
        (&parsed.style_exception, "--style-exception"),
        (&parsed.ref_mission, "--ref-mission"),
        (&parsed.source_mission, "--source-mission"),
        (&parsed.cascade_of, "--cascade-of"),
    ] {
        if seen.is_some() {
            extra.push(name.to_string());
        }
    }
    // The RemoteMail tail parser counted ANY --kind spelling, so the default
    // value rides the cross-host drop-note exactly as it did there.
    let kind_given = parsed.kind_seen;
    if let Some(code) =
        crate::mail_remote::reply_cross_host(&to_msg, &body_text, kind_given, &extra)
    {
        return code;
    }

    let kind = match validate_kind(&parsed.kind) {
        Ok(kind) => kind,
        Err(code) => return code,
    };
    if let Err(code) = send::vet_body(&body_text, parsed.style_exception.as_deref()) {
        return code;
    }
    let classified_origin = match send::classify_origin(None) {
        Ok(origin) => origin,
        Err(msg) => {
            eprintln!("error: {msg}");
            return 2;
        }
    };
    let mail_origin = if classified_origin == "unknown" {
        None
    } else {
        Some(classified_origin.as_str())
    };
    send::record_mail_origin(
        &classified_origin,
        "reply",
        &send::stamp_from(parsed.from_project.as_deref()),
        None,
        Some(&body_text),
        Some(&to_msg),
    );

    // Directed-lane routing: look the --to msg-id up on the durable bus and
    // answer name/session/node mail back to its original sender. Anything
    // else falls through to the thread-store reply below.
    let orig = crate::mail_paths::state_bus_dir_opt()
        .map(|bus| load_messages(&bus))
        .unwrap_or_default()
        .into_iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(to_msg.as_str()));

    if let Some(orig) = &orig {
        let to_kind = orig
            .get("to_kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if to_kind == "name" || to_kind == "session" || to_kind == "node" {
            return directed_lane_reply(&orig, to_kind, &parsed, &body_text, &to_msg, mail_origin);
        }
        return thread_store_reply(&parsed, kind.as_str(), &body_text, &to_msg, mail_origin);
    }

    // US3: a live-confirmed delivery writes no durable thread, so the id is
    // not on the bus. Before erroring, recover the sender off THIS session's
    // transcript, where the injected <fno_mail id=...> envelope already
    // carries `from`, and reply to that handle by identity.
    live_reply(&parsed, &body_text, &to_msg, mail_origin)
}

fn live_reply(parsed: &ReplyArgs, body_text: &str, to_msg: &str, mail_origin: Option<&str>) -> i32 {
    match resolve_live_sender(to_msg) {
        Some(live_sender) => {
            let target = if live_sender == crate::help_router::SENDER {
                match stored_help_asker(to_msg) {
                    Some(asker) => asker,
                    None => {
                        return floor_to(
                            &live_sender,
                            body_text,
                            parsed.from_project.as_deref(),
                            to_msg,
                            mail_origin,
                        )
                    }
                }
            } else {
                live_sender
            };
            reply_ladder(
                &target,
                false,
                parsed.sender_session.as_deref(),
                body_text,
                parsed.from_project.as_deref(),
                to_msg,
                mail_origin,
            )
        }
        // AC1-ERR / LD4: the name lane cannot invent a target from nothing.
        // An id absent from BOTH the bus and the transcript is genuinely
        // unknown: hard error, never a silent self-note.
        None => {
            eprintln!("msg-id '{to_msg}' not in the bus log or this session's transcript");
            1
        }
    }
}

#[derive(serde::Deserialize)]
struct HelpMailBody {
    body: Option<String>,
}

fn stored_help_asker(msg_id: &str) -> Option<String> {
    let query = crate::chats::ShowQuery {
        thread: false,
        json: true,
        all: true,
        limit: 1,
        caller: None,
    };
    crate::chats::show_at(
        &crate::chats::chats_dir(),
        &crate::chats::index_path(),
        msg_id,
        &query,
    )
    .ok()
    .and_then(|text| serde_json::from_str::<HelpMailBody>(&text).ok())
    .and_then(|row| row.body.as_deref().and_then(help_asker))
}

/// The asker the router wrote: the `asker:` line that follows its own
/// `read-proof:` line. A transcript body runs on to the next header, so a later
/// record or a trailing field can follow it; the last such pair is the router's.
fn help_asker(body: &str) -> Option<String> {
    let lines: Vec<&str> = crate::mail_header::strip_reply_trailer(body)
        .lines()
        .map(str::trim_end)
        .collect();
    lines
        .windows(2)
        .rev()
        .find_map(|pair| match pair {
            [proof, asker] if proof.starts_with("read-proof: ") => asker.strip_prefix("asker: "),
            _ => None,
        })
        .filter(|id| is_full_session_id(id))
        .map(str::to_string)
}

/// The directed lanes (to_kind name/session/node). A stored sender predating
/// the address flip carries the retired `<harness>-<short8>` form: migrate it
/// and deliver. Refusing here would invent a wall at a knowledge boundary.
fn directed_lane_reply(
    orig: &Value,
    to_kind: &str,
    parsed: &ReplyArgs,
    body_text: &str,
    to_msg: &str,
    origin: Option<&str>,
) -> i32 {
    let str_field = |key: &str| -> Option<String> {
        orig.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let sender = str_field("from").unwrap_or_default();
    let mut target = crate::system_sender::canonical(&sender).to_owned();
    let mut require_resolution = false;
    // Full sender provenance wins on EVERY lane, not only the
    // session-addressed one: the name lane stamps `from_session` on all three
    // of its records. The head-8 the row also carries is a display handle
    // whose first eight hex collide within a UUIDv7 clock bucket; the record
    // already held the address that works.
    if let Some(from_session) = str_field("from_session") {
        if is_full_session_id(&from_session) {
            target = from_session;
        } else if to_kind == "session" {
            require_resolution = true;
        }
    } else if crate::system_sender::is_system_sender(&target) {
        // A scheduler arm (`fno/quiet-recovery`) has no session behind it, so
        // discovery can only mis-match it. The durable floor keeps the reply.
        // `is_system_sender`'s permissive `fno/` shape, not the small
        // `SYSTEM_ARMS` table: most real arms are never added to it.
        let asker = if target == crate::help_router::SENDER {
            str_field("body").and_then(|body| help_asker(&body))
        } else {
            None
        };
        if let Some(asker) = asker {
            target = asker;
        } else {
            // `is_system_sender`'s shape test cannot tell a scheduler arm
            // (no session behind it; the floor IS the mailbox something
            // else polls) from a live session's own bare --from-self name
            // whose registry lookup never stamped `from_session`: refusing
            // here on the shape alone risks breaking the arm's intentional
            // floor. Left as a known gap, tracked on the backlog.
            return floor_to(
                &target,
                body_text,
                parsed.from_project.as_deref(),
                to_msg,
                origin,
            );
        }
    } else if to_kind == "session" {
        // A session-addressed record without full sender provenance may use
        // its stored sender only when current discovery proves that token
        // uniquely. Never demote an unverified mutable alias.
        require_resolution = true;
    } else if is_legacy_handle(&target) {
        let migrated = crate::identity::canonical_handle(target.split('-').nth(1).unwrap_or(""));
        eprintln!(
            "note: stored sender '{target}' is a retired address form \
             (pre-flip record); resolving legacy token '{migrated}'."
        );
        target = migrated;
        require_resolution = true;
    }
    reply_ladder(
        &target,
        require_resolution,
        parsed.sender_session.as_deref(),
        body_text,
        parsed.from_project.as_deref(),
        to_msg,
        origin,
    )
}

/// The reply ladder over the resolved sender
/// handle. The uniqueness check exists to disambiguate a TYPED name; this
/// handle came off the answered message and was never typed, so an unreadable
/// store is not evidence against it: the reply fails open to the durable
/// floor, unless a candidate was visible whose uniqueness went unproven (the
/// wake-a-stranger guess) or the caller marked the handle a guess
/// (`require_resolution`).
fn reply_ladder(
    target: &str,
    require_resolution: bool,
    sender_session: Option<&str>,
    body_text: &str,
    from_project: Option<&str>,
    to_msg: &str,
    origin: Option<&str>,
) -> i32 {
    let reach = resolve_reachable(target);
    route_ladder(
        &reach,
        target,
        require_resolution,
        sender_session,
        body_text,
        from_project,
        to_msg,
        origin,
    )
}

/// The ladder's routing table, input-complete: every branch reads only the
/// `ReachResult` and the caller's arguments, so the refusal contracts test
/// against crafted results instead of monkeypatched stores.
fn route_ladder(
    reach: &ReachResult,
    target: &str,
    require_resolution: bool,
    sender_session: Option<&str>,
    body_text: &str,
    from_project: Option<&str>,
    to_msg: &str,
    origin: Option<&str>,
) -> i32 {
    if let Some(resolved) = &reach.hit {
        // An unreadable store hides sessions a clean read would have seen, so
        // a hit beside a degraded read is unproven uniqueness: refuse before
        // any delivery side effect. Do not unify with the fail-open below -
        // they differ in where the handle came from and what a wrong choice
        // costs (a woken stranger).
        if !reach.degraded.is_empty() {
            let failed = reach.degraded.join(", ");
            return usage_error(&format!(
                "Invalid value: sender handle '{target}' cannot be checked uniquely; \
                 unreadable stores: {failed}"
            ));
        }
        return run_name_lane(NameLaneArgs {
            message: body_text,
            from_name: from_project,
            resolved: Some(resolved.clone()),
            recipient: None,
            provider: None,
            reply_to: Some(to_msg),
            msg_id: None,
            token: None,
            force: false,
            origin,
            subject: None,
            steer: false,
        });
    }
    if !reach.degraded.is_empty() {
        // No candidate anywhere is the fail-open case: nothing to choose
        // between, so the reply falls to the durable floor addressed to the
        // handle the answered message recorded. That wakes nobody and invents
        // no address.
        let failed = reach.degraded.join(", ");
        eprintln!(
            "note: reachability stores unreadable ({failed}); replying to '{target}' \
             as recorded on the answered message."
        );
        return floor_to(target, body_text, from_project, to_msg, origin);
    }
    if !reach.ambiguous.is_empty() {
        // The collision escape hatch, and the ONLY place `--sender-session`
        // is read: `ambiguous` IS the candidate set. A threaded reply that
        // cannot be sent is worse than an unthreaded one.
        if let Some(sender_session) = sender_session {
            let wanted = crate::spawn_context::session_identity_key(sender_session);
            let chosen = reach
                .ambiguous
                .iter()
                .find(|candidate| crate::spawn_context::session_identity_key(candidate) == wanted);
            return match chosen {
                Some(chosen) => run_name_lane(NameLaneArgs {
                    message: body_text,
                    from_name: from_project,
                    resolved: None,
                    recipient: None,
                    provider: None,
                    reply_to: Some(to_msg),
                    msg_id: None,
                    token: Some(chosen),
                    force: false,
                    origin,
                    subject: None,
                    steer: false,
                }),
                None => usage_error(&format!(
                    "Invalid value: --sender-session '{sender_session}' is not one of the \
                     sessions '{target}' could name: {}. Nothing was sent.",
                    reach.ambiguous.join(", ")
                )),
            };
        }
        return usage_error(&format!(
            "Invalid value: sender handle '{target}' is ambiguous across sessions: {}. \
             Re-run with --sender-session <full-session-id> to answer one and keep the thread.",
            reach.ambiguous.join(", ")
        ));
    }
    if require_resolution {
        return usage_error(&format!(
            "Invalid value: retired sender handle '{target}' cannot be resolved uniquely"
        ));
    }
    // Every arm above already ruled target out as locally resolvable:
    // refuse rather than floor it to an address no later drain can ever
    // match.
    if let Some(code) = refuse_unresolvable_bare_handle(target, to_msg) {
        return code;
    }
    // AC1-FR: the original sender is no longer live -> durable floor
    // addressed to their canonical handle, still drainable.
    floor_to(target, body_text, from_project, to_msg, origin)
}

/// `target` carries no host (no '@', no ':') and the caller has already
/// confirmed -- not merely failed to check -- that nothing on this machine
/// resolves it: refuse, naming the fuller address when the answered
/// message's store row still carries the sender's real session. `None`
/// when `target` is host-qualified and the caller's own floor should run.
fn refuse_unresolvable_bare_handle(target: &str, to_msg: &str) -> Option<i32> {
    // A full session id, or a short session-head prefix, carries no '@' and
    // no ':' either, but it is not a dead end the way an unknown display
    // name is: a closed session can come back and read its own durable
    // floor by that same id or prefix. Same floor for a name this machine's
    // registry still carries, however long offline: that name's mailbox is
    // still a drain any later reader can find, unlike a name nothing here
    // ever knew.
    if target.contains('@')
        || target.contains(':')
        || crate::session_truth::is_session_id_prefix(target)
        || registry_has_name(target)
    {
        return None;
    }
    let hint = crate::chats::message_from_session(to_msg)
        .filter(|s| s != target)
        .map(|session| {
            format!(
                " The answered message's sender session was '{session}'; reply with its full session@host address."
            )
        })
        .unwrap_or_default();
    Some(usage_error(&format!(
        "Invalid value: sender handle '{target}' carries no host and is not known on this \
         machine, so the reply cannot land. Nothing was sent.{hint}"
    )))
}

/// The durable-floor rung: `_name_lane_send(recipient=target)`.
fn floor_to(
    target: &str,
    body_text: &str,
    from_project: Option<&str>,
    to_msg: &str,
    origin: Option<&str>,
) -> i32 {
    run_name_lane(NameLaneArgs {
        message: body_text,
        from_name: from_project,
        resolved: None,
        recipient: Some(target),
        provider: None,
        reply_to: Some(to_msg),
        msg_id: None,
        token: None,
        force: false,
        origin,
        subject: None,
        steer: false,
    })
}

/// One `name_lane_send` call. The ladder above resolves before calling, so
/// the token/refusal outcomes here are defensive mirrors of the send leaf's.
fn run_name_lane(args: NameLaneArgs) -> i32 {
    match name_lane_send(args) {
        Ok(NameLane::Done) => 0,
        Ok(NameLane::UnreachableToken) => {
            crate::mail_cli::send::resolve::unreachable_token_exit("the sender handle", &[], 16)
        }
        Ok(NameLane::AmbiguousToken(candidates)) => {
            crate::mail_cli::send::resolve::ambiguous_token_exit("the sender handle", &candidates)
        }
        Ok(NameLane::UnavailableToken { failed, candidates }) => {
            crate::mail_cli::send::resolve::unavailable_token_exit(
                "the sender handle",
                &failed,
                &candidates,
            )
        }
        Err(code) => code,
    }
}

/// Python `reply_resolve.resolve_live_sender`: the chats index first (the
/// receipt read the Python leg made through the `chats resolve` child), then
/// this session's own transcript stores.
fn resolve_live_sender(msg_id: &str) -> Option<String> {
    if let Ok(hit) = crate::chats::resolve_prefix(msg_id) {
        if !hit.from_key.is_empty() {
            return Some(hit.from_key);
        }
    }
    for harness in candidate_harnesses() {
        let Some(session_id) = harness.session_id else {
            continue;
        };
        let Some(path) = transcript_path(harness.name, &session_id) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        // The envelope lives inside JSONL transcript records, so its quotes
        // and line breaks arrive escaped; decode the records so a raw or a
        // JSON-escaped transcript both resolve.
        let normalized = crate::mail_header::decoded_transcript(&text);
        if let Some(sender) = sender_from_transcript_text(&normalized, msg_id, Some(&session_id)) {
            if sender == crate::help_router::SENDER {
                if let Some(asker) = crate::mail_header::delivered_headers(&normalized)
                    .into_iter()
                    .find(|header| {
                        header.line_start && header.id == msg_id && header.sender == sender
                    })
                    .and_then(|header| help_asker(&header.body))
                {
                    return Some(asker);
                }
            }
            return Some(sender);
        }
    }
    None
}

struct CandidateHarness {
    name: &'static str,
    session_id: Option<String>,
}

/// Every store this process could own, deduped.
/// A process can carry markers for more than one harness family; enumerate
/// instead of picking, and let the receipt decide.
fn candidate_harnesses() -> Vec<CandidateHarness> {
    let mut out: Vec<CandidateHarness> = Vec::new();
    let mut seen: Vec<(&str, String)> = Vec::new();
    for (_marker, harness, value) in
        crate::spawn_context::present_markers(&|name| std::env::var(name).ok())
    {
        if value.is_empty() {
            continue;
        }
        let lane = match harness.as_str().as_harness() {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            _ => continue,
        };
        // Python dedups (harness, value): the same session id under two
        // marker families is legal (a claude session launched under codex),
        // and each family reads its own store.
        let key = (lane, value.clone());
        if seen.iter().any(|s| s == &key) {
            continue;
        }
        seen.push(key);
        out.push(CandidateHarness {
            name: lane,
            session_id: Some(value),
        });
    }
    out
}

/// Locate the invoking session's transcript
/// (claude: `<projects>/*/<id>.jsonl`; codex: rollout embedding the id).
fn transcript_path(harness: &str, session_id: &str) -> Option<PathBuf> {
    if harness.as_harness() == Harness::Claude {
        let projects = crate::mail_cli::send::resolve::projects_dir();
        let entries = std::fs::read_dir(projects).ok()?;
        for entry in entries.flatten() {
            let candidate = entry.path().join(format!("{session_id}.jsonl"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    if harness.as_harness() == Harness::Codex {
        let root = std::env::var("CODEX_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
                    .join(".codex")
            });
        return find_codex_rollout(&root, session_id);
    }
    None
}

fn find_codex_rollout(dir: &std::path::Path, session_id: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_codex_rollout(&path, session_id) {
                return Some(found);
            }
        } else if path
            .file_name()
            .map(|n| n.to_string_lossy().contains(session_id))
            .unwrap_or(false)
            && path.extension().map(|e| e == "jsonl").unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

/// Python `reply_resolve.sender_from_transcript_text`: the sender address of
/// the `<fno_mail ... id="...">` envelope in `text`, tier-checked against the
/// owning session. The FULL `from_session` wins (it survives a head-8
/// collision); a forwarded copy carrying a different `to=` no longer counts.
fn sender_from_transcript_text(
    text: &str,
    msg_id: &str,
    session_id: Option<&str>,
) -> Option<String> {
    for turn in crate::mail_header::header_turns(text) {
        if turn.get("id").and_then(Value::as_str) == Some(msg_id) {
            return turn
                .get("sender")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    for tag in crate::mail_header::legacy_tags(text) {
        if tag.get("id").and_then(Value::as_str) != Some(msg_id) {
            continue;
        }
        if let Some(session_id) = session_id {
            if !addressed_here(&tag, session_id) {
                continue;
            }
        }
        // Full provenance first, display handle second.
        return tag
            .get("from_session")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| tag.get("from").and_then(Value::as_str))
            .map(str::to_string);
    }
    None
}

/// A present session address is
/// matched by TIER, not by string equality. No usable address at all counts
/// (`to` is optional in the renderer, and a `node:` job address names work
/// rather than a session).
fn addressed_here(tag: &Value, session_id: &str) -> bool {
    let Some(token) = tag
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    if token.contains(':') {
        return true;
    }
    crate::identity::session_handle_tier(token, session_id).is_some()
}

/// The thread-store reply path (non-name-lane): resolve the sender project
/// here so the name-lane path above is never forced through project
/// identification, then append to the thread that carries the id, or write
/// the orphan self-note.
fn thread_store_reply(
    parsed: &ReplyArgs,
    kind: &str,
    body_text: &str,
    to_msg: &str,
    origin: Option<&str>,
) -> i32 {
    let sender = match crate::mail_cli::send::lanes::resolve_kind_sender(
        parsed.from_project.as_deref(),
        &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
    ) {
        Ok(project) => project,
        Err((msg, code)) => {
            eprintln!("{msg}");
            return code;
        }
    };
    let parent = send::reply_parent(to_msg).filter(|p| !p.from.is_empty());
    let recipient = match &parent {
        Some(p) => p.from.clone(),
        None => {
            eprintln!(
                "warning: msg-id '{to_msg}' not found in the chats store; \
                 writing a self-note thread (likely orphan reply)"
            );
            sender.clone()
        }
    };
    let mut refs = serde_json::Map::new();
    for (key, value) in [
        ("mission_id", &parsed.ref_mission),
        ("source_mission", &parsed.source_mission),
        ("cascade_of", &parsed.cascade_of),
    ] {
        if let Some(value) = value {
            refs.insert(key.to_string(), json!(value));
        }
    }
    let reply_id = send::generate_msg_id();
    let reservation = send::reserve_send_budget(&sender, &recipient, body_text, &reply_id);
    if let Err((msg, code)) = &reservation {
        eprintln!("{msg}");
        return *code;
    }
    let reservation = reservation.expect("checked above");
    let authored_words = crate::backlog::style_check::word_count(body_text) as i64;

    // A known parent: the reply joins its thread and kind, addressed back
    // to its sender. An unknown one: a self-note that names the parent.
    let thread = parent
        .as_ref()
        .map(|p| p.thread.clone())
        .unwrap_or_else(|| reply_id.clone());
    let row_kind = parent
        .as_ref()
        .map(|p| p.kind.as_str())
        .filter(|k| !k.is_empty())
        .unwrap_or(kind);
    let appended = parent.is_some();
    if let Err(exc) = send::write_durable_thread(
        &recipient,
        &sender,
        row_kind,
        body_text,
        &reply_id,
        None,
        None,
        None,
        None,
        None,
        "",
        Some(authored_words),
        origin,
        None,
        Some(to_msg),
        Some(&thread),
        Some(Value::Object(refs)),
    ) {
        send::release_budget(&reservation);
        eprintln!("error: {exc}");
        return 1;
    }
    if parsed.json_out {
        let mut payload = json!({
            "msg_id": reply_id,
            "thread": thread,
            "appended": appended,
        });
        if !appended {
            payload["orphan"] = json!(true);
        }
        println!("{payload}");
    } else if appended {
        println!("appended reply {reply_id} to thread {thread} (in {recipient})");
    } else {
        println!("sent orphan reply {reply_id} to {recipient} (replies_to:{to_msg})");
    }
    0
}

#[cfg(test)]
#[path = "reply_tests.rs"]
mod tests;
