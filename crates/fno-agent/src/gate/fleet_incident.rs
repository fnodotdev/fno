//! Durable fleet incident state : one machine-wide circuit breaker.
//!
//! `fleet-stop.json` in the agents home is the authority. `stop` writes a
//! positive `stopped` record; `clear` writes a positive `clear` record; both
//! increment a monotonic `generation`, so "nothing happened" can never wear
//! the receipt of "incident over". Admission readers (spawn gates, the
//! active-backlog daemon, test runs) consult [`verdict`] BEFORE any bypass
//! or capacity branch, so a daemon or worker that starts mid-incident is
//! gated by the file, not by whether it heard an announcement.
//!
//! Mail stays deliberately ungated: the announcement channel must work while
//! the fleet is stopped, or the operator cannot explain the incident or the
//! recovery.
//!
//! The reach is typed: an armed record names the scopes it holds
//! ([`SCOPES`]), and every door reads the breaker through [`verdict_for`],
//! so the readout and the refusals can never disagree. `spawns` holds
//! worker spawns and the backlog dispatcher (dispatch is automatic
//! spawning, so one word covers both). `tests` holds `fno doctor test`
//! suites and the cargo build/run admission doors; the doors wait and
//! never fail, so a running cargo pauses at its next compile or test
//! binary and a running suite finishes. `merges` holds the one merge
//! primitive. `loops` holds live target and lead loops at their next turn end;
//! `stop --now` also interrupts every running turn ([`crate::stop_now`]).
//! A clear follows the record outward: it types the resume turn into the
//! sessions `--now` interrupted and wakes the loops the hold parked
//! ([`wake_parked`]), naming every session the wake could not reach.
//!
//! A file that exists but cannot be read or parsed is
//! [`Verdict::Unavailable`], never clear (AC1-EDGE): an unreadable breaker
//! must not read as "no incident". Absence is a real answer (`source:
//! "default"`, a pre-feature machine has no incident). Writers refuse to
//! replace an unreadable record - overwriting state we could not read would
//! destroy the evidence; the operator removes the file by hand to start a
//! fresh generation.
//!
//! Binary command `fno-agent fleet-incident stop|clear|status|check|claim`, matched
//! in `bin/client.rs` next to `test-run` (direct dispatch, no daemon RPC).
//! The public surface is the thin Python adapter `fno agent incident`,
//! which relays exit/stdout/stderr and decides nothing.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

/// The only schema version this reader understands.
pub const STATE_VERSION: u32 = 1;

/// The scopes an armed breaker can hold, in readout order. The words the
/// `--hold` flag and the typed reach readout speak.
pub const SCOPES: &[&str] = &["spawns", "tests", "merges", "loops"];

/// The old loop hook read `spawns`, so pre-scope stops also held live loops.
/// Their reach was spawns, tests, and loops; merges proceeded.
pub const LEGACY_HOLDS: &[&str] = &["spawns", "tests", "loops"];

/// Exit codes for the `check` verdict command, distinct from every dispatch and
/// gate code in use - see the allocation table in
/// `cli/src/fno/agents/spawn_gate.py` (gate band 75-77, 79, 82-84), plus the
/// convention codes 2, 13-15, 18-19, 124, 127.
pub const EXIT_CHECK_STOPPED: i32 = 90;
pub const EXIT_CHECK_UNAVAILABLE: i32 = 91;

/// `origin` of the machine arm's tests-first hold.
pub const MACHINE_ORIGIN: &str = "machine_watch";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IncidentRecord {
    pub version: u32,
    /// `stopped` | `clear`.
    pub state: String,
    pub generation: u64,
    /// RFC 3339 UTC.
    pub changed_at: String,
    pub changed_by: String,
    pub reason: String,
    /// Which scopes a `stopped` record holds: a subset of [`SCOPES`]. Absent
    /// or empty on disk means the record predates scopes and keeps the reach
    /// scopes had then - [`LEGACY_HOLDS`], never merges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<String>,
    /// Why this answer exists at all: `file` (a record was read) or
    /// `default` (no file; a pre-feature machine has no incident). A
    /// deliberate positive marker on the absent case, so a reader that
    /// forgets to distinguish them still names which one it saw.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub source: Option<String>,
    /// The session or team territory this record targets. Absent means the
    /// machine-wide breaker record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// RFC 3339 UTC expiry. An invalid value makes the record unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The compatibility door that wrote this record, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Mail-hold ownership reported by the pause-all alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<String>,
    /// Full session id whose mail policy the pause-all alias armed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_session_id: Option<String>,
    /// The loops hold's level: false holds each loop at its next turn end,
    /// true (`stop --now`) also interrupted every running turn.
    #[serde(default, skip_serializing_if = "is_false")]
    pub now: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Default)]
pub(crate) struct RecordMetadata {
    pub(crate) now: bool,
    pub(crate) target: Option<String>,
    pub(crate) expires_at: Option<String>,
    pub(crate) origin: Option<String>,
    pub(crate) mail: Option<String>,
    pub(crate) mail_session_id: Option<String>,
}

/// What an admission reader is told. `Unavailable` carries the read error.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Clear(IncidentRecord),
    Stopped(IncidentRecord),
    Unavailable(String),
}

/// The live identity and graph context for one loop asking whether it is held.
pub struct Subject<'a> {
    pub session_ids: Vec<String>,
    pub node: Option<String>,
    pub territory: Option<String>,
    pub cwd: &'a Path,
}

impl Verdict {
    /// How one scope's door reads this verdict: true when the door must
    /// refuse or wait. A stop that does not hold `scope` reads as no
    /// incident to that door; an unreadable record holds every scope, so no
    /// door ever reads a breaker it cannot parse as "no incident".
    pub fn holds(&self, scope: &str) -> bool {
        match self {
            Verdict::Stopped(r) => r.holds_scope(scope),
            Verdict::Clear(_) => false,
            Verdict::Unavailable(_) => true,
        }
    }
}

impl IncidentRecord {
    /// The scopes this record holds, resolving the pre-scope default.
    pub fn held_scopes(&self) -> Vec<String> {
        if self.holds.is_empty() {
            LEGACY_HOLDS.iter().map(|s| s.to_string()).collect()
        } else {
            self.holds.clone()
        }
    }

    pub(crate) fn holds_scope(&self, scope: &str) -> bool {
        self.held_scopes().iter().any(|s| s == scope)
    }

    /// Every held scope with what it asks of a worker, in [`SCOPES`] order.
    /// A hold the announcement leaves out reads as open to the worker.
    pub fn hold_sentence(&self) -> String {
        let held = self.held_scopes();
        let parts: Vec<&str> = SCOPES
            .iter()
            .filter(|s| held.iter().any(|h| h == *s))
            .map(|s| match *s {
                "spawns" => "spawns (start no new workers)",
                "tests" => "tests (do not rerun tests)",
                "merges" => "merges (merge no PRs)",
                _ if self.now => "loops (now: every running turn is interrupted; an interrupted worker resumes at the all-clear)",
                _ => "loops (turn-end: each loop stops at its next turn end; a turn in progress runs to its end)",
            })
            .collect();
        format!("Held: {}.", parts.join(", "))
    }

    /// The scopes this record leaves alone, in [`SCOPES`] order. A `clear`
    /// record holds nothing, so everything proceeds.
    pub fn admits_scopes(&self) -> Vec<String> {
        if self.state != "stopped" {
            return SCOPES.iter().map(|s| s.to_string()).collect();
        }
        let held = self.held_scopes();
        SCOPES
            .iter()
            .filter(|s| !held.contains(&s.to_string()))
            .map(|s| s.to_string())
            .collect()
    }
}

/// The verdict as one scope's admission door sees it: a stop that does not
/// hold `scope` is clear to that door. The record rides unchanged for
/// generation provenance; its `state` field is the file's, not the door's.
/// Every door - the spawn gates, the backlog dispatcher, the test and cargo
/// doors, the merge primitive - reads through here, so the typed reach
/// readout and the refusals can never disagree.
pub fn verdict_for(scope: &str) -> Verdict {
    scope_verdict(verdict(), scope)
}

fn scope_verdict(verdict: Verdict, scope: &str) -> Verdict {
    match verdict {
        Verdict::Stopped(r) if !r.holds_scope(scope) => Verdict::Clear(r),
        v => v,
    }
}

/// The line a grade-side gate records when the breaker holds `tests`, or
/// None when clear. The eval bank reads this before it spawns a cargo
/// grade: a parked grade burns its timeout and would record a gate failure
/// as a grade for a suite that never ran. Mirrors the cargo door's own
/// predicate ([`Verdict::holds`]) so the two never disagree.
pub fn tests_hold_line_for(verdict: &Verdict) -> Option<String> {
    match verdict {
        Verdict::Stopped(r) if r.holds_scope("tests") => Some(format!(
            "fleet stop holds tests (generation {}, reason: {}): the grade would park at the cargo door, so the bank records no grade",
            r.generation, r.reason
        )),
        Verdict::Unavailable(detail) => Some(format!(
            "fleet incident state unreadable ({detail}): the grade would park fail-closed, so the bank records no grade"
        )),
        _ => None,
    }
}

/// This machine's breaker read, as a grade-side hold line.
pub fn tests_hold_line() -> Option<String> {
    tests_hold_line_for(&verdict_for("tests"))
}

pub(crate) fn target_from_path(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.strip_suffix(".json")?;
    let (kind, value) = if let Some(value) = name.strip_prefix("session-") {
        ("session", value.to_string())
    } else if let Some(value) = name.strip_prefix("territory-") {
        ("territory", value.replace('+', ","))
    } else {
        return None;
    };
    safe_target_value(&value).then(|| format!("{kind}:{value}"))
}

/// Read all per-subject records. A missing directory means no targeted holds;
/// an unreadable directory is retained as one fail-closed answer.
pub fn targeted_records(home: &crate::paths::AgentsHome) -> Vec<(PathBuf, Verdict)> {
    let dir = targets_dir(home);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            return vec![(
                dir.clone(),
                Verdict::Unavailable(format!("unreadable target directory: {error}")),
            )]
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                return vec![(
                    dir.clone(),
                    Verdict::Unavailable(format!("unreadable target directory: {error}")),
                )]
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                return vec![(
                    dir.clone(),
                    Verdict::Unavailable(format!("unreadable target entry: {error}")),
                )]
            }
        };
        if file_type.is_file() && entry.path().extension().is_some_and(|ext| ext == "json") {
            paths.push(entry.path());
        }
    }
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let verdict = read_at(&path);
            (path, verdict)
        })
        .collect()
}

struct TargetStatus {
    target: Option<String>,
    state: &'static str,
    path: PathBuf,
    record: Option<IncidentRecord>,
    detail: Option<String>,
}

impl TargetStatus {
    fn from_record(path: PathBuf, verdict: Verdict) -> Self {
        let filename_target = target_from_path(&path);
        match verdict {
            Verdict::Stopped(record) | Verdict::Clear(record)
                if record.target.as_deref() != filename_target.as_deref() =>
            {
                Self {
                    target: filename_target,
                    state: "unavailable",
                    path: path.clone(),
                    record: None,
                    detail: Some(format!(
                        "target record {} does not match its filename",
                        path.display()
                    )),
                }
            }
            Verdict::Stopped(record) => Self {
                target: filename_target,
                state: "stopped",
                path,
                record: Some(record),
                detail: None,
            },
            Verdict::Clear(record) => Self {
                target: filename_target,
                state: if record.state == "stopped" {
                    "expired"
                } else {
                    "clear"
                },
                path,
                record: Some(record),
                detail: None,
            },
            Verdict::Unavailable(detail) => Self {
                target: filename_target,
                state: "unavailable",
                path,
                record: None,
                detail: Some(detail),
            },
        }
    }

    fn json(&self) -> serde_json::Value {
        let record = self.record.as_ref();
        serde_json::json!({
            "target": self.target.clone(),
            "state": self.state,
            "holds": record
                .filter(|record| record.state == "stopped")
                .map(IncidentRecord::held_scopes)
                .unwrap_or_default(),
            "expires_at": record.and_then(|record| record.expires_at.clone()),
            "changed_by": record.map(|record| record.changed_by.clone()),
            "reason": record.map(|record| record.reason.clone()),
            "generation": record.map(|record| record.generation),
            "path": self.path.display().to_string(),
            "detail": self.detail.clone(),
        })
    }

    fn print_human(&self) {
        match self.state {
            "stopped" | "expired" => {
                let record = self.record.as_ref().expect("readable target record");
                println!(
                    "target {}: {} (generation {})",
                    self.target.as_deref().unwrap_or("unknown"),
                    self.state,
                    record.generation
                );
                println!("holds: {}", record.held_scopes().join(", "));
                if let Some(expires_at) = &record.expires_at {
                    println!("expires {expires_at}");
                }
                if !record.reason.is_empty() {
                    println!("reason: {}", record.reason);
                }
            }
            "unavailable" => eprintln!(
                "target {} unavailable: {}",
                self.target.as_deref().unwrap_or("unknown"),
                self.detail.as_deref().unwrap_or("unknown read error")
            ),
            _ => {}
        }
    }
}

fn targeted_statuses(home: &crate::paths::AgentsHome) -> Vec<TargetStatus> {
    targeted_records(home)
        .into_iter()
        .map(|(path, verdict)| TargetStatus::from_record(path, verdict))
        .collect()
}

fn machine_status_json(
    record: &IncidentRecord,
    state: &str,
    targets: &[TargetStatus],
) -> serde_json::Value {
    let mut body = serde_json::to_value(record).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = body.as_object_mut() {
        let (holds, admits) = if state == "clear" {
            (
                Vec::new(),
                SCOPES.iter().map(|scope| scope.to_string()).collect(),
            )
        } else {
            reach(record)
        };
        obj.insert("state".into(), serde_json::json!(state));
        obj.insert("holds".into(), serde_json::json!(holds));
        obj.insert("admits".into(), serde_json::json!(admits));
        obj.insert(
            "targets".into(),
            serde_json::json!(targets.iter().map(TargetStatus::json).collect::<Vec<_>>()),
        );
    }
    body
}

fn print_machine_status(record: &IncidentRecord, state: &str, targets: &[TargetStatus]) {
    println!(
        "fleet incident: {} (generation {})",
        state, record.generation
    );
    if !record.reason.is_empty() {
        println!("reason: {}", record.reason);
    }
    if state == "stopped" {
        let (holds, admits) = reach(record);
        println!("holds: {}; admits: {}", holds.join(", "), admits.join(", "));
        if record.now {
            println!("level: now (running turns interrupted; they resume at clear)");
        }
    }
    if let Some(expires_at) = &record.expires_at {
        println!("expires {expires_at}");
    }
    if !record.changed_by.is_empty() {
        println!("changed by {} at {}", record.changed_by, record.changed_at);
    }
    for target in targets {
        target.print_human();
    }
}

pub(crate) fn target_matches(target: &str, subject: &Subject<'_>) -> Result<bool, String> {
    let (kind, value) = target
        .split_once(':')
        .ok_or_else(|| format!("invalid target {target:?}"))?;
    match kind {
        "session" => Ok(subject.session_ids.iter().any(|id| id == value)),
        "territory" => {
            if subject
                .territory
                .as_deref()
                .is_some_and(|scope| crate::territory::canonical_scope(scope) == value)
            {
                return Ok(true);
            }
            let Some(node) = subject.node.as_deref() else {
                return Ok(false);
            };
            let entries =
                crate::territory::graph_entries(subject.cwd).map_err(|error| error.to_string())?;
            let projects = crate::org_board::project_map(subject.cwd);
            let ids = crate::territory::compile_scope_ids(value, &entries, &projects)
                .map_err(|error| format!("territory scope {value:?}: {error}"))?;
            Ok(ids.contains(node))
        }
        _ => Err(format!("unknown target kind {kind:?}")),
    }
}

/// The subject-aware loop reader. Machine holds take precedence; targeted
/// records then hold only the session or territory named by their path.
pub fn verdict_for_subject(scope: &str, subject: &Subject<'_>) -> Verdict {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return verdict_for(scope);
    };
    verdict_for_subject_at(&home, scope, subject)
}

pub(crate) fn verdict_for_subject_at(
    home: &crate::paths::AgentsHome,
    scope: &str,
    subject: &Subject<'_>,
) -> Verdict {
    let machine = scope_verdict(read_at(&fleet_stop_path(home)), scope);
    if !matches!(&machine, Verdict::Clear(_)) {
        return machine;
    }
    let dir = targets_dir(&home);
    for (path, verdict) in targeted_records(&home) {
        if path == dir {
            return verdict;
        }
        let Some(filename_target) = target_from_path(&path) else {
            continue;
        };
        match verdict {
            Verdict::Stopped(record) => {
                if record.target.as_deref() != Some(filename_target.as_str()) {
                    match target_matches(&filename_target, subject) {
                        Ok(true) => {
                            return Verdict::Unavailable(format!(
                                "target record {} does not match its filename",
                                path.display()
                            ))
                        }
                        Ok(false) => continue,
                        Err(error) => return Verdict::Unavailable(error),
                    }
                }
                if !record.holds_scope(scope) {
                    continue;
                }
                match target_matches(&filename_target, subject) {
                    Ok(true) => return Verdict::Stopped(record),
                    Ok(false) => {}
                    Err(error) => return Verdict::Unavailable(error),
                }
            }
            Verdict::Unavailable(detail) => match target_matches(&filename_target, subject) {
                Ok(true) => return Verdict::Unavailable(detail),
                Ok(false) => {}
                Err(error) => return Verdict::Unavailable(format!("{detail}; {error}")),
            },
            Verdict::Clear(_) => {}
        }
    }
    machine
}

/// The typed reach readout for one record: `(holds, admits)` as scope
/// words, in [`SCOPES`] order. A `clear` record holds nothing.
fn reach(record: &IncidentRecord) -> (Vec<String>, Vec<String>) {
    if record.state == "stopped" {
        (record.held_scopes(), record.admits_scopes())
    } else {
        (Vec::new(), SCOPES.iter().map(|s| s.to_string()).collect())
    }
}

fn utc_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Caller attribution: an explicit `--by`, else the session env stamps, else
/// the login name. Nothing here invents an identity it cannot see.
pub(crate) fn attributed_caller(explicit: Option<&str>) -> String {
    if let Some(b) = explicit {
        if !b.trim().is_empty() {
            return b.trim().to_string();
        }
    }
    for var in ["FNO_SESSION_ID", "FNO_MAIL", "USER"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return v;
            }
        }
    }
    "unknown".to_string()
}

/// Strict reader: the whole state question in one function, shared by the
/// status surface and every admission gate so the two cannot disagree.
/// Absent file -> default clear. An elapsed stop -> clear while retaining its
/// record. An unreadable, unparseable, expired-field-invalid, or wrong-version
/// file is unavailable, never clear.
pub fn read_at(path: &Path) -> Verdict {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Verdict::Clear(default_clear());
        }
        Err(e) => return Verdict::Unavailable(format!("unreadable: {e}")),
    };
    let record: IncidentRecord = match serde_json::from_str(&raw) {
        Ok(r) => r,
        Err(e) => return Verdict::Unavailable(format!("unparseable: {e}")),
    };
    if record.version != STATE_VERSION {
        return Verdict::Unavailable(format!(
            "unsupported version {} (this reader speaks {STATE_VERSION})",
            record.version
        ));
    }
    let expires_at = match record.expires_at.as_deref() {
        Some(value) => match chrono::DateTime::parse_from_rfc3339(value) {
            Ok(value) => Some(value.with_timezone(&chrono::Utc)),
            Err(error) => {
                return Verdict::Unavailable(format!("invalid expires_at {value:?}: {error}"))
            }
        },
        None => None,
    };
    match record.state.as_str() {
        "stopped" if expires_at.is_some_and(|expiry| expiry <= chrono::Utc::now()) => {
            Verdict::Clear(record)
        }
        "stopped" => Verdict::Stopped(record),
        "clear" => Verdict::Clear(record),
        other => Verdict::Unavailable(format!("unknown state {other:?}")),
    }
}

/// The verdict for this machine, from the resolved agents home.
pub fn verdict() -> Verdict {
    match crate::paths::AgentsHome::from_env_opt() {
        Some(home) => read_at(&fleet_stop_path(&home)),
        // Test-only shape (a cargo test that declared no sandbox root): no
        // state root exists, so there is no incident to observe. Production
        // always resolves a home through `from_env`.
        None => Verdict::Clear(default_clear()),
    }
}

/// The answer for a machine with no record: clear, `source: "default"`.
fn default_clear() -> IncidentRecord {
    IncidentRecord {
        version: STATE_VERSION,
        state: "clear".to_string(),
        generation: 0,
        changed_at: String::new(),
        changed_by: String::new(),
        reason: String::new(),
        holds: Vec::new(),
        source: Some("default".to_string()),
        target: None,
        expires_at: None,
        origin: None,
        mail: None,
        mail_session_id: None,
        now: false,
    }
}

/// The machine-wide incident file, next to the registry in the agents home.
pub fn fleet_stop_path(home: &crate::paths::AgentsHome) -> PathBuf {
    home.fleet_stop_json()
}

/// The per-subject records share the machine breaker's namespace and reader.
pub fn targets_dir(home: &crate::paths::AgentsHome) -> PathBuf {
    home.fleet_stop_json().with_file_name("fleet-stop.d")
}

pub(crate) fn safe_target_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._,-".contains(&byte))
}

fn target_path(home: &crate::paths::AgentsHome, target: &str) -> Result<PathBuf, String> {
    let (kind, value) = target
        .split_once(':')
        .ok_or_else(|| format!("invalid target {target:?}"))?;
    if !safe_target_value(value) {
        return Err(format!("unsafe target value {value:?}"));
    }
    let name = match kind {
        "session" => format!("session-{value}.json"),
        "territory" => format!("territory-{}.json", value.replace(',', "+")),
        _ => return Err(format!("unknown target kind {kind:?}")),
    };
    Ok(targets_dir(home).join(name))
}

pub(crate) fn parse_ttl(value: &str) -> Result<u64, String> {
    let trimmed = value.trim();
    let mut chars = trimmed.chars();
    let Some(unit) = chars.next_back() else {
        return Err(format!("invalid --ttl: {value:?}"));
    };
    let digits = chars.as_str().trim_end();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid --ttl: {value:?}"));
    }
    let multiplier = match unit.to_ascii_lowercase() {
        's' => 1_u64,
        'm' => 60,
        'h' => 3_600,
        'd' => 86_400,
        _ => return Err(format!("invalid --ttl: {value:?}")),
    };
    let amount = digits
        .parse::<u64>()
        .map_err(|_| format!("invalid --ttl: {value:?}"))?;
    if amount == 0 {
        return Err(format!("TTL must be > 0: {value:?}"));
    }
    amount
        .checked_mul(multiplier)
        .and_then(|seconds| seconds.checked_mul(1_000))
        .ok_or_else(|| format!("TTL is too large: {value:?}"))
}

fn session_target_value(value: &str, home: &crate::paths::AgentsHome) -> Result<String, String> {
    let value = value.trim();
    if !safe_target_value(value) {
        return Err(format!("unsafe session id {value:?}"));
    }
    if crate::resume_wake::is_uuid_shaped(value) {
        return Ok(value.to_string());
    }
    let registry = crate::state::load_registry(&home.registry_json()).unwrap_or_default();
    let ids: BTreeSet<String> = registry
        .entries
        .iter()
        .flat_map(|row| {
            [
                row.session_id.as_deref(),
                row.harness_session_id.as_deref(),
                row.codex_session_id.as_deref(),
                row.claude_session_uuid.as_deref(),
            ]
            .into_iter()
            .flatten()
        })
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    if ids.contains(value) {
        return Ok(value.to_string());
    }
    let matches: Vec<&str> = ids
        .iter()
        .filter(|id| id.starts_with(value))
        .map(String::as_str)
        .collect();
    if !matches.is_empty() {
        return Err(format!(
            "session id {value:?} is incomplete; matching full ids: {}",
            matches.join(", ")
        ));
    }
    Err(format!(
        "session id must be a full UUID or a full registered session id: {value:?}"
    ))
}

fn territory_target_value(value: &str, cwd: &Path) -> Result<String, String> {
    let value = crate::territory::canonical_scope(value);
    if !safe_target_value(&value) {
        return Err(format!("unsafe territory scope {value:?}"));
    }
    let entries = crate::territory::graph_entries(cwd).map_err(|error| error.to_string())?;
    let projects = crate::org_board::project_map(cwd);
    let (canonical, ids) = crate::territory::compile_territory(&value, &entries, &projects)?;
    if ids.is_empty() {
        return Err(format!("territory scope {canonical:?} has no nodes"));
    }
    if !safe_target_value(&canonical) {
        return Err(format!("unsafe territory scope {canonical:?}"));
    }
    Ok(canonical)
}

pub(crate) const DEFAULT_TARGET_TTL_MS: u64 = 3_600_000;

pub(crate) fn expires_after(ttl_ms: u64) -> Result<String, String> {
    let millis = i64::try_from(ttl_ms).map_err(|_| "TTL is too large".to_string())?;
    chrono::Utc::now()
        .checked_add_signed(chrono::Duration::milliseconds(millis))
        .map(|expiry| expiry.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or_else(|| "TTL is too large".to_string())
}

fn default_target_holds(target: &str) -> Vec<String> {
    if target.starts_with("session:") {
        vec!["loops".to_string()]
    } else {
        vec!["spawns".to_string(), "loops".to_string()]
    }
}

fn target_holds(target: &str, requested: Option<Vec<String>>) -> Result<Vec<String>, String> {
    let Some(requested) = requested.filter(|holds| !holds.is_empty()) else {
        return Ok(default_target_holds(target));
    };
    if requested
        .iter()
        .any(|hold| matches!(hold.as_str(), "tests" | "merges"))
    {
        return Err(
            "tests and merges are machine doors; a targeted halt holds spawns or loops".into(),
        );
    }
    if target.starts_with("session:") && requested.iter().any(|hold| hold == "spawns") {
        return Err(
            "a session halt holds its loop; hold dispatch with --territory or no target".into(),
        );
    }
    Ok(requested)
}

/// Temp-file write plus atomic rename in the destination directory: a reader
/// mid-write sees either the old record or the new one, never a torn file.
fn write_record(path: &Path, record: &IncidentRecord) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("no parent directory for {}", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let body = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".fleet-stop.tmp-{}", std::process::id()));
    {
        // 0600: the record carries who stopped the fleet and why.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        f.write_all(body.as_bytes())
            .and_then(|_| f.flush())
            .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

/// Read the CURRENT generation honestly: absent counts as generation 0, a
/// readable record carries its own. An unreadable record refuses the write -
/// silently replacing evidence is the one move worse than a blocked stop.
fn current_generation(path: &Path) -> Result<u64, String> {
    match read_at(path) {
        Verdict::Clear(r) | Verdict::Stopped(r) => Ok(r.generation),
        Verdict::Unavailable(detail) => Err(format!(
            "existing {} is unreadable ({detail}); remove it by hand to start a fresh generation",
            path.display()
        )),
    }
}

fn require_reason(reason: Option<&str>) -> Result<String, String> {
    let reason = reason
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "a nonblank --reason is required".to_string())?;
    Ok(reason.to_string())
}

#[cfg(test)]
fn write_transition(
    path: &Path,
    state: &str,
    reason: Option<&str>,
    by: Option<&str>,
    holds: Vec<String>,
) -> Result<IncidentRecord, String> {
    write_transition_with_metadata(path, state, reason, by, holds, RecordMetadata::default())
}

pub(crate) fn write_transition_with_metadata(
    path: &Path,
    state: &str,
    reason: Option<&str>,
    by: Option<&str>,
    holds: Vec<String>,
    metadata: RecordMetadata,
) -> Result<IncidentRecord, String> {
    if metadata.target.is_some() {
        let dir = path
            .parent()
            .ok_or_else(|| format!("no parent directory for {}", path.display()))?;
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot secure {}: {e}", dir.display()))?;
    }
    // Read-modify-write under an exclusive sidecar lock: two concurrent stops
    // must not both read generation N and both claim N+1 in their receipts.
    // The lock file is a sidecar because the state file itself is replaced by
    // rename, which would drop the lock mid-write.
    let lock_path = path.with_extension("json.lock");
    let lock = crate::chokepoint::take(&crate::chokepoint::FLEET_INCIDENT, &lock_path)
        .map_err(|e| e.to_string())?;
    let out = write_transition_locked(path, state, reason, by, holds, metadata);
    let _ = lock.unlock();
    out
}

fn write_transition_locked(
    path: &Path,
    state: &str,
    reason: Option<&str>,
    by: Option<&str>,
    holds: Vec<String>,
    metadata: RecordMetadata,
) -> Result<IncidentRecord, String> {
    let reason = require_reason(reason)?;
    if metadata.origin.as_deref() == Some("pause-all") {
        match read_at(path) {
            Verdict::Stopped(record) | Verdict::Clear(record)
                if record.state == "stopped" && record.origin.as_deref() != Some("pause-all") =>
            {
                return Err(
                    "fleet incident owns the breaker; use fno agent incident clear first".into(),
                );
            }
            Verdict::Unavailable(detail) => {
                return Err(format!("existing breaker is unreadable: {detail}"));
            }
            Verdict::Stopped(_) | Verdict::Clear(_) => {}
        }
    }
    // The machine arm's tests-first hold never replaces a stop someone armed.
    if metadata.origin.as_deref() == Some(MACHINE_ORIGIN)
        && !matches!(read_at(path), Verdict::Clear(_))
    {
        return Err("a stop is already armed".into());
    }
    // A reserve replaces only the machine arm's hold and an older reserve,
    // and the daemon lifts only its own reserve.
    if let Some(origin @ (crate::reserve::RESERVE_ORIGIN | crate::reserve::RESERVE_AUTO_ORIGIN)) =
        metadata.origin.as_deref()
    {
        let current = match read_at(path) {
            Verdict::Stopped(record) => Some(record),
            Verdict::Clear(_) => None,
            Verdict::Unavailable(detail) => {
                return Err(format!("existing breaker is unreadable: {detail}"))
            }
        };
        let owned = current
            .as_ref()
            .is_some_and(|r| r.origin.as_deref() == Some(crate::reserve::RESERVE_AUTO_ORIGIN));
        if state == "clear" && !owned {
            return Err("the daemon's reserve no longer holds the breaker".into());
        }
        if let Some(record) = current.filter(|_| state == "stopped") {
            if !crate::reserve::may_replace(origin, record.origin.as_deref()) {
                return Err(format!(
                    "a stop is already armed (generation {}, reason: {}); a reserve never replaces it",
                    record.generation, record.reason
                ));
            }
        }
    }
    let generation = current_generation(path)? + 1;
    let record = IncidentRecord {
        version: STATE_VERSION,
        state: state.to_string(),
        generation,
        changed_at: utc_now(),
        changed_by: attributed_caller(by),
        reason,
        holds,
        source: Some("file".to_string()),
        target: metadata.target,
        expires_at: metadata.expires_at,
        origin: metadata.origin,
        mail: metadata.mail,
        mail_session_id: metadata.mail_session_id,
        now: metadata.now,
    };
    write_record(path, &record)?;
    Ok(record)
}

/// Record successful mail release without creating another breaker
/// generation. The compare fields prevent a stale resume from marking a newer
/// pause as released.
pub(crate) fn mark_pause_mail_released(
    path: &Path,
    expected_generation: u64,
    owner_session_id: &str,
) -> Result<(), String> {
    let lock_path = path.with_extension("json.lock");
    let lock = crate::chokepoint::take(&crate::chokepoint::FLEET_INCIDENT, &lock_path)
        .map_err(|e| e.to_string())?;
    let result = match read_at(path) {
        Verdict::Clear(mut record) | Verdict::Stopped(mut record)
            if record.state == "clear"
                && record.origin.as_deref() == Some("pause-all")
                && record.mail.as_deref() == Some("armed")
                && record.mail_session_id.as_deref() == Some(owner_session_id)
                && record.generation == expected_generation =>
        {
            record.mail = Some("lifted".to_string());
            write_record(path, &record).map(|()| ())
        }
        Verdict::Unavailable(detail) => Err(format!("breaker became unreadable: {detail}")),
        Verdict::Clear(_) | Verdict::Stopped(_) => {
            Err("pause-all breaker changed before recording mail release".to_string())
        }
    };
    let _ = lock.unlock();
    result
}

/// Parse a `--hold` value: comma-separated scope words, resolved to
/// [`SCOPES`] order with duplicates dropped. An unknown word refuses by
/// name, so a typo can never arm a scope the operator did not mean.
fn parse_hold_list(value: &str) -> Result<Vec<String>, String> {
    let mut words: Vec<&str> = Vec::new();
    for word in value.split(',') {
        let word = word.trim();
        if word.is_empty() {
            continue;
        }
        if !SCOPES.contains(&word) {
            return Err(format!(
                "unknown hold scope {word:?} (valid: {})",
                SCOPES.join(", ")
            ));
        }
        if !words.contains(&word) {
            words.push(word);
        }
    }
    Ok(SCOPES
        .iter()
        .copied()
        .filter(|s| words.contains(s))
        .map(|s| s.to_string())
        .collect())
}

/// Why `--now` cannot ride this stop, if it cannot. The interrupt sits on
/// the machine-wide loops hold, and only an explicit clear resumes the
/// workers it interrupts, so an expiry would strand them.
fn now_refusal(
    now: bool,
    action: &str,
    scoped: bool,
    ttl: bool,
    holds: Option<&[String]>,
) -> Option<&'static str> {
    if !now {
        return None;
    }
    if action == "clear" {
        return Some("--now applies to stop only; a clear resumes every interrupted turn");
    }
    if scoped {
        return Some(
            "--now interrupts the whole fleet; it takes no --session, --territory or reserve",
        );
    }
    if ttl {
        return Some("--now needs an explicit clear to resume the turns it interrupts; drop --ttl");
    }
    if holds.is_some_and(|h| !h.iter().any(|s| s == "loops")) {
        return Some("--now sits on the loops hold; add loops to --hold");
    }
    None
}

/// The running turns follow a machine-wide record: a `--now` stop presses
/// Esc in each one, and a clear types the resume turn into every session
/// a `--now` stop interrupted. A clear also wakes the loops the hold
/// parked at their turn end ([`wake_parked`]): an idle parked loop has no
/// running turn for the `--now` sidecar to carry.
fn follow_turns(home: &crate::paths::AgentsHome, record: &IncidentRecord) {
    if record.state == "stopped" && record.now {
        match crate::stop_now::interrupt_running(home) {
            Ok(sweep) => {
                eprintln!(
                    "fleet-incident: interrupted {} running turn(s)",
                    sweep.interrupted.len()
                );
                for (session, reason) in sweep.failed {
                    eprintln!("fleet-incident: could not interrupt {session}: {reason}");
                }
            }
            Err(error) => eprintln!("fleet-incident: interrupt record not written: {error}"),
        }
    } else if record.state == "clear" {
        let (resumed, missed) = crate::stop_now::resume_interrupted(home);
        if !resumed.is_empty() {
            eprintln!(
                "fleet-incident: resumed {} interrupted session(s)",
                resumed.len()
            );
        }
        for (session, reason) in missed {
            eprintln!("fleet-incident: could not resume {session}: {reason}");
        }
        let (woken, missed) = wake_parked(home, None);
        if !woken.is_empty() {
            eprintln!("fleet-incident: woke {} parked session(s)", woken.len());
        }
        for (session, reason) in missed {
            eprintln!("fleet-incident: could not wake {session}: {reason}");
        }
    }
}

/// One loop the `loops` hold parked at its turn end, recorded when the
/// park happened. A parked loop sits idle with no running turn, so the
/// `--now` sidecar never carries it and only this row tells the clear
/// who to wake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Parked {
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The record that held it: `None` for the machine-wide breaker, or
    /// `session:<id>` / `territory:<scope>` for a targeted one. A clear
    /// wakes only the rows its own record parked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    pub generation: u64,
}

/// The resume prompt the all-clear sends every loop the hold parked.
pub const PARKED_RESUME_TEXT: &str =
    "All clear: the fleet stop is lifted. The hold parked your loop at its turn end. Pick the work back up.";

/// The sidecar beside the breaker naming the loops the hold parked.
pub fn parked_path(home: &crate::paths::AgentsHome) -> PathBuf {
    home.fleet_stop_json()
        .with_file_name("fleet-stop-parked.json")
}

/// Record one loop an incident hold parked at its turn end. The caller
/// passes the `Stopped` record's identity, so a park the incident did not
/// cause (the legacy manual sentinel, a cargo build waiting at an
/// admission door) records nothing: a fleet clear must not wake what it
/// did not hold. One row per session, kept current across stops under the
/// [`crate::chokepoint::FLEET_STOP_PARKED`] lock, so one clear wakes all
/// of them.
pub fn record_parked(
    home: &crate::paths::AgentsHome,
    session: &str,
    cwd: &str,
    held_by: Option<&str>,
    generation: u64,
) {
    if session.is_empty() {
        return;
    }
    let row = Parked {
        session: session.to_string(),
        cwd: Some(cwd.to_string()),
        held_by: held_by.map(str::to_string),
        generation,
    };
    let path = parked_path(home);
    let lock_path = path.with_extension("json.lock");
    let Some(lock) = parked_lock(&lock_path) else {
        return;
    };
    let mut all = read_parked(&path);
    // One row per session, not one per stop: a second park refreshes the
    // row with the hold that currently binds it.
    all.retain(|existing| existing.session != row.session);
    all.push(row);
    if let Err(error) = write_parked(&path, &all) {
        eprintln!("fleet-incident: park record not written: {error}");
    }
    let _ = lock.unlock();
}

/// Split the sidecar into the rows one clear wakes and the rows it leaves:
/// a targeted clear wakes only the loops its own record parked; the
/// machine-wide clear wakes all of them.
fn plan_wakes(rows: &[Parked], target: Option<&str>) -> (Vec<Parked>, Vec<Parked>) {
    match target {
        None => (rows.to_vec(), Vec::new()),
        Some(target) => rows
            .iter()
            .cloned()
            .partition(|row| row.held_by.as_deref() == Some(target)),
    }
}

/// Deliver the parked resume through the native resume door: a parked loop
/// may be live-idle or long exited, and the door reaches both. The reason
/// tokens are the door's own.
fn deliver_resume(row: &Parked) -> Result<(), &'static str> {
    let (sent, reason) = crate::runtime::mail_cli::send::engine::wake_and_deliver(
        &row.session,
        PARKED_RESUME_TEXT,
        row.cwd.as_deref(),
    );
    if sent {
        Ok(())
    } else {
        Err(match reason.as_str() {
            "no-session-uuid" => "no-session-uuid",
            "wake-unrouted" => "wake-unrouted",
            _ => "resume-failed",
        })
    }
}

/// Wake the loops the `loops` hold parked, then drop the sidecar. A
/// targeted clear keeps the rows its own record did not park, so the
/// machine-wide clear still finds them. Returns the sessions woken and
/// those the wake missed.
pub fn wake_parked(
    home: &crate::paths::AgentsHome,
    target: Option<&str>,
) -> (Vec<String>, Vec<(String, &'static str)>) {
    wake_parked_with(home, target, &mut deliver_resume)
}

/// Take the parked-sidecar chokepoint lock, naming a refusal on stderr.
fn parked_lock(lock_path: &Path) -> Option<crate::chokepoint::Held> {
    match crate::chokepoint::take(&crate::chokepoint::FLEET_STOP_PARKED, lock_path) {
        Ok(lock) => Some(lock),
        Err(refused) => {
            eprintln!("fleet-incident: parked record busy: {}", refused.row);
            None
        }
    }
}

/// [`wake_parked`] with the delivery lane injected, so tests read the plan
/// instead of shelling the resume door.
fn wake_parked_with(
    home: &crate::paths::AgentsHome,
    target: Option<&str>,
    deliver: &mut dyn FnMut(&Parked) -> Result<(), &'static str>,
) -> (Vec<String>, Vec<(String, &'static str)>) {
    let path = parked_path(home);
    let lock_path = path.with_extension("json.lock");
    // Phase 1, locked: read and plan. The lock drops before any delivery -
    // a resume can take minutes, and a park racing the clear must not
    // starve on the chokepoint wait, or its row is lost for good.
    let to_wake = {
        let Some(lock) = parked_lock(&lock_path) else {
            return (Vec::new(), Vec::new());
        };
        let planned = plan_wakes(&read_parked(&path), target).0;
        let _ = lock.unlock();
        planned
    };
    // Phase 2, unlocked: deliver. Every attempt is named either way.
    let (mut woken, mut missed) = (Vec::new(), Vec::new());
    for row in &to_wake {
        match deliver(row) {
            Ok(()) => woken.push(row.session.clone()),
            Err(reason) => missed.push((row.session.clone(), reason)),
        }
    }
    // Phase 3, locked: drop the rows this clear attempted, keep the rows
    // parks wrote while it ran, and remove the file when none remain. A
    // sidecar left behind would wake the same loops at the next clear.
    let attempted: Vec<&str> = to_wake.iter().map(|row| row.session.as_str()).collect();
    let Some(lock) = parked_lock(&lock_path) else {
        return (woken, missed);
    };
    let mut all = read_parked(&path);
    all.retain(|row| !attempted.contains(&row.session.as_str()));
    if all.is_empty() {
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("fleet-incident: {}: {error}", path.display());
            }
        }
    } else if let Err(error) = write_parked(&path, &all) {
        eprintln!("fleet-incident: parked record not rewritten: {error}");
    }
    let _ = lock.unlock();
    (woken, missed)
}

fn read_parked(path: &Path) -> Vec<Parked> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_parked(path: &Path, rows: &[Parked]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(rows)?)?;
    std::fs::rename(&tmp, path)
}

/// One receipt line, JSON, on stdout: the resulting state, its generation,
/// and the typed reach it carries.
fn print_receipt(record: &IncidentRecord) {
    let (holds, admits) = reach(record);
    println!(
        "{}",
        serde_json::json!({
            "state": record.state,
            "generation": record.generation,
            "holds": holds,
            "admits": admits,
            "changed_at": record.changed_at,
            "changed_by": record.changed_by,
            "reason": record.reason,
            "target": record.target,
            "expires_at": record.expires_at,
            "now": record.now,
        })
    );
}

fn print_usage() {
    println!(
        "usage: fno-agent fleet-incident stop --reason <text> [--hold spawns,tests,merges,loops] [--now] [--session <id>|--territory <scope>] [--ttl <dur>] | reserve stream|edit [--for <dur>, default 2h] [--reason <text>] | clear --reason <text> [--session <id>|--territory <scope>] | claim <incident> --pr <n> [--by <who>] [--note <text>] | cutover save|restore (see `fleet-incident cutover --help`) | status [--json] | check [--scope spawns|tests|merges|loops] [--json]"
    );
}

/// Strict flag parse for the read-only arms (status/check): only --json is
/// accepted, so a mistyped flag refuses with usage instead of silently
/// flipping the output format a caller is parsing.
fn parse_read_flags(rest: &[String]) -> Result<bool, i32> {
    let mut as_json = false;
    for a in rest {
        match a.as_str() {
            "--json" | "-J" => as_json = true,
            other => {
                eprintln!("fleet-incident: unrecognized argument {other:?}");
                return Err(2);
            }
        }
    }
    Ok(as_json)
}

/// Strict flag parse for `check`: `--json`/`-J` and one `--scope` word,
/// default `spawns`. The scope's value is consumed here, so `--scope tests`
/// cannot leave `tests` behind as a stray positional.
fn parse_check_flags(rest: &[String]) -> Result<(bool, &str), i32> {
    let mut as_json = false;
    let mut scope: &str = "spawns";
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--json" | "-J" => as_json = true,
            "--scope" => match rest.get(i + 1) {
                Some(v) if SCOPES.contains(&v.as_str()) => {
                    scope = v.as_str();
                    i += 1;
                }
                Some(other) => {
                    eprintln!(
                        "fleet-incident: unknown check scope {other:?} (valid: {})",
                        SCOPES.join(", ")
                    );
                    return Err(2);
                }
                None => {
                    eprintln!("fleet-incident: --scope needs a value");
                    return Err(2);
                }
            },
            other => {
                eprintln!("fleet-incident: unrecognized argument {other:?}");
                return Err(2);
            }
        }
        i += 1;
    }
    Ok((as_json, scope))
}

fn check_json(verdict: &Verdict, scope: &str) -> serde_json::Value {
    let (state, generation, reason, holds, admits) = match verdict {
        Verdict::Clear(record) => (
            "clear",
            Some(record.generation),
            record.reason.clone(),
            Vec::new(),
            SCOPES.iter().map(|scope| scope.to_string()).collect(),
        ),
        Verdict::Stopped(record) => {
            let (holds, admits) = reach(record);
            (
                "stopped",
                Some(record.generation),
                record.reason.clone(),
                holds,
                admits,
            )
        }
        Verdict::Unavailable(detail) => (
            "unavailable",
            None,
            detail.clone(),
            SCOPES.iter().map(|scope| scope.to_string()).collect(),
            Vec::new(),
        ),
    };
    serde_json::json!({
        "state": state,
        "generation": generation,
        "reason": reason,
        "scope": scope,
        "holds": holds,
        "admits": admits,
    })
}

/// Binary entry: `fleet-incident stop|clear|reserve|status|check`.
pub fn run_fleet_incident(args: &[String]) -> i32 {
    let Some(action) = args.first() else {
        print_usage();
        return 2;
    };
    let rest = &args[1..];
    // The fleet-sweep watermark ops ride this action as arguments (law
    // d-fe66560a allows no new client action; gh-budget and cutover are the
    // precedent): `fleet-incident fleet-state <op> ...` (see fleet_state.rs).
    // A watermark must be writable when the daemon itself is the thing wedged.
    if action.as_str() == "fleet-state" {
        return crate::fleet_state::run(rest);
    }
    if matches!(action.as_str(), "-h" | "--help" | "help")
        || rest
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        print_usage();
        return 0;
    }
    // `reserve <preset>` is a stop with the preset's holds, a default time
    // box and the reserve origin, parsed by the same flag loop.
    let reserve = match action.as_str() {
        "reserve" => match rest.first().and_then(|p| crate::reserve::preset_holds(p)) {
            Some(holds) => Some((rest[0].clone(), holds)),
            None => {
                eprintln!("fleet-incident: reserve needs a preset: stream (holds spawns and tests) or edit (holds tests)");
                return 2;
            }
        },
        _ => None,
    };
    let (action, rest) = match reserve {
        Some(_) => ("stop", &rest[1..]),
        None => (action.as_str(), rest),
    };
    match action {
        "stop" | "clear" => {
            let mut reason: Option<String> = None;
            let mut by: Option<String> = None;
            let mut holds: Option<Vec<String>> = None;
            let mut raw_target: Option<(String, String)> = None;
            let mut ttl_ms: Option<u64> = None;
            let mut now = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--now" => {
                        now = true;
                        i += 1;
                    }
                    "--reason" => {
                        match rest.get(i + 1) {
                            Some(v) => reason = Some(v.clone()),
                            None => {
                                eprintln!("fleet-incident: --reason needs a value");
                                return 2;
                            }
                        }
                        i += 2;
                    }
                    "--by" => {
                        match rest.get(i + 1) {
                            Some(v) => by = Some(v.clone()),
                            None => {
                                eprintln!("fleet-incident: --by needs a value");
                                return 2;
                            }
                        }
                        i += 2;
                    }
                    "--hold" => {
                        match rest.get(i + 1) {
                            Some(v) => match parse_hold_list(v) {
                                Ok(h) => holds = Some(h),
                                Err(e) => {
                                    eprintln!("fleet-incident: {e}");
                                    return 2;
                                }
                            },
                            None => {
                                eprintln!("fleet-incident: --hold needs a value");
                                return 2;
                            }
                        }
                        i += 2;
                    }
                    "--session" | "--territory" => {
                        let flag = rest[i].as_str();
                        let Some(value) = rest.get(i + 1) else {
                            eprintln!("fleet-incident: {flag} needs a value");
                            return 2;
                        };
                        if raw_target.is_some() {
                            eprintln!("fleet-incident: choose one of --session or --territory");
                            return 2;
                        }
                        let kind = if flag == "--session" {
                            "session"
                        } else {
                            "territory"
                        };
                        raw_target = Some((kind.to_string(), value.clone()));
                        i += 2;
                    }
                    "--ttl" | "--for" => {
                        match rest.get(i + 1) {
                            Some(value) => match parse_ttl(value) {
                                Ok(parsed) => ttl_ms = Some(parsed),
                                Err(error) => {
                                    eprintln!("fleet-incident: {error}");
                                    return 2;
                                }
                            },
                            None => {
                                eprintln!("fleet-incident: --ttl needs a value");
                                return 2;
                            }
                        }
                        i += 2;
                    }
                    other => {
                        eprintln!("fleet-incident: unrecognized argument {other:?}");
                        return 2;
                    }
                }
            }
            // A stop without --hold holds every scope; a re-stop with a new
            // list is how the reach changes, and it bumps the generation. A
            // clear lifts every scope, so an explicit --hold there is a
            // misunderstanding worth refusing, not ignoring.
            if action == "clear" && holds.is_some() {
                eprintln!("fleet-incident: clear lifts every scope; arm a reach with stop --hold");
                return 2;
            }
            if action == "clear" && ttl_ms.is_some() {
                eprintln!("fleet-incident: --ttl applies to stop only");
                return 2;
            }
            if let Some(refusal) = now_refusal(
                now,
                action,
                raw_target.is_some() || reserve.is_some(),
                ttl_ms.is_some(),
                holds.as_deref(),
            ) {
                eprintln!("fleet-incident: {refusal}");
                return 2;
            }
            if let Some((preset, preset_holds)) = &reserve {
                if holds.is_some() || raw_target.is_some() {
                    eprintln!(
                        "fleet-incident: a reserve sets its own holds on the machine-wide record"
                    );
                    return 2;
                }
                holds = Some(preset_holds.clone());
                ttl_ms = ttl_ms.or(Some(crate::reserve::DEFAULT_FOR_MS));
                reason = reason.or_else(|| {
                    Some(format!(
                        "the user reserved the machine for {preset}; `fno agent incident clear` ends it early"
                    ))
                });
            }
            let home = crate::paths::AgentsHome::from_env();
            let cwd = match std::env::current_dir() {
                Ok(cwd) => cwd,
                Err(error) => {
                    eprintln!("fleet-incident: cannot resolve cwd: {error}");
                    return 2;
                }
            };
            let target = match raw_target {
                Some((kind, value)) => {
                    let value = match kind.as_str() {
                        "session" => session_target_value(&value, &home),
                        "territory" => territory_target_value(&value, &cwd),
                        _ => unreachable!(),
                    };
                    match value {
                        Ok(value) => Some(format!("{kind}:{value}")),
                        Err(error) => {
                            eprintln!("fleet-incident: {error}");
                            return 2;
                        }
                    }
                }
                None => None,
            };
            let path = match target.as_deref() {
                Some(target) => match target_path(&home, target) {
                    Ok(path) => path,
                    Err(error) => {
                        eprintln!("fleet-incident: {error}");
                        return 2;
                    }
                },
                None => fleet_stop_path(&home),
            };
            let held = if action == "stop" {
                match target.as_deref() {
                    Some(target) => match target_holds(target, holds) {
                        Ok(holds) => holds,
                        Err(error) => {
                            eprintln!("fleet-incident: {error}");
                            return 2;
                        }
                    },
                    None => holds
                        .unwrap_or_else(|| SCOPES.iter().map(|scope| scope.to_string()).collect()),
                }
            } else {
                Vec::new()
            };
            let expiry_ms = if action == "stop" {
                match (target.is_some(), ttl_ms) {
                    (true, None) => Some(DEFAULT_TARGET_TTL_MS),
                    (_, ttl) => ttl,
                }
            } else {
                None
            };
            let expires_at = match expiry_ms.map(expires_after).transpose() {
                Ok(expires_at) => expires_at,
                Err(error) => {
                    eprintln!("fleet-incident: {error}");
                    return 2;
                }
            };
            let machine_wide = target.is_none();
            let prior = match read_at(&path) {
                Verdict::Stopped(r) => Some(r),
                _ => None,
            };
            match write_transition_with_metadata(
                &path,
                if action == "stop" { "stopped" } else { "clear" },
                reason.as_deref(),
                by.as_deref(),
                held,
                RecordMetadata {
                    now,
                    target,
                    expires_at,
                    origin: reserve
                        .as_ref()
                        .map(|_| crate::reserve::RESERVE_ORIGIN.to_string()),
                    ..RecordMetadata::default()
                },
            ) {
                Ok(record) => {
                    print_receipt(&record);
                    // The doors hold new tests; the running ones follow the
                    // record here, paused or resumed, with one bus line.
                    if machine_wide {
                        match crate::test_hold::reconcile(&home) {
                            Ok(outcome) => {
                                if let Some(line) = outcome.line() {
                                    eprintln!("fleet-incident: {line}");
                                }
                            }
                            Err(error) => {
                                eprintln!("fleet-incident: test hold not applied: {error}")
                            }
                        }
                        if let Some(sent) =
                            crate::test_hold::announce_untested(prior.as_ref(), &record)
                        {
                            if let Some(id) = sent.announced {
                                eprintln!("fleet-incident: announced {id}");
                            }
                            if let Some(error) = sent.announce_error {
                                eprintln!("fleet-incident: announce failed: {error}");
                            }
                        }
                        follow_turns(&home, &record);
                    } else if action == "clear" {
                        // A targeted clear wakes only the loops its own
                        // record parked; the rows a wider hold parked stay
                        // for the machine-wide clear. The record carries
                        // the target: the local binding moved into the
                        // transition's metadata above.
                        let (woken, missed) = wake_parked(&home, record.target.as_deref());
                        if !woken.is_empty() {
                            eprintln!("fleet-incident: woke {} parked session(s)", woken.len());
                        }
                        for (session, reason) in missed {
                            eprintln!("fleet-incident: could not wake {session}: {reason}");
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("fleet-incident {action} refused: {e}");
                    1
                }
            }
        }
        "status" => {
            let as_json = match parse_read_flags(rest) {
                Ok(v) => v,
                Err(code) => return code,
            };
            let home = crate::paths::AgentsHome::from_env();
            let targets = targeted_statuses(&home);
            let path = fleet_stop_path(&home);
            match read_at(&path) {
                Verdict::Clear(record) => {
                    if as_json {
                        println!("{}", machine_status_json(&record, "clear", &targets));
                    } else {
                        print_machine_status(&record, "clear", &targets);
                    }
                    0
                }
                Verdict::Stopped(record) => {
                    if as_json {
                        println!("{}", machine_status_json(&record, "stopped", &targets));
                    } else {
                        print_machine_status(&record, "stopped", &targets);
                    }
                    1
                }
                Verdict::Unavailable(detail) => {
                    if as_json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "state": "unavailable",
                                "detail": detail,
                                "targets": targets.iter().map(TargetStatus::json).collect::<Vec<_>>(),
                            })
                        );
                    } else {
                        eprintln!("fleet incident state UNAVAILABLE: {detail}");
                        for target in &targets {
                            target.print_human();
                        }
                    }
                    1
                }
            }
        }
        "claim" => crate::incident_claim::run_claim(rest),
        "check" => {
            // Admission verdict for callers that cannot link this crate (the
            // spawn gate). Asks one scope's question - the spawn gate's own
            // scope is `spawns` - so a stop that holds only tests or merges
            // reads as clear here. Exit 0 clear, 90 stopped, 91 unavailable
            // - and the JSON names which, so an exit code read alone can
            // never confuse "stopped" with "cannot tell".
            let (as_json, scope) = match parse_check_flags(rest) {
                Ok(v) => v,
                Err(code) => return code,
            };
            let v = verdict_for(scope);
            if as_json {
                println!("{}", check_json(&v, scope));
            }
            match v {
                Verdict::Clear(_) => 0,
                Verdict::Stopped(r) => {
                    eprintln!(
                        "fleet-stop: admission refused (generation {}, reason: {})",
                        r.generation, r.reason
                    );
                    EXIT_CHECK_STOPPED
                }
                Verdict::Unavailable(d) => {
                    eprintln!("fleet-stop-unavailable: incident state unreadable: {d}");
                    EXIT_CHECK_UNAVAILABLE
                }
            }
        }
        _ => {
            print_usage();
            2
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fno-fleet-incident-{}-{tag}", std::process::id()));
        // Fresh state here, ONCE: a start-of-test cleanup after this create
        // would delete the directory the test is about to write into.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("fleet-stop.json")
    }

    fn cleanup(path: &Path) {
        let _ = std::fs::remove_file(path);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }

    #[test]
    fn the_announcement_names_the_loops_level_and_now_refuses_what_strands_a_turn() {
        let mut record = default_clear();
        record.state = "stopped".into();
        record.holds = vec!["loops".into()];
        assert!(record.hold_sentence().contains("loops (turn-end:"));
        record.now = true;
        assert!(record.hold_sentence().contains("loops (now:"));
        assert!(crate::test_hold::hold_body(&record).contains("until the all-clear"));

        let loops = ["loops".to_string()];
        let spawns = ["spawns".to_string()];
        assert_eq!(
            now_refusal(true, "stop", false, false, Some(&loops[..])),
            None
        );
        assert_eq!(now_refusal(true, "stop", false, false, None), None);
        assert!(now_refusal(true, "clear", false, false, None).is_some());
        assert!(now_refusal(true, "stop", true, false, None).is_some());
        assert!(now_refusal(true, "stop", false, true, None).is_some());
        assert!(now_refusal(true, "stop", false, false, Some(&spawns[..])).is_some());
    }

    #[test]
    fn stop_increments_generation_and_a_fresh_read_sees_it() {
        let path = tmp_path("roundtrip");
        let stopped = write_transition(&path, "stopped", Some("wedged lock"), Some("op"), vec![])
            .expect("stop writes");
        assert_eq!(stopped.generation, 1);
        assert_eq!(stopped.state, "stopped");
        assert_eq!(stopped.changed_by, "op");
        // A FRESH read (the process-boundary proof): the record on disk, not
        // the value in hand, carries the verdict.
        match read_at(&path) {
            Verdict::Stopped(r) => {
                assert_eq!(r.generation, 1);
                assert_eq!(r.reason, "wedged lock");
                assert_eq!(r.version, STATE_VERSION);
                assert!(!r.changed_at.is_empty());
            }
            other => panic!("expected stopped after fresh read, got {other:?}"),
        }
        cleanup(&path);
    }

    #[test]
    fn the_grade_side_hold_line_mirrors_the_cargo_door_predicate() {
        let mut held = default_clear();
        held.state = "stopped".into();
        held.holds = vec!["tests".into()];
        held.generation = 7;
        held.reason = "Machine overloaded".into();
        let line = tests_hold_line_for(&scope_verdict(Verdict::Stopped(held), "tests"))
            .expect("a held tests stop names a line");
        assert!(line.contains("generation 7"), "{line}");
        assert!(line.contains("no grade"), "{line}");

        // A stop that holds another scope never blocks a grade.
        let mut loops_only = default_clear();
        loops_only.state = "stopped".into();
        loops_only.holds = vec!["loops".into()];
        assert!(
            tests_hold_line_for(&scope_verdict(Verdict::Stopped(loops_only), "tests")).is_none()
        );

        assert!(tests_hold_line_for(&Verdict::Clear(default_clear())).is_none());

        // Unreadable state parks the cargo door fail-closed, so the grade
        // gate holds too.
        let line = tests_hold_line_for(&Verdict::Unavailable("disk full".into()))
            .expect("unreadable state holds the grade gate");
        assert!(line.contains("disk full"), "{line}");
        assert!(line.contains("fail-closed"), "{line}");
    }

    #[test]
    fn corrupt_state_is_unavailable_never_clear() {
        let path = tmp_path("corrupt");
        std::fs::write(&path, b"{not json").unwrap();
        match read_at(&path) {
            Verdict::Unavailable(detail) => assert!(!detail.is_empty()),
            other => panic!("expected unavailable, got {other:?}"),
        }
        cleanup(&path);
    }

    #[test]
    fn unreadable_state_refuses_the_write_instead_of_overwriting() {
        let path = tmp_path("refuse-overwrite");
        std::fs::write(&path, b"garbage").unwrap();
        let err = write_transition(&path, "stopped", Some("reason"), None, vec![])
            .expect_err("write over unreadable state must refuse");
        assert!(err.contains("unreadable"));
        cleanup(&path);
    }

    #[test]
    fn pause_all_alias_cannot_race_over_or_clear_an_incident() {
        let path = tmp_path("pause-all-incident-race");
        write_transition(&path, "stopped", Some("incident"), Some("op"), vec![]).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let metadata = || RecordMetadata {
            origin: Some("pause-all".into()),
            mail: Some("kept".into()),
            ..RecordMetadata::default()
        };

        let stopped = write_transition_with_metadata(
            &path,
            "stopped",
            Some("pause-all"),
            Some("op"),
            vec!["spawns".into(), "loops".into()],
            metadata(),
        );
        let cleared = write_transition_with_metadata(
            &path,
            "clear",
            Some("resume-all"),
            Some("op"),
            Vec::new(),
            metadata(),
        );

        assert!(stopped.unwrap_err().contains("incident owns the breaker"));
        assert!(cleared.unwrap_err().contains("incident owns the breaker"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        cleanup(&path);
    }

    #[test]
    fn an_incident_park_records_once_and_a_targeted_clear_wakes_only_its_own_rows() {
        let path = tmp_path("park");
        let dir = path.parent().unwrap().to_path_buf();
        let home = crate::paths::AgentsHome::at(dir);
        record_parked(&home, "uuuu-1111", "/repo/a", None, 7);
        record_parked(&home, "uuuu-2222", "/repo/b", Some("session:uuuu-2222"), 8);
        // The same park fires at every turn end while the hold stands: one
        // row per session, not one per boundary.
        record_parked(&home, "uuuu-1111", "/repo/a", None, 7);
        let rows = read_parked(&parked_path(&home));
        assert_eq!(rows.len(), 2, "dedupe keeps one row per session: {rows:?}");

        let (to_wake, left) = plan_wakes(&rows, Some("session:uuuu-2222"));
        assert_eq!(to_wake.len(), 1);
        let [scoped] = to_wake.as_slice() else {
            panic!("the targeted plan holds one row, not: {to_wake:?}");
        };
        assert_eq!(scoped.session, "uuuu-2222");
        assert_eq!(left.len(), 1);
        // The machine-wide clear wakes both.
        let (all, none) = plan_wakes(&rows, None);
        assert_eq!(all.len(), 2);
        assert!(none.is_empty());
        drop_parked_files(&home);
        cleanup(&path);
    }

    #[test]
    fn the_parked_wake_names_its_misses_and_keeps_foreign_rows_for_the_wider_clear() {
        let path = tmp_path("wake");
        let dir = path.parent().unwrap().to_path_buf();
        let home = crate::paths::AgentsHome::at(dir);
        record_parked(&home, "uuuu-3333", "/repo/c", Some("session:uuuu-3333"), 9);
        record_parked(&home, "uuuu-4444", "/repo/d", None, 9);

        // The targeted clear attempts its own row, fails it, names the
        // miss, and leaves the machine-held row for the wider clear.
        let (woken, missed) = wake_parked_with(&home, Some("session:uuuu-3333"), &mut |_| {
            Err("resume-failed")
        });
        assert!(woken.is_empty());
        assert_eq!(missed, vec![("uuuu-3333".to_string(), "resume-failed")]);
        let rows = read_parked(&parked_path(&home));
        assert_eq!(
            rows.len(),
            1,
            "the machine-held row stays for the wider clear: {rows:?}"
        );
        let [machine_row] = rows.as_slice() else {
            unreachable!("len 1 asserted above: {rows:?}");
        };
        assert_eq!(machine_row.session, "uuuu-4444");

        // The machine-wide clear wakes the rest and drops the sidecar.
        let (woken, missed) = wake_parked_with(&home, None, &mut |row| {
            assert_eq!(row.session, "uuuu-4444");
            Ok(())
        });
        assert_eq!(woken, vec!["uuuu-4444".to_string()]);
        assert!(missed.is_empty());
        assert!(!parked_path(&home).exists());
        drop_parked_files(&home);
        cleanup(&path);
    }

    /// The parked sidecar and its lock live beside the breaker file
    /// `cleanup` removes; drop them so the temp directory empties.
    fn drop_parked_files(home: &crate::paths::AgentsHome) {
        let parked = parked_path(home);
        let _ = std::fs::remove_file(&parked);
        let _ = std::fs::remove_file(parked.with_extension("json.lock"));
    }
}

/// The `fleet-incident` client action's routing: the family body that used
/// to live inline in bin/client.rs. gh-budget and cutover ride this action
/// as its subcommands (law d-fe66560a allows no new client action), so the
/// dispatch answers before every gh call even when the daemon is the thing
/// wedged; the stdin door catches a bare admit.
pub async fn run_dispatch(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("gh-budget") {
        return crate::gh_budget::run_gh_budget(&args[1..]);
    }
    // `cutover` quiesces the writers and snapshots the stores for a machine
    // move; it rides this action for the same reason.
    if args.first().map(String::as_str) == Some("cutover") {
        return crate::cutover::run_cutover(&args[1..]).await;
    }
    if args.is_empty() {
        match crate::gh_budget::run_gh_budget_stdin_door() {
            -1 => {}
            code => return code,
        }
    }
    run_fleet_incident(args)
}
