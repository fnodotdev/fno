//! One opencode thread turn, driven by fno over HTTP:
//! the worker lane (`fno agent internal runtime worker --opencode-turn <spec.json>`). The serve lane launches
//! it detached for every turn (launch and steering alike), in the place the
//! `opencode run --attach` writer used to hold. That writer answered every
//! ask itself: `once` under `--dangerously-skip-permissions`, `reject`
//! without it (opencode 1.18.33 run handler), so fno could never answer
//! first. This driver sends the turn and answers each ask through
//! [`crate::thread_permission`] until the session goes idle.
//!
//! A prose turn rides `POST /session/{id}/prompt_async` (204 at once). A
//! slash command rides `POST /session/{id}/command`, which expands the
//! template in the serve and answers only when the turn ends, so it runs on
//! its own thread beside the answer loop. A held ask waits on the serve
//! itself: `fno mail ask <name> --answer` replies to it over HTTP, and the
//! loop sends `reject` when `agents.thread_permission.hold_minutes` (default
//! 30) lapses. An unanswered V1 ask never times out on its own (measured:
//! still pending after 742s).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::opencode_permission::{self as perm, Contract, LaneError, Pending, Reply, Serve};
use crate::opencode_serve::http_json;
use crate::thread_permission::{self, Answer};

const POLL: Duration = Duration::from_secs(1);
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// A command turn holds its HTTP call open for the whole turn.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(12 * 3600);
/// A prompt the serve never marks busy is a turn that ended (or never ran).
const START_GRACE: Duration = Duration::from_secs(60);
/// The serve unreachable this long ends the driver; the session is lost.
const UNREACHABLE_LIMIT: Duration = Duration::from_secs(120);
const DEFAULT_HOLD_MINUTES: u64 = 30;
const MAX_REPLY_TRIES: u32 = 10;

/// Everything one turn needs, written by the serve lane beside the log.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnSpec {
    pub base_url: String,
    pub token: String,
    pub session_id: String,
    pub cwd: PathBuf,
    pub worker: Option<String>,
    /// The turn text, envelope applied; a leading `/` is a command.
    pub message: String,
    /// `provider/model`, or none for the session's own.
    pub model: Option<String>,
    pub events: PathBuf,
    /// A 2.x serve: the lane already started the turn over `/api/session`,
    /// so the driver only answers its asks and reads idle from the session.
    #[serde(default)]
    pub v2: bool,
}

/// The worker lane's entry: read the spec, drive the turn, exit 0 when the
/// session went idle.
pub fn run(spec_path: &Path) -> i32 {
    let spec: TurnSpec = match std::fs::read_to_string(spec_path)
        .map_err(|e| e.to_string())
        .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
    {
        Ok(spec) => spec,
        Err(e) => {
            eprintln!("opencode-turn: spec {}: {e}", spec_path.display());
            return 2;
        }
    };
    // The spec carries the serve token; it is read once.
    let _ = std::fs::remove_file(spec_path);
    let lock = spec_path.with_file_name(format!("{}.lock", spec.session_id));
    let contract = if spec.v2 {
        Contract::V2
    } else {
        serve_contract(&spec.base_url, &spec.token)
    };
    match drive(
        &spec,
        contract,
        hold_window(&spec.cwd),
        START_GRACE,
        Some(&lock),
        &thread_permission::decide,
    ) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("opencode-turn: {}: {e}", spec.session_id);
            1
        }
    }
}

#[derive(Deserialize)]
struct Health {
    version: Option<String>,
}

/// The contract the serve's health version names; unreadable reads V1, the
/// live shared serve's.
pub(crate) fn serve_contract(base_url: &str, token: &str) -> Contract {
    http_json(
        base_url,
        "GET",
        "/global/health",
        None,
        Some(token),
        CALL_TIMEOUT,
    )
    .ok()
    .and_then(|(_, body)| serde_json::from_str::<Health>(&body).ok())
    .and_then(|h| h.version)
    .map(|v| Contract::of_version(&v))
    .unwrap_or(Contract::V1)
}

pub(crate) fn hold_window(cwd: &Path) -> Duration {
    let minutes = crate::agents_config::config_value_deep(
        cwd,
        &["agents", "thread_permission", "hold_minutes"],
    )
    .and_then(|v| v.as_integer())
    .and_then(|n| u64::try_from(n).ok())
    .unwrap_or(DEFAULT_HOLD_MINUTES);
    Duration::from_secs(minutes * 60)
}

/// `/name rest` -> (`name`, `rest`); prose -> None.
pub(crate) fn command_of(message: &str) -> Option<(String, String)> {
    let rest = message.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name.to_string(), args.trim().to_string()))
}

/// Send the turn, then answer asks until the session is idle.
pub(crate) fn drive(
    spec: &TurnSpec,
    contract: Contract,
    hold: Duration,
    grace: Duration,
    answer_lock: Option<&Path>,
    decide: &dyn Fn(&thread_permission::ThreadAsk, &Path) -> Answer,
) -> Result<(), LaneError> {
    let sid = &spec.session_id;
    let dir = format!(
        "directory={}",
        perm::encode_query_path(&spec.cwd.to_string_lossy())
    );
    let command_done = Arc::new(AtomicBool::new(false));
    let is_command = match command_of(&spec.message) {
        // 2.x: the lane sent the turn before it started this driver.
        _ if contract == Contract::V2 => false,
        Some((command, arguments)) => {
            let body = with_model(
                json!({"command": command, "arguments": arguments}),
                spec.model.as_ref().map(|m| json!(m)),
            );
            let (url, token, path, done) = (
                spec.base_url.clone(),
                spec.token.clone(),
                format!("/session/{sid}/command?{dir}"),
                command_done.clone(),
            );
            std::thread::spawn(move || {
                if let Err(e) = http_json(
                    &url,
                    "POST",
                    &path,
                    Some(&body),
                    Some(&token),
                    COMMAND_TIMEOUT,
                ) {
                    eprintln!("opencode-turn: command call: {e}");
                }
                done.store(true, Ordering::SeqCst);
            });
            true
        }
        None => {
            let model = spec
                .model
                .as_deref()
                .and_then(|m| m.split_once('/'))
                .map(|(provider, model)| json!({"providerID": provider, "modelID": model}));
            let body = with_model(
                json!({"parts": [{"type": "text", "text": spec.message}]}),
                model,
            );
            let path = format!("/session/{sid}/prompt_async?{dir}");
            let (status, text) = perm::call(
                &spec.base_url,
                "POST",
                &path,
                Some(&body),
                &spec.token,
                CALL_TIMEOUT,
            )?;
            if !(200..300).contains(&status) {
                return Err(LaneError::Status {
                    route: "prompt_async".to_string(),
                    status,
                    body: text,
                });
            }
            false
        }
    };

    // One answerer per session: a steer's driver sends its turn, then waits
    // here while an earlier driver of the same session still answers.
    let _lock = match answer_lock {
        Some(path) => Some(lock_exclusive(path)?),
        None => None,
    };
    let serve = Serve {
        base_url: &spec.base_url,
        token: &spec.token,
        contract,
    };
    let started = Instant::now();
    let mut seen_busy = false;
    let mut last_reach = Instant::now();
    // The held asks, published beside the lock so `--answer` finds them.
    let mut held = HeldAsks::load(&spec.events, answer_lock.map(|p| p.with_extension("held")));
    let mut answered: HashSet<String> = held.asks.keys().cloned().collect();
    // A decided answer whose reply did not land: sent again on the next
    // poll, the same answer, so one failed POST cannot hang the turn. A
    // reply that keeps failing stops after MAX_REPLY_TRIES.
    let mut unsent: HashMap<String, (Answer, u32)> = HashMap::new();
    loop {
        match perm::list_pending(&serve, &spec.cwd, sid) {
            Ok(pending) => {
                last_reach = Instant::now();
                let live: HashSet<&str> = pending.iter().map(|p| p.request_id.as_str()).collect();
                held.keep_pending(&live);
                unsent.retain(|id, _| live.contains(id.as_str()));
                for p in &pending {
                    let (answer, tries) = if let Some(retry) = unsent.remove(&p.request_id) {
                        retry
                    } else if let Some((since, qid)) = held.asks.get(&p.request_id) {
                        if since.elapsed() < hold {
                            continue;
                        }
                        let note = format!(
                            "fno held this {} call for the user (question {}) and nobody answered in time. Do not retry it. Do the task another way, or say in your reply that this step needs the user.",
                            p.action,
                            qid.as_deref().unwrap_or("not filed")
                        );
                        held.close(qid, "nobody answered in time");
                        held.asks.remove(&p.request_id);
                        (Answer::ModelNote(note), 0)
                    } else if answered.insert(p.request_id.clone()) {
                        let a = decide_one(spec, &serve, p, decide);
                        if let Answer::HoldForUser { question_id } = &a {
                            held.asks.insert(
                                p.request_id.clone(),
                                (Instant::now(), question_id.clone()),
                            );
                        }
                        (a, 0)
                    } else {
                        continue;
                    };
                    let sent = perm::answer(&serve, &spec.cwd, p, &answer, &spec.events);
                    if sent.is_err() && tries + 1 < MAX_REPLY_TRIES {
                        unsent.insert(p.request_id.clone(), (answer, tries + 1));
                    }
                }
            }
            Err(e) if last_reach.elapsed() >= UNREACHABLE_LIMIT => {
                return Err(LaneError::Unreachable {
                    secs: UNREACHABLE_LIMIT.as_secs(),
                    last: Box::new(e),
                });
            }
            Err(_) => {}
        }
        held.publish();
        let busy = match contract {
            Contract::V1 => session_busy(&spec.base_url, &spec.token, &dir, sid),
            Contract::V2 => session_busy_v2(&spec.base_url, &spec.token, sid),
        };
        seen_busy |= busy == Some(true);
        let ended = if is_command {
            command_done.load(Ordering::SeqCst) && busy != Some(true)
        } else {
            busy == Some(false) && (seen_busy || started.elapsed() >= grace)
        };
        if ended && held.asks.is_empty() {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
}

/// The asks one driver holds for the user, and the question filed for each.
/// Dropping it closes what is left, so no exit of the driver leaves a question
/// nobody can answer. A killed driver drops nothing: its file stays, and the
/// session's next driver takes over what the serve still lists.
struct HeldAsks<'a> {
    asks: HashMap<String, (Instant, Option<String>)>,
    events: &'a Path,
    file: Option<PathBuf>,
    published: String,
}

impl<'a> HeldAsks<'a> {
    fn load(events: &'a Path, file: Option<PathBuf>) -> Self {
        // Absent is the normal case: no earlier driver was killed.
        let published = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        let asks = published
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (id, question) = line.split_once('\t').unwrap_or((line, ""));
                let question = (!question.is_empty()).then(|| question.to_string());
                (id.to_string(), (Instant::now(), question))
            })
            .collect();
        Self {
            asks,
            events,
            file,
            published,
        }
    }

    fn close(&self, question: &Option<String>, reason: &str) {
        if let (Some(question), Some(root)) = (question, self.events.parent()) {
            let home = crate::paths::AgentsHome::at(root);
            thread_permission::close_question(&home, question, reason, "fno/opencode-turn");
        }
    }

    /// Forget every ask the serve no longer lists.
    fn keep_pending(&mut self, live: &HashSet<&str>) {
        let (kept, gone) = std::mem::take(&mut self.asks)
            .into_iter()
            .partition(|(id, _)| live.contains(id.as_str()));
        self.asks = kept;
        let gone: HashMap<String, (Instant, Option<String>)> = gone;
        for (_, question) in gone.values() {
            self.close(question, "the ask is no longer pending on opencode");
        }
    }

    fn publish(&mut self) {
        let Some(file) = &self.file else {
            return;
        };
        let mut rows: Vec<String> = self
            .asks
            .iter()
            .map(|(id, (_, question))| format!("{id}\t{}", question.as_deref().unwrap_or("")))
            .collect();
        rows.sort_unstable();
        let now = rows.join("\n");
        if now == self.published {
            return;
        }
        match std::fs::write(file, &now) {
            Ok(()) => self.published = now,
            Err(e) => eprintln!("opencode-turn: held asks {}: {e}", file.display()),
        }
    }
}

impl Drop for HeldAsks<'_> {
    fn drop(&mut self) {
        for (_, question) in std::mem::take(&mut self.asks).values() {
            self.close(question, "the opencode turn driver ended");
        }
        self.publish();
    }
}

/// `body` with a `model` key when one is named; absent, the session's own
/// model runs.
fn with_model(mut body: Value, model: Option<Value>) -> Value {
    if let (Some(map), Some(m)) = (body.as_object_mut(), model) {
        map.insert("model".to_string(), m);
    }
    body
}

fn decide_one(
    spec: &TurnSpec,
    serve: &Serve,
    p: &Pending,
    decide: &dyn Fn(&thread_permission::ThreadAsk, &Path) -> Answer,
) -> Answer {
    let user_rule =
        perm::user_rule_asks(&perm::user_rules(serve, &spec.cwd), &p.action, &p.resources);
    let ask = perm::thread_ask(p, &spec.cwd, spec.worker.as_deref(), user_rule);
    decide(&ask, &spec.events)
}

/// Block until this process holds an exclusive flock on `path`. The lock
/// drops with the file handle when the driver exits.
fn lock_exclusive(path: &Path) -> Result<std::fs::File, LaneError> {
    use std::os::unix::io::AsRawFd;
    let failed = |source| LaneError::File {
        what: "answer lock",
        path: path.to_path_buf(),
        source,
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(failed)?;
    // SAFETY: flock on an fd this function owns for the File's lifetime.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(failed(std::io::Error::last_os_error()));
    }
    Ok(file)
}

/// `GET /session/status`: the session is busy (`busy` or `retry`), idle
/// (absent or `idle`), or unknown (the read failed).
fn session_busy(base_url: &str, token: &str, dir: &str, sid: &str) -> Option<bool> {
    let (status, body) = http_json(
        base_url,
        "GET",
        &format!("/session/status?{dir}"),
        None,
        Some(token),
        CALL_TIMEOUT,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "type")]
        kind: String,
    }
    let map: HashMap<String, Status> = serde_json::from_str(&body).ok()?;
    let kind = map.get(sid).map(|s| s.kind.as_str());
    Some(matches!(kind, Some("busy" | "retry")))
}

/// 2.x: `GET /api/session/:id` stamps `time.busy` when a turn starts and
/// `time.idle` when it ends (measured on 2.2.2), so the session is busy
/// while no idle stamp follows the busy one.
fn session_busy_v2(base_url: &str, token: &str, sid: &str) -> Option<bool> {
    let (status, body) = http_json(
        base_url,
        "GET",
        &format!("/api/session/{sid}"),
        None,
        Some(token),
        CALL_TIMEOUT,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    #[derive(Deserialize)]
    struct Times {
        busy: Option<u64>,
        idle: Option<u64>,
    }
    #[derive(Deserialize)]
    struct Session {
        time: Times,
    }
    #[derive(Deserialize)]
    struct Envelope {
        data: Session,
    }
    let time = serde_json::from_str::<Envelope>(&body).ok()?.data.time;
    Some(match (time.busy, time.idle) {
        (Some(busy), Some(idle)) => idle < busy,
        (Some(_), None) => true,
        (None, _) => false,
    })
}

/// The held ask ids a driver publishes for `session_id` under `turns`.
pub(crate) fn held_ids(turns: &Path, session_id: &str) -> Vec<String> {
    std::fs::read_to_string(turns.join(format!("{session_id}.held")))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('\t').next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// The `(session id, ask id)` a driver holds under `question_id`.
pub(crate) fn held_question(turns: &Path, question_id: &str) -> Option<(String, String)> {
    let files = std::fs::read_dir(turns).ok()?;
    files.flatten().map(|f| f.path()).find_map(|path| {
        let session = path
            .file_name()?
            .to_str()?
            .strip_suffix(".held")?
            .to_string();
        let held = std::fs::read_to_string(&path).ok()?;
        let (ask, _) = held
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .find(|(_, question)| *question == question_id)?;
        Some((session, ask.to_string()))
    })
}

/// What a person typed: `allow_once` or `deny`, the ask they read, and the
/// stamp of who they proved to be.
pub(crate) struct UserAnswer<'a> {
    pub choice: &'a str,
    pub approval: Option<&'a str>,
    pub caller: &'a str,
}

/// Answer one pending ask of `session_id`. A grant goes only to the ask its
/// token names. A denial with no token goes to a held ask, else the oldest.
/// Errors name why nothing was sent.
pub(crate) fn answer_for_user(
    base_url: &str,
    token: &str,
    cwd: &Path,
    session_id: &str,
    answer: &UserAnswer,
    held: &[String],
    contract: Contract,
) -> Result<Pending, LaneError> {
    let denied = format!(
        "{} denied this call. Do not retry it.",
        thread_permission::denier(answer.caller)
    );
    let reply = match answer.choice {
        "allow_once" => Reply::Once,
        "deny" => Reply::Reject(&denied),
        other => return Err(LaneError::BadChoice(other.to_string())),
    };
    let serve = Serve {
        base_url,
        token,
        contract,
    };
    let pending = perm::list_pending(&serve, cwd, session_id)?;
    let Some(oldest) = pending.first() else {
        return Err(LaneError::NothingPending(session_id.to_string()));
    };
    let listing = || {
        let rows: Vec<String> = pending
            .iter()
            .map(|p| format!("{} = {}", p.request_id, p.scope_for_question()))
            .collect();
        rows.join(" | ")
    };
    let target = match answer.approval {
        Some(token) => pending
            .iter()
            .find(|p| p.request_id == token)
            .ok_or_else(|| LaneError::TokenNotPending {
                token: thread_permission::visible(token),
                pending: listing(),
            })?,
        None if matches!(reply, Reply::Once) => {
            return Err(LaneError::TokenMissing(listing()));
        }
        None => pending
            .iter()
            .find(|p| held.contains(&p.request_id))
            .unwrap_or(oldest),
    };
    if matches!(reply, Reply::Once) && !target.grantable() {
        return Err(LaneError::ScopeHidden(target.request_id.clone()));
    }
    perm::reply(&serve, cwd, target, reply)?;
    Ok(target.clone())
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts index the fake serve's recorded bodies
#[path = "opencode_turn_tests.rs"]
mod tests;
