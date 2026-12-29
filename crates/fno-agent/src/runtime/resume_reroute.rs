//! `fno agent session resume <name> --route <provider/model>`: move a claude
//! session onto another route, or leave it where it was.
//!
//! LIVES OUTSIDE client_commands for the same reason resume_args.rs does:
//! that file is over the 5,000-line budget and shrink-only.
//!
//! One rule orders the steps. Everything that can refuse runs before the
//! stop, so a refusal leaves the row, the route files and a live session as
//! they were. After the stop nothing is guessed. The launch is the plan built
//! before the stop, never a new liveness question: the daemon keeps an
//! "alive" for 15 seconds, so its answer can date from before the stop. Each
//! failure after the stop has one way back, the session's own old launch.
//!
//! A kill in between leaves a row that names the route the next plain resume
//! uses: the old one until the row is written, the new one after.

use crate::claude_ask::{ClaudeHome, JobListing};
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;
use crate::reentry::ReentryPlan;
use crate::resume_gate::{BACK_ON_OLD_ROUTE_EXIT, LAUNCH_UNCONFIRMED_EXIT, LEFT_STOPPED_EXIT};
use crate::route_recovery::RouteFields;
use crate::state::{Registry, RegistryEntry};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What the caller asked for.
pub(crate) struct Ask<'a> {
    pub name: &'a str,
    /// `provider/model` or `provider,model`.
    pub route: &'a str,
    pub cwd: Option<&'a str>,
    pub message: Option<String>,
    pub message_already_queued: bool,
    pub from_name: Option<&'a str>,
}

/// A refusal before the stop.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The gate that refused printed its own line.
    Said(i32),
    Line(String),
}

impl From<String> for Refusal {
    fn from(line: String) -> Self {
        Self::Line(line)
    }
}

/// Why a step after the stop failed.
#[derive(Debug)]
enum StepError {
    StillHeld(Option<std::io::Error>),
    Remove(std::io::Error),
    RowGone,
    RowWrite(crate::state::StateError),
    Launch(i32),
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StillHeld(stop) => {
                let secs = STOP_WAIT.as_secs();
                write!(
                    f,
                    "a process still holds the session {secs} seconds after the stop"
                )?;
                stop.as_ref().map_or(Ok(()), |e| write!(f, " ({e})"))
            }
            Self::Remove(e) => write!(f, "`claude rm` of the old job failed: {e}"),
            Self::RowGone => write!(f, "the row is gone from the registry"),
            Self::RowWrite(e) => write!(f, "the row could not be written: {e}"),
            Self::Launch(code) => write!(f, "the launch failed (exit {code})"),
        }
    }
}

/// `None` passes, `Some(code)` is a gate that refused and said so.
fn gate(code: Option<i32>) -> Result<(), Refusal> {
    code.map_or(Ok(()), |code| Err(Refusal::Said(code)))
}

/// A checked move: both launches, both rows and what holds the session now.
struct Move {
    name: String,
    route: String,
    session_id: String,
    job: Job,
    was: RouteFields,
    now: RouteFields,
    to: ReentryPlan,
    /// The launch that puts the session back. `None` only for a session that
    /// was not running and whose old route no longer launches.
    back: Option<ReentryPlan>,
    /// Whether a respawn of the saved job is the old launch.
    replays_old: bool,
}

/// The session's saved claude job.
struct Job {
    short: String,
    /// The account root it is listed under; `None` is the shared slot.
    root: Option<PathBuf>,
    stop: bool,
    remove: bool,
}

impl Job {
    fn listing(&self, session_id: &str) -> JobListing {
        ClaudeHome::from_env()
            .resolve_job(session_id, &self.short, self.root.as_deref())
            .1
    }

    fn act(&self, action: &str) -> std::io::Result<std::process::Output> {
        run_job_action(action, &self.short, self.root.as_deref())
    }

    /// Take the job off claude's list. `claude rm` says no with its exit code.
    fn remove(&self) -> std::io::Result<()> {
        let out = self.act("rm")?;
        if out.status.success() {
            return Ok(());
        }
        Err(std::io::Error::other(format!(
            "{}, {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// What is left of the old job when a step fails.
#[derive(Clone, Copy, PartialEq)]
enum OldJob {
    /// Maybe still listed with its old launch: the removal failed.
    Kept,
    /// Removed. A job listed now is the failed new launch.
    Gone,
}

/// Move the session, and return the exit code: 0 moved, 16 not confirmed, 20
/// not moved and back on its old route, 21 not moved and not back, else a
/// refusal that changed nothing.
pub(crate) fn run(home: &AgentsHome, entry: &Value, ask: Ask<'_>) -> i32 {
    let (name, from_name) = (ask.name.to_string(), ask.from_name);
    let (step, message) = match prepare(home, entry, ask) {
        Ok(checked) => checked,
        Err(Refusal::Said(code)) => return code,
        Err(Refusal::Line(line)) => {
            eprintln!("fno agent session resume: {line}");
            return 13;
        }
    };
    let code = carry_out(home, &step);
    remove_old_route_files(home, &step);
    match message {
        Some(text) if code == 0 => {
            crate::resume_wake::deliver_to_relaunched(&step.to, &name, &text, from_name, home)
        }
        Some(_) => {
            eprintln!(
                "fno agent session resume: the message was NOT delivered: {name} is not confirmed on {}",
                step.route
            );
            code
        }
        None => code,
    }
}

/// Every check, and the two launches. Nothing but the new route file is
/// written here, under a name no row carries yet.
fn prepare(
    home: &AgentsHome,
    entry: &Value,
    ask: Ask<'_>,
) -> Result<(Move, Option<String>), Refusal> {
    refuse_other_lanes(entry, ask.name)?;
    let session_id = crate::resume_wake::full_session_id(entry).to_string();
    if session_id.is_empty() {
        return Err(Refusal::Line(format!(
            "resume --route: row {:?} records no session id; nothing to re-route",
            ask.name
        )));
    }
    let mut row = registry_row(home, &session_id)?;
    if let Some(why) = crate::reentry::unusable_ids(&row) {
        return Err(Refusal::Line(why));
    }
    let was = RouteFields::of(&row);
    // A row that recorded no launch account is attributed from the config
    // root holding its transcript, so the route composes under the account
    // that wrote it and the new row closes the gap for later resumes.
    if row.launch_account.as_deref().is_none_or(str::is_empty) {
        row.launch_account = crate::claude_roster::account_holding_transcript(&session_id);
    }
    let cwd = match ask.cwd {
        Some(cwd) => cwd.to_string(),
        None => crate::reentry::resolve_resume_cwd(&ClaudeHome::from_env(), &row.cwd, &session_id)
            .to_string_lossy()
            .into_owned(),
    };
    let (mut now, source) = new_route(ask.route, &row, Path::new(&cwd))?;
    if let Some(line) = config_dir_conflict(&session_id, &row_config_dir(&row, Path::new(&cwd))) {
        return Err(Refusal::Line(line));
    }
    let job = saved_job(home, &row, &session_id, Path::new(&cwd))?;
    let message = pass_gates(home, entry, &row, &session_id, &cwd, &ask)?;

    let state = ClaudeHome::from_env()
        .jobs_dir_for(&job.short)
        .join("state.json");
    let saved = crate::relaunch_flags::saved_flags(&state);
    let identity = saved
        .as_deref()
        .and_then(|flags| crate::relaunch_flags::flag_value(flags, "--settings"))
        .map(crate::relaunch_flags::identity_env)
        .unwrap_or_default();
    let (path, created) =
        crate::route_settings::publish_route_entry(&source, &session_id, &identity)
            .map_err(|e| format!("resume --route: writing the route file failed: {e}"))?;
    now.route_settings_path = Some(path.to_string_lossy().into_owned());
    let (to, back) = match launches(&row, &now, saved.as_deref(), &cwd, job.stop) {
        Ok(plans) => plans,
        Err(refusal) => {
            if created {
                // Nothing names it yet; a leftover only costs a small file.
                std::fs::remove_file(&path).ok();
            }
            return Err(refusal);
        }
    };
    crate::retired_lead::clear(home, &session_id);
    let replays_old = replays_route_of(&row, &session_id, saved.as_deref());
    let step = Move {
        name: row.name.clone(),
        route: ask.route.to_string(),
        session_id,
        job,
        was,
        now,
        to,
        back,
        replays_old,
    };
    Ok((step, message))
}

/// Only a claude row outside a mux pane re-enters through `--settings`.
fn refuse_other_lanes(entry: &Value, name: &str) -> Result<(), Refusal> {
    let word = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let harness = word("harness").or_else(|| word("provider")).unwrap_or("");
    if harness.as_harness() != Harness::Claude {
        return Err(Refusal::Line(format!(
            "resume --route re-enters a claude row on a new route; row {name:?} is {} \
             (only claude takes --route; the row's own lane bills itself)",
            if harness.is_empty() {
                "unmarked"
            } else {
                harness
            }
        )));
    }
    if pane_backed(entry) {
        return Err(Refusal::Line(format!(
            "resume --route applies to the claude re-entry door; row {name:?} is served \
             through its mux pane; drive it there, or stop the pane and re-spawn it"
        )));
    }
    Ok(())
}

/// The registry's own row for the session. A row that is only synthesized
/// would leave a stopped session behind a write that finds nothing.
fn registry_row(home: &AgentsHome, session_id: &str) -> Result<RegistryEntry, Refusal> {
    let path = home.registry_json();
    let mut registry = crate::state::load_registry(&path)
        .map_err(|e| format!("resume --route: registry read failed: {e}"))?;
    let count = registry.entries.len();
    crate::route_recovery::row_of_session(&registry.entries, session_id)
        .map(|at| registry.entries.swap_remove(at))
        .ok_or_else(|| {
            Refusal::Line(format!(
                "resume --route: no registry row answers session {session_id}; registry {} \
                 holds {count} row(s); adopt it first (fno agent registry adopt)",
                path.display()
            ))
        })
}

/// The row fields of the new route and the settings file it is made from. A
/// recorded file for this provider and model is the exact artifact an earlier
/// spawn wrote, so it outranks a fresh resolve.
fn new_route(
    route: &str,
    row: &RegistryEntry,
    cwd: &Path,
) -> Result<(RouteFields, PathBuf), Refusal> {
    let pair = route.replace(',', "/");
    let (provider, model) = pair.split_once('/').unwrap_or((route, ""));
    let source = match crate::route_recovery::route_file_for(provider, model) {
        Some(path) => path,
        None => {
            let target =
                crate::spawn_route::resolve_target(route, cwd, &|k: &str| std::env::var(k).ok())
                    .map_err(|line| format!("resume --route: {line}"))?;
            compose_route_file(&target, row, cwd)?
        }
    };
    let now = RouteFields {
        provider: Some(provider.to_string()),
        requested_model: Some(model.to_string()),
        route_settings_path: None,
        launch_account: row.launch_account.clone(),
    };
    Ok((now, source))
}

/// The gates a plain resume passes after it chose its launch. Here they run
/// first, and the session claim keeps a second re-route out until the end.
/// Returns the message as it will be delivered.
fn pass_gates(
    home: &AgentsHome,
    entry: &Value,
    row: &RegistryEntry,
    session_id: &str,
    cwd: &str,
    ask: &Ask<'_>,
) -> Result<Option<String>, Refusal> {
    use crate::resume_gate;
    if cwd.is_empty() {
        return Err(Refusal::Said(resume_gate::missing_cwd_refusal(
            ask.name, session_id,
        )));
    }
    if !Path::new(cwd).is_dir() {
        return Err(Refusal::Said(resume_gate::gone_cwd_refusal(cwd, ask.name)));
    }
    if !crate::client_commands::which_on_path("claude") {
        eprintln!("fno agent session resume: claude CLI not on PATH");
        return Err(Refusal::Said(14));
    }
    crate::pane_relaunch::mesh_identity_assignments(&row.name, "claude", row.node.as_deref())
        .map_err(|why| format!("{why}; refusing an unattributable resume"))?;
    gate(resume_gate::pause_refusal_for_entry(
        home, ask.name, session_id, entry, cwd,
    ))?;
    let message = crate::resume_wake::headed_message(
        session_id,
        ask.message.clone(),
        ask.message_already_queued,
        ask.from_name,
    )
    .map_err(Refusal::Said)?;
    crate::resume_wake::acquire_resume_session_claim(session_id, None, None).map_err(
        |(code, line)| {
            eprintln!("{line}");
            Refusal::Said(code)
        },
    )?;
    let vendor = crate::spawn_route::route_vendor(ask.route, Path::new(cwd)).unwrap_or_default();
    gate(resume_gate::gate_and_reserve_on(
        home, ask.name, session_id, "claude", &vendor,
    ))?;
    Ok(message)
}

/// The launch on the new route and the launch that goes back, both built as
/// if the job were already stopped and removed.
fn launches(
    row: &RegistryEntry,
    now: &RouteFields,
    saved: Option<&[String]>,
    cwd: &str,
    running: bool,
) -> Result<(ReentryPlan, Option<ReentryPlan>), Refusal> {
    let gone = ClaudeHome::from_env()
        .with_listing(crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()))
        .with_live_sessions(Vec::new());
    let plan_of = |row: RegistryEntry| {
        let name = row.name.clone();
        let registry = Registry {
            entries: vec![row],
            ..Registry::default()
        };
        crate::reentry::resolve_reentry_with(
            &registry,
            &name,
            crate::reentry::ReentryTransition::Resume,
            None,
            &crate::reentry::account_binding,
            &gone,
            Some(cwd),
        )
    };
    let mut moved = row.clone();
    now.apply(&mut moved);
    let to = plan_of(moved);
    let seen = to.as_ref().map_err(String::as_str);
    crate::claude_access::after_plan(&AgentsHome::from_env(), row, seen);
    let mut to = to?;
    let old = plan_of(row.clone());
    let back = way_back(row, &to, old.as_ref().ok(), saved);
    if back.is_none() && running {
        return Err(Refusal::Line(format!(
            "resume --route: the session runs on a route that cannot be launched again, so a \
             failed move could not bring it back ({}); nothing was changed. Stop it first to \
             move it without a way back",
            old.err().unwrap_or_default()
        )));
    }
    if let Some(saved) = saved {
        to.argv = crate::relaunch_flags::with_saved_flags(to.argv, saved, false);
    }
    // The last thing that can refuse: a clean supervisor must host the launch.
    match crate::claude_supervisor::guard_birth_for_plan(&to.env) {
        crate::claude_supervisor::BirthVerdict::Refuse(_) => {
            Err(Refusal::Said(crate::claude_supervisor::BIRTH_REFUSED_EXIT))
        }
        _ => Ok((to, back)),
    }
}

/// The old launch. The job's own saved flags are the launch it runs on, so
/// they win as long as they still carry the row's route; a job that lost it goes
/// back on the row's plan. The session, the folder, the account and the
/// permission mode are the ones of `to`: a re-route never moves them.
fn way_back(
    row: &RegistryEntry,
    to: &ReentryPlan,
    old: Option<&ReentryPlan>,
    saved: Option<&[String]>,
) -> Option<ReentryPlan> {
    use crate::relaunch_flags::{flag_value, with_saved_flags};
    let own = saved.filter(|flags| {
        flag_value(flags, "--settings")
            .is_none_or(|file| file.trim_start().starts_with('{') || Path::new(file).is_file())
            && replays_route_of(row, &to.session_id, saved)
    });
    if let Some(flags) = own {
        let mut launch = [
            "claude",
            "--bg",
            "--resume",
            &to.session_id,
            "--name",
            &to.name,
        ]
        .map(str::to_string)
        .to_vec();
        to.carry_mode(&mut launch);
        return Some(ReentryPlan {
            argv: with_saved_flags(launch, flags, true),
            route_settings_path: row.route_settings_path.clone(),
            ..to.clone()
        });
    }
    let mut plan = old?.clone();
    if let Some(flags) = saved {
        plan.argv = with_saved_flags(plan.argv, flags, false);
    }
    Some(plan)
}

/// Whether the job's saved launch still carries the row's route. An earlier
/// failed move can leave a job that replays its new route. On a row without a
/// recorded route that job is known by its file, which only a re-route writes.
fn replays_route_of(row: &RegistryEntry, session_id: &str, saved: Option<&[String]>) -> bool {
    let recorded = row
        .route_settings_path
        .as_deref()
        .filter(|path| !path.is_empty());
    let file = saved.and_then(|flags| crate::relaunch_flags::flag_value(flags, "--settings"));
    match (recorded, file) {
        (Some(route), Some(file)) => crate::relaunch_flags::same_route_file(file, route),
        (Some(_), None) => false,
        (None, None) => true,
        (None, Some(file)) => !file.contains(&format!("/session-{session_id}-")),
    }
}

/// Stop, remove, write the row, launch, look. Each failure has its way back.
fn carry_out(home: &AgentsHome, step: &Move) -> i32 {
    match clear_saved_job(step) {
        Ok(()) => {}
        // The process can still leave, so this is no way back and no move.
        Err(why @ StepError::StillHeld(_)) => {
            eprintln!(
                "fno agent session resume: {name} did not move to {}: {why}. Its row is unchanged. \
                 If the process leaves later, bring it back with: fno agent session resume {name}",
                step.route,
                name = step.name
            );
            return LAUNCH_UNCONFIRMED_EXIT;
        }
        Err(why) => return bring_back(home, step, &why, OldJob::Kept),
    }
    if let Err(why) = write_row(home, step, &step.now) {
        return bring_back(home, step, &why, OldJob::Gone);
    }
    let code = launch(home, step, &step.to);
    if code == 0 {
        return 0;
    }
    if is_up(step) {
        return came_up_late(step);
    }
    if let Err(e) = write_row(home, step, &step.was) {
        eprintln!("fno agent session resume: {e}");
    }
    bring_back(home, step, &StepError::Launch(code), OldJob::Gone)
}

/// The old process is gone and its job is off the list, so what runs now is
/// the new launch, and the row names its route.
fn came_up_late(step: &Move) -> i32 {
    eprintln!(
        "fno agent session resume: {} runs on {}, but the start was not confirmed; look at it before \
         the next resume",
        step.name, step.route
    );
    LAUNCH_UNCONFIRMED_EXIT
}

/// The session is not on its new route. Bring it up on the old launch, once,
/// and say how that went.
fn bring_back(home: &AgentsHome, step: &Move, why: &StepError, old: OldJob) -> i32 {
    let name = &step.name;
    if old == OldJob::Gone && is_up(step) {
        if let Err(e) = write_row(home, step, &step.now) {
            eprintln!("fno agent session resume: {e}; the row does not name the route it runs on");
        }
        return came_up_late(step);
    }
    eprintln!(
        "fno agent session resume: {name} did not move to {}: {why}. Bringing it back on its old route",
        step.route
    );
    // A listing that cannot be read is no proof that the job is off it.
    let listed = step.job.listing(&step.session_id) != JobListing::Unlisted;
    let back = match old {
        OldJob::Kept if step.replays_old && is_up(step) => true,
        OldJob::Kept if step.replays_old && listed => {
            let mut plan = step.to.clone();
            plan.mechanism = "respawn".into();
            plan.argv = ["claude", "respawn", &step.job.short]
                .map(str::to_string)
                .to_vec();
            launch(home, step, &plan) == 0
        }
        _ => {
            if listed {
                // A failed launch, this one or an earlier one, left a job. Its
                // saved flags are the new route's, and a resume beside it would
                // start a copy.
                if let Err(e) = step.job.act("stop") {
                    eprintln!("fno agent session resume: stop of the failed launch: {e}");
                }
                if let Err(e) = step.job.remove() {
                    eprintln!(
                        "fno agent session resume: {name} is STOPPED: it was not moved, and the job of \
                         the failed launch could not be removed ({e}). A plain resume cannot \
                         start beside it. This removes it and starts the old route: {}",
                        old_route_line(step)
                    );
                    return LEFT_STOPPED_EXIT;
                }
            }
            step.back
                .as_ref()
                .is_some_and(|plan| launch(home, step, plan) == 0)
        }
    };
    if back || is_up(step) {
        eprintln!(
            "fno agent session resume: {name} is back on its old route. It was not moved. {}",
            row_says(home, step)
        );
        return BACK_ON_OLD_ROUTE_EXIT;
    }
    eprintln!(
        "fno agent session resume: {name} is STOPPED: it was not moved, and the way back failed too. {}",
        row_says(home, step)
    );
    LEFT_STOPPED_EXIT
}

/// The command that clears a leftover job and starts the old route.
fn old_route_line(step: &Move) -> String {
    let was = &step.was;
    let route = match (
        &was.route_settings_path,
        &was.provider,
        &was.requested_model,
    ) {
        (Some(_), Some(provider), Some(model)) => format!("'{provider}/{model}'"),
        _ => "<provider/model>".to_string(),
    };
    format!("fno agent session resume {} --route {route}", step.name)
}

/// What the row names now, read back, and what a plain resume does with it.
fn row_says(home: &AgentsHome, step: &Move) -> String {
    match registry_row(home, &step.session_id).map(|row| RouteFields::of(&row)) {
        Ok(row) if row == step.was => format!(
            "Its row names the old route, and a plain resume starts it there: fno agent session \
             resume {}",
            step.name
        ),
        Ok(_) => format!(
            "Its row could not be written back and names {}, so do not use a plain resume. This \
             starts the old route: {}",
            step.route,
            old_route_line(step)
        ),
        Err(_) => "It has no readable row".to_string(),
    }
}

fn write_row(home: &AgentsHome, step: &Move, fields: &RouteFields) -> Result<(), StepError> {
    match crate::route_recovery::write_fields(&home.registry_json(), &step.session_id, fields) {
        Ok(true) => Ok(()),
        Ok(false) => Err(StepError::RowGone),
        Err(e) => Err(StepError::RowWrite(e)),
    }
}

/// Run one launch and confirm it on claude's own listing. The daemon's view is
/// not asked: it still answers "alive" for the process this command stopped.
fn launch(home: &AgentsHome, step: &Move, plan: &ReentryPlan) -> i32 {
    crate::resume_wake::run_and_confirm_respawn_with_truth(
        plan,
        &step.name,
        "resume",
        "agent_resumed",
        home,
        ClaudeHome::from_env(),
        |_| listed_up(step).then(|| "working".to_string()),
        std::thread::sleep,
    )
}

/// Claude's listing shows the job with a process, or at work.
fn listed_up(step: &Move) -> bool {
    let roster = crate::claude_roster::read_all_agents_in(step.job.root.as_deref());
    roster.find(&step.job.short).is_some_and(|row| {
        row.has_live_process(roster.carries_pids()) || row.state.as_deref() == Some("working")
    })
}

fn is_up(step: &Move) -> bool {
    crate::census::live_claude_holds_session(&step.session_id) || listed_up(step)
}

/// Remove this session's own route files that nothing names any more. Each
/// re-route writes one, so each re-route also clears them. A file stays while
/// a row, a saved claude job or a running process names it. All stay when the
/// session is not seen to run, because then its files may be all that is left
/// of its routes. A hosted session shows only in claude's own listing: its
/// process is a spare that names neither the session nor the file.
fn remove_old_route_files(home: &AgentsHome, step: &Move) {
    let dir = step
        .now
        .route_settings_path
        .as_deref()
        .and_then(|path| Path::new(path).parent());
    let (Some(dir), true) = (dir, is_up(step)) else {
        return;
    };
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    let rows: Vec<String> = registry
        .entries
        .into_iter()
        .filter_map(|e| e.route_settings_path)
        .collect();
    let Some(jobs) = saved_job_texts(&ClaudeHome::from_env().jobs_roots()) else {
        return;
    };
    let named = |path: &str| {
        rows.iter().any(|row| row == path)
            || jobs.iter().any(|job| job.contains(path))
            || crate::census::live_argv_contains(path)
    };
    for path in unnamed_route_files(dir, &step.session_id, &named) {
        if let Err(e) = std::fs::remove_file(&path) {
            eprintln!(
                "fno agent session resume: old route file {}: {e}",
                path.display()
            );
        }
    }
}

/// Every saved job's text. `None` when one cannot be read: it could name a file.
fn saved_job_texts(roots: &[PathBuf]) -> Option<Vec<String>> {
    let missing = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let mut texts = Vec::new();
    for root in roots {
        let jobs = match std::fs::read_dir(root) {
            Ok(jobs) => jobs,
            Err(e) if missing(&e) => continue,
            Err(_) => return None,
        };
        for job in jobs {
            match std::fs::read_to_string(job.ok()?.path().join("state.json")) {
                Ok(text) => texts.push(text),
                Err(e) if missing(&e) || e.kind() == std::io::ErrorKind::NotADirectory => {}
                Err(_) => return None,
            }
        }
    }
    Some(texts)
}

/// `session-<id>.json` and `session-<id>-<digest>.json` in `dir` that `named`
/// does not know.
fn unnamed_route_files(dir: &Path, session_id: &str, named: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let own = |file: &str| {
        file.strip_prefix("session-")
            .and_then(|rest| rest.strip_prefix(session_id))
            .and_then(|rest| rest.strip_suffix(".json"))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter(|file| file.file_name().to_str().is_some_and(own))
        .map(|file| file.path())
        .filter(|path| !named(&path.to_string_lossy()))
        .collect()
}

/// The launch account the row records; empty when it records none.
fn recorded_account(row: &RegistryEntry) -> &str {
    row.launch_account.as_deref().unwrap_or("")
}

/// The same mux-ref predicate `run_resume` uses for `has_mux_ref`, so the
/// two doors cannot disagree about which rows take the re-entry path.
fn pane_backed(entry: &Value) -> bool {
    entry.get("mux").is_some_and(|mux| {
        mux.get("session")
            .and_then(Value::as_str)
            .is_some_and(|session| !session.is_empty())
            && mux.get("pane_id").and_then(Value::as_u64).is_some()
    })
}

/// Write a fresh settings file for `target` under the row's own account
/// overlay, the same composition spawn's thread seam runs. It names no
/// session, so the answer is the shared digest file and no session's own file
/// is replaced.
fn compose_route_file(
    target: &crate::spawn_route::Target,
    row: &RegistryEntry,
    cwd: &Path,
) -> Result<PathBuf, String> {
    let route_env: serde_json::Map<String, Value> = target
        .env
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    let account_env = account_overlay_env(row, cwd)?;
    let account_map: serde_json::Map<String, Value> = account_env
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    match crate::route_settings::write_composed(
        &route_env,
        &account_map,
        None,
        None,
        None,
        cwd,
        None,
        row.extra.get("role").and_then(Value::as_str),
    ) {
        Ok(Some(path)) => Ok(PathBuf::from(path)),
        Ok(None) => Err("resume --route: the route wrote no settings file".to_string()),
        Err(e) => Err(format!("resume --route: {e}")),
    }
}

/// The row's account overlay for a composition; the shared slot composes
/// with no account env, the way an unrouted spawn does.
fn account_overlay_env(
    row: &RegistryEntry,
    cwd: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let account = recorded_account(row);
    if account.is_empty() || account == "default" {
        return Ok(BTreeMap::new());
    }
    let overlay = crate::accounts::env::overlay(
        account,
        None,
        None,
        cwd,
        &crate::accounts::env::Sources::system(),
    )
    .map_err(|e| format!("resume --route: launch account {account:?} does not resolve: {e}"))?;
    Ok(overlay.env)
}

/// The config dir the relaunched process runs under: the row account's
/// overlay when it carries one, else the shared slot.
fn row_config_dir(row: &RegistryEntry, cwd: &Path) -> PathBuf {
    let account = recorded_account(row);
    if account.is_empty() || account == "default" {
        return shared_config_dir();
    }
    crate::accounts::env::overlay(
        account,
        None,
        None,
        cwd,
        &crate::accounts::env::Sources::system(),
    )
    .ok()
    .and_then(|o| {
        o.env
            .get("CLAUDE_CONFIG_DIR")
            // A clear marker is no dir: the managed account rides the shared
            // slot, and PathBuf::from("") would refuse every resume.
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    })
    .unwrap_or_else(shared_config_dir)
}

fn shared_config_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".claude")
}

/// The config-dir move refusal: a session whose transcript lives under a
/// root other than `overlay_dir` would relaunch under a config that cannot
/// see its history. `None` when no transcript answers or the roots agree.
fn config_dir_conflict(session_id: &str, overlay_dir: &Path) -> Option<String> {
    let holder = [shared_config_dir()]
        .into_iter()
        .chain(
            crate::claude_roster::isolated_account_dirs()
                .into_iter()
                .map(|(_, dir)| dir),
        )
        .find(|root| {
            crate::claude_drive::find_transcript_in(&root.join("projects"), session_id).is_some()
        })?;
    let (holder, overlay_dir) = match (
        std::fs::canonicalize(&holder),
        std::fs::canonicalize(overlay_dir),
    ) {
        (Ok(h), Ok(o)) => (h, o),
        _ => (holder, overlay_dir.to_path_buf()),
    };
    if holder == overlay_dir {
        return None;
    }
    Some(format!(
        "resume --route: session {session_id} keeps its transcript under {}, but the \
         account reads CLAUDE_CONFIG_DIR {}; a live re-route keeps the account's config \
         dir (CLAUDE_CONFIG_DIR selects which config claude reads, so it rides the spawn \
         env and no settings file can change it). Re-spawn under the other account.",
        holder.display(),
        overlay_dir.display()
    ))
}

/// The session's claude job, and what clearing it takes. A listed job keeps
/// its saved launch options, so `claude --bg --resume <id> --settings <new>`
/// answers with a COPY under a new id whether the job runs, sits blocked or
/// is stopped (measured on claude 2.1.325: "keeps its own saved options, so
/// the flags you passed started a copy"). So a running job stops first, then
/// `claude rm` takes it off the list. rm keeps the conversation, and the
/// bg-resume continues the same session id.
fn saved_job(
    home: &AgentsHome,
    row: &RegistryEntry,
    session_id: &str,
    cwd: &Path,
) -> Result<Job, Refusal> {
    let short = row
        .transport_short()
        .map(str::to_string)
        .unwrap_or_else(|| crate::client_commands::derived_short_id(session_id));
    let account = recorded_account(row);
    let root = (!account.is_empty() && account != "default").then(|| row_config_dir(row, cwd));
    let (short, listing) = ClaudeHome::from_env().resolve_job(session_id, &short, root.as_deref());
    if listing == JobListing::Unread {
        return Err(Refusal::Line(format!(
            "resume --route: `claude agents` could not be read, so job {short} cannot be \
             cleared and the relaunch could start a copy; nothing was changed, try again"
        )));
    }
    let (stop, remove) = job_clearing(
        &listing,
        crate::census::live_claude_holds_session(session_id),
    );
    if stop {
        if let Some(why) = crate::attended::stop_refusal(home, row) {
            return Err(Refusal::Line(format!(
                "resume --route: row {} is attended ({why}); a session the user typed \
                 into is not stopped",
                row.name
            )));
        }
    }
    Ok(Job {
        short,
        root,
        stop,
        remove,
    })
}

/// How long a stopped process gets to leave. `claude stop` answers after half
/// a second and the process is gone about a second later, so this is a cap.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// Stop the job, wait until its process is gone, then take it off the list.
fn clear_saved_job(step: &Move) -> Result<(), StepError> {
    let job = &step.job;
    if job.stop {
        // What still holds the session decides, not the exit code of the stop.
        let stopped = job.act("stop");
        if !process_left(step) {
            return Err(StepError::StillHeld(stopped.err()));
        }
    }
    if job.remove {
        job.remove().map_err(StepError::Remove)?;
    }
    Ok(())
}

fn process_left(step: &Move) -> bool {
    let deadline = Instant::now() + STOP_WAIT;
    loop {
        // The process table misses a job its supervisor hosts, so a listed job
        // answers from the listing as well.
        if !crate::census::live_claude_holds_session(&step.session_id)
            && !(step.job.remove && step.job.listing(&step.session_id).is_running())
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// What the re-route does to the row's saved job: (stop, remove). `argv_live`
/// is a live process argv naming the session.
fn job_clearing(listing: &JobListing, argv_live: bool) -> (bool, bool) {
    match listing {
        JobListing::Listed(_) => (argv_live || listing.is_running(), true),
        JobListing::Unlisted | JobListing::Unread => (argv_live, false),
    }
}

/// Run one bounded `claude <action> <short>` under the job's account root.
fn run_job_action(
    action: &str,
    short: &str,
    root: Option<&Path>,
) -> std::io::Result<std::process::Output> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(crate::lifecycle_child::bounded_claude_job_action_in(
            action,
            short,
            std::time::Duration::from_secs(15),
            root,
        ))
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out after 15s"))?
}

#[cfg(test)]
#[path = "resume_reroute_tests.rs"]
mod tests;
