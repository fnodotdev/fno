//! The first-turn watch: a launch either reaches its first turn, or its
//! caller hears the stage it is stuck in, by 5 minutes after the call.
//!
//! The PreToolUse Bash hook writes a launch record naming the caller before
//! the spawn gate runs, so the record is the one trace a spawn leaves from
//! its first moment. Each pass reads the world and names the furthest stage
//! it can prove: gate, launch, harness boot, first prompt. A first turn is
//! kept as `latency_ms` from the call and one `spawn_first_turn` event that
//! names substrate and machine. Contract: docs/architecture/spawn-watch.md.

use crate::claude_roster::ClaudeAgentsSnapshot;
use crate::harness::{AsHarness, Harness};
use crate::launch_record::Record;
use crate::paths::AgentsHome;
use crate::state::{self, RegistryEntry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The notice deadline. With the 60s tick the caller hears by 5 minutes.
const DEADLINE_MS: i64 = 4 * 60_000;
/// A launch with no first turn by then stops being watched.
const HORIZON_MS: i64 = 2 * 60 * 60_000;
/// A closed watch stays readable for a day, then prunes.
const KEEP_MS: i64 = 24 * 60 * 60_000;
/// The gate's 240s queue plus startup: a refused call's own record is
/// written inside this.
const GATE_WAIT_MS: i64 = 5 * 60_000;
const SENDER: &str = "fno/spawn-watch";

/// A launch the caller waits on in its own Bash call (`codex exec`,
/// `pi -p`) already answers it, so only detached launches are watched: a
/// `claude --bg` (the only claude line the hook records), a spawn command, a
/// pane run, or a dispatcher's record, which carries no command.
fn detached(r: &Record) -> bool {
    r.launch.harness.as_harness() == Harness::Claude
        || r.command.is_empty()
        || crate::launch_record::names_fno_spawn(&r.command)
        || r.command.contains("pane run")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Watch {
    caller: String,
    harness: String,
    cwd: String,
    name: Option<String>,
    called_at_ms: i64,
    child_session: Option<String>,
    /// The head the launch's own output named. It proves `claude --bg`
    /// started a session, never that the session adopted or still runs.
    launch_short_id: Option<String>,
    /// The worker row this launch matched, as (created_at, name), so a later
    /// launch from the same caller cannot take it.
    row: Option<(String, String)>,
    stage: Option<String>,
    notified: bool,
    /// The age at the call time when the stuck notice went out.
    notified_age_ms: Option<i64>,
    answered: Option<String>,
    first_turn_at_ms: Option<i64>,
    latency_ms: Option<i64>,
    followed_up: bool,
    closed: bool,
}

pub(crate) fn watch_dir(home: &AgentsHome) -> PathBuf {
    home.root().join("spawn-watch")
}

/// The caller of the launch whose child is `sid`, from the watch files.
/// A watch outlives the launch record, so this finds a spawner the registry
/// never recorded.
pub(crate) fn caller_of(home: &AgentsHome, sid: &str) -> Option<String> {
    std::fs::read_dir(watch_dir(home))
        .ok()?
        .flatten()
        .filter_map(|e| read(&e.path()).ok().flatten())
        .filter(|w| w.child_session.as_deref() == Some(sid) && !w.caller.is_empty())
        .max_by_key(|w| w.called_at_ms)
        .map(|w| w.caller)
}

/// The pending and the claimed copy of one launch share this key.
pub(crate) fn record_key(r: &Record) -> String {
    use sha2::{Digest, Sha256};
    let at = r.launched_at_ms.to_string();
    let tail = r.launch.name.as_deref().unwrap_or(&r.launch.cwd);
    let mut h = Sha256::new();
    for part in [
        r.launcher_session.as_str(),
        at.as_str(),
        r.launch.harness.as_str(),
        tail,
    ] {
        h.update(part.as_bytes());
        h.update(b"\0");
    }
    let hex: String = h
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{hex}.json")
}

fn from_record(r: &Record) -> Watch {
    Watch {
        caller: r.launcher_session.clone(),
        harness: r.launch.harness.clone(),
        cwd: r.launch.cwd.clone(),
        name: r.launch.name.clone(),
        called_at_ms: r.launched_at_ms,
        child_session: r.child_session.clone(),
        launch_short_id: r.launch_short_id.clone(),
        ..Default::default()
    }
}

fn read(path: &Path) -> Result<Option<Watch>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn millis(stamp: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// The pending record this caller most likely wrote for `name`: an exact
/// name match, else the gate wait's unnamed record. With several unnamed
/// launches in flight, the call's own is the newest one written before this
/// process started: a parallel call's record is written after it, so each
/// process finds its own.
fn pending_for(
    home: &AgentsHome,
    caller: &str,
    name: &str,
    now: i64,
    started_ms: i64,
) -> Option<(PathBuf, Record)> {
    let window = crate::launch_record::WINDOW_MS;
    let pending: Vec<(PathBuf, Record)> = crate::launch_record::records(home.root(), now - window)
        .into_iter()
        .filter(|(_, r)| {
            r.child_session.is_none()
                && r.launcher_session == caller
                && now.saturating_sub(r.launched_at_ms) <= window
        })
        .collect();
    // An unnamed record is this call's only inside the gate's own wait.
    let unnamed: Vec<&(PathBuf, Record)> = pending
        .iter()
        .filter(|(_, r)| {
            r.launch.name.is_none() && now.saturating_sub(r.launched_at_ms) <= GATE_WAIT_MS
        })
        .collect();
    let own_unnamed = match unnamed.as_slice() {
        [one] => Some(*one),
        many => many
            .iter()
            .filter(|(_, r)| r.launched_at_ms <= started_ms)
            .max_by_key(|(_, r)| r.launched_at_ms)
            .copied(),
    };
    pending
        .iter()
        .filter(|(_, r)| r.launch.name.as_deref() == Some(name))
        .max_by_key(|(_, r)| r.launched_at_ms)
        .or(own_unnamed)
        .cloned()
}

/// When this process started, in epoch milliseconds: the fence that tells
/// its own launch record from a parallel call's.
fn process_started_ms(now: i64) -> i64 {
    i32::try_from(std::process::id())
        .ok()
        .and_then(crate::claims::process_create_time_ms)
        .unwrap_or(now)
}

/// Close the watch of the pending record `pending_for` picks.
fn settle_pending(
    home: &AgentsHome,
    caller: Option<&str>,
    name: &str,
    started_ms: Option<i64>,
    answered: String,
) {
    let Some(caller) = caller.filter(|c| !c.is_empty()) else {
        return;
    };
    let now = crate::claims::now_ms();
    let started = started_ms.unwrap_or_else(|| process_started_ms(now));
    let Some((path, record)) = pending_for(home, caller, name, now, started) else {
        return;
    };
    close_watch(home, &record, &path, answered);
}

/// Close `record`'s watch right now, before `adopt` ever turns the pending
/// file into a judged one: the launch never runs (a refusal) or runs
/// entirely out of this machine's sight (a relay), so no later pass can add
/// anything `answered` does not already say.
fn close_watch(home: &AgentsHome, record: &Record, path: &Path, answered: String) {
    let watch = Watch {
        answered: Some(answered),
        closed: true,
        ..from_record(record)
    };
    let dir = watch_dir(home);
    if let Err(e) = std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|_| {
            state::write_json_atomic(&dir.join(record_key(record)), &watch)
                .map_err(|e| e.to_string())
        })
    {
        eprintln!("spawn-watch: settle not recorded: {e}");
    }
    let _ = std::fs::remove_file(path);
}

/// The gate refused this caller's spawn and the caller holds the refusal.
/// The launch never runs, so its record leaves the claim pool and its watch
/// closes with no notice.
pub fn settle_refused(home: &AgentsHome, caller: Option<&str>, name: &str, reason: &str) {
    settle_pending(
        home,
        caller,
        name,
        None,
        format!("refused at the gate ({reason})"),
    );
}

/// [`settle_refused`] for an exit that launched nothing: every pre-launch
/// refusal, and `--dry-run`/`--print`. The caller is resolved here, so each
/// client choke point settles with one call.
pub fn settle_unlaunched(home: &AgentsHome, name: &str, code: i32) {
    let caller = crate::spawn_promote::caller_session_id(home);
    settle_refused(
        home,
        caller.as_deref(),
        name,
        &format!("refused before launch (exit {code})"),
    );
}

/// The cross-host relay to `host` returned its receipt (`fno agent spawn
/// --machine <host>` or `--name <n>@<host>` exited 0): the worker, if any,
/// now lives entirely on `host`, where this machine's registry and roster
/// can never prove a first turn. Closing the watch quietly here, before
/// `adopt` turns the pending record into a judged one, is what stops a
/// healthy remote worker from reading as stuck at the 4-minute deadline. A
/// relay that never returns a receipt (ssh refused, timed out) leaves the
/// record untouched, and the existing deadline notice still fires on it.
pub fn settle_relayed(home: &AgentsHome, caller: Option<&str>, name: &str, host: &str) {
    settle_pending(
        home,
        caller,
        name,
        None,
        format!("relayed to {host}; its first turn is {host}'s own to judge"),
    );
}

/// Whether a relay's exit says the far side ran and refused: a spawn exit
/// code, never ssh's own failure (255), a local failure to start ssh (1) or
/// a timeout wrapper's kill (124 and up). Those leave the launch unknown, so
/// the watch stays.
pub fn far_side_refused(code: i32) -> bool {
    (2..124).contains(&code)
}

/// The call's end, from the hook side. The PostToolUse front hands every
/// finished foreground spawn call here, and each pending record of `caller`
/// whose stored command equals `command` is judged on its own evidence: a
/// launch the world cannot prove closes its watch now, so a refusal that
/// never reached the gate (a parse, a trust preflight, a cross-repo check)
/// never mails stalled. The evidence reads are the watcher's own - the
/// registry row shape of find_row, stage's claim read - so a watch the
/// judge would keep, this keeps.
pub fn settle_ended_call(home: &AgentsHome, caller: &str, command: &str) {
    if caller.is_empty() {
        return;
    }
    // The writer truncates the stored command the same way, so equality
    // holds for both halves of a payload-vs-stored comparison.
    let command: String = command.chars().take(300).collect();
    let now = crate::claims::now_ms();
    let candidates = crate::launch_record::records(home.root(), now - HORIZON_MS);
    let registry = match crate::state::load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        // An unreadable registry proves nothing, so nothing closes.
        Err(_) => return,
    };
    for (path, record) in &candidates {
        if record.launcher_session != caller
            || record.child_session.is_some()
            || record.command != command
        {
            continue;
        }
        if !launch_absent(path, caller, &command, record, &registry, &candidates)
            || notified_already(home, record)
        {
            continue;
        }
        close_watch(
            home,
            record,
            path,
            "the call ended before any launch".to_string(),
        );
    }
}

/// The launch-evidence rule for one record: true when nothing proves a
/// launch. A record that names no harness reads as claude, the writer's own
/// default for a spawn line without -H. The pi and omp one-shots mint no
/// row and no head of their own, so no evidence test can tell their success
/// from a refusal: their records never close, and the gap is named in the
/// docs.
fn launch_absent(
    path: &Path,
    caller: &str,
    command: &str,
    record: &Record,
    registry: &state::Registry,
    candidates: &[(PathBuf, Record)],
) -> bool {
    let harness = if record.launch.harness.is_empty() {
        "claude"
    } else {
        record.launch.harness.as_str()
    };
    if harness == "pi" || harness == "omp" {
        return false;
    }
    // A relay with no receipt keeps its watch on purpose: ssh can time out
    // after the worker started on the other host, and settle_relayed closes
    // only the calls that returned a receipt. The caller-typed marks are the
    // ones the record can carry: a --machine pin in the command, or a --name
    // whose @host half the record stores unstripped. An automatically placed
    // spawn carries no such mark, and the docs name that gap.
    if command.contains("--machine")
        || record
            .launch
            .name
            .as_deref()
            .is_some_and(|n| n.contains('@'))
    {
        return false;
    }
    if record.launch_short_id.is_some() || record.child_session.is_some() {
        return false;
    }
    // `--name redraw` draws a fresh person name, so the record stores the
    // literal while the row, the claim and the twin carry the drawn name
    // (spawn_promote's settle does the draw). Read it as no name, so the
    // evidence checks match on their own fields alone.
    let named = record
        .launch
        .name
        .as_deref()
        .filter(|n| !n.eq_ignore_ascii_case("redraw"));
    if let Some(name) = named {
        let root = crate::claims::global_claims_root();
        let (held, _) = crate::claims::status(&format!("worker:{name}"), root.as_deref());
        if held == crate::claims::ClaimState::Live {
            return false;
        }
    }
    let row_evidence = registry.entries.iter().any(|r| {
        r.spawned_by_session.as_deref() == Some(caller)
            && r.harness_name() == harness
            && named.is_none_or(|n| r.name == n)
            && millis(&r.created_at).is_some_and(|ms| ms >= record.launched_at_ms - 5_000)
    });
    if row_evidence {
        return false;
    }
    // The twin: the launch machinery's own second record of this call (the
    // native lane's dispatch record, the opencode serve's record), pending
    // or claimed by now, born at or after this one. It keeps this record
    // open with or without a launch head, because a started program with no
    // head is exactly the hang that must still be mailed. An empty-session
    // record is the serve's under a dropped edge: unattributable, so it
    // counts, and the miss direction is a kept watch, never a closed one.
    // The command test is what keeps two spawns of one call from holding
    // each other open: both records then store the same text.
    let twin = candidates.iter().any(|(twin_path, twin)| {
        twin_path != path
            && (twin.launcher_session == caller || twin.launcher_session.is_empty())
            && twin.launched_at_ms >= record.launched_at_ms
            && named.is_none_or(|n| twin.launch.name.as_deref() == Some(n))
            && twin.command != command
    });
    !twin
}

/// A watch the watcher already notified keeps its record: the mail has gone
/// out, and an answered stamp over it would lie about when it went. An
/// unreadable watch proves nothing either way, so the record stays.
fn notified_already(home: &AgentsHome, record: &Record) -> bool {
    match read(&watch_dir(home).join(record_key(record))) {
        Ok(Some(watch)) => watch.notified,
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Copy each recent launch record into a watch file, so the record's prune
/// loses nothing, and carry a claim's child session onto the watch.
fn adopt(home: &AgentsHome, now: i64) {
    let dir = watch_dir(home);
    let mut records = crate::launch_record::records(home.root(), now - HORIZON_MS);
    records.sort_by_key(|(_, r)| r.launched_at_ms);
    let mut known: Vec<(PathBuf, Watch)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.path(), read(&e.path()).ok()??)))
        .collect();
    for (_, record) in records {
        if !detached(&record) || now.saturating_sub(record.launched_at_ms) > HORIZON_MS {
            continue;
        }
        let own = dir.join(record_key(&record));
        let path = if known.iter().any(|(p, _)| *p == own) {
            own
        } else {
            twin(&known, &record).unwrap_or(own)
        };
        let watch = match read(&path) {
            Ok(None) => from_record(&record),
            Ok(Some(w)) if w.name.is_none() && record.launch.name.is_some() => Watch {
                name: record.launch.name.clone(),
                child_session: w.child_session.or_else(|| record.child_session.clone()),
                ..w
            },
            Ok(Some(w)) if w.child_session.is_none() && record.child_session.is_some() => Watch {
                child_session: record.child_session.clone(),
                ..w
            },
            Ok(Some(w)) if w.launch_short_id.is_none() && record.launch_short_id.is_some() => w,
            // Unchanged, or unreadable: the judge loop reports a bad file.
            _ => continue,
        };
        let watch = Watch {
            launch_short_id: watch
                .launch_short_id
                .clone()
                .or_else(|| record.launch_short_id.clone()),
            ..watch
        };
        if let Err(e) = state::write_json_atomic(&path, &watch) {
            eprintln!("spawn-watch: {}: {e}", path.display());
            continue;
        }
        known.retain(|(p, _)| *p != path);
        known.push((path, watch));
    }
}

/// The native lane writes a second record after the gate admits a spawn,
/// beside the hook's record of the same call. One launch keeps one watch:
/// the later record folds into the earlier watch from that caller and
/// harness, inside the gate's wait, whose name matches or is not yet known.
/// A settled watch never takes it, and the nearest earlier one wins.
fn twin(known: &[(PathBuf, Watch)], r: &Record) -> Option<PathBuf> {
    let name = r.launch.name.as_deref()?;
    let fits = |w: &Watch| {
        w.caller == r.launcher_session
            && w.harness == r.launch.harness
            && w.answered.is_none()
            && w.called_at_ms < r.launched_at_ms
            && r.launched_at_ms - w.called_at_ms <= GATE_WAIT_MS
    };
    let pick = |named: bool| {
        known
            .iter()
            .filter(|(_, w)| fits(w) && (w.name.as_deref() == Some(name)) == named)
            .filter(|(_, w)| named || w.name.is_none())
            .max_by_key(|(_, w)| w.called_at_ms)
            .map(|(p, _)| p.clone())
    };
    pick(true).or_else(|| pick(false))
}

pub(crate) fn run_pass(
    home: &AgentsHome,
    now: i64,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<(), String> {
    run_pass_with(
        home,
        now,
        runner,
        &crate::claude_roster::read_all_agents_union,
    )
    .map_err(String::from)
}

/// One pass with the harness roster injected. The roster is read at most once
/// per pass, and only when a watch still has no row and no session to judge.
fn run_pass_with(
    home: &AgentsHome,
    now: i64,
    runner: crate::burn_watch::Runner<'_>,
    roster: &dyn Fn() -> ClaudeAgentsSnapshot,
) -> Result<(), Box<str>> {
    let snapshot = std::cell::OnceCell::new();
    let roster = || snapshot.get_or_init(roster).clone();
    let dir = watch_dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    adopt(home, now);
    let registry = state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let mut first_error = None;
    let mut watches = Vec::new();
    for item in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let path = item.map_err(|e| e.to_string())?.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        match read(&path) {
            Ok(Some(watch)) => watches.push((path, watch)),
            Ok(None) => {}
            Err(e) => {
                first_error.get_or_insert_with(|| format!("{}: {e}", path.display()));
            }
        }
    }
    watches.sort_by_key(|(_, w)| w.called_at_ms);
    let mut taken: HashSet<(String, String)> =
        watches.iter().filter_map(|(_, w)| w.row.clone()).collect();
    for (path, mut watch) in watches {
        if watch.closed {
            if now.saturating_sub(watch.called_at_ms) > KEEP_MS {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        // The judge leaves the watch consistent even when a send fails, so
        // the state is written either way and the send retries next pass.
        let result = judge(
            &mut watch,
            &registry,
            &mut taken,
            now,
            &emitter,
            &mut *runner,
            &roster,
        );
        let written = state::write_json_atomic(&path, &watch).map_err(|e| e.to_string());
        if let Err(error) = result.and(written) {
            first_error.get_or_insert_with(|| format!("{}: {error}", path.display()));
        }
    }
    first_error.map_or(Ok(()), |e| Err(e.into()))
}

/// The worker row: by session id once one is known (law d-e952ed19), then by
/// the row this watch already matched, then by the first untaken row the
/// caller spawned on this harness after the call.
fn find_row<'r>(
    watch: &Watch,
    registry: &'r state::Registry,
    taken: &HashSet<(String, String)>,
) -> Option<&'r RegistryEntry> {
    if let Some(sid) = watch.child_session.as_deref() {
        if let Some(row) = registry
            .entries
            .iter()
            .find(|r| r.harness_session_id.as_deref() == Some(sid))
        {
            return Some(row);
        }
    }
    if let Some((created, name)) = &watch.row {
        if let Some(row) = registry
            .entries
            .iter()
            .find(|r| &r.created_at == created && &r.name == name)
        {
            return Some(row);
        }
    }
    registry
        .entries
        .iter()
        .filter(|r| {
            r.spawned_by_session.as_deref() == Some(watch.caller.as_str())
                && r.harness_name() == watch.harness.as_str()
                && watch.name.as_ref().is_none_or(|n| &r.name == n)
                && millis(&r.created_at).is_some_and(|ms| ms >= watch.called_at_ms - 5_000)
                && !taken.contains(&(r.created_at.clone(), r.name.clone()))
        })
        .min_by_key(|r| millis(&r.created_at))
}

/// The one follow-up a stuck-noticed launch sends once its first turn lands.
fn follow_up_body(watch: &Watch, name: &str, latency: i64) -> String {
    let stage = watch.stage.as_deref().unwrap_or("an earlier stage");
    let secs = latency / 1000;
    // A watch written before the notice age was kept has no age to name.
    match watch.notified_age_ms {
        Some(stuck_at) if latency < stuck_at => format!(
            "spawn {name}: first turn {secs}s after the call, before the {}m stuck notice at {stage}. The worker was running. The watch read its transcript late.",
            stuck_at / 60_000
        ),
        Some(stuck_at) => format!(
            "spawn {name}: first turn {secs}s after the call, after the {}m stuck notice at {stage}.",
            stuck_at / 60_000
        ),
        None => format!(
            "spawn {name}: first turn {secs}s after the call (reported stuck at {stage} earlier)."
        ),
    }
}

fn judge(
    watch: &mut Watch,
    registry: &state::Registry,
    taken: &mut HashSet<(String, String)>,
    now: i64,
    emitter: &crate::events::EventEmitter,
    runner: crate::burn_watch::Runner<'_>,
    roster: &dyn Fn() -> ClaudeAgentsSnapshot,
) -> Result<(), String> {
    let row = find_row(watch, registry, taken);
    if let Some(row) = row {
        let id = (row.created_at.clone(), row.name.clone());
        taken.insert(id.clone());
        watch.row = Some(id);
        if watch.child_session.is_none() {
            watch.child_session = row.harness_session_id.clone();
        }
    }
    // A fno registry row lands only when the session adopts, so a live
    // worker can run for minutes with none. The harness roster is the
    // witness: a live session of this name is a worker, not a gate stall.
    if row.is_none()
        && watch.child_session.is_none()
        && watch.harness.as_harness() == Harness::Claude
        && now.saturating_sub(watch.called_at_ms) >= DEADLINE_MS
    {
        watch.child_session = roster_session(&roster(), watch);
    }
    let transcript = row.and_then(crate::first_check::transcript).or_else(|| {
        watch
            .child_session
            .as_deref()
            .and_then(|sid| crate::context_run::session_transcript(sid, &watch.harness))
    });
    let name = watch
        .name
        .clone()
        .or_else(|| row.map(|r| r.name.clone()))
        .unwrap_or_else(|| format!("(unnamed, in {})", watch.cwd));
    if watch.first_turn_at_ms.is_none() {
        if let Some(at) = transcript
            .as_deref()
            .and_then(|p| first_turn(p, watch.called_at_ms, now))
        {
            emitter
                .emit(
                    "spawn_first_turn",
                    &json!({
                        "name": name,
                        "harness": watch.harness,
                        "substrate": row.and_then(|r| r.substrate.clone()).unwrap_or_else(|| "unknown".into()),
                        "machine": crate::session_origin::this_machine(),
                        "caller": watch.caller,
                        "called_at_ms": watch.called_at_ms,
                        "first_turn_at_ms": at,
                        "latency_ms": at - watch.called_at_ms,
                        "row_ms": row.and_then(|r| millis(&r.created_at)).map(|ms| ms - watch.called_at_ms),
                    }),
                )
                .map_err(|e| e.to_string())?;
            watch.first_turn_at_ms = Some(at);
            watch.latency_ms = Some(at - watch.called_at_ms);
        }
    }
    if let Some(latency) = watch.latency_ms {
        if watch.notified && !watch.followed_up {
            let body = follow_up_body(watch, &name, latency);
            crate::first_check::send_notice(runner, SENDER, &watch.caller, &body)?;
            watch.followed_up = true;
        }
        watch.closed = true;
        return Ok(());
    }
    let age = now.saturating_sub(watch.called_at_ms);
    if age >= HORIZON_MS {
        watch.closed = true;
        return Ok(());
    }
    if age < DEADLINE_MS || watch.notified {
        return Ok(());
    }
    let exit = (row.is_none() && watch.child_session.is_none())
        .then(|| watch.launch_short_id.as_deref())
        .flatten()
        .map(|short| pre_adopt_exit(&roster(), short));
    let (stage, evidence) = stage(watch, row, transcript.as_deref(), exit.as_deref());
    crate::first_check::send_notice(
        runner,
        SENDER,
        &watch.caller,
        &format!(
            "spawn {name}: no first turn {}m after the call. Stuck at {stage}: {evidence}. Inspect `fno agent session peek {name}`.",
            age / 60_000
        ),
    )?;
    watch.stage = Some(stage.to_string());
    watch.notified_age_ms = Some(age);
    watch.notified = true;
    Ok(())
}

/// The full session id of a live roster row that carries this watch's name.
/// Only a named launch can match: an unnamed one has nothing to key on, and a
/// pid-less row of a carries-pids listing is a dead session's last state.
fn roster_session(snapshot: &ClaudeAgentsSnapshot, watch: &Watch) -> Option<String> {
    let name = watch.name.as_deref()?;
    let (ClaudeAgentsSnapshot::Known { rows, .. } | ClaudeAgentsSnapshot::Unknown { rows, .. }) =
        snapshot;
    let carries_pids = snapshot.carries_pids();
    rows.iter()
        .filter(|r| r.name.as_deref() == Some(name) && r.has_live_process(carries_pids))
        .find_map(|r| r.session_id.clone())
}

/// What the harness roster says about a launch head that never adopted: the
/// terminal state it died in, a row with no process, or no row at all (the
/// session vanished before it left a trace). An unreadable listing proves
/// nothing, so it names no exit. The reading ends with the command that
/// prints the session's own last output.
fn pre_adopt_exit(snapshot: &ClaudeAgentsSnapshot, short: &str) -> String {
    let (ClaudeAgentsSnapshot::Known { rows, .. } | ClaudeAgentsSnapshot::Unknown { rows, .. }) =
        snapshot;
    let row = rows.iter().find(|r| {
        r.short_id == short
            || r.session_id
                .as_deref()
                .is_some_and(|s| s.starts_with(short))
    });
    let reading = match (snapshot, row) {
        (_, Some(r)) if r.state.as_deref().is_some_and(crate::claude_roster::is_terminal_roster_state) => {
            format!("The roster shows it exited in state {}", r.state.as_deref().unwrap_or(""))
        }
        (_, Some(r)) if !r.has_live_process(snapshot.carries_pids()) => {
            "The roster shows a row with no live process, so it exited".to_string()
        }
        (_, Some(r)) => format!(
            "The roster shows it still running (state {}), so it has not adopted",
            r.state.as_deref().unwrap_or("unknown")
        ),
        (ClaudeAgentsSnapshot::Known { .. }, None) => {
            "The roster holds no row for it, so the session exited before it adopted".to_string()
        }
        _ => "The roster could not be read, so the exit is unproven. The worker may have died at boot".to_string(),
    };
    format!("{reading}. Read its last output with `claude logs {short}`")
}

/// The furthest stage the world proves, with the reading that proves it.
fn stage(
    watch: &Watch,
    row: Option<&RegistryEntry>,
    transcript: Option<&Path>,
    exit: Option<&str>,
) -> (&'static str, String) {
    if let Some(sid) = watch.child_session.as_deref() {
        let short: String = sid.chars().take(8).collect();
        if let Some(error) = transcript.and_then(synthetic_error) {
            return (
                "first prompt",
                format!("session {short} started, but its assistant rows since the call are synthetic: {error}"),
            );
        }
        let seen = if transcript.is_some() {
            "Its transcript holds no assistant line yet"
        } else {
            "No transcript is found for it yet"
        };
        return ("first prompt", format!("session {short} started. {seen}"));
    }
    if let Some(row) = row {
        return (
            "harness boot",
            format!(
                "worker row {} exists ({:?}) with no harness session id",
                row.name, row.status
            ),
        );
    }
    if let Some(short) = &watch.launch_short_id {
        return (
            "adopt",
            format!(
                "launch head {short} was printed, but no SessionStart adopt and no live process followed. {}",
                exit.unwrap_or("The worker may have died at boot")
            ),
        );
    }
    if let Some(name) = &watch.name {
        let root = crate::claims::global_claims_root();
        let (held, _) = crate::claims::status(&format!("worker:{name}"), root.as_deref());
        if held == crate::claims::ClaimState::Live {
            return (
                "launch",
                format!("the gate admitted it (worker:{name} held) and no worker row exists yet"),
            );
        }
    }
    (
        "gate",
        "no worker row and no gate admission held. A refused or abandoned call reads the same"
            .into(),
    )
}

/// The transcript's tail as lossy UTF-8. A resumed transcript holds the prior
/// run's turns, and its new rows sit at the end, so every read takes the tail.
fn tail_text(path: &Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    const TAIL: u64 = 16 * 1024 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A turn a model produced. A synthetic assistant row is the harness's own
/// error text (a model it cannot serve), never a turn; counting one closed
/// the watch on a spawn that died at its first prompt.
fn is_model_turn(row: &Value) -> bool {
    crate::first_check::is_assistant(row)
        && row.pointer("/message/model").and_then(Value::as_str) != Some("<synthetic>")
}

/// The text of the last synthetic assistant row, folded for the notice door
/// (semicolons to periods, em-dashes to hyphens, newlines to spaces, 25 words
/// at most): the model error a first-prompt death leaves behind. A refused
/// notice body is dropped and read as sent, so an unfolded quote could
/// swallow the very word this notice exists to carry.
fn synthetic_error(path: &Path) -> Option<String> {
    let last = tail_text(path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| {
            crate::first_check::is_assistant(row)
                && row.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>")
        })
        .next_back()?;
    let content = last.pointer("/message/content")?;
    let text = match content {
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.pointer("/text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        Value::String(text) => text.clone(),
        _ => String::new(),
    };
    let text = text
        .replace(['\n', '\r'], " ")
        .replace(';', ".")
        .replace('\u{2014}', "-")
        .trim()
        .to_string();
    let mut words: Vec<&str> = text.split_whitespace().take(25).collect();
    let truncated = words.len() == 25 && text.split_whitespace().count() > 25;
    if truncated {
        words.push("...");
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// The first model turn stamped at or after the call; a row with no stamp
/// reads as now.
fn first_turn(path: &Path, since: i64, now: i64) -> Option<i64> {
    tail_text(path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| is_model_turn(row))
        .map(|row| {
            row.get("timestamp")
                .and_then(Value::as_str)
                .and_then(millis)
                .unwrap_or(now)
        })
        .find(|at| *at >= since)
}

#[cfg(test)]
#[path = "spawn_watch_tests.rs"]
mod tests;
