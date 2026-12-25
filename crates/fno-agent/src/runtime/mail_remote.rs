//! `mail-remote`: the cross-host relay command.
//!
//! The front door claims an `@host` target on `agents mail send` and
//! `agents peek` and execs this command on the sibling `fno-agent` binary. The
//! store path writes one bus row (see [`crate::mail_bus`]) plus a local
//! history row (the envelope the local send writes) so the sender's Messages
//! tab shows cross-host mail; each host's
//! daemon pull arm hands the payload to the receiver's own local send, so
//! lane selection, holds, and receipts stay the local command's. When no
//! `store.remote_url` is configured, send and peek relay over ssh: the
//! remote machine's own `fno` answers, and its exit code and receipt pass
//! through byte-verbatim.

use crate::mail_bus;
use crate::store_remote::{self, Remote};
use fno_mail::address::split_target;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// The state-root files this module owns: the sender's local queue when the
/// primary is unreachable, and the receiver's injected-id ledger.
pub fn outbox_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join("mail_outbox.jsonl")
}

pub fn seen_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join("mail_seen.jsonl")
}

/// The pull arm's retry ladder memory, beside the seen ledger: one JSON
/// line per still-backing-off msg_id carrying its attempt count and next
/// due time. Persisted so a daemon restart never resets a ladder.
pub fn retry_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join("mail_retry.jsonl")
}

/// Whether a send target without `@` is a plain name this command may resolve:
/// letters/digits/dots/dashes/underscores, 2+ chars. Session shapes stay out
/// (an 8-hex short id, a 32+-char hex or dashed uuid is a full id, a path
/// separator is a typo), so the resolution below never rewrites an
/// address a human meant literally.
pub fn is_plain_name_target(token: &str) -> bool {
    if token.len() < 2
        || token.starts_with('-')
        || token.contains('/')
        || token.contains(':')
        || token
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
    {
        return false;
    }
    // A dashed uuid strips to one hex run, so the hex test reads the
    // dash-stripped token; the length bounds catch the bare 8-hex short id
    // and the 32-hex full id, dashed or not.
    let stripped: String = token.chars().filter(|c| *c != '-').collect();
    let hexish = stripped.chars().all(|c| c.is_ascii_hexdigit());
    if hexish && (stripped.len() == 8 || stripped.len() >= 32) {
        return false;
    }
    true
}

/// Whether a LIVE registry row names `token` on this machine. The conservative
/// pre-filter for bare-name sends: a hit forwards byte-verbatim to the local
/// command, whose resolution ladder stays the authority.
fn local_live_row_names(token: &str) -> bool {
    let path = crate::paths::AgentsHome::from_env().registry_json();
    let Ok(Some(registry)) = crate::state::try_load_registry(&path) else {
        return false;
    };
    registry
        .entries
        .iter()
        .any(|row| row.name.eq_ignore_ascii_case(token) && !crate::lead_state::is_terminal(row))
}

/// The bare-name resolution: a clean local miss consults the shared store's
/// name-to-host binding (the bus itself, `latest_host_for_name`), and a hit
/// re-enters this command with the `@host` target spelled. No store, an
/// unreachable store, or no binding forwards byte-verbatim, so the local
/// command's refusal (exit 16) stays the only voice for a name it knows.
fn cmd_send_bare(target: &str, rest: &[String]) -> i32 {
    if local_live_row_names(target) {
        return exec_forward(&local_send_pass_argv(target, rest), "fno mail", true);
    }
    let bound = match store_path() {
        StorePath::Primary(remote) => {
            match crate::mail_bus::latest_host_for_name(&remote, target) {
                Ok(host) => host,
                Err(_) => None,
            }
        }
        _ => None,
    };
    let Some(host) = bound else {
        return exec_forward(&local_send_pass_argv(target, rest), "fno mail", true);
    };
    let rewritten = format!("{target}@{host}");
    let mut reentered = vec![rewritten];
    reentered.extend(rest.iter().cloned());
    cmd_send(&reentered)
}

/// The byte-verbatim local forward for a bare-name target: the same argv the
/// caller typed, exec'd through the `fno` front door so the local command's
/// ladder, holds, and refusal voice stay the only path.
fn local_send_pass_argv(target: &str, rest: &[String]) -> Vec<OsString> {
    let mut argv = vec![fno_binary()];
    argv.push(OsString::from("agents"));
    argv.push(OsString::from("mail"));
    argv.push(OsString::from("send"));
    argv.push(OsString::from(target));
    for word in rest {
        argv.push(OsString::from(word));
    }
    argv
}

/// The ssh fallback's remote argv, with the sender resolved and stamped on
/// the SENDING machine in the full `<user>:<host>/<name>` form the bus lane
/// passes (`local_send_argv`, consumed at mail_arm.rs:457), so the remote
/// registry read degrades nothing: the @host part carries provenance. Pure,
/// so the both-lanes-same-form contract is testable.
fn relay_words_with_sender(
    name: &str,
    rest: &[String],
    from_name: &FromName,
    user: &str,
    host: &str,
) -> Vec<String> {
    let name_part = match from_name {
        FromName::Given(v) | FromName::SelfName(v) => v.clone(),
        FromName::Person(v) => v.clone(),
    };
    let mut words = vec![
        "mail".to_string(),
        "send".to_string(),
        name.to_string(),
        "--from-name".to_string(),
        sender_id(user, host, &name_part),
    ];
    words.extend(rest.iter().cloned());
    words
}

/// Quote one word for the remote sh that parses the line ssh hands it: ssh
/// joins argv with spaces before the remote shell reads it, so every word
/// with anything but plain characters rides inside single quotes. Message
/// text is never interpolated into a command string - it rides as a quoted
/// positional argument.
pub fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The fail-fast ssh posture every relay leg carries: BatchMode refuses
/// instead of hanging on a prompt, and the connect bound keeps a dead
/// MagicDNS host short.
pub const SSH_FAST_OPTIONS: [&str; 4] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"];

/// The long-lived posture for a terminal carried over ssh: `-t` for the far
/// tty, and a keepalive so a dead link reads as dead in 45 seconds instead of
/// never. No `ControlMaster`: the first ssh would own the master, so closing
/// its pane would end every other link to that machine.
const SSH_TTY_OPTIONS: [&str; 5] = [
    "-t",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
];

/// [`ssh_argv`] for a terminal session that stays open.
pub fn ssh_tty_argv(host: &str, words: &[String]) -> Vec<String> {
    let mut argv = ssh_argv(host, words);
    argv.splice(1..1, SSH_TTY_OPTIONS.map(String::from));
    argv
}

/// The ssh relay command: the remote login shell resolves `fno` via its
/// profile (the cargo bin dir), then execs the command with the words as
/// positional arguments. `$0` is `sh`, so `"$@"` is the command tail. Every
/// element rides sh-quoted, including the script itself: ssh joins argv
/// with spaces and the remote shell parses the joined line.
pub fn ssh_argv(host: &str, words: &[String]) -> Vec<String> {
    ssh_script_argv(host, "exec fno \"$@\"", words)
}

/// [`ssh_argv`] with another script around the words.
pub(crate) fn ssh_script_argv(host: &str, script: &str, words: &[String]) -> Vec<String> {
    let mut argv = vec!["ssh".to_string()];
    argv.extend(SSH_FAST_OPTIONS.map(String::from));
    argv.extend([
        host.to_string(),
        "--".to_string(),
        "sh".to_string(),
        "-lc".to_string(),
        sh_quote(script),
        "sh".to_string(),
    ]);
    argv.extend(words.iter().map(|w| sh_quote(w)));
    argv
}

/// Which identity a send stamps as `from_id`'s name part.
#[derive(Debug, PartialEq, Eq)]
pub enum FromName {
    /// `--from-name <value>` won.
    Given(String),
    /// The ambient session's own name, from `--from-self` or the ambient
    /// value, or the session's registry row: the replier's role name.
    SelfName(String),
    /// No identity above the person resolved: the plain-shell form.
    Person(String),
}

/// Read the passthrough flags a send carries. The tail rides the relay (or
/// the bus row) verbatim; only identity and raw-ness are lifted out.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct SendTail {
    pub from_name: Option<String>,
    pub from_self: bool,
    pub raw: bool,
    /// `--reply-to <bus id>`: the mail this send answers. The store row
    /// carries it; the ssh fallback gets it back in its words.
    pub reply_to: Option<String>,
    pub rest: Vec<String>,
}

pub fn parse_send_tail(args: &[String]) -> Result<SendTail, String> {
    let mut tail = SendTail::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from-name" => {
                i += 1;
                match args.get(i) {
                    Some(v) => tail.from_name = Some(v.clone()),
                    None => return Err("--from-name needs a value".to_string()),
                }
            }
            "--from-self" => tail.from_self = true,
            "--raw" => tail.raw = true,
            "--reply-to" => {
                i += 1;
                match args.get(i) {
                    Some(v) => tail.reply_to = Some(v.clone()),
                    None => return Err("--reply-to needs a value".to_string()),
                }
            }
            other => tail.rest.push(other.to_string()),
        }
        i += 1;
    }
    Ok(tail)
}

/// Resolve the from_id name part from the proven own session id, so the
/// rule is testable without env mutation. It is the local command's rule
/// (`stamp_from`): `--from-self` is fail-loud and takes the canonical
/// handle of the proven session. `--from-name` wins verbatim, except an
/// 8-hex session handle that is not this session's own. Then the proven
/// own handle, then the person (`identity::person`).
pub fn resolve_from_name_with(
    own_session: Option<&str>,
    tail: &SendTail,
) -> Result<FromName, String> {
    let own = own_session
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::identity::canonical_handle);
    if tail.from_self {
        return match own {
            Some(handle) => Ok(FromName::SelfName(handle)),
            None => Err(
                "--from-self: no ambient harness identity - cannot self-stamp \
(exit 2, the same floor the local command applies)"
                    .to_string(),
            ),
        };
    }
    if let Some(given) = &tail.from_name {
        // A canonical handle is the id's first eight: 8-hex for the uuid
        // harnesses, `ses_` + 4 alphanumerics for opencode (case-exact).
        let is_hex_handle = given.len() == 8 && given.chars().all(|c| c.is_ascii_hexdigit());
        let is_ses_handle = given.len() == 8
            && given.starts_with("ses_")
            && given[4..].bytes().all(|b| b.is_ascii_alphanumeric());
        if let Some(own) = &own {
            let foreign = if is_ses_handle {
                given != own
            } else {
                is_hex_handle && !given.eq_ignore_ascii_case(own)
            };
            if foreign {
                return Err(format!(
                    "--from-name {given} names another session; this session is {own}. \
Omit --from-name to self-stamp."
                ));
            }
        }
        return Ok(FromName::Given(given.clone()));
    }
    if let Some(handle) = own {
        return Ok(FromName::SelfName(handle));
    }
    Ok(FromName::Person(crate::identity::person_token()))
}

/// The CLI form: reads the proven own session id from the same resolver
/// the local command stamps from.
pub fn resolve_from_name(tail: &SendTail) -> Result<FromName, String> {
    let own = crate::mail_cli::send::own_identity().map(|(sid, _harness)| sid);
    resolve_from_name_with(own.as_deref(), tail)
}

/// `<user>:<host>/<name>`: the sender identity stamped into `from_id`
/// (informational provenance; a reply addresses `<name>@<host>`). The
/// colon keeps the label to no `@`, so it never reads as a send target.
pub fn sender_id(user: &str, host: &str, name: &str) -> String {
    format!(
        "{user}:{}/{}",
        fno_mail::address::normalize_host(host),
        name
    )
}

/// Resolve the `fno` front door to exec on this machine. The daemon's pull
/// arm shares the scrape helper (FNO_BIN, sibling of this binary, then PATH).
pub fn fno_binary() -> OsString {
    crate::scrape::fno_bin()
}

/// The local send the same-host rewrite and the daemon pull arm both run:
/// the receiver's own command answers, so lane selection, holds and receipts
/// stay the local path's. `from` is the bus row's sender identity, stamped
/// with `--from-name` so the envelope carries the real sender, not the
/// delivering machine. `bus_id` is the row's id, kept as the local msg id so
/// a reply names a parent both machines hold; `in_reply_to` is the bus id the
/// row answers. Either is skipped when empty, and a `bus_id` that is not a
/// minted bus id is skipped too, so an odd id never fails the local send.
pub fn local_send_argv(
    name: &str,
    payload: &str,
    raw: bool,
    from: &str,
    bus_id: &str,
    in_reply_to: &str,
) -> Vec<OsString> {
    let mut argv = vec![fno_binary()];
    argv.push(OsString::from("agents"));
    argv.push(OsString::from("mail"));
    argv.push(OsString::from("send"));
    argv.push(OsString::from(name));
    if raw {
        argv.push(OsString::from("--raw"));
    }
    argv.push(OsString::from("--from-name"));
    argv.push(OsString::from(from));
    if mail_bus::is_msg_id(bus_id) {
        argv.push(OsString::from("--bus-id"));
        argv.push(OsString::from(bus_id));
    }
    if !in_reply_to.is_empty() {
        argv.push(OsString::from("--reply-to"));
        argv.push(OsString::from(in_reply_to));
    }
    argv.push(OsString::from(payload));
    argv
}

enum StorePath {
    /// The primary this machine dials out to.
    Primary(Remote),
    /// `store.remote_url` unset: relay over ssh.
    None,
    /// A malformed value: refuse, never fall back in silence.
    Malformed(String),
}

fn store_path() -> StorePath {
    match store_remote::configured() {
        Ok(Some(remote)) => StorePath::Primary(remote),
        Ok(None) => StorePath::None,
        Err(e) => StorePath::Malformed(e),
    }
}

/// The ssh fallback's refusal of `--from-self`: that flag resolves identity
/// on whatever machine runs the command, and the fallback runs it remotely.
pub fn fallback_from_self_refusal() -> String {
    "--from-self over the ssh fallback would stamp the remote machine's \
identity; pass --from-name instead"
        .to_string()
}

/// The send side of the choice [`reply_route`] already makes for a reply:
/// a known host other than this machine wins over the local ladder. `None`
/// when the bus named no host, or named this one, so the caller reads it
/// as "no choice made" and leaves the local ladder as the only path. Pure,
/// so the choice is testable without a store.
pub(crate) fn remote_host_for(known_host: Option<&str>, local_host: &str) -> Option<String> {
    let host = known_host?;
    (host != local_host).then(|| host.to_string())
}

/// The send-side host pick a session-shaped or plain-name recipient needs
/// before the local ladder runs, generalized from [`cmd_send_bare`]'s
/// name-to-host read: `key` is a session's canonical handle (the form
/// [`sender_id`] stamps when that session sends over `--from-self`) or a
/// plain name. `None` keeps the caller on the local ladder: no shared store,
/// an unreadable one, or a host [`remote_host_for`] reads as this machine.
/// `Some(code)` is the relay's own exit code, so a foreign host once named
/// is answered either way and never falls through to a silent local write.
pub(crate) fn relay_send_if_known_remote(
    key: &str,
    message: &str,
    from_name: &str,
    reply_to: Option<&str>,
) -> Option<i32> {
    let remote = match store_path() {
        StorePath::Primary(remote) => remote,
        _ => return None,
    };
    let known = mail_bus::latest_host_for_name(&remote, key).ok().flatten();
    let local_host = crate::name_ledger::local_bus_host();
    let host = remote_host_for(known.as_deref(), &local_host)?;
    let mut words = vec![
        format!("{key}@{host}"),
        "--from-name".to_string(),
        from_name.to_string(),
    ];
    if let Some(parent) = reply_to {
        words.push("--reply-to".to_string());
        words.push(parent.to_string());
    }
    words.push(message.to_string());
    Some(cmd_send(&words))
}

/// Whether a configured shared store answered with a clean negative for
/// `key`: not "no store", not "unreadable", a real read that named no
/// host. `relay_send_if_known_remote`'s `None` cannot tell these apart,
/// and a caller deciding whether to refuse a session-shaped send needs to.
/// `false` on no store or an unreadable one, so a read that could not run
/// never reads as a confirmed absence.
pub(crate) fn store_has_no_record_of(key: &str) -> bool {
    match store_path() {
        StorePath::Primary(remote) => {
            matches!(mail_bus::latest_host_for_name(&remote, key), Ok(None))
        }
        _ => false,
    }
}

fn cmd_send(args: &[String]) -> i32 {
    let words: Vec<String> = args.to_vec();
    let Some(target) = words.first() else {
        eprintln!("usage: fno mail send <name>@<host> [args...] <message>");
        return 2;
    };
    if !target.contains('@') && is_plain_name_target(target) {
        return cmd_send_bare(target, &words[1..]);
    }
    let (name, host) = match split_target(target) {
        Ok(parts) => parts,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let tail = match parse_send_tail(&words[1..]) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let local_host = crate::name_ledger::local_bus_host();
    if fno_mail::address::normalize_host(&host) == local_host {
        // A same-host target needs no bus row and no ssh hop: forward the
        // stripped argv to the local command, every flag the caller passed
        // intact.
        let mut argv = vec![fno_binary()];
        argv.push(OsString::from("agents"));
        argv.push(OsString::from("mail"));
        argv.push(OsString::from("send"));
        argv.push(OsString::from(name));
        for word in &words[1..] {
            argv.push(OsString::from(word));
        }
        return exec_forward(&argv, "fno mail", true);
    }

    match store_path() {
        StorePath::Malformed(e) => {
            eprintln!("fno mail send: {e}");
            2
        }
        StorePath::None => {
            if tail.from_self {
                eprintln!("{}", fallback_from_self_refusal());
                return 2;
            }
            // Message shape: the caller passes the message as the last
            // positional arg (the local command's shape), and it rides the relay
            // verbatim. The sender is resolved HERE, on the sending machine,
            // and stamped in the full `<user>:<host>/<name>` form the bus
            // lane passes (local_send_argv); the remote registry read then
            // degrades nothing - the @host part carries provenance.
            let from_name = match resolve_from_name(&tail) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            };
            let mut relay_rest = tail.rest.clone();
            if let Some(parent) = &tail.reply_to {
                relay_rest.extend(["--reply-to".to_string(), parent.clone()]);
            }
            let relay_words = relay_words_with_sender(
                &name,
                &relay_rest,
                &from_name,
                &crate::identity::person_token(),
                &local_host,
            );
            // The original message arg: everything after the target that is
            // not a flag was kept in rest in order, so the message is there.
            // The remote's own local send delivers and records there; this
            // machine records its sent copy only on the remote's success.
            let code = relay(&host, &relay_words);
            if code == 0 {
                if let Some(payload) = payload_of(&tail) {
                    let name_part = match &from_name {
                        FromName::Given(v) | FromName::SelfName(v) | FromName::Person(v) => {
                            v.clone()
                        }
                    };
                    let subject = tail
                        .rest
                        .iter()
                        .position(|w| w == "--subject")
                        .and_then(|i| tail.rest.get(i + 1));
                    mirror_sent_row(
                        &mail_bus::mint_msg_id(),
                        &name_part,
                        &name,
                        &host,
                        &payload,
                        subject.map(String::as_str),
                        tail.reply_to.as_deref(),
                    );
                }
            }
            code
        }
        StorePath::Primary(remote) => {
            let from_name = match resolve_from_name(&tail) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            };
            let name_part = match &from_name {
                FromName::Given(v) | FromName::SelfName(v) => v.clone(),
                FromName::Person(v) => v.clone(),
            };
            let payload = match payload_of(&tail) {
                Some(p) if !p.is_empty() => p,
                _ => {
                    eprintln!(
                        "fno mail send: a cross-host store send carries \
the message directly after the target; none was found"
                    );
                    return 2;
                }
            };
            if tail.rest.len() > 1 {
                // A store row carries the payload, the raw bit, the parent
                // id of a reply, and the sender identity - nothing else.
                // Refuse rather than drop:
                // the other flags (--subject, --harness, --origin) belong to
                // the local and fallback lanes.
                eprintln!(
                    "fno mail send: a cross-host store send carries only \
--from-name/--from-self/--raw/--reply-to and the message; found extra words after it: {:?}",
                    &tail.rest[1..]
                );
                return 2;
            }
            let from_id = sender_id(&crate::identity::person_token(), &local_host, &name_part);
            // Sender-side style check: the receiver's door refuses an
            // unvetted body after transit, where only the sender's `mail
            // status` shows the loss. A refused body exits 1 having
            // written no row; a door that cannot run reads clean. The
            // refusal text rides the door's JSON receipt, so it names the
            // broken rules whatever any door build prints where.
            if let Some(refusal) = crate::mail_arm::style_door_report(&payload) {
                // One write: report plus refusal read as a single message
                // no capture can split, and a report without a trailing
                // newline still separates the two lines. The final line
                // itself names the broken rules and the way out: a sender
                // piping the tail sees only it, so it must carry the fix,
                // not just the verdict.
                let rules = if refusal.summary.is_empty() {
                    "the report above names the rules".to_string()
                } else {
                    refusal.summary
                };
                eprintln!(
                    "{}\nfno agent mail send: the receiver's style door refuses \
this body ({}); nothing was sent; check: fno doctor lint style --surface \
mail --stdin",
                    refusal.report.trim_end(),
                    rules
                );
                return 1;
            }
            let msg_id = mail_bus::mint_msg_id();
            send_via_store(
                &remote,
                &msg_id,
                &from_id,
                &local_host,
                &name,
                &host,
                &payload,
                tail.raw,
                None,
                tail.reply_to.as_deref(),
            )
        }
    }
}

/// The message body: the first word after the target (the local command's
/// shape is `mail send <target> <message> [flags...]`), so a flag value can
/// never be mistaken for the payload. `None` when that word is missing or
/// is itself a flag; the caller refuses naming the shape.
fn payload_of(tail: &SendTail) -> Option<String> {
    match tail.rest.first() {
        Some(word) if !word.starts_with('-') => Some(word.clone()),
        _ => None,
    }
}

fn send_via_store(
    remote: &Remote,
    msg_id: &str,
    from_id: &str,
    from_host: &str,
    name: &str,
    host: &str,
    payload: &str,
    raw: bool,
    subject: Option<&str>,
    in_reply_to: Option<&str>,
) -> i32 {
    let queue = |error: &str| {
        queue_and_report(
            msg_id,
            from_id,
            from_host,
            name,
            host,
            payload,
            raw,
            in_reply_to,
            error,
        )
    };
    if let Err(e) = mail_bus::ensure_schema(&remote) {
        if store_remote::is_unreachable(&e) {
            return queue(&e);
        }
        eprintln!("fno mail send: bus schema: {e}");
        return 1;
    }
    match mail_bus::insert(
        &remote,
        msg_id,
        from_id,
        from_host,
        name,
        host,
        payload,
        raw,
        subject,
        in_reply_to,
    ) {
        Ok(outcome) => {
            let dup = if outcome.duplicated {
                "already queued"
            } else {
                "queued"
            };
            println!("{msg_id} {dup} (store seq={}, host {host})", outcome.seq);
            if !outcome.duplicated {
                mirror_sent_row(
                    msg_id,
                    sender_name(from_id),
                    name,
                    host,
                    payload,
                    subject,
                    in_reply_to,
                );
            }
            0
        }
        Err(e) => {
            if store_remote::is_unreachable(&e) {
                return queue(&e);
            }
            eprintln!("fno mail send: {e}");
            1
        }
    }
}

/// The name part of a `<user>:<host>/<name>` sender identity, or the whole
/// string when it carries no slash (a plain name the caller passed).
fn sender_name(from_id: &str) -> &str {
    from_id.rsplit_once('/').map(|(_, n)| n).unwrap_or(from_id)
}

/// The sender-side mirror of a cross-host send: the envelope a local send
/// writes, recorded in this machine's bus log and chats store so the
/// Messages tab shows the mail this machine sent to another host. The bus
/// row on the primary is the system of record; this is history, so a failed
/// mirror warns and leaves the send's receipt alone.
pub(crate) fn mirror_sent_row(
    msg_id: &str,
    from_name: &str,
    name: &str,
    host: &str,
    payload: &str,
    subject: Option<&str>,
    in_reply_to: Option<&str>,
) {
    let mut row = serde_json::json!({
        "v": 1,
        "id": msg_id,
        "ts": crate::announce::now_iso(),
        "thread": msg_id,
        "from": from_name,
        "to": format!("{name}@{host}"),
        "kind": "send",
        "word_count": crate::backlog::style_check::word_count(payload),
        "body": payload,
    });
    if let Some(s) = subject.filter(|s| !s.is_empty()) {
        row["subject"] = serde_json::json!(s);
    }
    if let (Some(parent), Some(obj)) = (in_reply_to.filter(|p| !p.is_empty()), row.as_object_mut())
    {
        obj.insert("in_reply_to".into(), serde_json::json!(parent));
    }
    let live = crate::mail_paths::live_bus_log();
    let chats_dir = crate::chats::chats_dir();
    if let Err(e) = crate::announce::append_line_open(&live, &row, &chats_dir) {
        eprintln!(
            "fno mail send: {msg_id} was queued to the store but the \
local history row was not recorded: {e}"
        );
    }
}

/// Edge 7: the primary is unreachable. Queue the row locally as one JSON
/// line; the daemon's flush arm drains it. Exit 0: queued is not failed.
#[allow(clippy::too_many_arguments)]
fn queue_and_report(
    msg_id: &str,
    from_id: &str,
    from_host: &str,
    name: &str,
    host: &str,
    payload: &str,
    raw: bool,
    in_reply_to: Option<&str>,
    error: &str,
) -> i32 {
    let line = serde_json::json!({
        "msg_id": msg_id,
        "from_id": from_id,
        "from_host": from_host,
        "to_name": name,
        "to_host": host,
        "payload": payload,
        "raw": raw,
        "in_reply_to": in_reply_to.unwrap_or_default(),
    });
    let home = crate::paths::AgentsHome::from_env();
    let path = outbox_path(home.root());
    use std::io::Write;
    let write = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| writeln!(f, "{line}"));
    match write {
        Ok(()) => {
            mirror_sent_row(
                msg_id,
                sender_name(from_id),
                name,
                host,
                payload,
                None,
                in_reply_to,
            );
            println!("{msg_id} queued (local, store unreachable)");
            0
        }
        Err(e) => {
            eprintln!("fno mail send: {error}; and the local queue write failed: {e}");
            1
        }
    }
}

/// The ssh relay: exec, inherit stdio, pass the exit code through.
pub(crate) fn relay(host: &str, words: &[String]) -> i32 {
    let argv = ssh_argv(host, words);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno agent: ssh to {host} failed: {e}");
            1
        }
    }
}

/// The words a peek runs on the machine that holds the seat: the current
/// spelling, so the far side prints no rename notice and keeps working once
/// the old spelling goes.
fn peek_words(name: String, rest: &[String]) -> Vec<String> {
    let mut words = vec![
        "agent".to_string(),
        "session".to_string(),
        "peek".to_string(),
        name,
    ];
    words.extend(rest.iter().cloned());
    words
}

fn cmd_peek(args: &[String]) -> i32 {
    let words: Vec<String> = args.to_vec();
    let Some(target) = words.first() else {
        eprintln!("usage: fno agent session peek <handle>@<host> [flags]");
        return 2;
    };
    let (name, host) = match split_target(target) {
        Ok(parts) => parts,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let relay_words = peek_words(name, &words[1..]);
    let local_host = crate::name_ledger::local_bus_host();
    if fno_mail::address::normalize_host(&host) == local_host {
        let mut argv = vec![fno_binary()];
        argv.extend(relay_words.iter().map(OsString::from));
        return exec_forward(&argv, "fno mail", true);
    }
    relay(&host, &relay_words)
}

/// Where a reply to `from` (the answered message's raw sender address)
/// goes. The cross-host form `<user>:<host>/<name>` (or the older
/// `<user>@<host>/<name>` still on the bus) answers at
/// `<name>@<host>`; an OS-user label (`name` equals `user`) predates role
/// names, so it refuses naming the send form instead of guessing; every
/// other shape forwards to the Python reply, which owns local routing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReplyRoute {
    Forward,
    Refuse(String),
    Send { name: String, host: String },
}

pub(crate) fn reply_route(from: &str) -> ReplyRoute {
    let Some((head, name)) = from.rsplit_once('/') else {
        return ReplyRoute::Forward;
    };
    let Some((user, host)) = head.split_once(':').or_else(|| head.split_once('@')) else {
        return ReplyRoute::Forward;
    };
    // Strictness: only the forms sender_id writes or wrote. Anything else (a
    // bare handle, a nested slash, a second separator) is not the relay's
    // label, so the Python reply decides.
    if user.is_empty() || name.is_empty() || host.is_empty() {
        return ReplyRoute::Forward;
    }
    if host.contains(['/', '@', ':']) || user.contains(['/', '@']) {
        return ReplyRoute::Forward;
    }
    // A colon is common in other ids, so the user part must read as an OS
    // user name before `a:b/c` counts as the relay's label.
    if !crate::identity::is_sender_token(user) {
        return ReplyRoute::Forward;
    }
    let host = fno_mail::address::normalize_host(host);
    let local = fno_mail::address::normalize_host(&crate::claims::hostname());
    if host == local {
        return ReplyRoute::Forward;
    }
    if name == user {
        // An old OS-user label has no addressable role name, so the honest
        // answer is the send form, not a guessed delivery.
        return ReplyRoute::Refuse(format!(
            "sender {from} carries no role name; send to the lead by name with \
             fno mail send <name>@{host} \"...\""
        ));
    }
    ReplyRoute::Send {
        name: name.to_string(),
        host,
    }
}

/// The cross-host branch of `mail reply`: when the answered message's raw
/// sender is a foreign-host identity, the reply is a cross-host send to
/// `<name>@<host>` and this returns the exit code. `None` hands the reply
/// back to the Python command (local sender, missing row, any other address
/// shape). A flag the store lane cannot carry is refused here, naming it,
/// rather than dropped. The mail port's later native reply leaf calls this
/// before its local logic, so the branch stays one function.
pub(crate) fn reply_cross_host(
    answered_id: &str,
    body: &str,
    kind: bool,
    extra: &[String],
) -> Option<i32> {
    let from = crate::chats::message_from(answered_id)?;
    match reply_route(&from) {
        ReplyRoute::Forward => None,
        ReplyRoute::Refuse(message) => {
            eprintln!("{message}");
            Some(2)
        }
        ReplyRoute::Send { name, host } => {
            if !extra.is_empty() {
                eprintln!(
                    "fno mail reply: a cross-host store reply carries only the \
                     body; it cannot carry: {extra:?}"
                );
                return Some(2);
            }
            let label = resolve_from_name(&SendTail::default())
                .map(|f| match f {
                    FromName::Given(v) | FromName::SelfName(v) | FromName::Person(v) => v,
                })
                .unwrap_or_else(|_| crate::identity::person_token());
            if kind {
                eprintln!("note: a cross-host reply carries no kind; --kind dropped");
            }
            Some(cmd_send(&[
                format!("{name}@{host}"),
                "--from-name".to_string(),
                label,
                "--reply-to".to_string(),
                answered_id.to_string(),
                body.to_string(),
            ]))
        }
    }
}

/// The tail parser for `mail reply`. Only the forms the cross-host lane
/// owns are lifted; everything else rides to the Python reply verbatim,
/// which keeps its refusals and exit codes identical to the local command's
/// (a duplicated body, an unknown flag, a missing --to).
#[derive(Default)]
struct ReplyTail {
    to: Option<String>,
    body: Option<String>,
    /// How many body forms rode in (positional, --body, --body-file).
    body_sources: usize,
    /// `--kind` was passed: accepted, and dropped on the cross-host route
    /// with a note, because a bus row carries no kind.
    kind: bool,
    /// Words the store lane cannot carry. Nonempty means forward.
    extra: Vec<String>,
}

impl ReplyTail {
    /// Route attempt for a well-formed reply: one `--to`, exactly one body
    /// form. Uncarryable words ride along: the foreign route refuses them
    /// naming each, and every other route forwards so Python keeps owning
    /// its own flags.
    fn routable(&self) -> bool {
        self.to.is_some() && self.body.is_some() && self.body_sources == 1
    }
}

/// Parse the reply tail. Every arm advances past the words it consumed, so
/// the loop always terminates; a missing flag value or an unreadable
/// --body-file lands its flag in `extra`, which makes the tail unroutable
/// and sends the whole original tail to the Python reply (its own error
/// for that shape is the contract).
fn parse_reply_tail(args: &[String]) -> ReplyTail {
    let mut tail = ReplyTail::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--to" => match args.get(i + 1) {
                Some(v) => {
                    tail.to = Some(v.clone());
                    i += 2;
                }
                None => {
                    tail.extra.push(args[i].clone());
                    i += 1;
                }
            },
            "--body" => match args.get(i + 1) {
                Some(v) => {
                    tail.body = Some(v.clone());
                    tail.body_sources += 1;
                    i += 2;
                }
                None => {
                    tail.extra.push(args[i].clone());
                    i += 1;
                }
            },
            "--body-file" => match args
                .get(i + 1)
                .and_then(|p| std::fs::read_to_string(p).ok())
            {
                Some(text) => {
                    tail.body = Some(text);
                    tail.body_sources += 1;
                    i += 2;
                }
                None => {
                    tail.extra.push(args[i].clone());
                    i += 1;
                }
            },
            "--kind" => match args.get(i + 1) {
                Some(_) => {
                    tail.kind = true;
                    i += 2;
                }
                None => {
                    tail.extra.push(args[i].clone());
                    i += 1;
                }
            },
            other => {
                // A positional body, or a word the store lane cannot carry
                // (an unknown flag, a Python-only flag). The body rides in
                // `body`; the rest lands in `extra` for the route decision.
                if other.starts_with('-') {
                    tail.extra.push(other.to_string());
                } else {
                    tail.body = Some(other.to_string());
                    tail.body_sources += 1;
                }
                i += 1;
            }
        }
    }
    tail
}

fn cmd_reply(args: &[String]) -> i32 {
    let tail = parse_reply_tail(args);
    // One exec hop for the whole reply surface: the front door claims every
    // `mail reply`, and any case the cross-host branch does not own execs
    // the native local reply with the original tail, so its refusals, kinds
    // and exit codes stay its own.
    if !tail.routable() {
        return forward_reply(args);
    }
    match reply_cross_host(
        tail.to.as_deref().expect("checked routable"),
        tail.body.as_deref().expect("checked routable"),
        tail.kind,
        &tail.extra,
    ) {
        Some(code) => code,
        None => forward_reply(args),
    }
}

/// The local reply: the original tail, exec'd as this binary's native
/// `mail reply`. The relay's re-entry marker and hop count ride along, so a
/// loop back into the relay stops at the hop limit.
fn forward_reply(args: &[String]) -> i32 {
    let exe = std::env::current_exe()
        .map(OsString::from)
        .unwrap_or_else(|_| OsString::from("fno-agent"));
    let mut argv: Vec<OsString> = vec![exe, "mail".into(), "reply".into()];
    argv.extend(args.iter().map(OsString::from));
    exec_forward(&argv, "fno mail reply", true)
}

fn cmd_status(_args: &[String]) -> i32 {
    match store_path() {
        StorePath::Primary(remote) => {
            if let Err(e) = mail_bus::ensure_schema(&remote) {
                eprintln!("fno-agent mail-remote status: {e}");
                return 1;
            }
            let host = fno_mail::address::normalize_host(&crate::claims::hostname());
            match mail_bus::sent_rows(&remote, &host) {
                Ok(rows) => {
                    for row in rows {
                        match row.refused {
                            Some(reason) => {
                                println!("{} {}: {reason}", row.msg_id, row.status)
                            }
                            None => println!("{} {}", row.msg_id, row.status),
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("fno-agent mail-remote status: {e}");
                    1
                }
            }
        }
        StorePath::None => {
            eprintln!(
                "fno-agent mail-remote status: no shared store configured; sends a \
cross-host target answered over the ssh fallback leave no bus rows"
            );
            2
        }
        StorePath::Malformed(e) => {
            eprintln!("fno-agent mail-remote status: {e}");
            2
        }
    }
}

/// Binary-direct entry from `fno-agent mail-remote <send|peek|status|reply> ...`.
/// The dispatcher holds `Vec<String>`, so the tail rides as `&[String]`.
pub fn run(args: &[String]) -> i32 {
    let depth = hop_depth(std::env::var(HOP_ENV).ok().as_deref());
    if depth >= HOP_LIMIT {
        eprintln!("{}", hop_refusal(depth));
        return 2;
    }
    match args.first().map(|a| a.as_str()) {
        Some("send") => cmd_send(&args[1..]),
        Some("peek") => cmd_peek(&args[1..]),
        Some("reply") => cmd_reply(&args[1..]),
        Some("status") => cmd_status(&args[1..]),
        Some("key") => crate::machine_key::run(&args[1..]),
        _ => {
            eprintln!(
                "usage: fno-agent mail-remote <send|peek|status|reply> <name>@<host> [args...] | key ..."
            );
            2
        }
    }
}

/// The marker a same-host forward carries. The front door's intercept claims
/// a plain-name `mail send`, so without it the forward re-enters this command
/// and every send recurses until the process table fills.
pub const LOCAL_FORWARD_ENV: &str = "FNO_MAIL_LOCAL_FORWARD";

/// The relay depth a mail forward stamps on the process it starts. The
/// front door clears it on every route but the relay's own, so only a
/// forward that re-enters the relay counts up. The re-entry marker above is
/// the first guard; this count is the backstop when a new route loses it.
pub const HOP_ENV: &str = "FNO_MAIL_HOP";

/// The depth the relay refuses at: one forward is the design, a second is
/// already a bug, a third never runs.
pub const HOP_LIMIT: u32 = 3;

/// This entry's depth: the stamped count plus one. A missing or malformed
/// count reads as a first entry.
pub fn hop_depth(stamped: Option<&str>) -> u32 {
    stamped
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(0)
        .saturating_add(1)
}

pub fn hop_refusal(depth: u32) -> String {
    format!(
        "fno mail: relay hop limit: this send entered the mail relay at depth \
{depth} ({HOP_ENV}={}); a forward looped back into the relay, so it stops here \
instead of filling the process table",
        depth - 1
    )
}

/// The relay family's shared same-host forward: exec an argv, inherit stdio,
/// return the exit code. `mail_env` stamps the mail-only re-entry marker and
/// this entry's hop depth.
pub fn exec_forward(argv: &[OsString], label: &str, mail_env: bool) -> i32 {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    if mail_env {
        cmd.env(LOCAL_FORWARD_ENV, "1");
        let depth = hop_depth(std::env::var(HOP_ENV).ok().as_deref());
        cmd.env(HOP_ENV, depth.to_string());
    }
    let error = cmd.exec();
    eprintln!("{label}: local forward failed: {error}");
    1
}

#[cfg(test)]
#[path = "mail_remote_tests.rs"]
mod tests;
