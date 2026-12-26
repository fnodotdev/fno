//! One setup run, whoever shows it. `fno do wizard` answers it through a
//! terminal and the desktop app through its window; both hosts get the same
//! first offer, walk, GitHub App exchange, writes and report from here, so
//! the two cannot disagree about what setup asks or changes.
//!
//! Sidecar files live beside the model catalog state, all best-effort:
//! `wizard-report.json` carries status, screens, checks and the redacted
//! apply JSON, `wizard-answers.toml` carries the committed answers keyed by
//! screen id, and `wizard-lock` carries the pid of the live run. A run that
//! cannot take the lock writes nothing. A finished or skipped run also
//! writes `wizard-done`, the machine-level marker the first-run gate reads:
//! a fresh install (or a cancelled run) leaves it unset, so the next launch
//! offers setup.

use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::model_catalog;
use crate::pid::Pid;
use crate::setup_autowire::HARNESS_LIST;
use crate::setup_detect;
use crate::setup_profile;
use crate::setup_run::{self, Applied, ApplyHost, Landed};
use crate::wizard::{
    self, Answer, Found, Next, Pick, Preset, Probe, Probes, Prompter, RoundTrip, State,
};

/// Ends a running check from another thread, as the app does when it quits.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// One harness or model check, as it runs.
#[derive(Debug, Clone, Copy)]
pub enum Check<'a> {
    Started {
        harness: &'a str,
        model: Option<&'a str>,
    },
    Passed {
        harness: &'a str,
        ms: u64,
    },
    Failed {
        harness: &'a str,
        why: &'a str,
    },
}

/// What a run does once the person approved the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The GitHub App exchange, which asks for a code.
    GithubApp,
    /// The writes. `app` is how the exchange ended, when one ran.
    Apply { app: Option<bool> },
}

/// Where the wiring command's lines go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireOut {
    Stdout,
    Stderr,
    /// Read here, one [`Landed`] row at a time.
    Rows,
}

/// The screen a run shows itself on.
pub trait Host: Prompter + ApplyHost {
    /// The machine is measured and the first question is next.
    fn opened(&mut self) {}
    /// The state before each screen of the walk.
    fn at(&mut self, state: &State);
    fn phase(&mut self, _phase: Phase) {}
    /// Where a check reports, from inside the walk.
    fn checks(&self) -> Box<dyn Fn(Check<'_>)>;
    fn wiring(&mut self) -> WireOut;
    /// One line of the wiring's progress.
    fn line(&mut self, text: &str);
    /// The person cancelled by skipping the whole of setup.
    fn skip_asked(&self) -> bool;
    /// Why the last question could not be read, when that ended the run.
    fn unread(&self) -> Option<String> {
        None
    }
}

/// What a host brings to a run.
pub struct Run<'a> {
    /// The `fno` every check and write runs.
    pub fno: PathBuf,
    /// The project folder. `None` skips the project step.
    pub root: Option<PathBuf>,
    pub cancel: Cancel,
    pub preset: Option<Preset>,
    pub join: Option<(&'a setup_profile::Profile, &'a [setup_profile::DiffRow])>,
    /// Offer to wire everything found before the first step.
    pub offer: bool,
}

/// The git repository this process stands in, or `None` outside one: an app
/// opened from the Dock stands in `/`.
pub fn project_here() -> Option<PathBuf> {
    Some(setup_run::repo_root()).filter(|root| root.join(".git").exists())
}

/// How a finished run went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Walked,
    Recommended,
    Skipped,
}

/// What a finished run leaves the person with.
#[derive(Debug, Clone)]
pub struct Summary {
    pub way: Way,
    pub landed: Vec<Landed>,
    pub next: String,
    pub report_file: PathBuf,
    pub answers_file: Option<PathBuf>,
    pub report: serde_json::Value,
}

/// How a run ended.
#[derive(Debug, Clone)]
pub enum End {
    Finished(Summary),
    /// Nothing was written. The report JSON says so.
    Cancelled(serde_json::Value),
    /// A question could not be read, and nothing was written.
    Unread {
        why: String,
        report: serde_json::Value,
    },
    /// Another live run holds the lock.
    Busy(u32),
    /// Setup cannot keep its own files here.
    NoFile {
        path: PathBuf,
        why: String,
    },
}

fn sidecar() -> PathBuf {
    crate::state_layout::place(&model_catalog::state_dir(), "sidecar")
}

pub(crate) fn report_path() -> PathBuf {
    sidecar().join("wizard-report.json")
}

fn answers_path() -> PathBuf {
    sidecar().join("wizard-answers.toml")
}

fn lock_path() -> PathBuf {
    sidecar().join("wizard-lock")
}

/// The first-run marker, inside the `sidecar/` folder the state-root
/// inventory already owns: a finished or skipped wizard writes it, so the
/// bare-`fno` gate fires once per machine, never on every launch.
fn done_marker_in(state_dir: &std::path::Path) -> PathBuf {
    crate::state_layout::place(state_dir, "sidecar").join("wizard-done")
}

fn done_marker_path() -> PathBuf {
    done_marker_in(&model_catalog::state_dir())
}

/// True while the machine's wizard has never finished and the machine has
/// never been set up: the bare-`fno` first-run gate runs the wizard once,
/// then opens the mux. A machine that already carries config predates the
/// wizard marker, so the gate stamps it and stands down. A run that was
/// killed after it wrote some keys left its lock behind, so the gate offers
/// setup again whatever the config holds. `pub`, not
/// `pub(crate)`: the front door's bin target reads it across the crate
/// boundary.
pub fn first_run_needed() -> bool {
    let state_dir = model_catalog::state_dir();
    if !first_run_needed_in(&state_dir) {
        return false;
    }
    if left_unfinished(&lock_path()) {
        return true;
    }
    if machine_configured_in(&state_dir) {
        write_done_marker();
        return false;
    }
    true
}

fn first_run_needed_in(state_dir: &std::path::Path) -> bool {
    !done_marker_in(state_dir).exists()
}

/// A machine counts as set up when its global config sets any key, or an
/// older setup run left its done marker or a joined profile behind.
fn machine_configured_in(state_dir: &std::path::Path) -> bool {
    let sidecar = crate::state_layout::place(state_dir, "sidecar");
    if sidecar.join("setup-done").exists() || sidecar.join("setup-profile.toml").exists() {
        return true;
    }
    fs::read_to_string(state_dir.join("config.toml"))
        .map(|text| {
            text.lines().any(|line| {
                let line = line.trim();
                !line.is_empty() && !line.starts_with('#')
            })
        })
        .unwrap_or(false)
}

/// The live value of a dotted key in the global config, as the text the
/// wizard's rows carry. `None` when the file, the key, or a scalar value
/// is missing.
fn global_config_value(key: &str) -> Option<String> {
    let text = fs::read_to_string(crate::config_defaults::global_config_path()).ok()?;
    let root = text.parse::<toml::Value>().ok()?;
    let mut cur = &root;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    match cur {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Boolean(_) | toml::Value::Integer(_) | toml::Value::Float(_) => {
            Some(cur.to_string())
        }
        _ => None,
    }
}

/// Best-effort like every sidecar write: a marker that cannot land only
/// means the gate offers the wizard again next launch, so an error prints
/// and the wizard's success never depends on this write.
pub(crate) fn write_done_marker() {
    let path = done_marker_path();
    if let Some(dir) = path.parent() {
        if let Err(e) = fs::create_dir_all(dir) {
            eprintln!("fno do wizard: cannot create {}: {e}", dir.display());
            return;
        }
    }
    if let Err(e) = fs::write(&path, setup_run::marker_line()) {
        eprintln!("fno do wizard: cannot write {}: {e}", path.display());
    }
}

/// One setup at a time per user: the pid file is both the lock and the sign
/// of a run that never finished. Removed on every exit path, panics
/// included; only a hard kill leaks it, and the next run takes it over.
struct LockGuard {
    path: PathBuf,
}

/// Why a run did not get the lock.
#[derive(Debug)]
enum LockFault {
    Busy(u32),
    Io(io::Error),
}

/// The process that holds the lock at `path`, while it lives. A process that
/// started after the lock was written only reuses the number.
fn lock_holder(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let pid = Pid::new(text.trim().parse().ok()?).filter(|p| p.exists())?;
    let written = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let reused = pid
        .started_epoch()
        .is_some_and(|started| started > written.as_secs_f64() + 1.0);
    (!reused).then(|| pid.as_u32())
}

/// A lock whose process is gone: that run never finished.
fn left_unfinished(path: &Path) -> bool {
    path.exists() && lock_holder(path).is_none()
}

impl LockGuard {
    fn take(path: PathBuf) -> Result<LockGuard, LockFault> {
        // The pid is in the file before the file has its name, and a link
        // never replaces: of two runs that start together, one gets the lock.
        let mine = path.with_extension(std::process::id().to_string());
        let linked = fs::write(&mine, format!("{}\n", std::process::id())).and_then(|()| {
            fs::hard_link(&mine, &path).or_else(|e| {
                if e.kind() != io::ErrorKind::AlreadyExists || lock_holder(&path).is_some() {
                    return Err(e);
                }
                // The run that wrote this lock is dead.
                fs::remove_file(&path)?;
                fs::hard_link(&mine, &path)
            })
        });
        // Best-effort: a leftover names no lock.
        fs::remove_file(&mine).ok();
        match linked {
            Ok(()) => Ok(LockGuard { path }),
            Err(e) => Err(match lock_holder(&path) {
                Some(pid) => LockFault::Busy(pid),
                None => LockFault::Io(e),
            }),
        }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        // A lock that stays names a dead process, and the next run takes it.
        fs::remove_file(&self.path).ok();
    }
}

/// The one detection pass behind the flow's first screens: markers from the
/// sidecar, the live band clause parsed by the same parser the run step
/// uses, harness presence from `setup_detect`, and env names plus models
/// from the bundled catalog. Read-only; a missing catalog just means empty
/// screens, which the flow self-skips legally.
fn real_detect(root: Option<&Path>) -> wizard::Detect {
    let mut detect = wizard::Detect::fresh();
    detect.markers_present =
        setup_profile::profile_path().exists() || setup_profile::in_progress_flag().exists();
    detect.auto_merge = global_config_value("auto_merge.enabled").and_then(|v| v.parse().ok());
    detect.band = setup_detect::budget_clause().and_then(|c| setup_detect::parse_budget_clause(&c));
    detect.in_repo = root.is_some_and(|r| r.join(".git").exists());
    detect.harnesses = detect_harnesses(root.unwrap_or(Path::new(".")));
    let (keys, models) = catalog_keys_and_models();
    detect.env_keys = keys;
    detect.models = models;
    detect
}

fn detect_harnesses(root: &Path) -> Vec<Found> {
    let doc = setup_detect::detect(root, None);
    let rows = doc
        .get("harnesses")
        .and_then(|h| h.as_array())
        .cloned()
        .unwrap_or_default();
    found_harnesses(&rows)
}

/// The wizard's harness vec models found machines (`Found`'s contract), so
/// the look screen's count, the checklist's default ticks and the harness
/// gate's installed grace all read it as "found". Detection looks at every
/// known harness; a row whose binary is not on PATH is left out here.
fn found_harnesses(rows: &[serde_json::Value]) -> Vec<Found> {
    let mut found = Vec::new();
    for row in rows {
        let on_path = row
            .get("on_path")
            .and_then(|p| p.as_bool())
            .unwrap_or(false);
        if !on_path {
            continue;
        }
        let name = row.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if let Some(h) = HARNESS_LIST.iter().find(|h| h.name == name) {
            found.push(Found {
                name: h.name,
                by: "on PATH",
            });
        }
    }
    found
}

fn catalog_keys_and_models() -> (Vec<(&'static str, &'static str)>, Vec<String>) {
    let mut keys = Vec::new();
    let mut models: Vec<String> = Vec::new();
    let dir = model_catalog::state_dir();
    model_catalog::refresh_if_stale(&dir);
    let Ok(catalog) = model_catalog::load(&dir) else {
        return (keys, models);
    };
    for (harness, provider) in [
        ("claude", "anthropic"),
        ("codex", "openai"),
        ("gemini", "google"),
    ] {
        let Some(p) = catalog.get(provider) else {
            continue;
        };
        if let Some(env0) = p.env.first() {
            if std::env::var_os(env0).is_some() {
                // State owns &'static strs; the env name outlives the run,
                // so leak the one short string rather than rework the flow.
                let leaked: &'static str = Box::leak(env0.clone().into_boxed_str());
                keys.push((harness, leaked));
            }
        }
        let mut ids = p.model_ids();
        ids.truncate(8);
        models.extend(ids);
    }
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| seen.insert(m.clone()));
    (keys, models)
}

/// Real subprocess probes: one tiny prompt per harness or model through the
/// same bounded runner detection uses, so a hung CLI can never hang setup
/// past the killer's timeout.
struct RealProbes {
    fno: PathBuf,
    cancel: Cancel,
    say: Box<dyn Fn(Check<'_>)>,
}

impl RealProbes {
    fn spawn_probe(&mut self, harness: &str, model: Option<&str>) -> Probe {
        let fno = self.fno.to_string_lossy();
        let mut argv: Vec<&str> = vec![&fno, "agent", "spawn", "-H", harness, "-p", "-t", "60"];
        if let Some(m) = model {
            argv.push("-m");
            argv.push(m);
        }
        argv.push("Reply with the one word ok.");
        (self.say)(Check::Started { harness, model });
        let started = std::time::Instant::now();
        let stop = || self.cancel.is_set();
        match setup_detect::bounded_until(&argv, Duration::from_secs(60), stop) {
            Ok(_) => {
                let ms = started.elapsed().as_millis() as u64;
                (self.say)(Check::Passed { harness, ms });
                Probe::Pass { ms }
            }
            Err(e) => {
                let why = probe_reason(&e.0);
                (self.say)(Check::Failed { harness, why });
                Probe::Fail(why)
            }
        }
    }
}

impl Probes for RealProbes {
    fn harness_check(&mut self, harness: &str) -> Probe {
        self.spawn_probe(harness, None)
    }

    fn model_check(&mut self, harness: &str, model: &str) -> Probe {
        self.spawn_probe(harness, Some(model))
    }
}

/// Sorts the bounded runner's probe error into a class word
/// plus its own error tail. Anything the keywords miss
/// answers "unknown: <the harness's real complaint>"
/// instead of a bare "unknown". Box::leak
/// keeps Probe::Fail(&'static str) unchanged; probe_tail
/// bounds the leak.
fn probe_reason(message: &str) -> &'static str {
    let class = if message.contains("timed out") {
        "timeout"
    } else {
        let low = message.to_lowercase();
        const AUTH: [&str; 6] = [
            "unauthorized",
            "login",
            "auth",
            "token",
            "api key",
            "apikey",
        ];
        if AUTH.iter().any(|k| low.contains(k)) {
            "auth"
        } else {
            const MISSING: [&str; 6] = [
                "not found",
                "no such",
                "not on path",
                "enoent",
                "not installed",
                "command not found",
            ];
            if MISSING.iter().any(|k| low.contains(k)) {
                "not_installed"
            } else {
                "unknown"
            }
        }
    };
    let tail = probe_tail(message);
    Box::leak(format!("{class}: {tail}").into_boxed_str())
}

/// Collapses whitespace runs and keeps the last 180 chars,
/// char-safe. The bounded runner's message carries the
/// harness's own stderr, which has no length bound.
fn probe_tail(text_in: &str) -> String {
    let collapsed = text_in.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count > 180 {
        collapsed.chars().skip(count - 180).collect()
    } else {
        collapsed
    }
}

fn screens_json(state: &State) -> serde_json::Value {
    serde_json::Value::Array(
        state
            .screens
            .iter()
            .map(|(id, mark)| json!({ "id": id, "mark": mark }))
            .collect(),
    )
}

fn checks_json(state: &State) -> serde_json::Value {
    serde_json::Value::Array(
        state
            .checks
            .iter()
            .map(|(harness, result, ms)| json!({ "harness": harness, "result": result, "ms": ms }))
            .collect(),
    )
}

fn toml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The committed answers, keyed by screen id (the preset is a launch flag,
/// not an answer). A BTreeMap iterates sorted, so the file is stable across
/// identical runs and diffable.
fn answers_toml(state: &State) -> String {
    let mut out = String::new();
    for (screen, answer) in &state.answers {
        let key = toml_quote(screen);
        match answer {
            Answer::Yes => out.push_str(&format!("{key} = true\n")),
            Answer::No => out.push_str(&format!("{key} = false\n")),
            Answer::Picked(picked) => {
                let items: Vec<String> = picked.iter().map(|p| toml_quote(p)).collect();
                out.push_str(&format!("{key} = [{}]\n", items.join(", ")));
            }
            Answer::Text(text) => out.push_str(&format!("{key} = {}\n", toml_quote(text))),
        }
    }
    out
}

pub(crate) fn write_report(value: &serde_json::Value) {
    // A folder that cannot be made shows as the failed write below.
    fs::create_dir_all(sidecar()).ok();
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    if let Err(e) = fs::write(report_path(), text) {
        eprintln!("fno do wizard: cannot write the report: {e}");
    }
}

/// Wire the fno plugin into every agent CLI on PATH. The installer leaves
/// wiring to setup when a person is there, so every way a run finishes
/// does this.
fn wire_found<H: Host>(host: &mut H, fno: &Path) -> Vec<Landed> {
    let mut cmd = std::process::Command::new(fno);
    cmd.args(["config", "setup", "auto-wire"]);
    let out = host.wiring();
    match out {
        WireOut::Stdout => {}
        WireOut::Stderr => {
            cmd.stdout(Stdio::from(io::stderr()));
        }
        WireOut::Rows => {
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
        }
    }
    let mut landed = Vec::new();
    let mut land = |host: &mut H, row: Landed| {
        host.landed(&row);
        landed.push(row);
    };
    let ended = cmd.spawn().and_then(|mut child| {
        if let Some(stdout) = child.stdout.take() {
            for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
                match setup_run::wire_landed(&line) {
                    Some(row) => land(&mut *host, row),
                    None => host.line(line.trim()),
                }
            }
        }
        child.wait()
    });
    // Each CLI's own failure is a line above; the command itself exits 0.
    let fault = match ended {
        Ok(status) if status.success() => None,
        Ok(status) => Some(status.to_string()),
        Err(e) => Some(e.to_string()),
    };
    if let Some(why) = fault {
        let message = format!("Wiring did not finish: {why}.");
        let fix = "Run fno config setup auto-wire".to_string();
        eprintln!("{message} {fix}.");
        land(&mut *host, Landed::NeedsYou { message, fix });
    }
    landed
}

/// Copy the config aside and make the approved changes.
fn write_rows<H: Host>(
    host: &mut H,
    run: &Run<'_>,
    rid: &str,
    rows: &[setup_run::Proposal],
) -> Applied {
    match setup_profile::backup(&crate::config_defaults::global_config_path()) {
        Ok(Some(path)) => host.note(
            "backup",
            &format!("Backed up your config to {}.", path.display()),
        ),
        Ok(None) => {}
        Err(e) => host.note(
            "backup",
            &format!("Backup failed: {e}. Setup goes on without it."),
        ),
    }
    setup_run::apply_wizard_pending(&run.fno, run.root.as_deref(), rid, rows, host)
}

/// The skip door: the person skipped setup, or took the first offer's
/// recommended settings. Wire the found CLIs, write the safe defaults the
/// config does not already set, and stamp the done marker.
fn skip_setup<H: Host>(host: &mut H, run: &Run<'_>, rid: &str, way: Way) -> End {
    host.phase(Phase::Apply { app: None });
    let mut landed = wire_found(host, &run.fno);
    let rows = wizard::skip_defaults(&global_config_value);
    if !rows.is_empty() {
        landed.append(&mut write_rows(host, run, rid, &rows).landed);
    }
    write_done_marker();
    let report = json!({
        "status": if way == Way::Recommended { "recommended" } else { "skipped" },
        "run_id": rid,
        "host": "wizard",
        "files_written": rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>(),
    });
    write_report(&report);
    End::Finished(Summary {
        way,
        landed,
        next: super::first_step::for_root(run.root.as_deref()),
        report_file: report_path(),
        answers_file: None,
        report,
    })
}

/// The first screen: every agent CLI on PATH, and one keypress to wire them
/// all with the recommended settings. `None` means nothing is on PATH, so
/// the walkthrough starts directly.
pub fn found_labels() -> Option<String> {
    let found: Vec<&str> = HARNESS_LIST
        .iter()
        .filter(|h| crate::setup_autowire::on_path(h.name))
        .map(|h| h.label)
        .collect();
    (!found.is_empty()).then(|| found.join(", "))
}

/// Ask whether to wire everything found, or to walk through setup.
pub fn first_offer(pr: &mut dyn Prompter, found: &str) -> Pick {
    pr.select(
        "recommended",
        &format!("fno found: {found}"),
        &[
            "Wire them all with the recommended settings",
            "Walk me through the setup",
        ],
        0,
    )
}

/// Walk the questions until one ends them.
pub fn walk<H: Host>(host: &mut H, state: &mut State, probes: &mut dyn Probes) -> Next {
    loop {
        host.at(state);
        match wizard::step(state, host, probes) {
            Next::Forward | Next::Back => continue,
            end => return end,
        }
    }
}

/// The report JSON of a run that wrote nothing.
fn unwritten(run: &Run<'_>, rid: &str, status: &str, state: Option<&State>) -> serde_json::Value {
    json!({
        "status": status,
        "run_id": rid,
        "host": "wizard",
        "preset": run.preset.map(Preset::name),
        "join": run.join.is_some(),
        "skip_all": state.is_some_and(|s| s.skip_all),
        "screens": state.map_or(json!([]), screens_json),
        "checks": state.map_or(json!([]), checks_json),
        "next_action": serde_json::Value::Null,
        "files_written": [],
        "apply": serde_json::Value::Null,
    })
}

/// `report` with `fields` set over what it already holds.
fn with_fields<const N: usize>(
    mut report: serde_json::Value,
    fields: [(&str, serde_json::Value); N],
) -> serde_json::Value {
    if let Some(map) = report.as_object_mut() {
        map.extend(fields.map(|(key, value)| (key.to_string(), value)));
    }
    report
}

fn unread(run: &Run<'_>, rid: &str, state: &State, why: String) -> End {
    let report = with_fields(
        unwritten(run, rid, "error", Some(state)),
        [
            ("next_action", json!("fno do wizard")),
            ("error", json!(format!("terminal read failed: {why}"))),
        ],
    );
    write_report(&report);
    setup_run::append_setup_event(
        "wizard",
        json!({"run_id": rid, "status": "error", "error": why}),
    );
    End::Unread { why, report }
}

fn log_end(run: &Run<'_>, rid: &str, state: &State, status: &str) {
    setup_run::append_setup_event(
        "wizard",
        json!({
            "run_id": rid,
            "status": status,
            "preset": run.preset.map(Preset::name),
            "join": run.join.is_some(),
            "skip_all": state.skip_all,
            "screens": state.screens.len(),
            "checks": state.checks.len(),
        }),
    );
}

/// The end of a run whose questions stopped before the changes were approved.
fn stopped<H: Host>(host: &mut H, run: &Run<'_>, rid: &str, state: &State) -> End {
    if host.skip_asked() {
        return skip_setup(host, run, rid, Way::Skipped);
    }
    if let Some(why) = host.unread() {
        return unread(run, rid, state, why);
    }
    let report = unwritten(run, rid, "cancelled", Some(state));
    write_report(&report);
    log_end(run, rid, state, "cancelled");
    End::Cancelled(report)
}

/// The quota offer's exchange, after a yes. It runs outside the pure flow:
/// the redirect code is a credential and the screen walk never reads a
/// secret. Answers whether the App was made, or `None` when nobody asked.
fn exchange_app<H: Host>(host: &mut H, state: &mut State) -> Option<bool> {
    if state.answers.get("github-app") != Some(&Answer::Yes) {
        return None;
    }
    host.phase(Phase::GithubApp);
    let RoundTrip::Created {
        app_id,
        installation_pin,
    } = wizard::github_app_round_trip(host)
    else {
        state.answers.insert("github-app", Answer::No);
        return Some(false);
    };
    state.answers.insert("github-app", Answer::Text(app_id));
    if let Some(pin) = installation_pin {
        state.answers.insert("github-app-pin", Answer::Text(pin));
    }
    Some(true)
}

/// Keep the answers beside the report. Best-effort: setup goes on without.
fn save_answers(state: &State) -> Option<PathBuf> {
    let path = answers_path();
    if let Err(e) = fs::write(&path, answers_toml(state)) {
        eprintln!("fno do wizard: cannot write {}: {e}", path.display());
        return None;
    }
    Some(path)
}

/// The whole of setup on one host, from the lock to the report.
pub fn run<H: Host>(host: &mut H, run: &Run<'_>) -> End {
    let no_file = |path: PathBuf, e: io::Error| End::NoFile {
        path,
        why: e.to_string(),
    };
    if let Err(e) = fs::create_dir_all(sidecar()) {
        return no_file(sidecar(), e);
    }
    let _lock = match LockGuard::take(lock_path()) {
        Ok(lock) => lock,
        Err(LockFault::Busy(pid)) => return End::Busy(pid),
        Err(LockFault::Io(e)) => return no_file(lock_path(), e),
    };
    let rid = setup_run::run_id();
    write_report(&unwritten(run, &rid, "running", None));
    let detect = real_detect(run.root.as_deref());
    let mut state = State::new(run.preset, detect, run.join.is_some());
    let mut probes = RealProbes {
        fno: run.fno.clone(),
        cancel: run.cancel.clone(),
        say: host.checks(),
    };
    host.opened();
    let offered = found_labels()
        .filter(|_| run.offer)
        .map(|found| first_offer(host, &found));
    if offered == Some(Pick::Ok(0)) {
        return skip_setup(host, run, &rid, Way::Recommended);
    }
    let cancelled =
        offered == Some(Pick::Cancel) || walk(host, &mut state, &mut probes) == Next::Cancel;
    if cancelled {
        return stopped(host, run, &rid, &state);
    }

    let app = exchange_app(host, &mut state);
    host.phase(Phase::Apply { app });

    // Apply through the run lanes. The join lane backs up and restores
    // inside `step_join`; on setup's own rows this run backs up the global
    // config first, because setup is the only writer here.
    let mut joined: Option<Applied> = None;
    let mut wrote: Option<Applied> = None;
    if !state.skip_all {
        if let Some((profile, diff)) = run.join {
            joined = Some(setup_run::apply_wizard_join(&run.fno, profile, diff, &rid));
        }
        let rows = wizard::confirm_overwrites(host, wizard::pending(&state), &global_config_value);
        // A failed read at the overwrite prompt lands as a decline; report
        // the error instead of a finished run that silently dropped rows.
        if let Some(why) = host.unread() {
            return unread(run, &rid, &state, why);
        }
        if !rows.is_empty() {
            wrote = Some(write_rows(host, run, &rid, &rows));
        }
    }
    let mut landed = Vec::new();
    for pass in [&joined, &wrote].into_iter().flatten() {
        landed.extend(pass.landed.iter().cloned());
    }
    landed.extend(wire_found(host, &run.fno));

    let next = match wrote.as_ref().or(joined.as_ref()) {
        Some(pass) => pass.next_action.clone(),
        None if state.skip_all => {
            "install or log in to one harness, then rerun: fno do wizard".to_string()
        }
        None => super::first_step::for_root(run.root.as_deref()),
    };
    let answers_file = save_answers(&state);
    // A cancelled run never reaches this line, so the next launch offers
    // setup again.
    write_done_marker();
    let report_file = report_path();
    let files: Vec<String> = answers_file
        .iter()
        .chain([&report_file])
        .map(|path| path.display().to_string())
        .collect();
    let part = |pass: Option<Applied>| pass.map_or(serde_json::Value::Null, |p| p.report);
    let report = with_fields(
        unwritten(run, &rid, "finished", Some(&state)),
        [
            ("next_action", json!(next)),
            ("files_written", json!(files)),
            (
                "apply",
                json!({ "join": part(joined), "wizard": part(wrote) }),
            ),
        ],
    );
    let report = setup_profile::redact(&report);
    write_report(&report);
    log_end(run, &rid, &state, "finished");
    End::Finished(Summary {
        way: Way::Walked,
        landed,
        next,
        report_file,
        answers_file,
        report,
    })
}

#[cfg(test)]
mod configured_machine_tests {
    use super::*;

    #[test]
    fn a_machine_with_config_or_an_old_marker_is_never_first_run() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!machine_configured_in(dir.path()));
        fs::write(dir.path().join("config.toml"), "# only a comment\n\n").unwrap();
        assert!(!machine_configured_in(dir.path()));
        fs::write(
            dir.path().join("config.toml"),
            "[auto_merge]\nenabled = true\n",
        )
        .unwrap();
        assert!(machine_configured_in(dir.path()));

        let marker_only = tempfile::tempdir().unwrap();
        fs::create_dir_all(marker_only.path().join("sidecar")).unwrap();
        fs::write(marker_only.path().join("sidecar").join("setup-done"), "x").unwrap();
        assert!(machine_configured_in(marker_only.path()));
    }
}

#[cfg(test)]
mod done_marker_tests {
    use super::*;

    #[test]
    fn the_first_run_gate_reads_one_marker_path() {
        let dir = tempfile::tempdir().unwrap();
        let marker = done_marker_in(dir.path());
        assert_eq!(marker, dir.path().join("db/sidecar/wizard-done"));
        // No marker: the gate fires. After a finished wizard writes it,
        // the gate stands down.
        assert!(first_run_needed_in(dir.path()));
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "fno 1.2.3 stamp").unwrap();
        assert!(!first_run_needed_in(dir.path()));
    }
}

#[cfg(test)]
mod found_harnesses_tests {
    use super::found_harnesses;

    /// The wizard's harness vec models found machines: a row whose binary
    /// is not on PATH never enters it, and neither does an unknown name.
    #[test]
    fn keeps_only_rows_with_the_binary_on_path() {
        let rows = vec![
            serde_json::json!({"name": "claude", "on_path": true}),
            serde_json::json!({"name": "gemini", "on_path": false}),
            serde_json::json!({"name": "not-a-harness", "on_path": true}),
        ];
        let found = found_harnesses(&rows);
        let [only] = found.as_slice() else {
            panic!("expected one found harness, got {:?}", found);
        };
        assert_eq!(only.name, "claude");
        assert_eq!(only.by, "on PATH");
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn a_dead_run_gives_up_its_lock_and_asks_for_setup_again() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("wizard-lock");
        assert!(!left_unfinished(&lock), "no run ever started");

        fs::write(&lock, format!("{}\n", std::process::id())).unwrap();
        assert!(!left_unfinished(&lock));
        assert!(matches!(
            LockGuard::take(lock.clone()),
            Err(LockFault::Busy(pid)) if pid == std::process::id()
        ));

        // A number some later process took over is no live run.
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let file = fs::File::options().write(true).open(&lock).unwrap();
        file.set_modified(old).unwrap();
        assert!(left_unfinished(&lock));

        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        fs::write(&lock, format!("{gone}\n")).unwrap();
        assert!(left_unfinished(&lock));
        let guard = LockGuard::take(lock.clone()).unwrap();
        assert_eq!(lock_holder(&lock), Some(std::process::id()));
        drop(guard);
        assert!(!lock.exists(), "a clean end leaves nothing to resume");
    }
}
