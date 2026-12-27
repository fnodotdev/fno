//! The permission mode and the settings file a claude session comes back with.
//!
//! claude's own files name them: the transcript has the mode of each turn, the
//! saved job has the launch. The registry row only shows them. The first start
//! that reads those files records what they say in the trust store, and later
//! starts read the record beside the transcript.

use crate::reentry::ReentryPlan;
use crate::relaunch_flags::{flag_value, same_route_file, SKIPS_PERMISSIONS};
use crate::state::RegistryEntry;
use crate::trust_store::{TrustError, TrustStore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Stands in each refusal that only a person can settle.
const UNKNOWN: &str = "access-unknown";

const CLAUDE: &str = "claude";
const BYPASS: &str = "bypassPermissions";
/// A step inside a session. A worker that comes back in it stands still.
const PLAN: &str = "plan";
/// The modes that stop at a prompt, which nobody may see.
const PROMPTING: &[&str] = &["default", "acceptEdits"];

/// How much of a transcript's end is read before the whole file is.
const TAIL_BYTES: u64 = 1024 * 1024;

/// Why a session does not start again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refused {
    #[error(
        "{}: its last turn ran on {}, and its start does not name that mode",
        UNKNOWN,
        BYPASS
    )]
    Raised,
    #[error("{}: its transcript names no mode", UNKNOWN)]
    NoMode,
    #[error(
        "{mark}: its row names the settings file {0}, which neither its saved launch nor fno's own \
         folder holds",
        mark = UNKNOWN
    )]
    Settings(String),
    #[error("{mark}: the settings file {0} of its launch is gone", mark = UNKNOWN)]
    Gone(String),
    /// A lock can be short, so nobody is asked.
    #[error("the record of its access is unread ({0})")]
    Record(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Access {
    permission_mode: String,
    settings: Option<String>,
}

/// Where the access of a start came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Basis {
    Record,
    Transcript,
    /// The saved launch, which `claude respawn` replays itself.
    Job,
}

/// What one start of a claude session runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settled {
    access: Access,
    basis: Basis,
    /// Whether the record is still to be written, or older than the saved launch.
    fresh: bool,
    /// The last mode in the transcript.
    last: Option<String>,
    /// The mode of the saved launch, when it names one.
    job: Option<String>,
}

impl Settled {
    pub(crate) fn mode(&self) -> &str {
        &self.access.permission_mode
    }

    pub(crate) fn settings(&self) -> Option<&str> {
        self.access.settings.as_deref()
    }
}

/// One session that is about to start again.
pub(crate) struct Start<'a> {
    pub(crate) session: &'a str,
    /// The projects folders of the account the session runs on.
    pub(crate) projects: &'a [PathBuf],
    /// The flags of the saved job.
    pub(crate) job: Option<&'a [String]>,
    /// The route the session goes back on.
    pub(crate) route: Option<&'a str>,
}

impl Start<'_> {
    /// The access of a start that fno builds, or why there is none.
    pub(crate) fn settle(&self) -> Result<Settled, Refused> {
        let record = recorded(self.session)?;
        let modes = Modes::read(self.projects, self.session);
        let job = self.job.and_then(launch_mode);
        // A person who starts a session by hand leaves a saved launch that is
        // newer than the record, so either one stands for the start.
        let started = [
            record
                .as_ref()
                .map(|access| access.permission_mode.as_str()),
            job.as_deref(),
        ];
        let widest = match started {
            [None, None] => modes.first.as_deref() == Some(BYPASS),
            _ => started.contains(&Some(BYPASS)),
        };
        let permission_mode = match (&modes.last, &record) {
            // A transcript can take access away. Alone it never adds the widest.
            (Some(last), _) if last == BYPASS && !widest => return Err(Refused::Raised),
            (Some(last), _) => last.clone(),
            (None, Some(access)) => access.permission_mode.clone(),
            (None, None) => return Err(Refused::NoMode),
        };
        let recorded_file = record
            .as_ref()
            .and_then(|access| access.settings.as_deref());
        let access = Access {
            permission_mode,
            settings: self.settings_file(recorded_file)?,
        };
        let named = job.as_deref() == Some(access.permission_mode.as_str());
        let basis = match &record {
            None => Basis::Transcript,
            Some(old) if named && *old != access => Basis::Job,
            Some(_) => Basis::Record,
        };
        Ok(Settled {
            access,
            basis,
            fresh: basis != Basis::Record,
            last: modes.last,
            job,
        })
    }

    /// What `claude respawn` starts. claude replays the saved launch, so this
    /// refuses nothing and only knows the two modes.
    pub(crate) fn replayed(&self) -> Option<Settled> {
        let last = Modes::read(self.projects, self.session).last;
        let job = self.job.and_then(launch_mode);
        let access = Access {
            permission_mode: job.clone().or_else(|| last.clone())?,
            settings: self.saved_settings().map(str::to_string),
        };
        let recorded = recorded(self.session);
        Some(Settled {
            fresh: job.is_some() && recorded.is_ok_and(|old| old.as_ref() != Some(&access)),
            access,
            basis: Basis::Job,
            last,
            job,
        })
    }

    /// The command that starts the session by hand, on its account and its route.
    /// The mode is the reader's choice.
    pub(crate) fn by_hand(&self, name: &str, cwd: &str, config_dir: Option<&str>) -> String {
        let quote = crate::client_commands::shlex_quote;
        let account = config_dir
            .map(|dir| format!("CLAUDE_CONFIG_DIR={} ", quote(dir)))
            .unwrap_or_default();
        let route = self
            .route
            .filter(|route| crate::claude_adopt::is_own_route_file(Path::new(route)))
            .map(|route| format!(" --settings {}", quote(route)))
            .unwrap_or_default();
        format!(
            "cd {} && {account}claude --bg --name {} --resume {}{route} --permission-mode MODE",
            quote(cwd),
            quote(name),
            quote(self.session)
        )
    }

    fn saved_settings(&self) -> Option<&str> {
        self.job.and_then(|flags| flag_value(flags, "--settings"))
    }

    /// The settings of the saved launch, or the recorded ones, while they still
    /// carry the route. Else the route's own file, when fno wrote it. A file that
    /// is gone could hold a limit, so nothing starts without it.
    fn settings_file(&self, recorded: Option<&str>) -> Result<Option<String>, Refused> {
        let saved = self.saved_settings();
        let there = |value: &str| is_inline(value) || Path::new(value).is_file();
        let fits = |value: &&str| {
            there(value)
                && match self.route {
                    Some(route) => same_route_file(value, route),
                    None => !names_a_route(value),
                }
        };
        if let Some(file) = saved
            .filter(|file| fits(file))
            .or(recorded.filter(|file| fits(file)))
        {
            return Ok(Some(file.to_string()));
        }
        match self.route {
            Some(route) if !crate::claude_adopt::is_own_route_file(Path::new(route)) => {
                Err(Refused::Settings(route.to_string()))
            }
            Some(route) => Ok(Some(route.to_string())),
            None => match saved.or(recorded).filter(|value| !there(value)) {
                Some(gone) => Err(Refused::Gone(gone.to_string())),
                None => Ok(None),
            },
        }
    }
}

/// `--settings` takes a file or the JSON itself.
fn is_inline(settings: &str) -> bool {
    settings.trim_start().starts_with('{')
}

fn names_a_route(settings: &str) -> bool {
    #[derive(Deserialize)]
    struct Env {
        #[serde(rename = "FNO_ROUTE_PROVIDER")]
        provider: Option<String>,
    }
    #[derive(Deserialize)]
    struct Settings {
        env: Option<Env>,
    }
    let raw = if is_inline(settings) {
        Some(settings.to_string())
    } else {
        std::fs::read_to_string(settings).ok()
    };
    raw.and_then(|raw| serde_json::from_str::<Settings>(&raw).ok())
        .and_then(|settings| settings.env?.provider)
        .is_some_and(|provider| !provider.is_empty())
}

/// The mode a launch names in its flags.
fn launch_mode(flags: &[String]) -> Option<String> {
    let skips = || flags.iter().any(|f| f == SKIPS_PERMISSIONS);
    flag_value(flags, "--permission-mode")
        .map(str::to_string)
        .or_else(|| skips().then(|| BYPASS.to_string()))
}

fn recorded(session: &str) -> Result<Option<Access>, Refused> {
    let unread = Refused::Record;
    let root = crate::launch_access::root().ok_or_else(|| unread("no state root".to_string()))?;
    crate::trust_store::read_access(&root, CLAUDE, session)
        .map_err(|error| unread(error.to_string()))?
        .map(|raw| serde_json::from_str(&raw).map_err(|error| unread(error.to_string())))
        .transpose()
}

/// The first and the last mode that claude wrote for a session.
#[derive(Debug, Default)]
struct Modes {
    first: Option<String>,
    last: Option<String>,
}

impl Modes {
    /// A session that changed its folder has a file in each.
    fn read(projects: &[PathBuf], session: &str) -> Self {
        let files = transcripts(projects, session);
        Self {
            first: files.first().and_then(|file| first_mode(file)),
            last: files.iter().rev().find_map(|file| last_mode(file)),
        }
    }
}

/// Every transcript of `session`, oldest first.
fn transcripts(projects: &[PathBuf], session: &str) -> Vec<PathBuf> {
    let name = format!("{session}.jsonl");
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = projects
        .iter()
        .flat_map(std::fs::read_dir)
        .flatten()
        .flatten()
        .filter_map(|project| {
            let file = project.path().join(&name);
            let at = file.metadata().ok()?.modified().ok()?;
            Some((at, file))
        })
        .collect();
    files.sort();
    files.into_iter().map(|(_, file)| file).collect()
}

/// The mode one transcript line carries. A subagent's is not the session's.
fn mode_of(line: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Line {
        #[serde(rename = "permissionMode")]
        mode: Option<String>,
        #[serde(default, rename = "isSidechain")]
        sidechain: bool,
    }
    if !String::from_utf8_lossy(line).contains("\"permissionMode\"") {
        return None;
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    line.mode.filter(|mode| !mode.is_empty() && !line.sidechain)
}

fn modes_in(file: &Path) -> impl Iterator<Item = String> {
    std::fs::File::open(file)
        .into_iter()
        .flat_map(|file| {
            std::io::BufReader::new(file)
                .split(b'\n')
                .map_while(Result::ok)
        })
        .filter_map(|line| mode_of(&line))
}

fn first_mode(file: &Path) -> Option<String> {
    modes_in(file).next()
}

fn last_mode(file: &Path) -> Option<String> {
    let lasts = |mode: &String| mode != PLAN;
    let bytes = tail(file).ok()?;
    let near = bytes
        .rsplit(|byte| *byte == b'\n')
        .filter_map(mode_of)
        .find(lasts);
    near.or_else(|| modes_in(file).filter(lasts).last())
}

fn tail(file: &Path) -> std::io::Result<Vec<u8>> {
    let mut open = std::fs::File::open(file)?;
    let size = open.metadata()?.len();
    open.seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))?;
    let mut tail = Vec::new();
    open.read_to_end(&mut tail)?;
    Ok(tail)
}

/// The folder that the newest transcript of `session` stands for. claude names
/// the transcript's folder after it, and a turn can run in a folder below it.
pub(crate) fn folder(projects: &[PathBuf], session: &str) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Line {
        cwd: Option<PathBuf>,
    }
    let file = transcripts(projects, session).pop()?;
    let project = file.parent()?.file_name()?.to_str()?;
    let stands_for =
        |folder: &&Path| crate::claude_ask::claude_cwd_slug(folder) == project && folder.is_dir();
    let bytes = tail(&file).ok()?;
    let found = bytes
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Line>(line).ok()?.cwd)
        .find_map(|cwd| cwd.ancestors().find(stands_for).map(Path::to_path_buf));
    found
}

/// The newest `cwd` record of the newest transcript of `session`, whether or
/// not that folder still exists.
pub(crate) fn newest_cwd(projects: &[PathBuf], session: &str) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Line {
        cwd: Option<PathBuf>,
    }
    let file = transcripts(projects, session).pop()?;
    let bytes = tail(&file).ok()?;
    let found = bytes
        .rsplit(|byte| *byte == b'\n')
        .find_map(|line| serde_json::from_slice::<Line>(line).ok()?.cwd);
    found
}

/// What a start leaves behind: the record and the event of its access, or the
/// line to the one who can settle a refusal.
pub(crate) fn after_plan(
    home: &crate::paths::AgentsHome,
    row: &RegistryEntry,
    plan: Result<&ReentryPlan, &str>,
) {
    match plan {
        Ok(plan) => {
            if let Some(settled) = &plan.access {
                settled.keep(&plan.session_id);
                settled.report(home, row, &plan.session_id);
            }
        }
        Err(why) if why.contains(UNKNOWN) => {
            let node = card_node(row, crate::backlog::install_hold::node_is_open);
            let mut run = crate::burn_watch::run_command;
            if let Err(error) = tell(row, why, node, &mut run, &mut notice) {
                eprintln!(
                    "fno agent: {} stays down and nobody was told: {error}",
                    row.name
                );
            }
        }
        Err(_) => {}
    }
}

impl Settled {
    fn keep(&self, session: &str) {
        if !self.fresh {
            return;
        }
        let record = || -> Result<(), TrustError> {
            let root = crate::launch_access::root()
                .ok_or_else(|| TrustError::Store("no state root".to_string()))?;
            TrustStore::open_at(&root)?.record_access(
                CLAUDE,
                session,
                "resume",
                &json!(self.access),
            )
        };
        if let Err(error) = record() {
            eprintln!("fno agent: the access of claude session {session} is not recorded: {error}");
        }
    }

    /// Say when the access is new on record, when two sources differ, and when
    /// the worker can wait at a prompt.
    fn report(&self, home: &crate::paths::AgentsHome, row: &RegistryEntry, session: &str) {
        let mode = self.mode();
        let named = |other: &Option<String>| other.as_deref().is_some_and(|other| other != mode);
        let row_differs = named(&row.requested_permission_mode);
        let prompts = PROMPTING.contains(&mode);
        let last_differs = self.last.as_deref() != Some(mode);
        let from = match self.basis {
            Basis::Transcript => "transcript",
            Basis::Record if row_differs || last_differs || prompts => "record",
            Basis::Job if self.fresh || (self.job.is_some() && last_differs) => "job",
            Basis::Record | Basis::Job => return,
        };
        crate::agents_event::append_agents_event(
            &crate::client_commands::trace_events_path(home),
            "claude_access_settled",
            &[
                ("name", json!(row.name)),
                ("session_id", json!(session)),
                ("from", json!(from)),
                ("mode", json!(mode)),
                ("last_mode", json!(self.last)),
                ("row_differs", json!(row_differs)),
                ("stops_at_prompts", json!(prompts)),
            ],
        );
    }
}

/// The first open node of `row`: its own, or one of its scope. A question on a
/// closed node is refused.
fn card_node(row: &RegistryEntry, open: impl Fn(&str) -> bool) -> Option<&str> {
    let scope = row.role_scope.as_deref().unwrap_or_default().split(',');
    row.node
        .as_deref()
        .into_iter()
        .chain(scope)
        .map(str::trim)
        .find(|node| !node.is_empty() && open(node))
}

/// A notice to the user, once for each `key`. The process can end right after
/// it, so the send is waited for.
fn notice(key: &str, body: &str) -> bool {
    use crate::operator_notice as notices;
    let (title, pointer) = ("a session did not start", Some("fno agent hq"));
    let sent = notices::notify_signal_via(
        &notices::notify_signals_path(),
        notices::now_unix(),
        0,
        key,
        "down",
        title,
        body,
        pointer,
        || notices::notify_operator_confirmed(title, body, pointer),
    );
    !matches!(sent, notices::Verdict::SendFailed)
}

/// One card for each session: to the lead of its node, or to the user's board
/// when the session is a lead itself. Without a card the user gets a notice.
fn tell(
    row: &RegistryEntry,
    why: &str,
    node: Option<&str>,
    run: crate::burn_watch::Runner,
    notice: &mut dyn FnMut(&str, &str) -> bool,
) -> Result<(), crate::question_ladder::RaiseError> {
    use crate::question_ladder::{
        blocker_answered, raise_blocker, raise_card, Blocker, RaiseError,
    };
    let session = row.harness_session_id.as_deref().unwrap_or(&row.name);
    let key = format!("mode-{session}");
    if blocker_answered(node, &key) {
        return Ok(());
    }
    let what = format!(
        "{} did not start again, because fno cannot tell its mode.",
        row.name
    );
    let card = Blocker {
        node,
        key: &key,
        what: &what,
        because: why,
        unblock: &format!("Start {} by hand with the mode you choose", row.name),
        tried: "fno read the record of its start, its saved launch and its transcript.",
        why: "A session that is down is seen, and one that lost its access is not",
        user_hold: None,
    };
    let cwd = Path::new(&row.cwd);
    let text = lead_question(&what, why, card.tried);
    let raised = match (row.role_level, node) {
        (None, _) => raise_blocker(cwd, &card, run),
        (Some(_), Some(_)) => raise_card(cwd, &card, &text, run),
        (Some(_), None) => Err(RaiseError::NoNode),
    };
    match raised {
        Err(error) if !notice(&key, &format!("{what} {why}")) => Err(error),
        _ => Ok(()),
    }
}

/// Only the user widens or lowers a lead's access, and the question says so.
fn lead_question(what: &str, why: &str, tried: &str) -> String {
    let file = crate::outstanding_cmds::question_file_text(crate::outstanding_cmds::QuestionFile {
        question: &format!("{what} Which mode does this lead get?"),
        options: &[
            (
                "Start it by hand",
                "you run the command below with the mode you choose, and the lead goes on.",
            ),
            ("Leave it down", "nothing starts it, and its work waits."),
        ],
        blocked_because: why,
        rationale: "A mode is access, so fno starts no lead on a guess.",
        downside: "While it is down, its workers have no lead.",
        recommend: 1,
        recommend_why: "because its work waits until it runs",
        not_thought_through: "Whether another lead already took over its work.",
        tried,
        evidence: why,
        reversible: "yes",
        meanwhile: "The session stays down. Its transcript is kept.",
    });
    format!("{file}\n## Why user\nmoney-security\n")
}

#[cfg(test)]
#[path = "claude_access_tests.rs"]
mod tests;
