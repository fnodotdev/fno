//! The one resolver of a Claude re-entry.
//!
//! Every door that re-enters a Claude session (`fno agent session attach`, the dead
//! and live resume arms, the mux attach/ResumeAgent gestures, the recovery
//! command) must restore the SAME launch context the worker was spawned with or
//! refuse before launching anything. Before this module each door rebuilt its
//! own provider argv, and the account binding dispatch applies at spawn was
//! applied on none of them - a worker launched under one account was
//! reattached under whatever namespace the caller happened to sit in, which
//! either missed the transcript (loud) or billed the wrong account (silent).
//!
//! The contract, stated once here:
//!
//! - The route contract is the FULL launch context: harness session id,
//!   launch account, `CLAUDE_CONFIG_DIR`, `route_settings_path`, cwd, and the
//!   recorded substrate. A re-entry either restores all of it or refuses
//!   naming the missing piece. Missing evidence never means "default
//!   Anthropic".
//! - Secrets never cross this boundary. The plan carries PATHS and ids; the
//!   route-settings file is opened only to prove it still records a route,
//!   and no value read from it is ever emitted.
//! - Account resolution reads the `accounts show --print-binding`
//!   projection in process (`accounts::show::binding`), the one account
//!   reader. The ambient `CLAUDE_CONFIG_DIR` is never consulted.
//! - A proven default row (`launch_account: "default"`, no route file) keeps
//!   the historical bare behavior: no account prefix, no settings flag. A
//!   ROUTED or non-Anthropic row with an UNKNOWN account refuses, because
//!   guessing a namespace is the wrong-bill door this module exists to close.

use crate::harness::{AsHarness, Harness};
use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::claude_ask::JobListing;
use crate::state::{load_registry, MuxRef, Registry, RegistryEntry};

/// Exit code for a refused re-entry: the evidence is named on stderr, no argv
/// was constructed, and nothing launched.
pub const REENTRY_REFUSED_EXIT: i32 = 3;

/// The transitions this resolver serves. One vocabulary so a plan's consumer
/// can tell an attach (re-enter a live session) from a resume (relaunch a
/// dead one) from a recover (operator-selected id) without re-deriving it.
/// A revive is the mux tap: it attaches a running job and relaunches any
/// other one first, then attaches, in one argv.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReentryTransition {
    Attach,
    Resume,
    Recover,
    Revive,
}

impl ReentryTransition {
    pub fn as_str(self) -> &'static str {
        match self {
            ReentryTransition::Attach => "attach",
            ReentryTransition::Resume => "resume",
            ReentryTransition::Recover => "recover",
            ReentryTransition::Revive => "revive",
        }
    }

    /// True only for RECOVER, the explicit chooser. An attach re-enters a
    /// session that is already running (the row's own transport key is the
    /// target), and a smart resume continues the row's PRIMARY id - the
    /// canonical address delivery already follows - recording any different
    /// observed id as the related id rather than demanding a selection.
    /// Recovery exists precisely to select between two valid ids, so it
    /// refuses until the caller names one.
    fn requires_selection(self) -> bool {
        matches!(self, ReentryTransition::Recover)
    }

    /// True for the arms that START a process. An attach joins a session that
    /// is already running, keyed by the job's transport id, so it spends no
    /// credential and cannot bill the wrong account. The account gate refuses
    /// only where a launch could go to the wrong lane; refusing on attach
    /// strands a job the caller can physically reach.
    fn starts_a_process(self) -> bool {
        !matches!(self, ReentryTransition::Attach)
    }
}

/// The machine-readable re-entry plan. `argv` and `env` carry only ids and
/// paths; `resolved` is the positive marker a consumer must assert before
/// spawning anything.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReentryPlan {
    pub resolved: bool,
    pub transition: String,
    /// "attach" | "respawn" | "bg-resume". The transition is the
    /// caller's INTENT; this is what the plan actually does, and a consumer
    /// decides how to run it from here.
    pub mechanism: String,
    pub name: String,
    pub fno_id: Option<String>,
    /// The backlog node this row works, straight off the registry entry's own
    /// `node` field -- a different axis from `fno_id` (the thread/session
    /// identity). `mesh_identity_assignments` folds this into `FNO_NODE` on
    /// relaunch, so a caller that reaches for `fno_id` there stamps a session
    /// id where a graph node id belongs.
    pub node: Option<String>,
    /// The selected harness session id (primary, or the related id when the
    /// caller selected it).
    pub session_id: String,
    /// The 8-hex claude jobId where one is derivable ("" otherwise).
    pub short_id: String,
    /// "default" or the account id, exactly as the row records it.
    pub launch_account: String,
    /// The account's config dir, or None when the row rides the default
    /// namespace.
    pub claude_config_dir: Option<String>,
    pub route_settings_path: Option<String>,
    pub cwd: String,
    pub substrate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mux: Option<MuxRef>,
    /// The provider invocation, shell-safe. Contains ids, axes, the row's
    /// permission mode and file PATHS only; a route's credential stays inside
    /// the 0600 settings file the argv names.
    pub argv: Vec<String>,
    /// Env the caller must apply for the argv to land in the right
    /// namespace. Only ever `CLAUDE_CONFIG_DIR`; a value is a path, never a
    /// credential.
    pub env: BTreeMap<String, String>,
    /// The access of a start. An attach starts nothing and has none.
    #[serde(skip)]
    pub(crate) access: Option<crate::claude_access::Settled>,
}

impl ReentryPlan {
    /// Copy this plan's `--model`/`--effort` pin and `--permission-mode` onto
    /// `argv`, the argv a door built itself, and hand the plan back.
    pub fn carry_pins(self, argv: &mut Vec<String>) -> Self {
        let value_after = |flag: &str| -> Option<String> {
            self.argv
                .iter()
                .position(|t| t == flag)
                .and_then(|i| self.argv.get(i + 1))
                .cloned()
        };
        let model = value_after("--model");
        let effort = value_after("--effort");
        crate::resume_pin::append_axes(argv, model.as_deref(), effort.as_deref());
        self.carry_mode(argv);
        self
    }

    /// Name the session's permission mode on `argv`. A respawn plan holds none,
    /// and a launch built beside it would start on the person's own default.
    pub(crate) fn carry_mode(&self, argv: &mut Vec<String>) {
        if let Some(access) = &self.access {
            if !argv.iter().any(|t| t == "--permission-mode") {
                argv.push("--permission-mode".into());
                argv.push(access.mode().to_string());
            }
        }
    }
}

/// How an account id resolves: its config dir when the lane has one. `Err`
/// carries the refusal receipt (unknown account, unresolvable record).
pub type AccountBinding = dyn Fn(&str) -> Result<Option<String>, String>;

/// The production account resolver: the `accounts show --print-binding`
/// projection, answered in process.
pub fn account_binding(account_id: &str) -> Result<Option<String>, String> {
    let cwd = crate::accounts::show::pwd();
    crate::accounts::show::binding(account_id, &cwd, &crate::accounts::env::Sources::system())
}

/// Prove the recorded route-settings file still records a route. Reads it,
/// checks that at least one non-empty value other than the provider STAMP
/// exists, and emits nothing it read - the file holds a live credential and
/// the plan is a loggable artifact.
pub fn validate_route_settings(path: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("route settings file {path} is unreadable: {e}"))?;
    let payload: Value = serde_json::from_str(&text)
        .map_err(|e| format!("route settings file {path} is malformed: {e}"))?;
    let env = payload
        .get("env")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("route settings file {path} has no env mapping"))?;
    let carries_route = env.iter().any(|(k, v)| {
        // The stamp NAMES a route; it never is one. Counting it would let a
        // scrub-floor-only file pass and relaunch with no endpoint, no auth
        // and no model - the silent wrong-bill shape.
        k != "FNO_ROUTE_PROVIDER" && v.as_str().is_some_and(|s| !s.is_empty())
    });
    if !carries_route {
        return Err(format!(
            "route settings file {path} carries only the scrub floor; the route it recorded is gone"
        ));
    }
    Ok(())
}

/// The cwd a relaunch must run in, and the line that names it.
pub(crate) struct ResumeCwd {
    pub(crate) path: std::path::PathBuf,
    pub(crate) line: String,
}

impl ResumeCwd {
    fn new(path: std::path::PathBuf, source: &str) -> Self {
        let line = format!(
            "fno agent session resume: resuming in {} ({source})",
            path.display()
        );
        Self { path, line }
    }
}

/// The cwd a relaunch must run in: the dir whose projects-dir slug actually
/// holds the transcript, not the (possibly stale) recorded registration cwd.
/// A session that ran EnterWorktree after registration has its transcript
/// under the worktree's project dir, while the recorded cwd is the
/// pre-EnterWorktree canonical - relaunching there looks for the transcript
/// in the wrong dir and lands on the wrong branch. Prints the line that names
/// the folder it chose, every time.
pub(crate) fn resolve_resume_cwd(
    claude_home: &crate::claude_ask::ClaudeHome,
    recorded: &str,
    uuid: &str,
) -> std::path::PathBuf {
    if !is_session_id(uuid) {
        return std::path::PathBuf::from(recorded);
    }
    let chosen = choose_resume_cwd(claude_home, recorded, uuid);
    eprintln!("{}", chosen.line);
    chosen.path
}

/// The newest transcript decides: claude looks for the session under the
/// folder that this file stands for. When the newest cwd record names a gone
/// tree, the answer is the first live checkout above it, else the recorded
/// cwd. An older record is a folder the session already left, so it is never
/// a fallback. Otherwise tries the recorded cwd (which must also still EXIST),
/// then its git worktrees, then the newest cwd record.
pub(crate) fn choose_resume_cwd(
    claude_home: &crate::claude_ask::ClaudeHome,
    recorded: &str,
    uuid: &str,
) -> ResumeCwd {
    let recorded_pb = std::path::PathBuf::from(recorded);
    if let Some(folder) = crate::claude_access::folder(&claude_home.project_dirs(), uuid) {
        return ResumeCwd::new(folder, "the newest transcript's folder");
    }
    let newest = crate::claude_access::newest_cwd(&claude_home.project_dirs(), uuid);
    if let Some(gone) = newest.as_deref().filter(|cwd| !cwd.is_dir()) {
        if let Some(root) = gone
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .map(Path::to_path_buf)
        {
            return ResumeCwd::new(root, "the checkout above a removed folder");
        }
        let line = format!(
            "fno agent session resume: {} is gone; resuming in {recorded} (the folder the row recorded)",
            gone.display()
        );
        return ResumeCwd {
            path: recorded_pb,
            line,
        };
    }
    let projects = claude_home.projects_dir();
    let transcript = format!("{}.jsonl", uuid);
    let recorded_slug = crate::claude_ask::claude_cwd_slug(&recorded_pb);
    // Probe the recorded cwd first: the common case (no EnterWorktree) keeps
    // the transcript under its own project dir, and a stat is far cheaper
    // than spawning `git worktree list` on every resume. A missing dir never
    // wins, whatever its slug holds: launching there would refuse anyway.
    if recorded_pb.is_dir() && projects.join(&recorded_slug).join(&transcript).exists() {
        return ResumeCwd::new(recorded_pb, "the recorded cwd holds the transcript");
    }
    let candidates =
        crate::manifest_lookup::git_worktree_paths(Path::new(recorded)).unwrap_or_default();
    for cand in &candidates {
        let slug = crate::claude_ask::claude_cwd_slug(cand);
        if projects.join(&slug).join(&transcript).exists() {
            return ResumeCwd::new(cand.clone(), "the transcript's project dir");
        }
    }
    if let Some(cwd) = newest {
        return ResumeCwd::new(cwd, "the transcript's own cwd record");
    }
    let line = format!(
        "fno agent session resume: no transcript found under any candidate for {uuid}; \
         using the recorded cwd ({recorded})"
    );
    ResumeCwd {
        path: recorded_pb,
        line,
    }
}

fn is_session_id(id: &str) -> bool {
    crate::resume_wake::is_uuid_shaped(&id.to_ascii_lowercase())
}

/// Why a row's ids are not used, when they do not have claude's shape. They
/// become parts of file paths and of commands a person runs, so this is asked
/// before anything reads or prints them.
pub(crate) fn unusable_ids(row: &RegistryEntry) -> Option<String> {
    let mut sessions = [&row.harness_session_id, &row.related_session_id]
        .into_iter()
        .flatten()
        .filter(|id| !id.is_empty());
    let short = &row.short_id;
    let what = if !sessions.all(|id| is_session_id(id)) {
        "a session id that is not a UUID"
    } else if !short.is_empty() && derived_short_id(short) != short.to_ascii_lowercase() {
        "a job id that is not 8 hex digits"
    } else {
        return None;
    };
    Some(format!(
        "row {:?} holds {what}, so nothing starts",
        row.name
    ))
}

fn derived_short_id(session_id: &str) -> String {
    // The claude jobId is the leading 8 hex of the session UUID by
    // construction; re-derive it only when the id actually has that shape.
    let lead = session_id.split('-').next().unwrap_or("");
    if lead.len() == 8 && lead.bytes().all(|b| b.is_ascii_hexdigit()) {
        lead.to_ascii_lowercase()
    } else {
        String::new()
    }
}

fn substrate_of(entry: &RegistryEntry) -> &'static str {
    if entry.mux.is_some() {
        "pane"
    } else if entry.host_mode.as_deref() == Some(crate::state::HOST_MODE_INTERACTIVE) {
        "daemon"
    } else {
        "bg"
    }
}

/// Resolve one row's re-entry plan, or refuse naming the missing evidence.
///
/// Read-only: no registry write, no launch. `select_session` is the explicit
/// id selection (`--session`); it must name the row's primary or related id.
pub fn resolve_reentry_with(
    registry: &Registry,
    name: &str,
    transition: ReentryTransition,
    select_session: Option<&str>,
    account_binding: &AccountBinding,
    claude_home: &crate::claude_ask::ClaudeHome,
    cwd_override: Option<&str>,
) -> Result<ReentryPlan, String> {
    resolve_reentry_inner(
        registry,
        name,
        transition,
        select_session,
        account_binding,
        claude_home,
        cwd_override,
    )
    .map(|(plan, _)| plan)
}

/// The resolver's body: the plan plus the route recovery it performed, so the
/// registry-writing wrapper can persist what a bare row's transcript proved.
fn resolve_reentry_inner(
    registry: &Registry,
    name: &str,
    transition: ReentryTransition,
    select_session: Option<&str>,
    account_binding: &AccountBinding,
    claude_home: &crate::claude_ask::ClaudeHome,
    cwd_override: Option<&str>,
) -> Result<(ReentryPlan, Option<crate::route_recovery::Recovered>), String> {
    if name.trim().is_empty() {
        return Err("no agent named".to_string());
    }
    let candidates: Vec<&RegistryEntry> =
        registry.entries.iter().filter(|e| e.name == name).collect();
    let entry = match candidates.as_slice() {
        [] => return Err(format!("no registry row named {name:?}")),
        [one] => *one,
        _ => {
            return Err(format!(
                "agent name {name:?} is ambiguous across {} rows; name one row exactly",
                candidates.len()
            ))
        }
    };
    if entry
        .harness
        .as_deref()
        .is_some_and(|h| h.as_harness() != Harness::Claude)
    {
        return Err(format!(
            "row {name:?} is a {:?} row; the re-entry resolver is claude-only",
            entry.harness
        ));
    }

    if let Some(why) = unusable_ids(entry) {
        return Err(why);
    }
    // Session identity: primary first, one optional related. An explicit
    // selection must name one of them. A LAUNCHING transition on a two-id row
    // refuses until the caller selects - recovery chooses a valid id, never a
    // winner, and resume has the same two valid ids in front of it.
    let primary = entry.harness_session_id.clone().unwrap_or_default();
    let related = entry.related_session_id.clone().unwrap_or_default();
    let session_id = match select_session {
        Some(id) => {
            if !id.is_empty() && (primary == id || (!related.is_empty() && related == id)) {
                id.to_string()
            } else {
                let a = if primary.is_empty() {
                    "-"
                } else {
                    primary.as_str()
                };
                let b = if related.is_empty() {
                    "-"
                } else {
                    related.as_str()
                };
                return Err(format!(
                    "session {id:?} is not one of the ids row {name:?} records (primary {a}, related {b})"
                ));
            }
        }
        None => {
            if transition.requires_selection() && !primary.is_empty() && !related.is_empty() {
                return Err(format!(
                    "row {name:?} holds two valid session ids ({primary}, {related}); name one with --session"
                ));
            }
            if !primary.is_empty() {
                primary.clone()
            } else if !related.is_empty() {
                related.clone()
            } else {
                return Err(format!(
                    "row {name:?} records no harness session id; nothing to re-enter"
                ));
            }
        }
    };
    if session_id.is_empty() {
        return Err(format!(
            "row {name:?} records no harness session id; nothing to re-enter"
        ));
    }
    // A resumed background job keeps its transport id when its session changes.
    let mut short_id =
        if select_session.is_some_and(|s| Some(s) != entry.harness_session_id.as_deref()) {
            derived_short_id(&session_id)
        } else if !entry.short_id.is_empty() {
            entry.short_id.clone()
        } else {
            derived_short_id(&session_id)
        };
    // Route evidence: a recorded path must still hold a route.
    if let Some(path) = entry.route_settings_path.as_deref() {
        if !path.is_empty() {
            validate_route_settings(path)?;
        }
    }

    // One binding read serves both the listing root and the config dir.
    let binding = entry
        .launch_account
        .as_deref()
        .filter(|id| *id != "default")
        .map(account_binding);
    // A revive of a running job IS an attach, so it takes the attach rules
    // below; any other job relaunches first and takes the launch rules.
    // fno's own verdict and a live process argv naming the session decide
    // before the vendor listing is read: a registry pid goes stale after a
    // resume, so a Finished verdict alone must never relaunch a session a
    // live process still names. An attach starts no process, so a wrong
    // witness costs a failed attach and never a restarted session.
    let revive = transition == ReentryTransition::Revive;
    // A pane row a crash left behind is never an attach: its last report
    // and its pid both outlive the process. The gate below decides it.
    let crashed = crate::session_holder::pane_process_gone(entry);
    let verdict = revive.then(|| {
        if crashed {
            crate::row_verdict::RowVerdict::Finished("its pane process is gone".into())
        } else {
            crate::row_verdict::fno_verdict(entry)
        }
    });
    let live = !crashed
        && (matches!(verdict, Some(crate::row_verdict::RowVerdict::Live(_)))
            || (revive && claude_home.session_live(&session_id)));
    let transition = if live {
        ReentryTransition::Attach
    } else {
        transition
    };
    let listing = if transition == ReentryTransition::Attach || short_id.is_empty() {
        JobListing::Unread
    } else {
        let root = binding.clone().and_then(|b| b.ok().flatten());
        let (job, listing) =
            claude_home.resolve_job(&session_id, &short_id, root.as_deref().map(Path::new));
        short_id = job;
        listing
    };
    // fno's rows decide a revive; the vendor listing is a check. An Unread
    // listing refused unconditionally, so a cold `claude agents` daemon hung
    // every restore; now a decided fno verdict short-circuits before the
    // listing is consulted (a vendor word can never override it), and only
    // a row fno cannot decide still reads the listing, refusing when even
    // that is unreadable.
    let transition = match verdict {
        Some(crate::row_verdict::RowVerdict::Finished(_)) if !live => ReentryTransition::Resume,
        Some(crate::row_verdict::RowVerdict::Unknown(_)) if !live => {
            if listing == JobListing::Unread && !short_id.is_empty() {
                return Err(format!(
                    "row {name:?}: `claude agents --json --all` could not be read, so job {short_id} \
                     cannot be told live or dead; tap again once it answers"
                ));
            }
            if listing.is_running() {
                ReentryTransition::Attach
            } else {
                transition
            }
        }
        _ => transition,
    };
    if short_id.is_empty() && transition == ReentryTransition::Attach {
        return Err(format!(
            "row {name:?} carries no transport key (short_id) and the session id derives none; claude attach has no target"
        ));
    }

    // A bare row (no recorded route, default-or-absent launch account) that
    // starts a process recovers its birth route from the transcript and the
    // recorded route files. `?` turns a refusal into the resolver's Err, so
    // no argv is ever built for a default-endpoint launch. An attach starts
    // no process - a live session's route was fixed at its launch.
    let recovered = if transition.starts_a_process()
        && entry
            .route_settings_path
            .as_deref()
            .is_none_or(|p| p.is_empty())
        && matches!(entry.launch_account.as_deref(), None | Some("default"))
    {
        crate::route_recovery::recover(
            crate::resume_pin::RowPins::from_entry(entry),
            &session_id,
            &claude_home.projects_dir(),
        )?
    } else {
        None
    };
    let plan_route: Option<String> = recovered
        .as_ref()
        .map(|r| r.route_settings_path.clone())
        .or_else(|| entry.route_settings_path.clone().filter(|p| !p.is_empty()));

    // The account axis. Routed or non-Anthropic rows refuse on an unknown
    // account; a proven default row keeps the historical bare behavior.
    let routed = recovered.is_some()
        || entry
            .route_settings_path
            .as_deref()
            .is_some_and(|p| !p.is_empty());
    let non_anthropic = entry
        .provider
        .as_deref()
        .is_some_and(|p| !p.is_empty() && p != "anthropic");
    // A row that recorded no account still has evidence: the config root
    // holding its transcript names the account that wrote it.
    let launch_account = entry
        .launch_account
        .clone()
        .or_else(|| recovered.as_ref().map(|_| "default".to_string()))
        .or_else(|| {
            (transition.starts_a_process() && (routed || non_anthropic))
                .then(|| crate::claude_roster::account_holding_transcript(&session_id))
                .flatten()
        });
    let claude_config_dir = match launch_account.as_deref() {
        None if transition.starts_a_process() && (routed || non_anthropic) => {
            return Err(format!(
                "row {name:?} is {} and records no launch account; re-entering it would guess a namespace - re-spawn the worker",
                if routed { "routed" } else { "on a non-Anthropic provider" }
            ))
        }
        None | Some("default") => None,
        Some(id) => match binding.unwrap_or_else(|| account_binding(id)) {
            // An account that resolves to NO config dir is an api-key lane:
            // its credential lives in env the secret-free binding never
            // carries, so a plan built here would launch WITHOUT the account's
            // key - the silent wrong-bill shape this module exists to close.
            // Refuse and name the remedy; the plan never guesses an overlay.
            Ok(None) if transition.starts_a_process() => {
                return Err(format!(
                    "launch account {id:?} on row {name:?} rides an api-key lane with no config dir; \
                     its credential cannot ride a re-entry plan - re-enter under a config-dir lane \
                     or re-spawn the worker"
                ))
            }
            Ok(dir) => dir,
            // An account the store no longer resolves carries no dir to apply.
            // An attach falls back to the default root and lets `claude
            // attach` answer for the job itself; the plan keeps the recorded
            // id as billing provenance.
            Err(_) if !transition.starts_a_process() => None,
            Err(reason) => {
                return Err(format!(
                    "launch account {id:?} recorded on row {name:?} no longer resolves: {reason}"
                ))
            }
        },
    };

    // cwd: a relaunch needs a working directory that exists; an attach does
    // too (claude resolves the session against its project dir). An explicit
    // --cwd replacement (the operator re-homing a row whose worktree moved)
    // outranks the recorded value for both the check and the plan. A launch
    // with no override resolves the cwd from where the transcript actually
    // lives, so plan and launch agree on the directory claude keys the
    // session to.
    let cwd = match cwd_override.filter(|c| !c.is_empty()) {
        Some(c) => c.to_string(),
        _ if transition.starts_a_process() => {
            resolve_resume_cwd(claude_home, entry.cwd.as_str(), &session_id)
                .to_string_lossy()
                .into_owned()
        }
        _ => entry.cwd.clone(),
    };
    if !Path::new(&cwd).is_dir() {
        return Err(format!(
            "row {name:?} cwd {:?} is unreachable; re-entry would launch somewhere that does not exist",
            cwd
        ));
    }

    let projects_base = claude_config_dir
        .as_deref()
        .map(|d| Path::new(d).join("projects"));
    let mut access = None;
    let mut argv: Vec<String> = Vec::new();
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    if let Some(dir) = claude_config_dir.as_deref() {
        env.insert("CLAUDE_CONFIG_DIR".to_string(), dir.to_string());
    }
    let mechanism: String;
    match transition {
        ReentryTransition::Attach => {
            mechanism = "attach".to_string();
            argv.push("claude".into());
            argv.push("attach".into());
            argv.push(short_id.clone());
        }
        ReentryTransition::Resume | ReentryTransition::Recover | ReentryTransition::Revive => {
            if crate::session_holder::resume_needs_holder_check(entry) {
                if let Some(why) = crate::session_holder::live_refusal("claude", &session_id) {
                    return Err(format!("row {name:?} may still be running: {why}"));
                }
            }
            // A job `claude agents --json --all` lists restarts under
            // `claude respawn`, running or stopped. An unlisted one, or an
            // unreadable listing, comes back under its own id with
            // `claude --bg --resume` (a live session answers with a copy
            // notice the launcher refuses). A pane row takes the same arms:
            // a revival never opens a foreground `claude --resume`.
            if short_id.is_empty() {
                return Err(format!(
                    "row {name:?} derives no claude jobId from session {session_id}; \
                     no transport key for respawn or bg-resume"
                ));
            }
            let listed = matches!(listing, JobListing::Listed(_));
            let job_state = claude_home.jobs_dir_for(&short_id).join("state.json");
            let saved_flags = crate::relaunch_flags::saved_flags(&job_state)
                .filter(|_| !crate::relaunch_flags::is_job_of_another(&job_state, &session_id));
            let projects = match &projects_base {
                Some(base) => vec![base.clone()],
                None => claude_home.project_dirs(),
            };
            let start = crate::claude_access::Start {
                session: &session_id,
                projects: &projects,
                job: saved_flags.as_deref(),
                route: plan_route.as_deref(),
            };
            // Respawn replays the job's SAVED launch, so a routed plan may
            // take it only when the saved launch still carries the plan's
            // route. A job whose saved flags name no settings file (a bad
            // relaunch rewrote them) takes bg-resume, which pushes the
            // recorded route itself.
            let job_keeps_route = match &plan_route {
                None => true,
                Some(route) => saved_job_settings(&job_state)
                    .is_some_and(|saved| crate::relaunch_flags::same_route_file(&saved, route)),
            };
            // `claude --bg --resume` on a session a live process still holds
            // starts a COPY under a new session id, and the copy then shows
            // as a second worker. Refuse rather than fork.
            if !(listed && job_keeps_route) && claude_home.session_held(&session_id) {
                return Err(format!(
                    "row {name:?}: a live process still holds session {session_id}, and \
                     `claude --bg --resume` would start a copy of it under a new session id; \
                     attach it with `claude attach {short_id}` or stop it first"
                ));
            }
            if listed && job_keeps_route {
                mechanism = "respawn".to_string();
                argv.push("claude".into());
                argv.push("respawn".into());
                argv.push(short_id.clone());
                access = start.replayed();
            } else {
                let settled = start.settle().map_err(|why| {
                    let line = start.by_hand(name, &cwd, claude_config_dir.as_deref());
                    format!("row {name:?} does not start: {why}. Start it by hand with: {line}")
                })?;
                mechanism = "bg-resume".to_string();
                argv.push("claude".into());
                argv.push("--bg".into());
                argv.push("--resume".into());
                argv.push(session_id.clone());
                // A resume takes the title the transcript carries, which a
                // retasked row has outgrown: the row's name is the truth.
                argv.push("--name".into());
                argv.push(entry.name.clone());
                // A resume lands on the ambient mode, so the mode is always
                // named. The row only shows it.
                argv.push("--permission-mode".into());
                argv.push(settled.mode().to_string());
                access = Some(settled);
            }
        }
    }
    // The route rides `--settings` on every arm except `respawn`. `claude
    // respawn` restarts the job from its own saved launch, ignores extra
    // arguments with a warning (measured: "extra arguments ignored:
    // --settings ..."), and the job's saved launch already carries the route
    // the original spawn applied - appending the flag now would teach a route
    // story the binary drops. `claude --resume` and `claude --bg --resume`
    // start a process from the ambient namespace, so the recorded route must
    // ride along.
    if mechanism != "respawn" {
        let settings = access.as_ref().and_then(|access| access.settings());
        if let Some(path) = settings.or(plan_route.as_deref()) {
            argv.push("--settings".into());
            argv.push(path.to_string());
        } else if mechanism == "bg-resume" {
            // An unrouted revive starts a fresh process, and the attached
            // view wears the theme that launch carries.
            if let Some(theme) = crate::route_settings::claude_theme_env() {
                argv.push("--settings".into());
                argv.push(format!("{{\"theme\":\"{theme}\"}}"));
            }
        }
    }

    // The model pin. An unpinned `claude --resume` lands on the account
    // default, so the resume arms ask resume_pin which model the session
    // comes back on: the row's request, else the transcript's birth identity.
    // A routed plan never pins (the route owns the argv); an unresolvable row
    // leaves the argv as today - `fno agent session resume` carries no model flag to
    // override a refusal with, so a pin that cannot resolve cannot block an
    // attended resume. The explicit-token guard keeps a `--model`/`--effort`
    // an earlier arm added first (the pane-to-thread transition on this same
    // arm plans to carry the live writer's own axes).
    if mechanism == "bg-resume" {
        let projects_base = projects_base.unwrap_or_else(|| claude_home.projects_dir());
        let transcript = crate::claude_drive::find_transcript_in(&projects_base, &session_id);
        let pins = crate::resume_pin::RowPins::from_entry(entry);
        let lookup: crate::resume_pin::RouteProviderOf<'_> =
            &|m| crate::claude_adopt::provider_from_route_settings(m);
        match crate::resume_pin::resolve(
            Some(pins),
            transcript.as_deref(),
            routed,
            &session_id,
            lookup,
        ) {
            Ok(pin) => {
                crate::resume_pin::append_axes(
                    &mut argv,
                    pin.argv_model.as_deref(),
                    pin.effort.as_deref(),
                );
            }
            Err(unpinned) => {
                // A revival the resolver cannot pin - a bare re-created row
                // whose transcript answers nothing - still comes back on the
                // axes its reap receipt rendered, never on the account
                // default. A lost-route refusal keeps today's door instead:
                // a model without its provider routes on the wrong account.
                if unpinned.lost_route.is_none() {
                    if let Some((model, effort)) = receipt_resume_axes(&session_id) {
                        crate::resume_pin::append_axes(
                            &mut argv,
                            model.as_deref(),
                            effort.as_deref(),
                        );
                    }
                }
            }
        }
    }

    // A finished row turns a revive into a resume above. It is still a tap on
    // a window, so whatever it starts must end attached in that pane.
    if revive && transition.starts_a_process() {
        argv = relaunch_then_attach(argv, &short_id);
    }

    Ok((
        ReentryPlan {
            resolved: true,
            transition: transition.as_str().to_string(),
            mechanism,
            name: entry.name.clone(),
            fno_id: entry.fno_id.clone(),
            node: entry.node.clone(),
            session_id,
            short_id,
            launch_account: launch_account.unwrap_or_else(|| "unknown".to_string()),
            claude_config_dir,
            route_settings_path: plan_route,
            cwd: cwd.to_string(),
            substrate: substrate_of(entry).to_string(),
            mux: entry.mux.clone(),
            argv,
            env,
            access,
        },
        recovered,
    ))
}

/// The `--settings <path>` a saved claude job replays, read from
/// `jobs/<short>/state.json`. `None` on any read or parse miss, or when the
/// saved flags name no settings file.
pub(crate) fn saved_job_settings(state: &Path) -> Option<String> {
    let flags = crate::relaunch_flags::saved_flags(state)?;
    crate::relaunch_flags::flag_value(&flags, "--settings").map(str::to_string)
}

/// The revive pane's script. A relaunch can take seconds, so the pane says
/// what it waits on. A failed relaunch keeps its error on screen until Enter:
/// a pane that just exits reads as a blank, dead tap. While it is held the
/// seat counts as a live viewer, so a re-tap retries only after Enter.
const REVIVE_SCRIPT: &str = r#"printf 'reviving %s...\n' "$0"; "$@" && exec claude attach "$0"; printf 'revive of %s failed (exit %s). Press Enter to close, then tap the row to retry.\n' "$0" "$?"; read -r _"#;

/// One argv that runs the relaunch, then becomes `claude attach <short>`:
/// the revive's pane shows the session it just brought back. The ids ride as
/// positional arguments, never spliced into the script text.
fn relaunch_then_attach(relaunch: Vec<String>, short_id: &str) -> Vec<String> {
    let mut argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        REVIVE_SCRIPT.to_string(),
        short_id.to_string(),
    ];
    argv.extend(relaunch);
    argv
}

/// The model axes a reap receipt recorded, for a revival the row itself
/// cannot pin. Reads the claude receipt for `session_id` and harvests the
/// `--model` / `--effort` token pairs its rendered resume argv carries.
/// `None` when no receipt answers or it names no axes.
fn receipt_resume_axes(session_id: &str) -> Option<(Option<String>, Option<String>)> {
    let path = crate::receipt::reap_receipt_path_for(
        &crate::paths::AgentsHome::from_env(),
        "claude",
        session_id,
    );
    let receipt = crate::receipt::read_reap_receipt(&path).ok()?;
    let mut tokens = receipt.resume_argv.iter();
    let mut model = None;
    let mut effort = None;
    while let Some(token) = tokens.next() {
        match token.as_str() {
            "--model" => model = tokens.next().cloned(),
            "--effort" => effort = tokens.next().cloned(),
            _ => {}
        }
    }
    (model.is_some() || effort.is_some()).then_some((model, effort))
}

/// The registry-reading wrapper the CLI action calls: load, resolve, refuse
/// on an unreadable store ("registry incomplete" is evidence missing, never
/// an empty answer). `starts` is the home of a caller that starts the session
/// now: the access of that start is recorded, or its lead hears why there is
/// none. A caller that only looks passes `None`.
pub fn resolve_reentry(
    registry_path: &Path,
    name: &str,
    transition: ReentryTransition,
    select_session: Option<&str>,
    cwd_override: Option<&str>,
    starts: Option<&crate::paths::AgentsHome>,
) -> Result<ReentryPlan, String> {
    let registry = load_registry(registry_path)
        .map_err(|e| format!("registry unreadable at {}: {e}", registry_path.display()))?;
    let resolved = resolve_reentry_inner(
        &registry,
        name,
        transition,
        select_session,
        &account_binding,
        &crate::claude_ask::ClaudeHome::from_env(),
        cwd_override,
    );
    let row = registry.entries.iter().find(|row| row.name == name);
    if let (Some(home), Some(row)) = (starts, row) {
        let plan = resolved.as_ref().map(|(plan, _)| plan);
        crate::claude_access::after_plan(home, row, plan.map_err(String::as_str));
    }
    let (plan, recovered) = resolved?;
    if let Some(r) = &recovered {
        match crate::route_recovery::persist(registry_path, &plan.session_id, r) {
            Ok(true) => eprintln!(
                "fno agent: restored route {} ({}) from the transcript's birth identity; recorded on the row",
                r.provider, r.model
            ),
            Ok(false) => {}
            Err(e) => eprintln!(
                "fno agent: restored route {} ({}); row not updated: {e}",
                r.provider, r.model
            ),
        }
    }
    Ok(plan)
}

/// The wake fork's spawn name: the session's LAST recorded registry name for
/// this uuid, whatever the row's status or harness - a reaped, orphaned or
/// non-claude row revives under the name the board and mail already know.
/// The name projection of `revival_identity`.
pub fn wake_spawn_name(registry: &Registry, registry_path: &Path, session_id: &str) -> String {
    revival_identity(registry, registry_path, session_id).name
}

/// The identity a revival carries for `session_id`, in rung order: the
/// newest registry row whose `harness_session_id` equals the uuid or whose
/// `predecessor_session_ids` hold it (the LATEST name, so a rename is
/// carried), then the tombstone, then the transcript's naming records (a
/// name only), then the `wake-<handle>` alias. One guard: a drive-eligible
/// answering row leaves `fno_id` out, so a stale live row and its fork
/// never share one id. No rung gates on the row's status: the identity
/// joins the board, mail and ledger.
pub(crate) fn revival_identity(
    registry: &Registry,
    registry_path: &Path,
    session_id: &str,
) -> crate::wake_name::Carried {
    if let Some(entry) = named_row(registry, session_id) {
        let mut carried = crate::wake_name::Carried::from_row(entry);
        if entry.status.is_drive_eligible() {
            carried.fno_id = None;
        }
        return carried;
    }
    if let Some(mut carried) = crate::wake_name::lookup_beside(registry_path, session_id)
        .filter(|carried| !crate::wake_name::is_session_id_name(&carried.name, session_id))
    {
        if registry.entries.iter().any(|entry| {
            entry.status.is_drive_eligible()
                && (entry.harness_session_id.as_deref() == Some(session_id)
                    || entry
                        .predecessor_session_ids
                        .iter()
                        .any(|p| p == session_id))
        }) {
            carried.fno_id = None;
        }
        return carried;
    }
    if let Some(name) =
        crate::wake_name::lookup_transcript(&crate::claude_ask::ClaudeHome::from_env(), session_id)
    {
        return crate::wake_name::Carried::named(name);
    }
    crate::wake_name::Carried::named(format!(
        "wake-{}",
        crate::identity::canonical_handle(session_id)
    ))
}

/// The last registry row this uuid named, newest first: the row whose
/// `harness_session_id` equals the uuid, or whose `predecessor_session_ids`
/// hold it (a fork's successor row carries the name a rename left). The
/// single read the revival identity answers from; the tombstone fallback
/// lives on the caller.
fn named_row<'a>(
    registry: &'a Registry,
    session_id: &str,
) -> Option<&'a crate::state::RegistryEntry> {
    registry.entries.iter().rev().find(|e| {
        !e.name.is_empty()
            && !crate::wake_name::is_session_id_name(&e.name, session_id)
            && (e.harness_session_id.as_deref() == Some(session_id)
                || e.predecessor_session_ids.iter().any(|p| p == session_id))
    })
}

/// The `holder <session-id>...` action: recognized when the first arg is the
/// word, at least one id follows, and every id is a lowercase UUID. The shape
/// check keeps the word off the agent-name path: `reentry-plan holder` alone
/// still resolves an agent named `holder`, and `holder <uuid>` is an
/// "unexpected argument" error today, so nothing that works now changes. A
/// `holder` arg followed by a non-UUID falls through to the existing parser
/// and its error.
fn holder_action_ids(args: &[String]) -> Option<&[String]> {
    match args.split_first() {
        Some((first, rest)) if first == "holder" => {
            if !rest.is_empty() && rest.iter().all(|a| crate::resume_wake::is_uuid_shaped(a)) {
                Some(rest)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The `fno-agent reentry-plan` machine action:
/// `reentry-plan <name> [--transition attach|resume|recover] [--session <id>]`
/// or the `reentry-plan holder <session-id>...` action, which answers the
/// claude session records without naming a registry row. Exit 0 prints the
/// answer as one JSON object; exit 3 prints the refusal on stderr and
/// constructs no argv.
pub fn run_reentry_plan(args: &[String], home: &crate::paths::AgentsHome) -> i32 {
    if let Some(ids) = holder_action_ids(args) {
        return crate::claude_sessions::run_holder_action(ids);
    }
    let mut name: Option<&str> = None;
    let mut transition = ReentryTransition::Resume;
    let mut select_session: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--transition" => match it.next().map(String::as_str) {
                Some("attach") => transition = ReentryTransition::Attach,
                Some("resume") => transition = ReentryTransition::Resume,
                Some("recover") => transition = ReentryTransition::Recover,
                Some("revive") => transition = ReentryTransition::Revive,
                other => {
                    eprintln!(
                        "reentry-plan: unknown --transition {other:?} (attach|resume|recover|revive)"
                    );
                    return 2;
                }
            },
            "--session" => match it.next() {
                Some(id) => select_session = Some(id.clone()),
                None => {
                    eprintln!("reentry-plan: --session needs a value");
                    return 2;
                }
            },
            other if !other.starts_with('-') && name.is_none() => name = Some(other),
            other => {
                eprintln!("reentry-plan: unexpected argument {other:?}");
                return 2;
            }
        }
    }
    let Some(name) = name else {
        eprintln!("reentry-plan: an agent name is required");
        return 2;
    };
    match resolve_reentry(
        &home.registry_json(),
        name,
        transition,
        select_session.as_deref(),
        None,
        Some(home),
    ) {
        Ok(plan) => {
            // The mux posts one notice on a start at peak; an attach starts
            // nothing.
            let held = (transition != ReentryTransition::Attach)
                .then(|| {
                    crate::spawn::peak::session_held(
                        home,
                        &plan.session_id,
                        crate::spawn::peak::now_epoch(),
                    )
                })
                .flatten();
            let rendered = match held {
                Some(held) => serde_json::to_value(&plan).and_then(|mut value| {
                    if let Some(map) = value.as_object_mut() {
                        map.insert("peak_until".into(), serde_json::json!(held.off_peak));
                    }
                    serde_json::to_string_pretty(&value)
                }),
                None => serde_json::to_string_pretty(&plan),
            };
            match rendered {
                Ok(json) => println!("{json}"),
                Err(e) => {
                    eprintln!("reentry-plan: could not serialize the plan: {e}");
                    return 1;
                }
            }
            0
        }
        Err(reason) => {
            eprintln!("reentry: refused: {reason}");
            REENTRY_REFUSED_EXIT
        }
    }
}

#[cfg(test)]
#[path = "reentry_tests.rs"]
mod tests;
