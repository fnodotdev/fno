//! The client's promote door. A `--promote` spawn resolves its team, checks
//! the grantor's authority, plans occupancy and seeds the lead turn before
//! launch, on every lane, through the same kinds the Python door calls:
//! `role-resolve`, `role-grant`, `role-settle` and `spawn-team`. After a
//! launch, the `spawn-team` settle op stamps the team under the registry
//! lock. The door decides nothing new.

use crate::claims::CanonicalDisposition;
use crate::paths::AgentsHome;
use crate::spawn_context::OwnedDisposition;
use serde_json::{json, Value};

/// The Python door's one-shot refusal (cli.py), byte for byte.
pub const ONE_SHOT_REFUSAL: &str = "--promote needs a session that outlives the grant; \
     headless is a one-shot that exits after one answer, so its role would be orphaned \
     at birth. Use --as pane or --as thread.";

/// A planned promotion: the settle payload and the gate's succession facts.
#[derive(Debug, Clone)]
pub struct Promotion {
    ask: Value,
    scope: String,
    hand_off: bool,
    caller_session: Option<String>,
}

/// The calling session, read the way Python `calling_agent_row` read it: an
/// identity fno cannot place is unreadable, an identity with no row is
/// unregistered, and no identity at all is human ONLY with the positive
/// attended proof (ancestry + tty); without it the caller is unproven. A
/// harness-resolved caller whose session transcript proves the composer `!`
/// path also reads as the human (law d-c26f392e).
#[derive(Debug)]
pub(crate) enum Calling {
    Human,
    Unproven(&'static str),
    Unreadable(Option<String>),
    Unregistered(String),
    Agent(Box<crate::state::RegistryEntry>, String),
}

pub(crate) fn calling_row(home: &AgentsHome) -> Calling {
    // The spawn seam clears the identity markers from this process's env
    // before the promote door runs; the held caller copy is the one source.
    let get = |k: &str| crate::claims::caller_env(k);
    let ident = crate::spawn_context::resolve_self_identity(&get, None, None, home);
    let stamp = crate::spawn_context::parse_canonical_stamp(&get).2;
    let session = ident.session_id.clone().filter(|s| !s.is_empty());
    let placed = !matches!(
        ident.disposition,
        OwnedDisposition::Ambiguous | OwnedDisposition::Invalid | OwnedDisposition::Contradiction
    ) && !(session.is_none()
        && matches!(
            stamp,
            CanonicalDisposition::NameOnly | CanonicalDisposition::Complete
        ));
    if !placed {
        return Calling::Unreadable(session);
    }
    let (Some(sid), Some(harness)) = (session, ident.harness.clone()) else {
        let stray = get("FNO_AGENT_SELF").is_some_and(|v| !v.trim().is_empty());
        return if stray {
            Calling::Unreadable(None)
        } else {
            match crate::claims::attended_human_proof() {
                Ok(()) => Calling::Human,
                Err(reason) => Calling::Unproven(reason),
            }
        };
    };
    match crate::state::load_registry(&home.registry_json()) {
        Err(_) => Calling::Unreadable(Some(sid)),
        Ok(registry) => match registry.find_by_session(&harness, &sid) {
            None => {
                if composer_grant_proof(&harness, &sid, &grant_argv_tail()) {
                    Calling::Human
                } else {
                    Calling::Unregistered(sid)
                }
            }
            Some(row) => {
                if composer_grant_proof(&harness, &sid, &grant_argv_tail()) {
                    Calling::Human
                } else {
                    Calling::Agent(Box::new(row.clone()), sid)
                }
            }
        },
    }
}

/// The argv tail the composer proof matches against. Under test the cargo
/// binary's own argv names nothing grantable, so tests pin the tail the same
/// way they pin the census and the tty.
#[cfg(test)]
static TEST_GRANT_ARGV: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_grant_argv(tail: Option<Vec<String>>) {
    *TEST_GRANT_ARGV.lock().unwrap_or_else(|e| e.into_inner()) = tail;
}

fn grant_argv_tail() -> Vec<String> {
    #[cfg(test)]
    let pinned = TEST_GRANT_ARGV
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    #[cfg(test)]
    if let Some(tail) = pinned {
        return tail;
    }
    std::env::args().skip(1).collect()
}

/// A role grant typed as a composer `!` command reads as the
/// human grantor only when the session transcript proves the composer path:
/// the transcript's newest real user row (skipping the echo rows a `!` run
/// writes after itself) is a `<bash-input>` naming this exact command.
/// Measured 2026-11-07 over 400 machine transcripts: the input row lands at
/// submit time, so the child reads its own row.
fn composer_grant_proof(harness: &str, sid: &str, argv_tail: &[String]) -> bool {
    use crate::provenance::{is_user_turn, turn_text};
    if argv_tail.is_empty() {
        return false;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let roots = crate::transcript_resolve::Roots::default();
    let found =
        crate::transcript_resolve::resolve_transcript(harness, sid, &cwd.to_string_lossy(), &roots);
    let Some(path) = found.path else {
        return false;
    };
    let ok = std::fs::File::open(&path).ok().and_then(|mut file| {
        let size = file.metadata().ok()?.len();
        let start = size.saturating_sub(256 * 1024);
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        // A tail read that clipped mid-row drops the torn first line.
        let body = if start > 0 {
            match text.find('\n') {
                Some(i) => &text[i + 1..],
                None => return None,
            }
        } else {
            &text[..]
        };
        for line in body.lines().rev() {
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if !is_user_turn(&obj) {
                continue;
            }
            let raw = turn_text(&obj);
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            if let Some(inner) = raw
                .strip_prefix("<bash-input>")
                .and_then(|s| s.strip_suffix("</bash-input>"))
            {
                return Some(
                    composer_row_fresh(&obj) && composer_command_matches(inner, argv_tail),
                );
            }
            if raw.starts_with("<bash-stdout>") || raw.starts_with("<bash-stderr>") {
                continue;
            }
            // Any other real user row (prose, a slash command, an interrupt)
            // decides: the grant is no longer the newest operator act.
            return Some(false);
        }
        None
    });
    ok.unwrap_or(false)
}

/// The typed `!` line names THIS command: after an optional leading `fno`
/// (the composer input says `fno agent ...`; the process argv tail is what
/// follows the binary, with the root routed as `agents`),
/// whitespace-normalized token equality with argv[1..].
fn composer_command_matches(inner: &str, argv_tail: &[String]) -> bool {
    let mut tokens: Vec<String> = inner.split_whitespace().map(str::to_string).collect();
    if let Some(first) = tokens.first() {
        if first == "fno" || first.ends_with("/fno") || first == "fno-agent" {
            tokens.remove(0);
        }
    }
    let root = |t: &[String]| {
        t.first()
            .map(|w| if w == "agent" { "agents" } else { w.as_str() })
            .map(str::to_string)
    };
    tokens.len() == argv_tail.len()
        && root(&tokens) == root(argv_tail)
        && tokens.get(1..) == argv_tail.get(1..)
}

/// How long after typing the `!` child may still read its own row: the proof
/// binds the grant to the operator's immediate action, not to a command the
/// session once saw. 10 minutes absorbs a slow machine and a queued start.
const COMPOSER_PROOF_WINDOW_S: f64 = 600.0;

/// A stamped row older than the window no longer proves the composer path:
/// row order alone would let any later run of the same command in this
/// session inherit a grant typed once. An unstamped row keeps the
/// order-only semantics, so a harness that cannot stamp still proves.
fn composer_row_fresh(obj: &Value) -> bool {
    match crate::provenance::turn_ts_epoch(obj) {
        None => true,
        Some(ts) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            now - ts <= COMPOSER_PROOF_WINDOW_S
        }
    }
}

/// A grant refusal's words for the row a caller resolved to.
pub(crate) fn row_identity(row: &crate::state::RegistryEntry, sid: &str) -> String {
    format!(
        "registry row {} ({} session {})",
        row.name,
        row.harness.as_deref().unwrap_or("unknown"),
        sid.get(..8).unwrap_or(sid)
    )
}

/// Add the facts a grant refusal names: the resolved identity, and the `env -u`
/// proof-gated prefix that drops each identity name this shell carries.
pub(crate) fn with_identity(mut caller: Value, identity: String) -> Value {
    // The `env -u` strip is a remedy only where stripping can actually work:
    // under a harness ancestor the proof refuses the caller regardless of its
    // markers, so the refusal names the separate terminal instead (the
    // empty-strip arm of territory's as_user wording).
    let strip: String = if crate::claims::attended_human_proof().is_err() {
        String::new()
    } else {
        crate::claims::AMBIENT_IDENTITY_NAMES
            .iter()
            .filter(|name| crate::claims::caller_env(name).is_some_and(|v| !v.trim().is_empty()))
            .map(|name| format!(" -u {name}"))
            .collect()
    };
    caller["identity"] = json!(identity);
    caller["user_strip"] = json!(if strip.is_empty() {
        String::new()
    } else {
        format!("env{strip} ")
    });
    caller
}

/// An agent caller as the grant check reads it. `spawn --promote` and
/// `org promote` both send this shape, so neither can drop a field the check needs.
pub(crate) fn agent_caller(entry: &crate::state::RegistryEntry, sid: &str) -> Value {
    let row_json = serde_json::to_value(entry).unwrap_or(Value::Null);
    let mut out = json!({"kind": "agent"});
    for key in ["name", "status", "role_scope", "role_level"] {
        out[key] = row_json[key].clone();
    }
    with_identity(out, row_identity(entry, sid))
}

/// The calling session as the grant check reads it, and its session id.
fn caller(home: &AgentsHome) -> (Value, Option<String>) {
    match calling_row(home) {
        Calling::Human => (json!({"kind": "human"}), None),
        Calling::Unproven(reason) => (json!({"kind": "unproven", "reason": reason}), None),
        Calling::Unreadable(sid) => (json!({"kind": "unreadable"}), sid),
        Calling::Unregistered(sid) => (
            with_identity(json!({"kind": "unregistered"}), format!("session {sid}")),
            Some(sid),
        ),
        Calling::Agent(entry, sid) => (agent_caller(&entry, &sid), Some(sid)),
    }
}

/// The calling session's id, for a refusal that settles its own spawn watch.
pub fn caller_session_id(home: &AgentsHome) -> Option<String> {
    caller(home).1
}

fn refuse(text: &str) -> i32 {
    eprintln!("--promote: {text}");
    2
}

/// The lead-loop-off refusal the client seam applies to a `--promote` spawn.
/// It names the exact remedy; the gate never flips the setting itself. The
/// hq promote door keeps granting with the loop off and prints the same
/// command in its receipt notice.
pub const LEAD_DISABLED_REFUSAL: &str = "config.lead.enabled is false, so no lead is \
     promoted. Run `fno config set lead.enabled true`, then retry.";

/// `--promote` checks `lead.enabled` before any launch or record: plan()
/// keeps every fact in memory and the registry stamp happens only in the
/// post-launch settle, so a refusal here leaves every role row and manifest
/// as it was, including a live lead's hand-off. `Ok(())` when no promotion
/// is planned or the loop is on.
pub fn lead_gate(promotion: &Option<Promotion>) -> Result<(), i32> {
    if promotion.is_none() {
        return Ok(());
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    if crate::lead_state::lead_loop_enabled(&cwd) {
        return Ok(());
    }
    Err(refuse(LEAD_DISABLED_REFUSAL))
}

/// The raw `--role-level`/`--role-scope` pair's gate: the unguarded twin of
/// the promote road. A complete pair widens the pane posture, the codex
/// sandbox and the minted thread row, and the mint trusts the caller seam
/// to own the territory policy. `plan` runs that check for `--promote`;
/// this gate runs the same check for the raw pair, succession excluded
/// (succession is the settle's write, never a raw spawn's). `Ok(())` when
/// there is no pair to gate.
pub fn raw_role_pair_gate(params: &Value) -> Result<(), i32> {
    if !raw_role_pair_applies(params) {
        return Ok(());
    }
    let home = AgentsHome::from_env();
    let calling = calling_row(&home);
    let cwd = std::env::current_dir().unwrap_or_default();
    let entries = crate::territory::graph_entries(&cwd).unwrap_or_default();
    let projects = crate::org_board::project_map(&cwd).unwrap_or_default();
    if let Some(refusal) = raw_role_pair_checked(&calling, params, &entries, &projects) {
        return Err(gate_refuse(&refusal));
    }
    Ok(())
}

/// The gate's applicability: a complete raw pair with no promote plan. A
/// lone half is refused downstream today; a promote plan runs its own check
/// and overwrites both keys from the resolved scope, so this gate must not
/// re-fire over it.
fn raw_role_pair_applies(params: &Value) -> bool {
    !params["role_level"].is_null()
        && params["role_scope"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        && params["promote"]
            .as_array()
            .is_none_or(|scopes| scopes.is_empty())
}

/// The caller-resolved core the tests drive with a constructed `Calling`:
/// the level-0 arm first, then the same grant check the promote door runs.
pub(crate) fn raw_role_pair_checked(
    calling: &Calling,
    params: &Value,
    entries: &[Value],
    projects: &std::collections::HashMap<String, String>,
) -> Option<String> {
    if !raw_role_pair_applies(params) {
        return None;
    }
    // A raw --role-level 0 mints a superuser grantor (territory passes a
    // stored 0 over any scope). The promote road derives the level from the
    // scope kind; the raw pair is the one caller-chosen level, so this arm
    // is its only bound: the user at a terminal or a level 0 lead stamps
    // one; a sub-level agent row cannot, however contained its scope.
    if params["role_level"].as_u64() == Some(0) {
        let super_level = match calling {
            Calling::Human => true,
            Calling::Agent(row, _) => row.role_level == Some(0),
            _ => false,
        };
        if !super_level {
            return Some(match calling {
                Calling::Agent(_, _) => format!(
                    "a raw --role-level 0 stamps a level 0 grantor row, and a level 0 \
                     row grants over any scope; only the user at a terminal or a level \
                     0 lead can stamp one. Ask your lead to grant it, or run \
                     `fno agent spawn --promote <scope>` for the derived level."
                ),
                _ => format!(
                    "a raw --role-level 0 stamps a level 0 grantor row, and a level 0 \
                     row grants over any scope; only the user at a terminal or a level \
                     0 lead can stamp one. If you are the user, open a terminal \
                     outside any harness session and rerun."
                ),
            });
        }
    }
    let scope = params["role_scope"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    let caller = crate::role_grant::caller_payload(calling);
    let stray = match calling {
        Calling::Unreadable(None) => crate::claims::caller_env("FNO_AGENT_SELF")
            .unwrap_or_default()
            .trim()
            .to_string(),
        _ => String::new(),
    };
    let check = match crate::territory::role_grant_kind(&json!({
        "op": "check", "requested": scope, "caller": caller,
        "allow_terminal_recovery": false, "allow_succession": false,
        "stray_agent_self": stray, "projects": projects, "entries": entries,
    })) {
        Ok(check) => check,
        Err(e) => {
            return Some(format!(
                "cannot verify the grantor's authority: the grant check did not answer ({e})"
            ))
        }
    };
    check
        .pointer("/refusal")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn gate_refuse(text: &str) -> i32 {
    eprintln!("fno agent spawn: {text}");
    2
}

/// One dated-entry stamp a canon-doc bullet carries: exact millis when the
/// time is fully numeric, day granularity when a digit is masked (`x`, the
/// writer's minute redaction) or the time is absent. The entry form is
/// `- YYYY-MM-DD[ HH:MM[:SS]][Z]:`.
#[derive(Clone, Copy)]
enum EntryStamp {
    Precise(i64),
    Day(chrono::NaiveDate),
}

impl EntryStamp {
    /// The gate's decision: a day-granularity stamp passes when its day is
    /// at or after the term-start day, so a same-day entry with masked
    /// minutes never deadlocks the gate (the writer masks minute digits).
    fn passes(&self, term_start_ms: i64) -> bool {
        match *self {
            EntryStamp::Precise(ms) => ms >= term_start_ms,
            EntryStamp::Day(day) => {
                let term_day = chrono::DateTime::from_timestamp_millis(term_start_ms)
                    .map(|dt| dt.date_naive());
                match term_day {
                    Some(term_day) => day >= term_day,
                    None => false,
                }
            }
        }
    }

    /// The stamp as the refusal names it.
    fn display(&self) -> String {
        match *self {
            EntryStamp::Precise(ms) => chrono::DateTime::from_timestamp_millis(ms)
                .map(|dt| dt.format("%Y-%m-%d %H:%MZ").to_string())
                .unwrap_or_else(|| ms.to_string()),
            EntryStamp::Day(day) => day.format("%Y-%m-%d").to_string(),
        }
    }

    /// The ordering key for the refusal's "newest entry" name: the instant
    /// a day-granularity stamp stands for is its midnight.
    fn sort_ms(&self) -> i64 {
        match *self {
            EntryStamp::Precise(ms) => ms,
            EntryStamp::Day(day) => day
                .and_hms_opt(0, 0, 0)
                .map(|t| t.and_utc().timestamp_millis())
                .unwrap_or(i64::MIN),
        }
    }
}

/// The stamp one bullet carries, when it opens with the dated-entry form
/// (`- YYYY-MM-DD[ HH:MM[:SS]][Z]:`). A masked digit (`x`) in the time or
/// an absent time reads at day granularity. Prose bullets (`- Installed
/// fno-agent ...`) carry no stamp and are never refused on.
fn dated_entry_stamp(line: &str) -> Option<EntryStamp> {
    let rest = line.strip_prefix("- ")?.trim_start();
    let date = rest.get(..10)?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    // splitn keeps the shape check free of slice indexing: the clippy
    // ratchet fails any line the baseline lacks.
    let mut fields = date.splitn(3, '-');
    let shaped = match (fields.next(), fields.next(), fields.next()) {
        (Some(y), Some(m), Some(d)) => {
            y.len() == 4 && m.len() == 2 && d.len() == 2 && digits(y) && digits(m) && digits(d)
        }
        _ => false,
    };
    if !shaped {
        return None;
    }
    let day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let after = rest.get(10..)?.trim_start_matches(' ');
    if after.starts_with(':') {
        return Some(EntryStamp::Day(day));
    }
    // The time token is the first whitespace run after the date:
    // `HH:MM[:SS]` with an optional trailing stamp colon and Z. The time
    // itself carries inner colons, so the run stops at the first space and
    // the stamp colon is stripped after. A non-time run (`- 2026-12-13 and
    // then: ...`) is no dated entry; a masked digit anywhere in the time
    // reads at day granularity.
    let token = after.split_whitespace().next()?;
    let token = token.strip_suffix(':').unwrap_or(token);
    let token = token
        .strip_suffix('Z')
        .or_else(|| token.strip_suffix('z'))
        .unwrap_or(token);
    let parts: Vec<&str> = token.split(':').collect();
    let stamped = (2..=3).contains(&parts.len())
        && parts.iter().all(|p| {
            (1..=2).contains(&p.len())
                && p.bytes()
                    .all(|b| b.is_ascii_digit() || b == b'x' || b == b'X')
        });
    if !stamped {
        return None;
    }
    if parts
        .iter()
        .any(|p| p.bytes().any(|b| b == b'x' || b == b'X'))
    {
        return Some(EntryStamp::Day(day));
    }
    let h: u32 = parts.first()?.parse().ok()?;
    let m: u32 = parts.get(1)?.parse().ok()?;
    let s: u32 = parts.get(2).map(|p| p.parse().ok()).unwrap_or(Some(0))?;
    // and_hms_opt refuses an out-of-range hour, minute or second.
    let t = day.and_hms_opt(h, m, s)?;
    Some(EntryStamp::Precise(t.and_utc().timestamp_millis()))
}

/// The hand-off freshness gate's core, mirroring raw_role_pair_checked's
/// testable-core shape: `None` when the canon doc carries a dated session
/// entry written at or after the outgoing session's term start, `Some`
/// refusal naming the doc and the section to write when it does not. The
/// tests drive this core; plan() drives the same one on the live doc through
/// hand_off_freshness, which owns the term-start ladder.
pub(crate) fn hand_off_gate_checked(
    doc: &std::path::Path,
    text: Option<&str>,
    term_start_ms: i64,
    now_ms: i64,
) -> Option<String> {
    let doc_name = doc.display().to_string();
    let form = "a dated entry (`- YYYY-MM-DD HH:MMZ: what this session decided`)";
    let today = chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|dt| dt.date_naive().format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return Some(format!(
            "hand-off refuses: the canon handoff doc {doc_name} is missing or unreadable. \
             Write the doc with a `<!-- fno:session -->` fenced section under a `## ` heading \
             and {form} from this session first."
        ));
    };
    let blocks = crate::lead_checkin_orders::extract_session_blocks(text);
    let heading = blocks
        .iter()
        .find_map(|b| {
            b.strip_prefix("## ")
                .map(|h| h.split_once('\n').map_or(h, |(t, _)| t))
        })
        .unwrap_or("a `<!-- fno:session -->` section");
    let working: Vec<&String> = blocks
        .iter()
        .filter(|b| !crate::lead_checkin_orders::is_session_placeholder(b))
        .collect();
    if working.is_empty() && !blocks.is_empty() {
        return Some(format!(
            "hand-off refuses: every `<!-- fno:session -->` section in {doc_name} is still \
             the writer's placeholder. Replace the placeholder in the `{heading}` section \
             with {form} from this session first."
        ));
    }
    let stamps: Vec<EntryStamp> = working
        .iter()
        .flat_map(|b| b.lines())
        .filter_map(dated_entry_stamp)
        .collect();
    if stamps.iter().any(|s| s.passes(term_start_ms)) {
        return None;
    }
    let found = stamps
        .iter()
        .max_by_key(|s| s.sort_ms())
        .map(|s| s.display());
    let found = found.as_deref().unwrap_or("none found");
    let term = chrono::DateTime::from_timestamp_millis(term_start_ms)
        .map(|dt| dt.format("%Y-%m-%d %H:%MZ").to_string())
        .unwrap_or_else(|| term_start_ms.to_string());
    Some(format!(
        "hand-off refuses: the newest dated entry in {doc_name} ({found}) predates this \
         session's term start ({term}). Append {form} (today is {today}) to the `{heading}` \
         section first."
    ))
}

/// The doc header's `refreshed <ISO ts>` line, when present: the term-start
/// ladder's second rung, read as the term start when no journal beat names
/// the outgoing session (a human caller, or a journal the scan cannot read).
fn refreshed_header_ms(text: &str) -> Option<i64> {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("refreshed "))?;
    let rest = line.trim().strip_prefix("refreshed ")?.trim();
    crate::backlog_ready::parse_iso_str(rest)
}

/// Today 00:00 UTC: the ladder's last rung. An entry written now carries
/// today's date, so it always passes against this rung and the hand-off can
/// never deadlock, whatever the journals or the doc header say.
fn today_start_ms(now_ms: i64) -> i64 {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .and_then(|dt| dt.date_naive().and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc().timestamp_millis())
        .unwrap_or(0)
}

/// The hand-off freshness gate on the live world: resolve the scope's canon
/// doc, run the term-start ladder (oldest journal beat for the outgoing
/// session, else the doc header's `refreshed` line, else today 00:00Z), then
/// drive the same checked core the tests exercise. A human caller carries no
/// session id, so the scope's current holder registry row names the term.
fn hand_off_freshness(
    scope: &str,
    caller_session: Option<&str>,
    entries: &[crate::state::RegistryEntry],
    cwd: &std::path::Path,
) -> Option<String> {
    let handoffs_dir = crate::paths_cli::handoffs_dir(cwd);
    let doc = match crate::lead_checkin::team_handoff_doc(&handoffs_dir, scope) {
        Ok(doc) => doc,
        Err(e) => {
            return Some(format!(
                "{e}; write the canon doc under {} first",
                handoffs_dir.display()
            ))
        }
    };
    let text = std::fs::read_to_string(&doc).ok();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let session = caller_session.map(str::to_string).or_else(|| {
        entries
            .iter()
            .find(|e| e.role_scope.as_deref() == Some(scope) && e.harness_session_id.is_some())
            .and_then(|e| e.harness_session_id.clone())
    });
    let term_start_ms = session
        .as_deref()
        .and_then(|sid| {
            crate::lead_history::term_start_for_session(
                &crate::lead_history::default_journals(cwd),
                sid,
            )
        })
        .or_else(|| text.as_deref().and_then(refreshed_header_ms))
        .unwrap_or_else(|| today_start_ms(now_ms));
    hand_off_gate_checked(&doc, text.as_deref(), term_start_ms, now_ms)
}

/// Plan a `--promote` spawn before launch. Rewrites `params` (the seeded
/// message, the drawn name, the role the codex lane stamps at mint) and
/// `name`; a refusal prints the Python door's text and answers exit 2.
pub fn plan(
    params: &mut Value,
    name: &mut String,
    substrate: &str,
) -> Result<Option<Promotion>, i32> {
    let scopes: Vec<String> = params["promote"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if scopes.is_empty() {
        return Ok(None);
    }
    if matches!(substrate, "headless" | "cloud") {
        eprintln!("{ONE_SHOT_REFUSAL}");
        return Err(2);
    }
    // One graph and project-map read serves the resolve and the grant check.
    // An empty graph or an unreadable map is left for the resolve to read and
    // name itself.
    let cwd = std::env::current_dir().unwrap_or_default();
    let entries = crate::territory::graph_entries(&cwd).unwrap_or_default();
    let projects = crate::org_board::project_map(&cwd);
    let mut ask = json!({"scopes": scopes});
    if !entries.is_empty() {
        ask["entries"] = json!(entries);
    }
    if let Ok(map) = &projects {
        ask["projects"] = json!(map);
    }
    let resolved = crate::territory::resolve_role_kind(&ask).map_err(|e| refuse(&e))?;
    if let Some(refusal) = resolved["refusal"].as_str() {
        return Err(refuse(refusal));
    }
    let (level, scope) = (
        resolved["level"].clone(),
        resolved["scope"].as_str().unwrap_or("").to_string(),
    );
    let hand_off = params["hand_off"] == true;
    let home = AgentsHome::from_env();
    let (caller, caller_session) = caller(&home);
    let stray = if caller["kind"] == "unreadable" && caller_session.is_none() {
        crate::claims::caller_env("FNO_AGENT_SELF")
            .unwrap_or_default()
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let check = crate::territory::role_grant_kind(&json!({
        "op": "check", "requested": scope, "caller": caller,
        "allow_terminal_recovery": true, "allow_succession": hand_off, "stray_agent_self": stray,
        "projects": projects.unwrap_or_default(), "entries": entries,
    }))
    .map_err(|e| {
        refuse(&format!(
            "cannot verify the grantor's authority: the grant check did not answer ({e})"
        ))
    })?;
    if let Some(refusal) = check["refusal"].as_str() {
        return Err(refuse(refusal));
    }
    let rows = crate::state::load_registry(&home.registry_json()).map_err(|e| {
        refuse(&format!(
            "cannot decide role occupancy: the registry could not be read ({e})"
        ))
    })?;
    if hand_off {
        if let Some(msg) =
            hand_off_freshness(&scope, caller_session.as_deref(), &rows.entries, &cwd)
        {
            return Err(refuse(&msg));
        }
    }
    let redraw = name.trim().eq_ignore_ascii_case("redraw");
    let caller_name = caller["name"].as_str().map(str::to_string);
    let mut settle = json!({
        "kind": "role-settle", "scope": scope, "succession": hand_off,
        "proposed_name": if redraw { Value::Null } else { json!(name) }, "redraw": redraw,
        "caller": match &caller_name { Some(n) => json!({"kind": "agent", "name": n}), None => json!({"kind": "human"}) },
        "exclude_name": Value::Null, "dry_run": params["dry_run"] == true,
        "rows": serde_json::to_value(&rows.entries).unwrap_or_default(),
    });
    if let Some(reason) = params["take_over"].as_str() {
        settle["take_over"] = json!({"reason": reason});
    }
    let occupancy = crate::team_settle::resolve(&settle)
        .map_err(|e| refuse(&format!("cannot decide role occupancy: {e}")))?;
    if let Some(refusal) = occupancy["refusal"].as_str() {
        return Err(refuse(refusal));
    }
    // The settle draws on a hand-off, and on a fresh grant's `--name redraw`.
    if let Some(drawn) = occupancy["draw"]["name"].as_str().filter(|n| !n.is_empty()) {
        *name = drawn.to_string();
        params["name"] = json!(drawn);
    }
    let harness = params["provider"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            crate::provider::infer_dispatch_provider(|k| std::env::var(k).ok()).to_string()
        });
    let seeded = crate::team_spawn::resolve(&json!({
        "op": "seed", "message": params["message"].as_str().unwrap_or(""),
        "level": level, "scope": scope, "revive": false, "harness": harness,
    }))
    .map_err(|e| refuse(&e))?;
    params["message"] = seeded["message"].clone();
    params["role_level"] = level.clone();
    params["role_scope"] = json!(scope);
    // The bare hand-off on the thread lane derives the successor's
    // placement: split right of the cell the predecessor holds, or a fresh
    // portal when nobody names a pane to split. A spawner who typed a
    // placement keeps it, and the derived keys carry a marker so a refused
    // view demotes to a plain spawn instead of failing the succession.
    if hand_off && substrate == "bg" && !crate::spawn_portal::has_typed_placement(params) {
        let predecessor = caller_name.clone().or_else(|| {
            occupancy
                .pointer("/holder_ids/0/name")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        match predecessor {
            Some(holder) => {
                params["split"] = json!("right");
                params["from"] = json!(holder);
                // admit already ran, so the derive carries its own portal
                // word: geometry with no index reads as `--portal new`.
                params["portal_new"] = json!(true);
                params["hand_off_placement"] = json!(true);
            }
            None => {
                params["portal_new"] = json!(true);
                params["hand_off_placement"] = json!(true);
            }
        }
    }
    Ok(Some(Promotion {
        ask: json!({"plan": occupancy, "caller": caller_name, "level": level, "scope": scope,
            "typed": seeded["typed"], "harness": harness}),
        scope,
        hand_off,
        caller_session,
    }))
}

/// The `--dry-run` receipt: what the spawn would do, printed once, with
/// nothing launched, registered or settled.
pub fn dry_run_report(params: &Value, name: &str, promotion: Option<&Promotion>) -> Value {
    let promoted = promotion.map(
        |p| json!({"scope": p.scope, "hand_off": p.hand_off, "role_level": params["role_level"]}),
    );
    let compact = params["provider"]
        .as_str()
        .is_none_or(|p| p == "claude")
        .then(|| dry_run_compact_lines(params));
    json!({"dry_run": true, "launched": false, "name": (!name.is_empty()).then_some(name),
        "drawn_at_launch": name.is_empty() && promoted.is_some(), "promote": promoted,
        "auto_compact": compact})
}

/// The auto-compact lines of a dry run: the worker's own folder and, when a
/// route or account is named, a line saying the launch resolves its size and
/// config dir from it (the plan holds no route env to resolve here).
fn dry_run_compact_lines(params: &Value) -> Vec<String> {
    let cwd = params["cwd"]
        .as_str()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let mut lines =
        crate::spawn::auto_compact::AutoCompact::for_launch_in(None, &cwd).report_lines();
    for (key, what) in [("route", "route"), ("account", "account")] {
        if let Some(name) = params[key].as_str().filter(|n| !n.is_empty()) {
            lines.push(format!(
                "note: the {what} {name} may set the size or config dir; the launch receipt prints the final values"
            ));
        }
    }
    lines
}

/// The gate input a promoted spawn carries: the caller session, and the
/// succession scope when it hands its team off.
pub fn gate_input(promotion: Option<&Promotion>) -> crate::spawn_gate::GateInput {
    crate::spawn_gate::GateInput {
        caller_session: promotion.and_then(|p| p.caller_session.clone()),
        succession_scope: promotion.filter(|p| p.hand_off).map(|p| p.scope.clone()),
        ..Default::default()
    }
}

/// How long a settle waits for a launched successor to self-identify. The
/// role manifest matches its session id against the transcript basename, so
/// a short id arms a dead gate and a hand-off must carry the full one.
const SUCCESSOR_ID_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

fn names_a_session(r: &crate::state::RegistryEntry) -> bool {
    [r.harness_session_id.as_deref(), r.cc_session_id.as_deref()]
        .into_iter()
        .flatten()
        .any(|s| !s.is_empty())
}

/// The registry row of the launched successor, read once its harness session
/// id lands. A row that never names a session within [`SUCCESSOR_ID_WAIT`]
/// answers as it stands, so the settle names the unarmed manifest instead of
/// hanging.
fn successor_row(
    home: &AgentsHome,
    name: &str,
    wait: std::time::Duration,
) -> Option<crate::state::RegistryEntry> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let row = crate::state::load_registry(&home.registry_json())
            .ok()
            .and_then(|r| r.find(name).cloned());
        let named = row.as_ref().is_none_or(names_a_session);
        if named || std::time::Instant::now() >= deadline {
            return row;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Who grants a promoted spawn's role. The captured caller wins: the row's
/// parent can be a `--spawned-by` word, which may only stand in when no
/// caller was captured (then the grantor would be `human`, the widest).
fn grantor<'a>(caller_session: Option<&'a str>, row_parent: Option<&'a str>) -> &'a str {
    caller_session.or(row_parent).unwrap_or("human")
}

/// Settle a launched promoted spawn with the `spawn-team` settle op, against
/// the row the lane wrote. A failed launch settles nothing. A failure after
/// launch prints the remedy and keeps the exit: the worker runs.
pub fn settle(promotion: Option<&Promotion>, exit: i32, name: &str) -> i32 {
    settle_within(promotion, exit, name, SUCCESSOR_ID_WAIT)
}

#[allow(clippy::indexing_slicing)]
fn settle_within(
    promotion: Option<&Promotion>,
    exit: i32,
    name: &str,
    wait: std::time::Duration,
) -> i32 {
    let Some(promotion) = promotion.filter(|_| exit == 0) else {
        return exit;
    };
    let home = AgentsHome::from_env();
    let row = successor_row(&home, name, wait);
    if row.as_ref().is_some_and(|r| !names_a_session(r)) {
        // A short id is not a session the role manifest can match, so the
        // role stays with its holder and the lane's mint stamp is undone.
        if let Err(e) = crate::state::update_registry(&home.registry_json(), |reg| {
            if let Some(r) = reg.find_mut(name) {
                r.role_level = None;
                r.role_scope = None;
                r.role_grantor = None;
            }
        }) {
            eprintln!("spawn: clearing the role stamped on {name} failed: {e}");
        }
        eprintln!(
            "spawn: {name} named no harness session within {}s; the role over {} stays with its \
             holder. A pane whose harness reports no session id (a claude happy pane, a codex or \
             opencode pane that has not bound, grok, agy, gemini) cannot take a role by hand-off. \
             Hand off to a thread, or run fno agent hq promote once the id lands.",
            wait.as_secs(),
            promotion.scope
        );
        return exit;
    }
    let mut ask = promotion.ask.clone();
    ask["op"] = json!("settle");
    ask["name"] = json!(name);
    if let Some(row) = &row {
        let session = [
            row.harness_session_id.as_deref(),
            row.cc_session_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or("");
        ask["session_id"] = json!(session);
        ask["cwd"] = json!(row.cwd);
        ask["grantor"] = json!(grantor(
            promotion.caller_session.as_deref(),
            row.spawned_by_session.as_deref()
        ));
    }
    let notices = match row.map(|_| crate::team_spawn::resolve(&ask)) {
        Some(Ok(answer)) => answer["notices"].as_array().cloned().unwrap_or_default(),
        failed => vec![json!(format!(
            "spawn: promotion settlement failed after launch: {}; {} runs without a confirmed \
             role. Grant it with fno agent hq promote.",
            match failed {
                Some(Err(e)) => e,
                _ => "no registry row was found".to_string(),
            },
            crate::claude_ask::py_repr(name)
        ))],
    };
    for note in notices.iter().filter_map(Value::as_str) {
        eprintln!("{note}");
    }
    exit
}

#[cfg(test)]
#[path = "spawn_promote_tests.rs"]
mod tests;
