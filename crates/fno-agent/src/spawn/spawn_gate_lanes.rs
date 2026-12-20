//! The provider-lane axes of the spawn gate : the per-provider live
//! count, the lead share, the registry schema guard and the account quota
//! lock, ported from the Python gate (`cli/src/fno/agents/spawn_gate.py`)
//! that this gate replaces.
//!
//! Fail-closed is the contract here, unlike the global guards: the module
//! doc in `spawn_gate.rs` lets a RAM floor or a slot count fail OPEN because
//! the gate must never brick spawning, but an UNREADABLE LANE COUNT is a
//! refusal, never a zero — assuming an empty lane oversubscribes a shared
//! account, which is the harm the provider cap exists to prevent.

use crate::harness::Harness;
use std::collections::HashSet;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::agents_config;
use crate::claims::{self, ClaimState, PidProbe};
use crate::claude_roster::ClaudeRoster;
use crate::spawn_gate::status_is_liveish;
use crate::state::{load_registry, RegistryEntry};
use crate::AgentStatus;

// ponytail: fixed 5-hour hold matches the vendor window in the measured 429;
// upgrade is parsing the window length from the excerpt.
const UNKNOWN_RESET_HOLD_S: i64 = 5 * 3600;

/// The penalty window the quota ruling names: a usage-limit 429 also drops
/// the lane cap by 2 for the 5-hour window that follows the recorded one,
/// so the refilled pool is not drained flat again the moment it unlocks.
const QUOTA_PENALTY_WINDOW_S: f64 = 5.0 * 3600.0;

/// Pane-probe wall-clock budget: the shared mux subprocess bound
/// (mux_spawn._MUX_SUBPROCESS_TIMEOUT_S).
const PANE_PROBE_BUDGET: Duration = Duration::from_secs(30);

/// The coerced per-provider lane caps. The legacy `max_lanes` spelling is
/// lifted to `provider_limits` by the config loader and is not read here;
/// malformed input restores the shared-account default, while an explicit
/// empty table disables all caps.
/// `Some(0)` is a closed lane: every live count is at the cap, so the gate
/// refuses each spawn. `None` is the uncapped lane.
pub(crate) fn provider_lane_caps(config_cwd: &Path) -> BTreeMap<String, Option<usize>> {
    let raw = agents_config::config_lookup(config_cwd, &["agents", "provider_limits"]);
    let mut caps = match raw {
        Some(raw) => coerce_provider_lane_caps(&raw).unwrap_or_else(built_in_provider_lane_caps),
        None => built_in_provider_lane_caps(),
    };
    // A server's own `limits.lanes` caps it when no explicit row does: every
    // harness's lane counts under the server name, so one number covers
    // claude, codex and opencode workers on it.
    for (server, record) in crate::provider_route::providers(config_cwd) {
        if let Some(lanes) = record.decl.limits.lanes {
            caps.entry(server)
                .or_insert_with(|| usize::try_from(lanes).ok());
        }
    }
    caps
}

pub(crate) fn provider_lanes_cap(config_cwd: &Path, provider: &str) -> Option<usize> {
    provider_lane_caps(config_cwd)
        .get(provider)
        .copied()
        .flatten()
}

/// The zai tokens one day may spend: the GLM V2 weekly cap is about 1.87B
/// tokens, so 250M a day holds the week with a margin.
const ZAI_DAILY_TOKEN_BUDGET: u64 = 250_000_000;

/// The tokens one zai lane burned in a day, measured on Dec 1-2: 1.63B over
/// two days at eight lanes. It predates the 150K compact trigger, so it is an
/// upper bound; re-measure before lowering it.
const ZAI_LANE_TOKENS_PER_DAY: u64 = 100_000_000;

/// The built-in zai lane width: the lanes that fit the daily budget (2).
/// `agents.provider_limits.zai.lanes` raises it, and the meter read in
/// `check_lane_meter` stops dispatch when the vendor's own windows run low.
const ZAI_DEFAULT_LANES: usize = (ZAI_DAILY_TOKEN_BUDGET / ZAI_LANE_TOKENS_PER_DAY) as usize;

fn built_in_provider_lane_caps() -> BTreeMap<String, Option<usize>> {
    BTreeMap::from([("zai".to_string(), Some(ZAI_DEFAULT_LANES))])
}

fn coerce_provider_lane_caps(raw: &toml::Value) -> Option<BTreeMap<String, Option<usize>>> {
    let table = raw.as_table()?;
    let mut caps = BTreeMap::new();
    for (provider, budget) in table {
        if !valid_provider_name(provider) {
            return None;
        }
        let lanes = if let Some(value) = budget.as_integer() {
            Some(lane_cap(value)?)
        } else if let Some(dimensions) = budget.as_table() {
            if dimensions
                .keys()
                .any(|key| !matches!(key.as_str(), "lanes" | "subagents"))
            {
                return None;
            }
            let mut lanes = None;
            for (dimension, value) in dimensions {
                let value = value.as_integer()?;
                if dimension == "lanes" {
                    lanes = Some(lane_cap(value)?);
                } else if value < 1 {
                    return None;
                }
            }
            lanes
        } else {
            return None;
        };
        caps.insert(
            provider.clone(),
            lanes.or_else(|| (provider == "zai").then_some(ZAI_DEFAULT_LANES)),
        );
    }
    Some(caps)
}

fn lane_cap(value: i64) -> Option<usize> {
    usize::try_from(value).ok()
}

fn valid_provider_name(provider: &str) -> bool {
    let mut chars = provider.chars();
    matches!(chars.next(), Some('a'..='z'))
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

/// Read counts from the spawn-gate owner for every capped provider. Schema
/// refusals and unreadable counts stay explicit so route-slot fails closed.
pub(crate) fn vendor_lane_readings(config_cwd: &Path, registry_path: Option<&Path>) -> Value {
    let caps = provider_lane_caps(config_cwd);
    let mut warnings = Vec::new();
    let (questions_raw, watched, schema_error) = match registry_path {
        Some(path) => {
            let schema_error = check_registry_schema(path, &mut warnings).err().map(|_| {
                warnings
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "spawn-gate registry schema refused".to_string())
            });
            let questions = schema_error
                .is_none()
                .then(|| read_questions_journal(path, &mut warnings));
            let watched = schema_error
                .is_none()
                .then(|| watched_ids(path, &mut warnings))
                .unwrap_or_default();
            (questions, watched, schema_error)
        }
        None => (
            None,
            BTreeMap::new(),
            Some("fno registry home unavailable".to_string()),
        ),
    };
    let mut readings = vendor_lane_readings_from_caps(&caps, |provider| {
        let Some(path) = registry_path else {
            return Err("fno registry home unavailable".to_string());
        };
        if let Some(error) = &schema_error {
            return Err(error.clone());
        }
        provider_live_count_with_questions(
            path,
            provider,
            questions_raw.as_deref().unwrap_or_default(),
            &watched,
            None,
            &mut warnings,
        )
        .map(|reading| reading.count)
    });
    let states = crate::spawn::server_probe::server_states(
        config_cwd,
        caps.keys().map(String::as_str),
        &crate::spawn::server_probe::curl_reply,
    );
    if let Some(map) = readings.as_object_mut() {
        map.insert("server_states".into(), Value::Object(states));
    }
    readings
}

fn vendor_lane_readings_from_caps(
    caps: &BTreeMap<String, Option<usize>>,
    mut read_count: impl FnMut(&str) -> Result<usize, String>,
) -> Value {
    let mut vendor_caps = serde_json::Map::new();
    let mut vendor_counts = serde_json::Map::new();
    let mut vendor_count_errors = serde_json::Map::new();
    for (provider, cap) in caps {
        let Some(cap) = cap else { continue };
        vendor_caps.insert(provider.clone(), serde_json::json!(cap));
        match read_count(provider) {
            Ok(count) => {
                vendor_counts.insert(provider.clone(), serde_json::json!(count));
            }
            Err(error) => {
                vendor_count_errors.insert(provider.clone(), serde_json::json!(error));
            }
        }
    }
    serde_json::json!({
        "vendor_caps": vendor_caps,
        "vendor_counts": vendor_counts,
        "vendor_count_errors": vendor_count_errors,
    })
}

/// The `agents.provider_limits.<provider>.subagents` ceiling, or `None` when
/// the provider is uncapped. Mirrors `provider_lanes_cap`: a config that
/// never named a provider_limits table falls back to the built-in budget
/// table, exactly as Python's `provider_subagent_budget` fails open
/// (`config._BUILTIN_PROVIDER_BUDGETS`). The lead check-in reads it as the
/// blueprint-subagent ceiling; `None` reads as the default ceiling there.
pub(crate) fn provider_subagents_cap(config_cwd: &Path, provider: &str) -> Option<usize> {
    let subagents = match agents_config::config_lookup(config_cwd, &["agents", "provider_limits"]) {
        Some(table) => table
            .get(provider)
            .and_then(|budget| budget.get("subagents"))
            .and_then(|v| v.as_integer()),
        None => built_in_subagents(provider),
    };
    usize::try_from(subagents.unwrap_or(0))
        .ok()
        .filter(|subagents| *subagents >= 1)
}

/// The built-in budget table (`config._BUILTIN_PROVIDER_BUDGETS`): zai only.
fn built_in_subagents(provider: &str) -> Option<i64> {
    (provider == "zai").then_some(1)
}

// ---------------------------------------------------------------------------
// Pane liveness: one seam crossing, through the pane owner's own command
// ---------------------------------------------------------------------------

/// Exact pane liveness for a registry row's mux ref: `Ok(true/false)` decided,
/// `Err(())` when the mux could not answer (the caller refuses — unreadable is
/// not absent). Shells `fno mux pane wait` the way `mux_spawn._mux_pane_alive`
/// does: exit 12 = the pane exited, 0/11 = alive; anything else is ambiguous,
/// and the authoritative pane listing decides. An EMPTY listing is
/// undecidable, never "gone": only a listing naming at least one OTHER pane
/// proves the server answered with real content.
pub(crate) fn mux_pane_alive(session: &str, pane_id: u64) -> Result<bool, ()> {
    let code = match pane_probe_code(session, pane_id) {
        Some(code) => code,
        None => return Err(()),
    };
    match code {
        12 => return Ok(false),
        0 | 11 => return Ok(true),
        _ => {}
    }
    // Ambiguous exit: ask the listing. A listing that cannot be read or names
    // no pane at all is undecidable (None), never a death.
    let out = match run_with_budget(
        Command::new(crate::scrape::fno_bin())
            .args(["mux", "pane", "ls", "--server", session, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    ) {
        Some(out) => out,
        None => return Err(()),
    };
    if !out.status.success() {
        return Err(());
    }
    let rows: Value = match serde_json::from_slice(&out.stdout) {
        Ok(rows) => rows,
        Err(_) => return Err(()),
    };
    let rows = match rows.as_array() {
        Some(rows) if !rows.is_empty() => rows,
        _ => return Err(()),
    };
    Ok(!rows
        .iter()
        .any(|r| r.get("pane_id").and_then(Value::as_u64) == Some(pane_id)))
}

/// Run `fno mux pane wait` under the probe budget. `None` = the probe never
/// answered (spawn failure or deadline miss), which is undecidable.
fn pane_probe_code(session: &str, pane_id: u64) -> Option<i32> {
    let pane_id = pane_id.to_string();
    let mut cmd = Command::new(crate::scrape::fno_bin());
    cmd.args([
        "mux",
        "pane",
        "wait",
        "--server",
        session,
        &pane_id,
        "--timeout",
        "0",
    ])
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    run_with_budget(&mut cmd).map(|out| out.status.code().unwrap_or(-1))
}

/// Spawn a child, bound its whole run to `PANE_PROBE_BUDGET`, and reap it.
fn run_with_budget(cmd: &mut Command) -> Option<std::process::Output> {
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + PANE_PROBE_BUDGET;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Three-state pid liveness (the provider count refuses on undecidable)
// ---------------------------------------------------------------------------

/// `Ok(true)` alive, `Ok(false)` provably gone, `Err(())` undecidable — the
/// port of `spawn_gate._pid_alive`'s None: a denied inspection presents as an
/// undecided case, never as a decided death. When `recorded` carries the
/// row's `pid_start_time`, a live pid of a DIFFERENT incarnation (the pid was
/// recycled) reads as gone: the current start token is compared in the
/// registry's own units, as `daemon::pid_is_ours` does. An unreadable current
/// token against a recorded one is undecidable, never a silent count.
fn pid_liveness(pid: u32, recorded: Option<u64>) -> Result<bool, ()> {
    if pid <= 1 {
        return Ok(false);
    }
    match claims::probe_pid(pid as i32) {
        PidProbe::Created(_) => match recorded {
            None => Ok(true),
            Some(rec) => match crate::daemon::process_start_time(pid) {
                Some(now) => Ok(now == rec),
                None => Err(()),
            },
        },
        PidProbe::Absent => Ok(false),
        PidProbe::Refused => Err(()),
    }
}

/// One lane's count could not be proved: the probe's unknown verdict, with
/// the lane and the fault named.
#[derive(Debug)]
pub(crate) struct LaneFault {
    pub(crate) provider: String,
    pub(crate) error: String,
}

/// The requested bg short ids with a positive live roster marker. Fails closed
/// on an unreadable roster and on an undecidable incarnation
/// (`_provider_roster_live_short_ids`).
fn provider_roster_live_short_ids(wanted: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let roster =
        ClaudeRoster::load_default().map_err(|e| format!("claude roster unreadable: {e}"))?;
    let mut live = BTreeSet::new();
    let mut undecidable = BTreeSet::new();
    for worker in roster.workers_deduped() {
        let short = worker.short_id().to_string();
        if !wanted.contains(&short) {
            continue;
        }
        match worker.pid {
            None => {}
            Some(pid) => match pid_liveness(pid, None) {
                Ok(true) => {
                    live.insert(short);
                }
                Ok(false) => {}
                Err(()) => {
                    undecidable.insert(short);
                }
            },
        }
    }
    let unknown: Vec<String> = undecidable.difference(&live).cloned().collect();
    if !unknown.is_empty() {
        return Err(format!(
            "process incarnation unreadable for bg worker(s) {unknown:?}"
        ));
    }
    Ok(live)
}

// ---------------------------------------------------------------------------
// The provider count
// ---------------------------------------------------------------------------

/// A transcript quieter than this, on a row with an open operator question,
/// parks the row out of its provider lane count (the reaper's default quiet
/// grace).
const OPERATOR_WAIT_QUIET_S: u64 = 900;

/// Rows waiting on the operator: an open question they asked, and a transcript
/// quiet at least OPERATOR_WAIT_QUIET_S. Row name -> oldest open question id.
/// Only claude rows with a session id qualify; the transcript lookup is
/// claude-only. A question is open when an `operator_question` row carries its
/// id and no `operator_question_closed` row does. An unparsable line never
/// qualifies a row (the count's rule: an unreadable source never produces a
/// smaller number).
fn awaiting_operator(
    rows: &[&RegistryEntry],
    questions_raw: &str,
    transcript_age_s: impl Fn(&str) -> Option<u64>,
) -> BTreeMap<String, String> {
    let mut asks: Vec<(String, Option<String>, Option<String>)> = Vec::new(); // qid, session_id, asker
    let mut closed: HashSet<String> = HashSet::new();
    for line in questions_raw.lines() {
        if !line.contains("operator_question") {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        let data = val
            .get("data")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let Some(qid) = data.get("question_id").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "operator_question" => asks.push((
                qid.to_string(),
                data.get("session_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                data.get("asker")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            )),
            "operator_question_closed" => {
                closed.insert(qid.to_string());
            }
            _ => {}
        }
    }

    let mut waiting: BTreeMap<String, String> = BTreeMap::new();
    for row in rows {
        if row.harness_kind() != Harness::Claude {
            continue;
        }
        let Some(sid) = row.harness_session_id.as_deref() else {
            continue;
        };
        if sid.is_empty() {
            continue;
        }
        let short = sid.get(..8).unwrap_or(sid).to_lowercase();
        // File order is journal order, so the first OPEN ask is the oldest:
        // closed asks are filtered before the find, or a closed first question
        // would hide a newer open one.
        let Some((qid, _, _)) = asks
            .iter()
            .filter(|(qid, _, _)| !closed.contains(qid))
            .find(|(_, q_session, q_asker)| match q_session {
                Some(s) => s.eq_ignore_ascii_case(sid),
                None => q_asker
                    .as_deref()
                    .is_some_and(|a| a.to_lowercase() == short),
            })
        else {
            continue;
        };
        // The transcript lookup scans every project dir, so it runs only for
        // a row that has an open ask.
        if transcript_age_s(sid).is_some_and(|age| age >= OPERATOR_WAIT_QUIET_S) {
            waiting.insert(row.name.clone(), qid.clone());
        }
    }
    waiting
}

/// The raw questions journal beside the agents home (`<fno_dir>/questions.jsonl`,
/// the path `needs.rs` `default_sources` reads). Never fails: a missing journal
/// means no questions, and any other read error pushes one warning and means no
/// questions, so waiting workers stay counted.
pub(crate) fn read_questions_journal(registry_path: &Path, warnings: &mut Vec<String>) -> String {
    match registry_path.parent().and_then(Path::parent) {
        Some(fno_dir) => {
            let path = fno_dir.join("questions.jsonl");
            match crate::event_store::journal_text_checked(
                &path,
                &crate::event_store::EventQuery::of_types(crate::needs::QUESTION_TYPES),
            ) {
                Ok(text) => text,
                Err(e) => {
                    warnings.push(format!(
                        "operator questions unreadable ({e}); waiting workers counted"
                    ));
                    String::new()
                }
            }
        }
        None => String::new(),
    }
}

/// Transcript quiet in seconds for a claude session id; `None` when the
/// transcript cannot be found or its age cannot be read.
fn transcript_age_s(sid: &str) -> Option<u64> {
    let path = crate::claude_drive::find_transcript(sid)?;
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    std::time::SystemTime::now()
        .duration_since(modified)
        .ok()
        .map(|d| d.as_secs())
}

/// IO wrapper over `awaiting_operator`: reads the questions journal and
/// measures transcript quiet through the claude transcript lookup. Never
/// fails: an unreadable journal reads as no questions, so waiting workers
/// stay counted.
pub(crate) fn read_awaiting_operator(
    registry_path: &Path,
    rows: &[&RegistryEntry],
    warnings: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let raw = read_questions_journal(registry_path, warnings);
    awaiting_operator(rows, &raw, transcript_age_s)
}

/// One provider lane reading: the count the gate refuses on, the registry row
/// names it counted, the parked pairs it left out, and the slot claims it
/// counted. A claude row with an open operator question and a quiet
/// transcript holds its process and its slot but spends nothing on the lane,
/// so it stops counting against the provider cap.
#[derive(Debug)]
pub(crate) struct LaneReading {
    pub count: usize,
    pub counted: Vec<String>,
    pub parked: Vec<(String, String)>,
    /// The `(name, expires_at)` pairs of the slot claims the count included:
    /// the lane's held-by-claim share, reservations named.
    pub reserved: Vec<(String, i64)>,
    /// The pending launch records the count included: a dispatcher's record
    /// stands between the gate pass and the session report, where no row
    /// exists to count, so the record itself is the seat.
    pub launches: Vec<String>,
}

/// Count rows of ONE provider only when status and positive liveness agree
/// (the port of `spawn_gate.provider_live_count`). Every unreadable source is
/// an `Err`, never a zero.
pub(crate) fn provider_live_count(
    registry_path: &Path,
    provider: &str,
    redeemer: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<LaneReading, String> {
    let questions_raw = read_questions_journal(registry_path, warnings);
    let watched = watched_ids(registry_path, warnings);
    provider_live_count_with_questions(
        registry_path,
        provider,
        &questions_raw,
        &watched,
        redeemer,
        warnings,
    )
}

/// Registry rows currently parked on a `<watching>` wait: row identity ->
/// blocker. A worker that has pushed and waits on CI, a review, or the merge
/// slot holds no working seat - the settle and expiry arms own its resume. Its
/// first turn after the park takes the seat back.
/// An unreadable journal warns and means nobody parked (the count's rule: an
/// unreadable source never produces a smaller number).
pub(crate) fn watched_ids(
    registry_path: &Path,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, String> {
    const SEAT_WATCH_WINDOW_MS: i64 = 2 * 60 * 60 * 1000;
    let Some(home) = registry_path.parent().map(crate::paths::AgentsHome::at) else {
        return BTreeMap::new();
    };
    let now_ms = crate::watch_expiry::millis_now();
    let read = crate::watch_expiry::read_evidence_since(&home, now_ms, SEAT_WATCH_WINDOW_MS)
        .and_then(|evidence| {
            let hosts = crate::watch_expiry::host_facts(&home, now_ms)?;
            Ok((evidence, hosts))
        });
    let (evidence, hosts) = match read {
        Ok(read) => read,
        Err(error) => {
            warnings.push(format!(
                "watch idles unreadable ({error}); watched workers counted"
            ));
            return BTreeMap::new();
        }
    };
    let mut parked = crate::watch_expiry::watch_blockers(&evidence, &hosts);
    // A wait on a person has no watch row, and it holds no working seat either.
    match crate::park_sweep::idle_parks(&home, now_ms) {
        Ok(parks) => {
            parked.extend(
                parks
                    .into_iter()
                    .map(|park| (park.session_id, "person".into())),
            );
        }
        Err(error) => warnings.push(format!(
            "person parks unreadable ({error}); parked workers counted"
        )),
    }
    parked
}

/// The same count over a pre-read journal, so a caller counting MANY providers
/// (the lanes probe) reads the journal once instead of once per provider.
pub(crate) fn provider_live_count_with_questions(
    registry_path: &Path,
    provider: &str,
    questions_raw: &str,
    watched: &BTreeMap<String, String>,
    redeemer: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<LaneReading, String> {
    let registry =
        load_registry(registry_path).map_err(|e| format!("fno registry unreadable: {e}"))?;
    let live_rows: Vec<&RegistryEntry> = registry
        .entries
        .iter()
        .filter(|e| status_is_liveish(&e.status))
        .collect();

    // Rows minted without a provider stamp get ONE warning per (harness,
    // origin) shape; a hand-started (operator-origin) row can never carry the
    // stamp, so it is not the defect the warning names.
    let mut unattributed: std::collections::BTreeMap<(String, String), usize> = Default::default();
    for row in &live_rows {
        if row.provider.as_deref().is_some_and(|p| !p.is_empty()) {
            continue;
        }
        if row.origin.as_deref() == Some("operator") {
            continue;
        }
        let shape = (
            (!row.harness_name().is_empty())
                .then(|| row.harness_name().to_string())
                .unwrap_or_else(|| "unknown".into()),
            row.origin.clone().unwrap_or_else(|| "unknown".into()),
        );
        *unattributed.entry(shape).or_default() += 1;
    }
    for ((harness, origin), count) in &unattributed {
        warnings.push(format!(
            "{count} live row(s) were minted without a provider stamp (harness={harness}, origin={origin})"
        ));
    }

    let candidates: Vec<&RegistryEntry> = live_rows
        .iter()
        .copied()
        .filter(|row| row.provider.as_deref() == Some(provider))
        .collect();

    let waiting = awaiting_operator(&candidates, questions_raw, transcript_age_s);

    // Watch parks: a row whose session carries a current seat-wait watch
    // (`<watching>` on ci, review, or the merge slot) is idle until the
    // daemon wakes it, so its seat counts as free.
    let watch_parked: BTreeMap<&str, &str> = candidates
        .iter()
        .filter_map(|row| {
            let id = crate::watch_expiry::registry_session_id(row)?;
            watched.get(id).map(|b| (row.name.as_str(), b.as_str()))
        })
        .collect();

    let bg_short_ids: BTreeSet<String> = candidates
        .iter()
        .filter(|row| row.pid.is_none() && row.harness_kind() == Harness::Claude)
        .filter_map(|row| row.transport_short())
        .map(str::to_string)
        .collect();
    let bg_live = if bg_short_ids.is_empty() {
        BTreeSet::new()
    } else {
        provider_roster_live_short_ids(&bg_short_ids)?
    };

    let mut count = 0usize;
    let mut counted_names: Vec<String> = Vec::new();
    let mut parked: Vec<(String, String)> = Vec::new();

    for row in &candidates {
        if let Some(qid) = waiting.get(row.name.as_str()) {
            parked.push((row.name.clone(), qid.clone()));
            continue;
        }
        if let Some(blocker) = watch_parked.get(row.name.as_str()) {
            parked.push((row.name.clone(), format!("watch:{blocker}")));
            continue;
        }
        if let Some(pid) = row.pid {
            if row.pid_start_time.is_none() {
                // A pid without its incarnation token: a decided death skips,
                // and the pane probe settles everything else. An undecidable
                // pid does NOT fault here - the pane gets the chance first,
                // exactly as the Python counter ordered it.
                if pid_liveness(pid, None) == Ok(false) {
                    continue;
                }
                match pane_state(row)? {
                    Some(true) => {
                        count += 1;
                        counted_names.push(row.name.clone());
                    }
                    Some(false) => {}
                    None => {
                        return Err(format!(
                            "process incarnation token missing for {}",
                            row.name
                        ))
                    }
                }
                continue;
            }
            // With a recorded start time, pid reuse fails closed.
            if pid_liveness(pid, row.pid_start_time)
                .map_err(|_| format!("process incarnation unreadable for {}", row.name))?
            {
                count += 1;
                counted_names.push(row.name.clone());
            }
            continue;
        }
        match pane_state(row)? {
            Some(true) => {
                count += 1;
                counted_names.push(row.name.clone());
                continue;
            }
            Some(false) => continue,
            None => {}
        }
        if row.mux.is_some() {
            // Unreadable is not absent: the cap refuses before the bg fallback.
            return Err(format!("pane liveness unreadable for {}", row.name));
        }
        if let Some(short) = row.transport_short() {
            if bg_live.contains(short) {
                count += 1;
                counted_names.push(row.name.clone());
            }
        }
    }
    // A parked row's own worker reservation must not count it back: the
    // claims dedup sees both lists.
    let mut claim_seen = counted_names.clone();
    claim_seen.extend(parked.iter().map(|(n, _)| n.clone()));
    let (claim_count, reserved) =
        provider_live_slot_claims(provider, &claim_seen, redeemer, warnings)?;
    count += claim_count;
    let launches = pending_launch_records(registry_path, provider);
    count += launches.len();
    Ok(LaneReading {
        count,
        counted: counted_names,
        parked,
        reserved,
        launches,
    })
}

/// The pending dispatch records holding `provider`'s lane (the change-7
/// reservation rule): a burst of dispatches cannot all pass on one free
/// slot, because the first unclaimed record already holds it. A missing
/// record dir is the no-dispatch-yet case, not a fault - the same posture
/// the claims share takes.
fn pending_launch_records(registry_path: &Path, provider: &str) -> Vec<String> {
    let Some(home) = registry_path.parent().map(crate::paths::AgentsHome::at) else {
        return Vec::new();
    };
    crate::launch_record::pending_for_provider(home.root(), provider, crate::claims::now_ms())
}

/// Pane liveness for one row: `Some(bool)` decided, `None` when the row
/// carries no pane ref, `Err` when the probe crashed (fail closed).
fn pane_state(row: &RegistryEntry) -> Result<Option<bool>, String> {
    match &row.mux {
        Some(mux) => mux_pane_alive(&mux.session, mux.pane_id)
            .map(Some)
            .map_err(|()| format!("pane liveness unreadable for {}", row.name)),
        None => Ok(None),
    }
}

/// Provider-tagged headless reservations not represented by rows
/// (`_provider_live_slot_claims`). A Suspect reservation (dead pid inside its
/// TTL) counts as live, as `live_worker_slot_claims` counts it. A corrupted
/// one refuses. Returns the count beside the `(name, expires_at)` pairs it
/// counted, so a refusal can name who holds the lane. `redeemer` skips that
/// one name when its claim carries the `reserved_by` key: a reserved spawn is
/// not charged for its own reservation, and a live worker's plain slot claim
/// is never skipped by borrowing its name.
pub(crate) fn provider_live_slot_claims(
    provider: &str,
    counted_names: &[String],
    redeemer: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<(usize, Vec<(String, i64)>), String> {
    let root = match claims::global_claims_root() {
        Some(root) => root,
        None => return Ok((0, Vec::new())),
    };
    let dir = match claims::claims_dir_for(Some(&root)) {
        Some(dir) => dir,
        None => return Ok((0, Vec::new())),
    };
    let keys = match crate::claim_store::records_in(&dir, Some("worker:"), true) {
        Ok(records) => records.into_iter().map(|r| r.key),
        Err(_) => return Ok((0, Vec::new())),
    };
    let counted: HashSet<&str> = counted_names.iter().map(String::as_str).collect();
    let mut count = 0usize;
    let mut reserved: Vec<(String, i64)> = Vec::new();
    for key in keys {
        let name = key.strip_prefix("worker:").unwrap_or(&key);
        if counted.contains(name) {
            continue;
        }
        let (state, record) = claims::status(&key, Some(&root));
        match state {
            ClaimState::Free | ClaimState::Stale => continue,
            ClaimState::Corrupted => return Err(format!("worker reservation {key} is corrupted")),
            _ => {}
        }
        let is_reservation = record
            .as_ref()
            .is_some_and(|rec| rec.metadata.get("reserved_by").is_some());
        if redeemer == Some(name) && is_reservation {
            continue;
        }
        let model_provider = record.as_ref().and_then(|rec| {
            rec.metadata
                .get("model_provider")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let Some(model_provider) = model_provider else {
            warnings.push(format!(
                "live worker reservation {key} was minted without model_provider; skipping"
            ));
            continue;
        };
        if model_provider.is_empty()
            || model_provider == "__uncapped__"
            || model_provider != provider
        {
            continue;
        }
        match state {
            ClaimState::Live | ClaimState::Suspect => {
                count += 1;
                reserved.push((
                    name.to_string(),
                    record.as_ref().and_then(|rec| rec.expires_at).unwrap_or(0),
                ));
            }
            _ => {}
        }
    }
    Ok((count, reserved))
}

// ---------------------------------------------------------------------------
// Lead share
// ---------------------------------------------------------------------------

/// One share reading over the registry: the teamed sessions, the share, the
/// caller's held rows and the unattributed bucket (`share_reading` +
/// `org.teamed_sessions`). Every count is `None` when the registry is
/// unreadable — there is nothing to enforce and no zero to fail open on.
pub(crate) struct ShareReading {
    pub leads: Option<usize>,
    pub share: Option<usize>,
    pub held: Option<usize>,
    pub held_rows: Option<Vec<String>>,
    pub unattributed_rows: Option<Vec<String>>,
    /// Every counted row in the fleet, attributed or not.
    pub fleet: Option<usize>,
    /// The seats the other teamed leads still lack to reach their share.
    pub owed: Option<usize>,
}

impl ShareReading {
    /// A lead at its share can borrow a free seat only when one is left over
    /// after every seat the other leads still lack to reach their share, so
    /// the borrow never takes a floor. A lead under its share always passes.
    /// With no teamed lead there is no lead seat to lend, and the share of 1
    /// holds. `None` when unread.
    pub(crate) fn refuses(&self, cap: usize) -> Option<bool> {
        let (share, held, fleet, owed) = (self.share?, self.held?, self.fleet?, self.owed?);
        if held < share {
            return Some(false);
        }
        if self.leads? == 0 {
            return Some(true);
        }
        Some(cap.saturating_sub(fleet) <= owed)
    }

    pub(crate) fn free(&self, cap: usize) -> Option<usize> {
        self.fleet.map(|fleet| cap.saturating_sub(fleet))
    }
}

pub(crate) fn share_reading(
    registry_path: &Path,
    cap: usize,
    caller: Option<&str>,
    terminal_runs: Option<&Path>,
) -> ShareReading {
    let registry = match load_registry(registry_path) {
        Ok(registry) => registry,
        Err(_) => {
            return ShareReading {
                leads: None,
                share: None,
                held: None,
                held_rows: None,
                unattributed_rows: None,
                fleet: None,
                owed: None,
            }
        }
    };
    let mut teamed: HashSet<String> = HashSet::new();
    let mut held_rows: Vec<String> = Vec::new();
    let mut unattributed: Vec<String> = Vec::new();
    let mut by_spawner: std::collections::HashMap<String, usize> = Default::default();
    let mut fleet = 0usize;
    let terminal = terminal_runs
        .map(crate::terminal_run::read_keys)
        .unwrap_or_default();
    for e in &registry.entries {
        // A team counts until it is cleared or its row is permanently dead.
        // A reboot leaves every teamed row reading exited while the team
        // still stands, and dropping those teams read leads=0 and a share
        // of 1 for everyone.
        if let Some(session) = e.harness_session_id.as_deref() {
            if e.role_level.is_some()
                && !session.is_empty()
                && e.status != AgentStatus::PermanentDead
            {
                teamed.insert(session.to_string());
            }
        }
        if !status_is_liveish(&e.status) || e.role_level.is_some() {
            continue;
        }
        if !crate::cap_liveness::holds_capacity(e, &terminal) {
            continue;
        }
        fleet += 1;
        match e.current_owner_session() {
            Some(spawner) if Some(spawner) == caller => held_rows.push(e.name.clone()),
            Some(spawner) => *by_spawner.entry(spawner.to_string()).or_default() += 1,
            None => unattributed.push(e.name.clone()),
        }
    }
    let leads = teamed.len();
    // The Python `_lead_share` divisor expression (`teamed | {caller if
    // caller in teamed}`) is a set union that can never grow the set, so the
    // divisor is exactly the team count. The caller folds in only when
    // itself teamed - i.e. never as an extra vote (LD2).
    let divisor = leads;
    let share = if divisor == 0 {
        1
    } else {
        (cap / divisor).max(1)
    };
    let owed = teamed
        .iter()
        .filter(|lead| Some(lead.as_str()) != caller)
        .map(|lead| share.saturating_sub(by_spawner.get(lead).copied().unwrap_or(0)))
        .sum();
    ShareReading {
        leads: Some(leads),
        share: Some(share),
        held: Some(held_rows.len()),
        held_rows: Some(held_rows),
        unattributed_rows: Some(unattributed),
        fleet: Some(fleet),
        owed: Some(owed),
    }
}

/// Return the caller's row only when team settlement confirms it will be vacated.
pub(crate) fn succession_replaces(
    live: &[RegistryEntry],
    caller: Option<&str>,
    scope: &str,
) -> Result<String, &'static str> {
    let caller = caller
        .filter(|session| !session.is_empty())
        .ok_or("no_caller")?;
    let mut rows = live.iter().filter(|row| {
        row.harness_session_id.as_deref() == Some(caller)
            || row.cc_session_id.as_deref() == Some(caller)
    });
    let row = rows.next().ok_or("caller_not_live")?;
    if rows.next().is_some() {
        return Err("caller_ambiguous");
    }
    let rows = serde_json::to_value(live).map_err(|_| "settle_unreadable")?;
    // Occupancy probe only: an empty proposal skips the name contract and
    // slot_probe keeps the settle from drawing, so a gate retry never burns
    // a name. The successor's name settles on the spawn path.
    let answer = crate::team_settle::resolve(&serde_json::json!({
        "scope": scope,
        "rows": rows,
        "succession": true,
        "proposed_name": "",
        "slot_probe": true,
        "caller": {"kind": "agent", "name": row.name.clone()},
    }))
    .map_err(|_| "settle_unreadable")?;
    let vacates_caller = answer
        .get("vacate")
        .and_then(Value::as_array)
        .is_some_and(|vacate| vacate.len() == 1 && vacate[0].as_str() == Some(row.name.as_str()));
    if answer.get("outcome").and_then(Value::as_str) == Some("succeeded") && vacates_caller {
        Ok(row.name.clone())
    } else {
        Err("caller_not_sole_holder")
    }
}

// ---------------------------------------------------------------------------
// Registry schema guard
// ---------------------------------------------------------------------------

/// Refuse a spawn only when the shared registry's writer floor is ahead of
/// this binary. Additive schemas remain readable; an unreadable or missing
/// file skips, as the Python guard skips.
pub(crate) fn check_registry_schema(
    registry_path: &Path,
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    use crate::spawn_gate::{Refusal, EXIT_REGISTRY_SCHEMA};
    let Ok(doc) = crate::registry_store::read(registry_path) else {
        return Ok(()); // fresh machine / unreadable: skip
    };
    let Some(on_disk) = doc.get("schema_version").and_then(Value::as_u64) else {
        return Ok(());
    };
    let understood = crate::state::REGISTRY_SCHEMA_VERSION as u64;
    let min_writer = doc
        .get("min_writer_version")
        .and_then(Value::as_u64)
        .unwrap_or(on_disk);
    if min_writer <= understood {
        return Ok(());
    }
    let writer_rev = doc
        .get("writer_rev")
        .and_then(Value::as_str)
        .unwrap_or("unstamped");
    let reader_rev = env!("FNO_AGENT_GIT_REV");
    warnings.push(format!(
        "spawn-gate: shared agent registry at {} was written by {writer_rev} with \
         schema_version={on_disk} and min_writer_version={min_writer}; this reader is \
         {reader_rev} and understands schema_version={understood}. Refusing to spawn; \
         upgrade this fno with fno doctor update.",
        registry_path.display(),
    ));
    let data_dir = registry_path.parent().unwrap_or_else(|| Path::new("."));
    let latch_path = data_dir.join("version-skew.last");
    let latch_key = format!("{writer_rev}:{min_writer}:{understood}");
    if !matches!(std::fs::read_to_string(&latch_path), Ok(stored) if stored == latch_key) {
        let emitted = crate::events::EventEmitter::new(data_dir.join("events.jsonl"), "rust") // events-discipline:allow: the raw write in the window is the version-skew latch
            .emit(
                "version_skew",
                &serde_json::json!({
                    "on_disk": on_disk,
                    "min_writer": min_writer,
                    "understood": understood,
                    "writer_rev": writer_rev,
                    "reader_rev": reader_rev,
                }),
            )
            .is_ok();
        if emitted {
            let _ = std::fs::write(latch_path, latch_key);
        }
    }
    Err(Refusal::with_receipt(
        EXIT_REGISTRY_SCHEMA,
        serde_json::json!({
            "status": "refused",
            "reason": "registry_schema",
            "registry_path": registry_path.to_string_lossy(),
            "on_disk": on_disk,
            "min_writer": min_writer,
            "understood": understood,
            "writer_rev": writer_rev,
            "reader_rev": reader_rev,
            "remedy": "fno doctor update",
        }),
    ))
}

// ---------------------------------------------------------------------------
// Account quota lock
// ---------------------------------------------------------------------------

/// A vendor quota window on the caller-named account: refuse exit 78 with
/// reason `provider_quota_lock` while the account's `rate_limited_until` is in
/// the future. NOT machine busy-ness, so `--force` never buys past it. An
/// unreadable state file reads as unlocked, exactly as the Python reader's
/// missing-disk arm reads (`is_in_cooldown`).
pub(crate) fn check_account_quota_lock(
    config_cwd: &Path,
    account: &str,
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    if account.is_empty() || account == "default" {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let Some(resets_at) = account_locked_until(&runtime_state_payload(config_cwd), account, now)
    else {
        return Ok(());
    };
    let when = chrono_like_iso(resets_at);
    warnings.push(format!(
        "spawn-gate: account {account} is rate-limited until {when}; refusing; no worker launched"
    ));
    Err(quota_lock_refusal(account, resets_at))
}

pub(crate) fn quota_lock_refusal(account: &str, resets_at: f64) -> crate::spawn_gate::Refusal {
    crate::spawn_gate::Refusal::with_receipt(
        crate::spawn_gate::EXIT_PROVIDER_CAP,
        serde_json::json!({
            "status": "refused",
            "reason": "provider_quota_lock",
            "account": account,
            "resets_at": resets_at,
        }),
    )
}

/// The auth wall beside the quota lock: a spawn naming an account whose
/// config dir cannot log in is refused before launch, so the node is not
/// counted as dispatched while nobody works on it. Claude-only: codex and
/// opencode status commands read local state and cannot see a server-side
/// expiry, so a probe built on them could only ever say yes. The rules and
/// their order live in [`check_account_login_with`]; this wrapper binds the
/// production reader and probe so tests can inject both.
pub(crate) fn check_account_login(
    route_provider: Option<&str>,
    account: &str,
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    check_account_login_with(
        route_provider,
        account,
        crate::reentry::account_binding,
        crate::claude_login::probe_config_dir,
        crate::claude_login::record_verdict_ambient,
        warnings,
    )
}

/// The decision body, split for tests: `binding`, `probe` and `record` are
/// injected, so
/// a test never shells out. Rules, in order:
/// 1. no account or `default`: admit, nothing is called (the quota lock's rule).
/// 2. a route to any provider other than anthropic: admit, nothing is called
///    - a routed worker authenticates with the route's key, not the slot's login.
/// 3. an unreadable binding: admit; the Python seam's own resolver owns that
///    refusal and runs before the gate.
/// 4. a binding with no config dir (an api-key lane): admit, nothing to probe.
/// 5. a readable config dir: probe it. Logged in: admit. A logged-out verdict
///    refuses with the quota lock's exit code and a receipt naming the
///    account, the dir and the login command. An INCONCLUSIVE probe (timeout,
///    unparseable output, a non-auth error) pushes a note and admits - a
///    silent fail-open would hide a probe broken by a future claude flag
///    rename, so the note is the lane's one honesty signal.
/// A DECIDED verdict (logged in or out) also goes to `record` before the
/// result returns, so launch-time picking sees the refusal without paying
/// for another probe; an inconclusive one records nothing.
pub(crate) fn check_account_login_with(
    route_provider: Option<&str>,
    account: &str,
    binding: impl Fn(&str) -> Result<Option<String>, String>,
    probe: impl Fn(&Path) -> crate::claude_login::Login,
    record: impl Fn(&str, &Path, &crate::claude_login::Login),
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    use crate::claude_login::Login;
    use crate::spawn_gate::{Refusal, EXIT_PROVIDER_CAP};
    if account.is_empty() || account == "default" {
        return Ok(());
    }
    if route_provider.is_some_and(|p| p != "anthropic") {
        return Ok(());
    }
    let Ok(Some(dir)) = binding(account) else {
        // An Err reads admit, same as an api-key lane (rule 3/4).
        return Ok(());
    };
    let dir = PathBuf::from(dir);
    match probe(&dir) {
        Login::LoggedIn => {
            record(account, &dir, &Login::LoggedIn);
            Ok(())
        }
        Login::Unknown(why) => {
            warnings.push(format!(
                "spawn-gate note: account {account} login probe inconclusive ({why}); not refusing on it"
            ));
            Ok(())
        }
        Login::LoggedOut(detail) => {
            let remedy = crate::claude_login::login_command(&dir);
            record(account, &dir, &Login::LoggedOut(detail.clone()));
            warnings.push(format!(
                "spawn-gate: account {account} cannot log in ({detail}); refusing; no worker launched; run: {remedy}"
            ));
            Err(Refusal::with_receipt(
                EXIT_PROVIDER_CAP,
                serde_json::json!({
                    "status": "refused",
                    "reason": "account_not_logged_in",
                    "account": account,
                    "config_dir": dir,
                    "detail": detail,
                    "remedy": remedy,
                }),
            ))
        }
    }
}

/// The same wall on the ROUTE axis: a route-keyed spawn (`--provider zai`,
/// no `--account`) never reaches the account check above, so the lane
/// snapshot the daemon persists every PROVIDER_CAP_INTERVAL_S, armed or
/// not, is the provider-keyed lock it refuses on. A missing or unreadable
/// snapshot reads unlocked, exactly as the unreadable runtime-state arm
/// does; a reset at or before now reads unlocked (the lane is returning).
pub(crate) fn check_lane_quota_lock(
    home_root: &Path,
    provider: &str,
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    use crate::spawn_gate::{Refusal, EXIT_PROVIDER_CAP};
    if provider.is_empty() {
        return Ok(());
    }
    let home = crate::paths::AgentsHome::at(home_root.to_path_buf());
    let Some(snapshot) = crate::provider_cap::read_persisted_snapshot(&home) else {
        return Ok(());
    };
    let provider_lanes: Vec<_> = snapshot
        .lanes
        .iter()
        .filter(|lane| lane.provider == provider)
        .collect();
    if provider_lanes.is_empty() {
        warnings.push(format!(
            "spawn-gate note: provider lane {provider} quota unmeasured (no lane in snapshot); not refusing on it"
        ));
    } else if provider_lanes.iter().all(|lane| lane.state == "unmeasured") {
        warnings.push(format!(
            "spawn-gate note: provider lane {provider} quota unmeasured (no member measured); not refusing on it"
        ));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let now_epoch = now as i64;
    let Some(lane) = snapshot.lanes.iter().find(|l| {
        if l.provider != provider || l.state != "capped" || l.reset_passed_epoch.is_some() {
            return false;
        }
        if l.reset_epoch.map(|r| r as f64 > now).unwrap_or(false) {
            return true;
        }
        l.reset_epoch.is_none()
            && l.members
                .iter()
                .filter(|m| m.capped)
                .filter_map(|m| m.newest_assistant.as_deref())
                .filter_map(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
                .map(|ts| ts.timestamp())
                .max()
                .is_some_and(|ts| now_epoch >= ts && now_epoch - ts < UNKNOWN_RESET_HOLD_S)
    }) else {
        return Ok(());
    };
    let reset_unknown = lane.reset_epoch.is_none();
    if let Some(target) = lane
        .missing_reset_timezone
        .first()
        .filter(|_| reset_unknown)
    {
        warnings.push(format!(
            "spawn-gate: provider lane {} has an unknown reset; refusing; set reset_timezone on the [[accounts.records]] entry for {target}; no worker launched",
            lane.lane
        ));
    } else if reset_unknown {
        // The zone is known, so the 429s named no reset at all: a rate
        // refusal (1302), not the usage window. The hold runs from the
        // newest capped 429.
        warnings.push(format!(
            "spawn-gate: provider lane {} is returning 429s that name no reset; refusing for up to {}h after the newest; no worker launched",
            lane.lane,
            UNKNOWN_RESET_HOLD_S / 3600
        ));
    } else {
        let when = chrono_like_iso(lane.reset_epoch.unwrap() as f64);
        warnings.push(format!(
            "spawn-gate: provider lane {} is rate-limited until {when}; refusing; no worker launched",
            lane.lane
        ));
    }
    Err(Refusal::with_receipt(
        EXIT_PROVIDER_CAP,
        serde_json::json!({
            "status": "refused",
            "reason": "provider_quota_lock",
            "provider": provider,
            "lane": lane.lane,
            "resets_at": lane.reset_epoch.map(|r| r as f64),
            "reset_unknown": reset_unknown,
            "missing_reset_timezone": lane.missing_reset_timezone,
        }),
    ))
}

/// How long the gate waits on a live quota read when the persisted one is stale.
const METER_REFRESH_BUDGET: Duration = Duration::from_secs(15);

/// The widest binding window at or above `threshold_pct`: a window with no
/// reset binds on percentage alone, one whose reset has passed does not.
pub(crate) fn meter_binding_window(
    snap: &crate::accounts::state::Snapshot,
    now: f64,
    threshold_pct: f64,
) -> Option<&crate::accounts::state::Window> {
    snap.windows
        .iter()
        .filter(|w| w.resets_at.map_or(true, |r| r > now) && w.used_pct >= threshold_pct)
        .max_by(|a, b| a.used_pct.total_cmp(&b.used_pct))
}

/// The meter arm: a dispatch on a lane vendor that has a quota endpoint reads
/// the vendor's own windows first, and refuses when one has run low. The
/// persisted reading answers inside its TTL; a stale or missing one is
/// refreshed once, bounded. An unmeasured lane never refuses, the same
/// fail-open the lane snapshot arm keeps.
pub(crate) fn check_lane_meter(
    config_cwd: &Path,
    provider: &str,
    now: f64,
    warnings: &mut Vec<String>,
) -> Result<(), crate::spawn_gate::Refusal> {
    use crate::accounts::state::{
        parse_snapshot, parse_usage, DEFAULT_THRESHOLD_PCT, DEFAULT_USAGE_TTL_SECONDS,
    };
    if !crate::accounts::usage::LANE_VENDORS.contains(&provider) {
        return Ok(());
    }
    let persisted = parse_usage(&runtime_state_payload(config_cwd))
        .remove(provider)
        .filter(|s| s.probed_at >= now - DEFAULT_USAGE_TTL_SECONDS && !s.windows.is_empty());
    let snap = persisted.or_else(|| {
        let refreshed =
            crate::route_capacity::refresh_usage_readings(config_cwd, METER_REFRESH_BUDGET)?;
        parse_snapshot(refreshed.get(provider)?).filter(|s| !s.windows.is_empty())
    });
    let Some(snap) = snap else {
        warnings.push(format!(
            "spawn-gate note: provider lane {provider} meter unread (no quota reading); not refusing on it"
        ));
        return Ok(());
    };
    let Some(window) = meter_binding_window(&snap, now, DEFAULT_THRESHOLD_PCT) else {
        return Ok(());
    };
    warnings.push(format!(
        "spawn-gate: provider lane {provider} {} window is {:.0}% used; refusing; no worker launched",
        window.label, window.used_pct
    ));
    Err(meter_refusal(provider, window, snap.probed_at))
}

/// The meter arm's refusal: the receipt whose verdict line the eval runner
/// reads back to hold a seat.
pub(crate) fn meter_refusal(
    provider: &str,
    window: &crate::accounts::state::Window,
    read_at: f64,
) -> crate::spawn_gate::Refusal {
    crate::spawn_gate::Refusal::with_receipt(
        crate::spawn_gate::EXIT_PROVIDER_CAP,
        serde_json::json!({
            "status": "refused",
            "reason": "provider_meter_low",
            "provider": provider,
            "window": window.label,
            "used_pct": window.used_pct,
            "threshold_pct": crate::accounts::state::DEFAULT_THRESHOLD_PCT,
            "resets_at": window.resets_at,
            "resets_at_iso": window.resets_at.map(chrono_like_iso),
            "read_at": read_at,
            "remedy": "read fno config accounts usage --refresh; dispatch resumes when the window resets",
        }),
    )
}

fn runtime_state_payload(config_cwd: &Path) -> Value {
    crate::route_capacity::runtime_state_payload(config_cwd)
}

/// The account's binding rate-limit deadline, when its health entry is fresh
/// (the shared record-level TTL) and the lock is in the future.
pub(crate) fn account_locked_until(raw: &Value, account: &str, now: f64) -> Option<f64> {
    let health = crate::accounts::state::parse_health(raw);
    crate::accounts::state::drop_stale(health, now)
        .remove(account)?
        .rate_limited_until
        .filter(|rlu| *rlu > now)
}

/// When a recorded usage-limit window on `account` still shadows the cap:
/// the window following a 429 runs at the lane cap minus the ruling's
/// penalty, so the refilled pool is not drained flat again at once. The
/// read deliberately runs past `drop_stale` - the penalty begins exactly
/// when the lock expires, the moment the stale drop would erase the record.
pub(crate) fn quota_penalty_until(config_cwd: &Path, account: &str, now: f64) -> Option<f64> {
    if account.is_empty() || account == "default" {
        return None;
    }
    quota_penalty_until_raw(&runtime_state_payload(config_cwd), account, now)
}

/// The pure half of [`quota_penalty_until`], over a pre-read payload.
pub(crate) fn quota_penalty_until_raw(raw: &Value, account: &str, now: f64) -> Option<f64> {
    let rlu = crate::accounts::state::parse_health(raw)
        .remove(account)?
        .rate_limited_until?;
    let penalty_end = rlu + QUOTA_PENALTY_WINDOW_S;
    (penalty_end > now).then_some(penalty_end)
}

/// The route axis of the penalty. A route-keyed spawn names no account, so
/// the reset the lane snapshot recorded for the spawn's own provider and
/// account (still ahead or just passed) stands in for the health record. A
/// missing snapshot reads no penalty.
pub(crate) fn lane_penalty_until(
    home_root: &Path,
    provider: &str,
    account: &str,
    now: f64,
) -> Option<f64> {
    let home = crate::paths::AgentsHome::at(home_root.to_path_buf());
    let snapshot = crate::provider_cap::read_persisted_snapshot(&home)?;
    lane_penalty_until_from(&snapshot.lanes, provider, account, now)
}

/// The pure half of [`lane_penalty_until`], over the snapshot's lanes.
pub(crate) fn lane_penalty_until_from(
    lanes: &[crate::provider_cap::CapLane],
    provider: &str,
    account: &str,
    now: f64,
) -> Option<f64> {
    lanes
        .iter()
        .filter(|lane| lane.provider == provider && lane.account == account)
        .filter_map(|lane| lane.reset_epoch.or(lane.reset_passed_epoch))
        .map(|reset| reset as f64 + QUOTA_PENALTY_WINDOW_S)
        .filter(|end| *end > now)
        .reduce(f64::max)
}

/// Epoch seconds as a UTC ISO-8601 string for the refusal prose; the receipt
/// keeps the epoch number the Python receipt kept.
fn chrono_like_iso(epoch_s: f64) -> String {
    chrono::DateTime::from_timestamp(epoch_s as i64, 0)
        .map(|dt| dt.to_string())
        .unwrap_or_else(|| "unknown (no reset was readable)".to_string())
}

/// The lead-share axis: a lead at its share of the effective cap refuses
/// its own spawn, naming the rows it can stop, unless it can borrow a seat
/// the other leads leave idle (`ShareReading::refuses`). Lives beside
/// `share_reading`, the count it refuses on.
pub(crate) fn check_lead_share(
    registry_path: &Path,
    learned: &crate::capacity::Effective,
    caller_session: Option<&str>,
    terminal_runs: Option<&Path>,
    _axes_read: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), crate::spawn_gate::Refusal> {
    let cap = learned.cap;
    let Some(caller) = caller_session.filter(|c| !c.is_empty()) else {
        return Ok(());
    };
    let reading = share_reading(registry_path, cap, Some(caller), terminal_runs);
    let (Some(leads), Some(share), Some(held)) = (reading.leads, reading.share, reading.held)
    else {
        // An unreadable registry leaves every count unknown; nothing to
        // enforce and no zero to fail open on.
        return Ok(());
    };
    if reading.refuses(cap) != Some(true) {
        return Ok(());
    }
    let free = reading.free(cap).unwrap_or(0);
    let owed = reading.owed.unwrap_or(0);
    let mut msg = format!(
        "spawn-gate: lead {} holds {held} of {} across {leads} leads (share {share}); \
         {free} seat(s) free and {owed} owed to other leads, so none to borrow; \
         refusing to spawn (--force to bypass)",
        &caller[..caller.len().min(8)],
        learned.clause()
    );
    // The held names read before the unattributed bucket: they are the rows
    // the caller can stop, where the bucket names nobody.
    msg.push_str(&crate::spawn_gate::held_rows_suffix(
        reading.held_rows.as_ref(),
    ));
    if let Some(rows) = reading.unattributed_rows.filter(|r| !r.is_empty()) {
        let shown: Vec<String> = rows.iter().take(5).cloned().collect();
        msg.push_str(&format!(
            "; {} live row(s) name nobody and sit in the unattributed bucket ({}{})",
            rows.len(),
            shown.join(", "),
            if rows.len() > 5 { "..." } else { "" }
        ));
    }
    eprintln!("{msg}");
    learned.eprint_slot_hint();
    Err(
        crate::spawn_gate::Refusal::code(crate::spawn_gate::EXIT_LEAD_SHARE)
            .ev("reason", serde_json::json!("lead_share"))
            .ev("lead", serde_json::json!(caller))
            .ev("held", serde_json::json!(held))
            .ev("share", serde_json::json!(share))
            .ev("max_live", serde_json::json!(cap))
            .ev("leads", serde_json::json!(leads))
            .ev("free", serde_json::json!(free))
            .ev("owed", serde_json::json!(owed))
            .ev(
                "held_rows",
                serde_json::json!(reading.held_rows.clone().unwrap_or_default()),
            ),
    )
}

// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "spawn_gate_lanes_tests.rs"]
mod tests;
