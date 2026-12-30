//! Load attribution for the machine arm: the fleet-vs-outside split, the
//! outside-load ask, and the concurrency budget guess.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use crate::pid::Pid;
use serde_json::Value;

use crate::census::ProcRow;
use crate::loop_runtime::Journal;
use crate::priority_band::{
    pid_is_gone, Band, Bands, LiveBands, REASON_RESTORE, REASON_SERVER, REASON_USER,
};
use crate::question_intake::IntakeRequest;

const CODEX_SERVER: &str = "codex app server";
const OPENCODE_SERVER: &str = "opencode server";
const FNO_DAEMON: &str = "fno daemon";
const MUX_SERVER: &str = "mux server";
const CLAUDE_DAEMON: &str = "claude daemon";
const SHARED_PID: &str = "one pid, several agents";

/// The server kind a command line names, for a server with no pid record.
fn server_kind(command: &str) -> Option<&'static str> {
    let mut words = command.split_whitespace();
    let program = words.next()?;
    let binary = program.rsplit('/').next().unwrap_or("");
    let args: Vec<_> = words.collect();
    if binary.starts_with("codex") && args.contains(&"app-server") {
        Some(CODEX_SERVER)
    } else if binary == "opencode" && args.contains(&"serve") {
        Some(OPENCODE_SERVER)
    } else if binary == "fno"
        && (args.starts_with(&["--server"]) || args.starts_with(&["mux", "server"]))
    {
        Some(MUX_SERVER)
    } else if (binary == "claude" || program.contains("/claude/versions/"))
        && args.starts_with(&["daemon", "run"])
    {
        Some(CLAUDE_DAEMON)
    } else {
        None
    }
}

/// Every server many workers run in. A pid record names its server first, then
/// the command line, then a pid that more than one registry row carries.
fn classify_servers(
    recorded: &[(u32, &'static str)],
    row_pids: &[u32],
    table: &[ProcRow],
) -> BTreeMap<u32, &'static str> {
    let mut servers: BTreeMap<u32, &'static str> = recorded.iter().copied().collect();
    for row in table {
        if let Some(kind) = server_kind(&row.command) {
            servers.entry(row.pid).or_insert(kind);
        }
    }
    let mut seen = HashSet::new();
    for pid in row_pids {
        if !seen.insert(pid) {
            servers.entry(*pid).or_insert(SHARED_PID);
        }
    }
    servers
}

pub(crate) fn shared_servers(
    home: &crate::paths::AgentsHome,
    table: &[ProcRow],
    daemon: Option<u32>,
) -> BTreeMap<u32, &'static str> {
    let snapshot: BTreeSet<u32> = table.iter().map(|row| row.pid).collect();
    let (codex, _) = crate::footprint_cause::codex_app_server_serve(&snapshot);
    let opencode = crate::footprint_cause::live_shared_serve_root_pids(&snapshot)
        .map(|(pids, _)| pids)
        .unwrap_or_default();
    let recorded: Vec<(u32, &'static str)> = codex
        .into_iter()
        .map(|pid| (pid, CODEX_SERVER))
        .chain(opencode.into_iter().map(|pid| (pid, OPENCODE_SERVER)))
        .chain(daemon.map(|pid| (pid, FNO_DAEMON)))
        .collect();
    let mut warnings = Vec::new();
    let row_pids: Vec<u32> = crate::spawn_gate::live_rows(&home.registry_json(), &mut warnings)
        .into_iter()
        .filter_map(|row| row.pid)
        .collect();
    classify_servers(&recorded, &row_pids, table)
}

/// `automatic` holds every process that still needs a lift: what an older
/// build lowered, and any lift that failed.
#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct RunawayPriorities {
    automatic: Vec<(u32, u64)>,
    user_selected: Vec<(u32, u64)>,
}

impl RunawayPriorities {
    fn preserve_user_choice(&mut self, key: (u32, u64)) {
        self.automatic.retain(|entry| *entry != key);
        if !self.user_selected.contains(&key) {
            self.user_selected.push(key);
        }
    }
}

fn runaway_path() -> PathBuf {
    crate::machine_watch::brake_path().with_file_name("machine-runaway-priorities.json")
}

fn read_runaway() -> std::io::Result<RunawayPriorities> {
    match std::fs::read(runaway_path()) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(RunawayPriorities::default())
        }
        Err(error) => Err(error),
    }
}

fn write_runaway(state: &RunawayPriorities) -> std::io::Result<()> {
    let path = runaway_path();
    let temp = path.with_extension("tmp");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        &temp,
        serde_json::to_vec(state).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(temp, path)
}

fn with_descendants(table: &[ProcRow], pid: u32) -> Vec<u32> {
    let mut tree = crate::census::descendants(table, pid);
    tree.push(pid);
    tree
}

/// Lift what the record owes and every shared server found in the band, one
/// pid at a time, because a lift does not reach children.
///
/// The children of a Codex or opencode server are worker commands, so a low
/// one is lifted even when its server is not low. Another server's children
/// can hold a process that the user lowered by hand, so they are lifted only
/// with the server.
fn lift_pass(
    state: &mut RunawayPriorities,
    servers: &BTreeMap<u32, &'static str>,
    table: &[ProcRow],
    bands: &mut impl Bands,
) {
    state.user_selected.retain(|(pid, birth)| {
        !servers.contains_key(pid)
            && match bands.birth(*pid) {
                Some(actual) => actual == *birth,
                None => !bands.gone(*pid),
            }
    });
    let chosen: HashSet<u32> = state
        .user_selected
        .iter()
        .flat_map(|(pid, _)| with_descendants(table, *pid))
        .collect();
    let mut wanted: BTreeMap<u32, &'static str> = BTreeMap::new();
    for (pid, recorded) in std::mem::take(&mut state.automatic) {
        match bands.birth(pid) {
            Some(actual) if actual == recorded => {
                for pid in with_descendants(table, pid) {
                    wanted.insert(pid, REASON_RESTORE);
                }
            }
            Some(_) => {}
            None if bands.gone(pid) => {}
            None => state.automatic.push((pid, recorded)),
        }
    }
    for (pid, kind) in servers {
        let runs_commands = matches!(*kind, CODEX_SERVER | OPENCODE_SERVER);
        if runs_commands || bands.band(*pid) == Band::Outside {
            for pid in with_descendants(table, *pid) {
                wanted.entry(pid).or_insert(REASON_SERVER);
            }
        }
    }
    for (pid, reason) in wanted {
        if chosen.contains(&pid) && !servers.contains_key(&pid) {
            continue;
        }
        let Some(birth) = bands.birth(pid) else {
            continue;
        };
        let owed = match bands.band(pid) {
            Band::Clean | Band::Itself => false,
            Band::Outside => !bands.lift(pid, birth, reason),
            Band::Unreadable => true,
        };
        if owed {
            state.automatic.push((pid, birth));
        }
    }
}

/// The lift half of every machine tick, whatever its verdict. An unreadable
/// record still lets the servers be lifted, and is left as it is.
pub(crate) fn lift_background_band(home: &crate::paths::AgentsHome, journal: &Journal) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (table, _) = crate::census::process_table();
    let servers = shared_servers(home, &table, Some(std::process::id()));
    let previous = read_runaway();
    let mut state = match &previous {
        Ok(state) => state.clone(),
        Err(error) => {
            tracing::warn!(%error, "priority record is unreadable");
            RunawayPriorities::default()
        }
    };
    lift_pass(&mut state, &servers, &table, &mut LiveBands { journal });
    if previous.is_ok_and(|previous| previous != state) {
        if let Err(error) = write_runaway(&state) {
            tracing::warn!(%error, "priority record write failed");
        }
    }
}

/// Record the user's choice before it is acted on. `None` when it could not
/// be recorded.
fn preserve_user_demotions(pids: &[u32]) -> Option<Vec<(u32, u64)>> {
    let mut state = read_runaway().ok()?;
    let mut chosen = Vec::new();
    for pid in pids {
        let Some(birth) = crate::daemon::process_start_time(*pid) else {
            if pid_is_gone(*pid) {
                continue;
            }
            return None;
        };
        state.preserve_user_choice((*pid, birth));
        chosen.push((*pid, birth));
    }
    write_runaway(&state).is_ok().then_some(chosen)
}

/// The arm's pending-ask file name, placed by the same layout rule as the
/// brake file.
pub const MACHINE_LOAD_ASK_NAME: &str = "machine-load-ask.json";

/// The arm's pending ask, one file next to the brake: which question is
/// open, the groups an answer would act on, and the pids a pause holds.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PendingAsk {
    pub qid: Option<String>,
    pub kind: String,
    pub groups: Vec<StoredGroup>,
    pub paused_pids: Vec<(u32, u64)>,
    pub asked_at: u64,
    pub applied: Vec<String>,
    pub declined: Option<u64>,
}

/// One outside group as stored across ticks: the name an answer names, the
/// evidence the question showed, and the pids it held at ask time.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StoredGroup {
    pub name: String,
    pub cpu_pct: f64,
    pub rss_kb: u64,
    pub bundle: bool,
    pub pids: Vec<u32>,
}

/// Whose load the machine is in, from the footprint payload's admission split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadSource {
    Fleet,
    Outside,
}

/// Fleet when the split is unreadable (today's path: the brake holds) or
/// the fleet holds at least half the measured CPU; outside otherwise.
pub fn classify(split: Option<(f64, f64)>) -> LoadSource {
    match split {
        None => LoadSource::Fleet,
        Some((fleet, machine)) => {
            if fleet * 2.0 >= machine {
                LoadSource::Fleet
            } else {
                LoadSource::Outside
            }
        }
    }
}
/// One outside consumer group: the top three CPU groups that are not the
/// fleet's, with summed CPU, memory, and pids.
#[derive(Debug, Clone)]
pub struct OutsideGroup {
    pub name: String,
    pub cpu_pct: f64,
    pub rss_kb: u64,
    pub bundle: bool,
    pub pids: Vec<u32>,
}

/// The app name a command belongs to, when the command is an app-bundle
/// process itself: the bundle's executable region (`.app/Contents/`) names
/// the app, and only when the bundle path is the command's own path (a
/// " /" before the match is an argument path, so a reader of a file inside
/// X.app stays itself).
fn app_bundle(command: &str) -> Option<String> {
    let idx = command.find(".app/Contents/")?;
    let before = &command[..idx];
    (!before.contains(" /")).then(|| before.rsplit('/').next().unwrap_or(before).to_string())
}

/// The group label for a process command: the app name for a bundle
/// process, else the argv0 basename.
fn app_group_name(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or("");
    // A bundle path named by an argument is not this process's app: its
    // words would leave as the group name.
    let own_bundle = first.starts_with('/')
        && (first.contains(".app/") || !std::path::Path::new(first).is_file());
    app_bundle(command)
        .filter(|_| own_bundle)
        .unwrap_or_else(|| crate::footprint_cause::program_name(command))
}

/// The group label parts: the argv0 basename of a command line.
fn argv0_basename(command: &str) -> &str {
    command
        .split_whitespace()
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
}

/// The top three CPU groups NOT owned by the fleet: not in `fleet_pids`,
/// and not descended from a process whose argv0 basename starts with `fno`.
pub fn outside_groups(procs: &[ProcRow], fleet_pids: &HashSet<u32>) -> Vec<OutsideGroup> {
    let mut owned = fleet_pids.clone();
    for row in procs {
        if argv0_basename(&row.command).starts_with("fno") {
            owned.insert(row.pid);
        }
    }
    // Close over descendants: one pass per level until nothing new joins.
    let mut changed = true;
    while changed {
        changed = false;
        for row in procs {
            if !owned.contains(&row.pid) && owned.contains(&row.ppid) {
                owned.insert(row.pid);
                changed = true;
            }
        }
    }
    let mut groups: BTreeMap<String, OutsideGroup> = BTreeMap::new();
    for row in procs {
        if owned.contains(&row.pid) || row.pid == 0 {
            continue;
        }
        let bundle = app_bundle(&row.command).is_some();
        let name = app_group_name(&row.command);
        let entry = groups.entry(name.clone()).or_insert_with(|| OutsideGroup {
            name,
            cpu_pct: 0.0,
            rss_kb: 0,
            bundle: false,
            pids: Vec::new(),
        });
        entry.cpu_pct += row.cpu_pct;
        entry.rss_kb += row.rss_kb;
        entry.bundle |= bundle;
        entry.pids.push(row.pid);
    }
    let mut out: Vec<OutsideGroup> = groups.into_values().collect();
    out.sort_by(|a, b| {
        b.cpu_pct
            .partial_cmp(&a.cpu_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out.truncate(3);
    out
}
/// Where the pending ask lives, placed by the same layout rule as the
/// brake file: `FNO_MACHINE_LOAD_ASK` overrides the full path.
pub fn ask_path() -> PathBuf {
    if let Some(v) = std::env::var_os("FNO_MACHINE_LOAD_ASK").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| std::ffi::OsString::from("."));
    crate::state_layout::place(&PathBuf::from(home).join(".fno"), MACHINE_LOAD_ASK_NAME)
}

/// The pending ask, `None` when absent or unreadable (a malformed file
/// holds nothing and asks nothing twice).
pub fn pending_ask() -> Option<PendingAsk> {
    let text = std::fs::read_to_string(ask_path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// The file is the only cross-tick state this module owns; a failed write
/// costs the ask, never the arm.
fn write_pending(pending: &PendingAsk) {
    if let Ok(text) = serde_json::to_string(pending) {
        let _ = std::fs::write(ask_path(), text);
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}
/// The outside-load question the arm files: what each top group is doing
/// (CPU and memory), why fno will not brake itself, and the recommendation
/// to leave it alone unless fno is slow.
pub fn outside_question(groups: &[StoredGroup]) -> IntakeRequest {
    let evidence: Vec<String> = groups
        .iter()
        .map(|g| {
            format!(
                "{}: {}% CPU, {} GB memory",
                g.name,
                g.cpu_pct as u64,
                g.rss_kb / (1024 * 1024)
            )
        })
        .collect();
    let question = format!(
        "The machine is loaded but fno holds only a small share of the CPU, so fno will not brake itself. Top outside load: {}. Recommendation: leave it alone unless fno is slow. What should fno do?",
        evidence.join("; ")
    );
    let mut options = Vec::new();
    for g in groups.iter().take(2) {
        options.push(format!("quit {}", g.name));
        options.push(format!("pause {}", g.name));
        options.push(format!("lower priority of {}", g.name));
    }
    options.push("leave everything alone".to_string());
    IntakeRequest {
        permission_hold: false,
        question,
        template: false,
        ask: None,
        options,
        blocks: Vec::new(),
        node: None,
        // Machine-asked rows serve this project's own operation.
        audience: Some("internal".to_string()),
        why: None,
        job: Vec::new(),
        subject: Some("machine-load".to_string()),
        session_id: Some("machine_watch".to_string()),
        harness: None,
        cwd: None,
        asker: Some("machine_watch".to_string()),
        laws: Vec::new(),
        rung: None,
        storage_root: PathBuf::from("."),
        index_path: None,
        journal_path: None,
        display_name: None,
        render_cap: None,
        op: None,
        event: None,
        images: Vec::new(),
        screens_dir: None,
    }
}

/// Filing the ask through the intake's subject dedup: one open
/// `machine-load` question, whatever the tick count. Stashes the qid and
/// the groups, and returns true when a NEW question went out.
pub fn file_outside_question(
    home: &crate::paths::AgentsHome,
    cwd: &std::path::Path,
    groups: Vec<StoredGroup>,
) -> bool {
    let mut req = outside_question(&groups);
    req.journal_path = Some(crate::paths::space_dir(cwd).join("events.jsonl"));
    req.index_path = Some(crate::provider_cap::questions_path(home));
    let answer = crate::question_intake::run_intake(&req, home);
    // A dedup names the still-open question: adopt its id so the file
    // tracks the live ask instead of dropping it.
    let qid = answer.qid.clone().or(answer.open_id.clone());
    match qid {
        Some(qid) => {
            let paused = pending_ask()
                .filter(|p| p.kind == "outside-load")
                .map(|p| p.paused_pids)
                .unwrap_or_default();
            write_pending(&PendingAsk {
                qid: Some(qid),
                kind: "outside-load".to_string(),
                groups,
                paused_pids: paused,
                asked_at: now_secs(),
                applied: Vec::new(),
                declined: None,
            });
            true
        }
        None => false,
    }
}
/// The pids a group name holds NOW, from a fresh table. A recorded pid
/// whose start time changed is a recycled pid: skipped, never signalled.
fn pids_for_group(name: &str, recorded: &[(u32, u64)]) -> Vec<u32> {
    let (table, _) = crate::census::process_table_ps();
    table
        .iter()
        .filter(|row| app_group_name(&row.command) == name)
        .filter(|row| {
            !recorded.iter().any(|(rp, rb)| {
                *rp == row.pid && crate::daemon::process_start_time(row.pid) != Some(*rb)
            })
        })
        .map(|row| row.pid)
        .collect()
}

/// One answered outside-load option, acted on. Re-resolves the group's
/// pids at apply time; records the answer as applied so the arm never
/// acts on it twice. Returns the outcome line for the tick detail. `fleet` is
/// never signalled or lowered: the ask is about load that is not fno's, and a
/// name such as `codex` also matches the shared server.
pub(crate) fn apply_answer(
    answer: &str,
    pending: &mut PendingAsk,
    fleet: &HashSet<u32>,
    journal: &Journal,
) -> String {
    let text = answer.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("leave everything alone") {
        return "left alone".to_string();
    }
    let (action, name) = if let Some(rest) = text.strip_prefix("quit ") {
        ("quit", rest)
    } else if let Some(rest) = text.strip_prefix("pause ") {
        ("pause", rest)
    } else if let Some(rest) = text.strip_prefix("lower priority of ") {
        ("demote", rest)
    } else {
        return format!("unrecognized answer: {text}");
    };
    let Some(group) = pending.groups.iter().find(|g| g.name == name) else {
        return format!("group gone from the ask: {name}");
    };
    let recorded: Vec<(u32, u64)> = pending
        .paused_pids
        .iter()
        .map(|(pid, birth)| (*pid, *birth))
        .collect();
    let (skipped, pids): (Vec<u32>, Vec<u32>) = pids_for_group(name, &recorded)
        .into_iter()
        .partition(|pid| fleet.contains(pid));
    let skipped = match skipped.len() {
        0 => String::new(),
        count => format!("; skipped {count} fleet process(es)"),
    };
    match action {
        "quit" => {
            if group.bundle {
                let script = format!("tell application \"{}\" to quit", name);
                let _ = std::process::Command::new("osascript")
                    .args(["-e", &script])
                    .output_bounded(LOCAL_SECS);
                return format!("quit {name}");
            }
            for pid in pids {
                if let Some(pid) = Pid::new(pid) {
                    pid.signal(libc::SIGTERM);
                }
            }
            format!("quit {name}{skipped}")
        }
        "pause" => {
            for pid in pids {
                let birth = crate::daemon::process_start_time(pid).unwrap_or(0);
                if let Some(pid) = Pid::new(pid) {
                    pid.signal(libc::SIGSTOP);
                }
                pending.paused_pids.push((pid, birth));
            }
            format!("paused {name}{skipped}")
        }
        _ => {
            let Some(chosen) = preserve_user_demotions(&pids) else {
                return format!("could not record priority choice for {name}");
            };
            for (pid, birth) in chosen {
                crate::priority_band::lower(journal, pid, birth, REASON_USER);
            }
            format!("lowered priority of {name}{skipped}")
        }
    }
}

/// Every pid an outside-load answer must leave alone.
fn fleet_pids(home: &crate::paths::AgentsHome) -> HashSet<u32> {
    let (table, _) = crate::census::process_table();
    let roots = crate::session_cost::session_roots(home, &table);
    let mut fleet = crate::session_cost::owned_pids(&table, &roots);
    fleet.extend(shared_servers(home, &table, Some(std::process::id())).into_keys());
    fleet
}

/// The answer fold for one arm tick: every fresh answer for the pending
/// qid, applied once (the applied list rides the pending file).
pub(crate) fn poll_answers(
    home: &crate::paths::AgentsHome,
    cwd: &std::path::Path,
    journal: &Journal,
) -> Option<String> {
    let mut pending = pending_ask()?;
    let qid = pending.qid.clone()?;
    let raw = journals_raw(home, cwd);
    let answers = crate::attention::answered(&raw, now_secs());
    let mut outcome = String::new();
    let mut retry = false;
    for a in answers.iter().filter(|a| a.id == qid) {
        if pending.applied.iter().any(|ap| ap == &a.at) {
            continue;
        }
        let line = if pending.kind == "budget" {
            let value = a
                .answer
                .rsplit(' ')
                .next()
                .and_then(|word| word.parse::<u32>().ok());
            apply_budget_answer(&a.answer, value, &mut pending)
        } else {
            apply_answer(&a.answer, &mut pending, &fleet_pids(home), journal)
        };
        if line.starts_with("could not record priority choice for ") {
            retry = true;
        } else {
            pending.applied.push(a.at.clone());
        }
        if !outcome.is_empty() {
            outcome.push_str("; ");
        }
        outcome.push_str(&line);
    }
    if outcome.is_empty() {
        return None;
    }
    if pending.kind == "outside-load" && !retry {
        // The ask is done; the file stays only for the pause bookkeeping.
        pending.qid = None;
    }
    write_pending(&pending);
    Some(outcome)
}

/// The first calm tick resumes what a pause held: SIGCONT to the recorded
/// pids whose start time still matches; every entry then clears, since a
/// recycled pid must never be continued later.
pub fn resume_paused() -> Option<String> {
    let mut pending = pending_ask()?;
    if pending.paused_pids.is_empty() {
        return None;
    }
    let mut resumed = 0;
    for (pid, birth) in pending.paused_pids.iter() {
        if crate::daemon::process_start_time(*pid) == Some(*birth) {
            if let Some(pid) = Pid::new(*pid) {
                pid.signal(libc::SIGCONT);
            }
            resumed += 1;
        }
    }
    let live = resumed;
    pending.paused_pids.clear();
    write_pending(&pending);
    (live > 0).then(|| format!("resumed {live} paused pid(s)"))
}

/// The raw journal text the answer fold reads: the same three stores
/// `needs.rs` folds, read whole (the fold filters by row kind itself).
fn journals_raw(home: &crate::paths::AgentsHome, cwd: &std::path::Path) -> String {
    let fno_dir = home
        .root()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".fno"));
    let mut raw = String::new();
    for path in crate::needs::question_journals(&fno_dir, cwd) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            raw.push_str(&text);
            if !text.ends_with('\n') {
                raw.push('\n');
            }
        }
    }
    raw
}
/// The concurrency budget guess: how many sessions this machine holds, from
/// cores, memory, and this tick's own session costs.
#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    pub max_live: u32,
    pub leads: u32,
    pub workers: u32,
    pub per_session_gb: f64,
    pub per_session_cores: f64,
    pub basis: &'static str,
}

/// The 75th percentile of a column, nearest-rank.
fn percentile75(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((values.len() as f64) * 0.75).ceil() as usize;
    let idx = idx.clamp(1, values.len());
    Some(values[idx - 1])
}

/// The budget: per-session cost is the p75 of this tick's own session rows
/// when there are at least three, else the band defaults. Memory headroom
/// reserves max(8 GB, a quarter of the machine) before dividing.
pub fn budget(cores: Option<f64>, total_mem_gb: Option<f64>, sessions: Option<&Value>) -> Budget {
    let rows: Vec<(f64, f64)> = sessions
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((row.get("rss_mb")?.as_f64()?, row.get("cpu_pct")?.as_f64()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let (per_session_gb, per_session_cores, basis) = if rows.len() >= 3 {
        let (gbs, cpus): (Vec<f64>, Vec<f64>) = rows.iter().map(|(g, c)| (*g, *c)).unzip();
        (
            percentile75(gbs).unwrap_or(2457.6) / 1024.0,
            percentile75(cpus).unwrap_or(0.5),
            "measured p75",
        )
    } else {
        (2.4, 0.5, "band default")
    };
    let cores = cores.unwrap_or(8.0);
    let total_mem_gb = total_mem_gb.unwrap_or(32.0);
    let reserve_gb = 8.0_f64.max(total_mem_gb / 4.0);
    let by_mem = ((total_mem_gb - reserve_gb) / per_session_gb).floor();
    let by_cpu = (cores / per_session_cores).floor();
    let max_live = 1_f64.max(by_mem.min(by_cpu)) as u32;
    let leads = 1_u32.max(((max_live as f64) / 5.0).round() as u32);
    Budget {
        max_live,
        leads,
        workers: max_live - leads,
        per_session_gb,
        per_session_cores,
        basis,
    }
}
/// The budget question, filed once while `agents.max_live` is unset and
/// not declined: its `yes` writes the config, its `no` never asks again
/// for this value.
pub fn file_budget_question(
    home: &crate::paths::AgentsHome,
    cwd: &std::path::Path,
    sample: &crate::machine_sample::MachineSample,
) -> bool {
    if crate::agents_config::resolve_agents_value(cwd, "max_live").is_some() {
        return false;
    }
    let b = budget(sample.cores, sample.total_mem_gb, sample.sessions.as_ref());
    if let Some(existing) = pending_ask() {
        if existing.declined == Some(b.max_live as u64) {
            return false;
        }
        // One pending-file slot: a live ask of either kind owns it, and a
        // dedup would only drop this one's qid.
        if existing.qid.is_some() {
            return false;
        }
    }
    let question = format!(
        "No concurrency cap is set. This machine measures {} cores and {} GB, so the band guess is max_live {} ({} leads + {} workers; {}). Set it as the cap?",
        sample.cores.map(|c| format!("{c:.0}")).unwrap_or_else(|| "?".into()),
        sample
            .total_mem_gb
            .map(|m| format!("{m:.0}"))
            .unwrap_or_else(|| "?".into()),
        b.max_live,
        b.leads,
        b.workers,
        b.basis
    );
    let req = IntakeRequest {
        permission_hold: false,
        question,
        template: false,
        ask: None,
        options: vec![
            format!("yes, set agents.max_live to {}", b.max_live),
            "no, keep the default".to_string(),
        ],
        blocks: Vec::new(),
        node: None,
        // Machine-asked rows serve this project's own operation.
        audience: Some("internal".to_string()),
        why: None,
        job: Vec::new(),
        subject: Some("concurrency-budget".to_string()),
        session_id: Some("machine_watch".to_string()),
        harness: None,
        cwd: None,
        asker: Some("machine_watch".to_string()),
        laws: Vec::new(),
        rung: None,
        storage_root: PathBuf::from("."),
        index_path: Some(crate::provider_cap::questions_path(home)),
        journal_path: Some(crate::paths::space_dir(cwd).join("events.jsonl")),
        display_name: None,
        render_cap: None,
        op: None,
        event: None,
        images: Vec::new(),
        screens_dir: None,
    };
    let answer = crate::question_intake::run_intake(&req, home);
    // A dedup names the still-open question: adopt its id so the answer
    // the user already gave can still be applied.
    let qid = answer.qid.clone().or(answer.open_id.clone());
    if let Some(qid) = qid {
        let pending = PendingAsk {
            qid: Some(qid),
            kind: "budget".to_string(),
            groups: Vec::new(),
            paused_pids: Vec::new(),
            asked_at: now_secs(),
            applied: Vec::new(),
            declined: None,
        };
        write_pending(&pending);
        return true;
    }
    false
}

/// The `yes` half of the budget ask: write the cap once through the same
/// binary the fleet configures with. The `no` half records the decline so
/// this value never asks again.
pub fn apply_budget_answer(answer: &str, value: Option<u32>, pending: &mut PendingAsk) -> String {
    let text = answer.trim();
    if text.starts_with("yes") {
        let Some(value) = value else {
            return "could not read the cap from the answer; the question stays open".into();
        };
        let bin = crate::scrape::fno_bin();
        let status = std::process::Command::new(&bin)
            .args(["config", "set", "agents.max_live", &value.to_string()])
            .status();
        match status {
            Ok(s) if s.success() => {
                pending.qid = None;
                return format!("set agents.max_live to {value}");
            }
            other => {
                return format!("config set failed ({other:?}); the question stays open");
            }
        }
    }
    if text.starts_with("no") {
        pending.declined = value.map(|v| v as u64);
        pending.kind = "budget-declined".to_string();
        return "keeping the default cap".to_string();
    }
    format!("unrecognized answer: {text}")
}
#[cfg(test)]
#[path = "machine_load_tests.rs"]
mod tests;
