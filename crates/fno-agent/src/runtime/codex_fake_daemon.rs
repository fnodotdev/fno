//! A fake shared codex app-server daemon, for tests.
//!
//! The codex thread lane is a WebSocket client of one long-lived daemon that
//! owns the threads. Testing it needs a server on a unix socket, not a child
//! on stdin/stdout, and a test that still spoke the stdio protocol would keep
//! passing against a driver that had quietly gone back to forking its own
//! app-server. That is the regression this module exists to make impossible.
//!
//! It replaces six hand-written Python fakes that each re-implemented the same
//! protocol with a different scenario hardcoded. They had already drifted:
//! one of them exited the process on interrupt, which no real app-server does.
//! One implementation, knobs for the scenarios.
//!
//! `#[doc(hidden)]` and test-only by intent. It is compiled into the library
//! rather than a `tests/` helper because the in-crate daemon tests and the
//! integration tests both need it, and only a library item reaches both.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};
use tokio_tungstenite::tungstenite::Message;

/// Makes each fake home unique within a test binary.
static NEXT_HOME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// What the fake does with a `turn/steer` arriving mid-turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Steer {
    /// Ack into the SAME turn, at most once per turn.
    AckOnce,
    /// Ack into the same turn every time.
    AckAlways,
    /// Fail the `expectedTurnId` precondition once, the way the real
    /// app-server does when the turn completed inside the race window.
    FailPreconditionOnce,
}

/// What the fake does with a `turn/interrupt` arriving mid-turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    /// Ack after `delay`, then complete the turn as `interrupted`.
    AckThenComplete(Duration),
    /// Ack after `delay` and never complete: the wedge that once let the
    /// settle wait outlive the daemon's outer stop bound.
    AckOnly(Duration),
    /// Refuse, the way the real app-server refuses an unknown turn.
    Refuse,
}

/// One fake daemon's behavior.
#[derive(Clone)]
pub struct Behavior {
    /// The id every `thread/start` and `thread/resume` answers with.
    pub thread_id: String,
    /// How long a turn runs before completing on its own.
    pub turn_duration: Duration,
    pub steer: Steer,
    pub interrupt: Interrupt,
    /// Notification frames streamed at the head of a turn. Exercises the fact
    /// that the whole-turn deadline, not a frame count, is the only bound.
    pub event_frames: usize,
    /// Emit a `turn/completed` for a turn NOBODY drives, this far into a turn.
    /// The stray-completion wedge.
    pub stray_completion_after: Option<Duration>,
    /// Answer `initialize` with an `error` frame on the matching id: the
    /// protocol/version skew shape a refusing real daemon produces
    /// (codex offered 0.149.1 to 0.150.1 on the machine was measured
    /// on). A client that treats the id match as success reads HEALTHY here.
    pub refuse_initialize: bool,
    /// The canned `project/list` page. One page, no cursor: the resolver's
    /// three branches (root list, name match, create) all fit in it, and the
    /// fake models no project store on purpose - whether the REAL app-server
    /// persists a create is a question for the live daemon, not the double.
    pub projects: Vec<Value>,
    /// The cwd the fake's `thread/read` answers with, and the posture its
    /// `thread/resume` reply carries. `None` models a reply with no sandbox
    /// key at all, so the driver must send the turn policy-less. The default
    /// models today's daemon: a loaded thread with a cwd and no posture key.
    pub thread_cwd: String,
    pub thread_sandbox: Option<Value>,
    /// Answer `thread/resume` with an error frame: the refused probe.
    pub fail_thread_resume: bool,
    /// Cold threads reject turns until resumed; history exceeds the frame cap.
    pub cold_thread: bool,
    /// Another client takes the bounded profile off the thread during each turn.
    pub loses_profile: bool,
    /// The thread has had no turn, so a resume fails until the thread gets a
    /// name. The reply then names this profile.
    pub unsaved: Option<&'static str>,
    pub resume_history_bytes: usize,
    /// The version `initialize` reports in `serverInfo` and
    /// `thread/loaded/list` implies exists. Models the LIVE daemon's version;
    /// a fake `codex` CLI on PATH reporting a NEWER `--version` makes the
    /// readiness verdict read stale.
    pub server_version: String,
    /// The ids `thread/loaded/list` answers with. Empty models an app-server
    /// hosting nothing.
    pub loaded_ids: Vec<String>,
    /// A turn that another client runs on the thread. `thread/turns/list`
    /// names it, and `turn/interrupt` ends it.
    pub outside_turn: Option<String>,
    /// A turn that starts while `outside_turn` is interrupted: once that
    /// interrupt has arrived, `thread/turns/list` names this one.
    pub follow_turn: Option<String>,
    /// The `status.type` every `thread/read` answer carries. `idle` is the
    /// safe-to-upgrade shape; `active` and `systemError` are the refusal
    /// shapes the upgrade transaction must hold on.
    pub thread_status: String,
    /// When set, the fake reports the upgraded version in `serverInfo` once
    /// `<fake home>/<marker filename>` exists - the file a fake
    /// `codex app-server daemon restart` writes to model a new daemon
    /// incarnation serving the new build. The fake models the protocol side
    /// of the swap; the state file is the script's to rewrite.
    pub upgrade_marker: Option<(String, String)>,
    /// The launchd session and the `gh auth status` exit code that
    /// `command/exec` answers with. Unset answers an error frame. Once the
    /// upgrade marker exists, the server reads as reborn on the desktop.
    pub login: Option<(String, i64)>,
    /// Close the connection on `turn/start` without answering: the ack-loss
    /// shape the seed lane must read as in-flight, never as a failed delivery.
    pub unacked_turn_start: bool,
    /// Take `turn/start` and never answer it, on a connection that stays open.
    pub silent_turn_start: bool,
    pub failed_turns: u32,
    /// Answer `thread/archive` with an error frame: the archive-refused
    /// shape a refusal arm must read as a thread that stays active.
    pub fail_archive: bool,
    /// The params of the command approvals the fake raises. The first goes out
    /// under the SAME id as the request it interrupts and before that request's
    /// own answer: the collision the real server's small integer ids produce.
    /// Later ones count up from 100. Raised at `turn/start`, and at
    /// `thread/resume` the way a pending one is replayed. Each client answer
    /// resolves one, and the last one completes the turn.
    pub approvals: Vec<Value>,
    /// Every request frame this fake received, in arrival order.
    ///
    /// The fake models no sandbox and deliberately never will: whether the
    /// REAL app-server honors a field is a question only the real daemon can
    /// answer, and a green run against a double would measure the double.
    /// Recording the frames asks a different and answerable question - did
    /// fno's three hops put the roots on the wire - which is the regression
    /// worth pinning in CI.
    pub received: Arc<Mutex<Vec<Value>>>,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            thread_id: "thread-t".to_string(),
            turn_duration: Duration::from_millis(1200),
            steer: Steer::AckOnce,
            interrupt: Interrupt::Refuse,
            event_frames: 0,
            stray_completion_after: None,
            refuse_initialize: false,
            projects: Vec::new(),
            thread_cwd: "/tmp/fake-daemon-cwd".to_string(),
            thread_sandbox: None,
            fail_thread_resume: false,
            cold_thread: false,
            loses_profile: false,
            unsaved: None,
            resume_history_bytes: 0,
            server_version: "0.149.1-fake".to_string(),
            loaded_ids: vec!["thread-t".to_string()],
            thread_status: "idle".to_string(),
            upgrade_marker: None,
            login: None,
            unacked_turn_start: false,
            silent_turn_start: false,
            outside_turn: None,
            follow_turn: None,
            failed_turns: 0,
            fail_archive: false,
            approvals: Vec::new(),
            received: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Behavior {
    /// Turns complete 1.2s in; one steer per turn acks into the same turn; an
    /// interrupt is refused.
    pub fn quick() -> Self {
        Self::default()
    }

    /// Turns run 30s; an interrupt acks and completes the turn as
    /// `interrupted`.
    pub fn long() -> Self {
        Self {
            turn_duration: Duration::from_secs(30),
            steer: Steer::AckAlways,
            interrupt: Interrupt::AckThenComplete(Duration::ZERO),
            ..Self::default()
        }
    }

    pub fn with_thread_id(mut self, id: &str) -> Self {
        self.thread_id = id.to_string();
        self
    }

    pub fn with_turn_duration(mut self, duration: Duration) -> Self {
        self.turn_duration = duration;
        self
    }

    pub fn with_steer(mut self, steer: Steer) -> Self {
        self.steer = steer;
        self
    }

    pub fn with_interrupt(mut self, interrupt: Interrupt) -> Self {
        self.interrupt = interrupt;
        self
    }

    pub fn with_event_frames(mut self, frames: usize) -> Self {
        self.event_frames = frames;
        self
    }

    pub fn with_stray_completion_after(mut self, after: Duration) -> Self {
        self.stray_completion_after = Some(after);
        self
    }

    pub fn with_projects(mut self, projects: Vec<Value>) -> Self {
        self.projects = projects;
        self
    }

    pub fn with_thread_sandbox(mut self, sandbox: Value) -> Self {
        self.thread_sandbox = Some(sandbox);
        self
    }

    pub fn with_server_version(mut self, version: &str) -> Self {
        self.server_version = version.to_string();
        self
    }

    pub fn with_loaded_ids(mut self, ids: &[&str]) -> Self {
        self.loaded_ids = ids.iter().map(|id| id.to_string()).collect();
        self
    }

    pub fn with_thread_status(mut self, status: &str) -> Self {
        self.thread_status = status.to_string();
        self
    }

    pub fn with_upgrade_marker(mut self, marker: &str, version: &str) -> Self {
        self.upgrade_marker = Some((marker.to_string(), version.to_string()));
        self
    }

    pub fn with_login(mut self, manager: &str, gh_exit: i64) -> Self {
        self.login = Some((manager.to_string(), gh_exit));
        self
    }

    /// Close the connection on `turn/start` without answering.
    pub fn with_unacked_turn_start(mut self) -> Self {
        self.unacked_turn_start = true;
        self
    }

    /// Another client runs `turn_id` on the thread.
    pub fn with_outside_turn(mut self, turn_id: &str) -> Self {
        self.outside_turn = Some(turn_id.to_string());
        self
    }

    /// `turn_id` starts while the outside turn is interrupted.
    pub fn with_follow_turn(mut self, turn_id: &str) -> Self {
        self.follow_turn = Some(turn_id.to_string());
        self
    }

    /// Answer `thread/archive` with an error frame instead of the ack.
    pub fn with_archive_fail(mut self) -> Self {
        self.fail_archive = true;
        self
    }
}

/// A running fake daemon. `CODEX_HOME` points at it for the guard's lifetime,
/// so [`crate::codex_inject::ensure_codex_daemon`] and
/// [`crate::codex_inject::codex_app_server_socket_path`] resolve here.
///
/// Callers hold whatever process-wide env lock their test binary already
/// uses: `CODEX_HOME` is global, so two of these must never overlap.
pub struct FakeDaemon {
    home: PathBuf,
    saved_home: Option<std::ffi::OsString>,
    server: tokio::task::JoinHandle<()>,
    received: Arc<Mutex<Vec<Value>>>,
}

impl FakeDaemon {
    /// Bind a control socket under a temporary `CODEX_HOME` and start serving.
    ///
    /// The daemon state file is stamped with THIS process, so the liveness
    /// check `ensure_codex_daemon` runs passes without a second process to
    /// start and reap. Its pid is therefore the pid the driver records, which
    /// is what the ownership assertions read.
    pub fn start(behavior: Behavior) -> Self {
        // A hand-rolled temp dir, not `tempfile`: that crate is a dev
        // dependency and this module compiles into the library.
        //
        // Rooted at `/tmp` rather than `std::env::temp_dir()`, which on macOS
        // is a ~50-character `/var/folders/...` path. A unix socket path is
        // capped at `SUN_LEN` (104 bytes here), and the control socket adds 42
        // characters of its own, so the platform temp dir overruns the bind.
        let home = PathBuf::from("/tmp").join(format!(
            "fno-fk-{}-{}",
            std::process::id(),
            NEXT_HOME.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let control = home.join("app-server-control");
        let state_dir = home.join("app-server-daemon");
        std::fs::create_dir_all(&control).expect("control dir");
        std::fs::create_dir_all(&state_dir).expect("state dir");
        let pid = std::process::id();
        let start = crate::daemon::process_start_time(pid).expect("own process start time");
        std::fs::write(
            state_dir.join("app-server.pid"),
            json!({"pid": pid, "processStartToken": start}).to_string(),
        )
        .expect("write daemon state");
        let socket = control.join("app-server-control.sock");
        // A run killed by a signal or a CI timeout never runs `Drop`, so the
        // socket file outlives it. `bind` on an existing path fails, and a
        // later run that happens to reuse the pid would panic here instead of
        // starting.
        std::fs::remove_file(&socket).ok();
        let listener = UnixListener::bind(&socket).expect("bind control sock");
        let saved_home = std::env::var_os("CODEX_HOME");
        std::env::set_var("CODEX_HOME", &home);
        let received = Arc::clone(&behavior.received);
        let server_home = home.clone();
        let server = tokio::spawn(async move {
            while let Ok((conn, _)) = listener.accept().await {
                tokio::spawn(serve(conn, server_home.clone(), behavior.clone()));
            }
        });
        Self {
            home: home.clone(),
            saved_home,
            server,
            received,
        }
    }

    /// The control socket this fake listens on.
    pub fn socket_path(&self) -> PathBuf {
        self.home
            .join("app-server-control")
            .join("app-server-control.sock")
    }

    /// Every request frame received so far, in arrival order.
    pub fn received(&self) -> Vec<Value> {
        self.received
            .lock()
            .map(|frames| frames.clone())
            .unwrap_or_default()
    }

    /// The params of the first frame with `method`, if one arrived.
    pub fn first_params(&self, method: &str) -> Option<Value> {
        self.received()
            .into_iter()
            .find(|frame| frame.get("method").and_then(Value::as_str) == Some(method))
            .and_then(|frame| frame.get("params").cloned())
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.server.abort();
        match self.saved_home.take() {
            Some(path) => std::env::set_var("CODEX_HOME", path),
            None => std::env::remove_var("CODEX_HOME"),
        }
        std::fs::remove_dir_all(&self.home).ok();
    }
}

/// Serve ONE client connection.
///
/// The read loop and the turn timer share one `select!` so a steer or an
/// interrupt is answered WHILE a turn is pending. A sequential fake that
/// sleeps inside its turn branch leaves the interrupt unread, which is not
/// how the real app-server behaves and is why the old Python fakes each
/// carried a reader thread.
async fn serve(conn: UnixStream, home: std::path::PathBuf, behavior: Behavior) {
    let Ok(ws) = tokio_tungstenite::accept_async(conn).await else {
        return;
    };
    let (mut sink, mut stream) = ws.split();
    let mut turn_n = 0u32;
    let mut pending: Option<(String, tokio::time::Instant)> = None;
    let mut unanswered = 0usize;
    let mut stray: Option<tokio::time::Instant> = None;
    let mut steered = false;
    let mut loaded = !behavior.cold_thread;
    let mut archived = false;
    let mut saved = behavior.unsaved.is_none();
    loop {
        let due = match (pending.as_ref(), stray) {
            (Some((_, turn_at)), Some(stray_at)) => Some(stray_at.min(*turn_at)),
            (Some((_, turn_at)), None) => Some(*turn_at),
            (None, _) => None,
        };
        let timer = async move {
            match due {
                Some(when) => tokio::time::sleep_until(when).await,
                None => std::future::pending::<()>().await,
            }
        };
        let frame = tokio::select! {
            _ = timer => {
                // The stray fires first when it is due first, and never
                // consumes the real turn's completion.
                if let Some(stray_at) = stray {
                    if stray_at <= tokio::time::Instant::now() {
                        stray = None;
                        if send(&mut sink, completed("turn-stray", "completed", "STRAY")).await.is_err() {
                            return;
                        }
                        continue;
                    }
                }
                let Some((turn_id, _)) = pending.take() else { continue };
                let text = format!("REPLY-{turn_n}");
                let mut frame = completed(&turn_id, "completed", &text);
                if turn_n <= behavior.failed_turns {
                    frame["params"]["turn"]["status"] = json!("failed");
                    frame["params"]["turn"]["error"] = json!({"message": "workspace routing discovery timed out"});
                }
                if send(&mut sink, frame).await.is_err() {
                    return;
                }
                continue;
            }
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(text))) => text.to_string(),
                // Control frames carry no protocol payload.
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return,
            },
        };
        let Ok(msg) = serde_json::from_str::<Value>(&frame) else {
            continue;
        };
        if let Ok(mut received) = behavior.received.lock() {
            received.push(msg.clone());
        }
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        if let Some(answer) = msg.pointer("/result") {
            // The client answered the approval.
            let resolved = json!({"method": "serverRequest/resolved", "params": {
                "threadId": behavior.thread_id, "requestId": id
            }});
            if send(&mut sink, resolved).await.is_err() {
                return;
            }
            unanswered = unanswered.saturating_sub(1);
            if unanswered > 0 {
                continue;
            }
            if let Some((turn_id, _)) = pending.take() {
                let done = completed(&turn_id, "completed", &answer.to_string());
                if send(&mut sink, done).await.is_err() {
                    return;
                }
            }
            continue;
        }
        if matches!(
            msg.pointer("/method").and_then(Value::as_str),
            Some("turn/start" | "thread/resume")
        ) {
            unanswered = behavior.approvals.len();
            for (n, params) in behavior.approvals.iter().enumerate() {
                let ask_id = if n == 0 { id.clone() } else { json!(99 + n) };
                let ask = json!({
                    "method": "item/commandExecution/requestApproval", "id": ask_id, "params": params
                });
                if send(&mut sink, ask).await.is_err() {
                    return;
                }
            }
        }
        let reply = match msg.get("method").and_then(Value::as_str) {
            Some("initialize") if behavior.refuse_initialize => json!({"id": id, "error": {
                "message": "initialize refused: client protocol newer than daemon"
            }}),
            Some("initialize") => {
                let version = match &behavior.upgrade_marker {
                    Some((marker_name, upgraded_version)) if home.join(marker_name).exists() => {
                        upgraded_version.clone()
                    }
                    _ => behavior.server_version.clone(),
                };
                json!({"id": id, "result": {
                    "serverInfo": {"name": "codex", "version": version},
                    "userAgent": format!("fake/{version} (fake)"),
                }})
            }
            Some("initialized") => continue,
            Some("command/exec") => {
                let reborn = behavior
                    .upgrade_marker
                    .as_ref()
                    .is_some_and(|(marker, _)| home.join(marker).exists());
                let login = if reborn {
                    behavior.login.as_ref().map(|_| ("Aqua".to_string(), 0))
                } else {
                    behavior.login.clone()
                };
                let asks_manager =
                    msg.pointer("/params/command/0").and_then(Value::as_str) == Some("launchctl");
                match login {
                    None => json!({"id": id, "error": {"message": "failed to spawn command"}}),
                    Some((manager, _)) if asks_manager => json!({"id": id, "result": {
                        "exitCode": 0, "stdout": format!("{manager}\n"), "stderr": ""
                    }}),
                    Some((_, gh_exit)) => json!({"id": id, "result": {
                        "exitCode": gh_exit, "stdout": "", "stderr": ""
                    }}),
                }
            }
            // A reborn server lists no thread on its first answer.
            Some("thread/loaded/list")
                if behavior.login.is_some()
                    && behavior
                        .upgrade_marker
                        .as_ref()
                        .is_some_and(|(marker, _)| home.join(marker).exists())
                    && std::fs::create_dir(home.join("recovering")).is_ok() =>
            {
                json!({"id": id, "result": {"data": [], "nextCursor": null}})
            }
            Some("thread/loaded/list") => json!({"id": id, "result": {
                "data": loaded_ids_now(&behavior.loaded_ids, &behavior.thread_id, archived),
                "nextCursor": null
            }}),
            Some("thread/read") => {
                let status = if loaded {
                    behavior.thread_status.as_str()
                } else {
                    "notLoaded"
                };
                json!({"id": id, "result": {"thread": {
                    "id": behavior.thread_id, "cwd": behavior.thread_cwd,
                    "status": {"type": status}
                }}})
            }
            Some("thread/archive") => {
                if behavior.fail_archive {
                    json!({"id": id, "error": {"message": "thread/archive refused"}})
                } else {
                    archived = true;
                    json!({"id": id, "result": {}})
                }
            }
            Some("thread/name/set") => {
                saved = true;
                json!({"id": id, "result": {}})
            }
            Some("thread/resume") if !saved => json!({"id": id, "error": {
                "message": format!("no rollout found for thread id {}", behavior.thread_id)
            }}),
            Some("thread/start") | Some("thread/resume") => {
                if behavior.fail_thread_resume
                    && msg.get("method").and_then(Value::as_str) == Some("thread/resume")
                {
                    json!({"id": id, "error": {"message": "thread/resume refused"}})
                } else if msg.pointer("/params/config/permissions").is_some()
                    && msg.pointer("/params/config/default_permissions").is_none()
                {
                    // The real server takes this frame. It then fails each turn
                    // after a change of its config file.
                    json!({"id": id, "error": {"message":
                        "the config has a profile table but no default_permissions"}})
                } else {
                    loaded = true;
                    let mut result = json!({
                        "thread": {"id": behavior.thread_id, "path": "/tmp/fake-daemon-rollout.jsonl"}
                    });
                    if behavior.resume_history_bytes > 0
                        && msg.pointer("/params/excludeTurns") != Some(&json!(true))
                    {
                        result["thread"]["turns"] =
                            json!([{"text": "x".repeat(behavior.resume_history_bytes)}]);
                    }
                    let held = behavior.unsaved.map(|profile| json!(profile));
                    let profile = msg
                        .pointer("/params/permissions")
                        .or(msg.pointer("/params/config/default_permissions"))
                        .or(held.as_ref());
                    if let (Some(profile), Some(reply)) = (profile, result.as_object_mut()) {
                        reply.insert("activePermissionProfile".into(), json!({"id": profile}));
                    }
                    if let Some(sandbox) = &behavior.thread_sandbox {
                        result["sandbox"] = sandbox.clone();
                    }
                    json!({"id": id, "result": result})
                }
            }
            Some("turn/start") => {
                if !loaded {
                    if send(
                        &mut sink,
                        json!({"id": id, "error": {"message": "thread not found"}}),
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                    continue;
                }
                if behavior.unacked_turn_start {
                    return;
                }
                if behavior.silent_turn_start {
                    continue;
                }
                turn_n += 1;
                steered = false;
                let turn_id = format!("turn-{turn_n}");
                let now = tokio::time::Instant::now();
                pending = Some((turn_id.clone(), now + behavior.turn_duration));
                stray = behavior.stray_completion_after.map(|after| now + after);
                if send(
                    &mut sink,
                    json!({"id": id, "result": {"turn": {"id": turn_id}}}),
                )
                .await
                .is_err()
                {
                    return;
                }
                let changed = json!({"method": "thread/settings/updated", "params": {
                    "threadId": behavior.thread_id,
                    "threadSettings": {"activePermissionProfile": null},
                }});
                if behavior.loses_profile && send(&mut sink, changed).await.is_err() {
                    return;
                }
                for seq in 0..behavior.event_frames {
                    if send(
                        &mut sink,
                        json!({"method": "turn/event", "params": {"seq": seq}}),
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                }
                continue;
            }
            Some("turn/steer") => {
                let Some((turn_id, _)) = pending.as_ref() else {
                    continue;
                };
                match behavior.steer {
                    Steer::AckAlways => json!({"id": id, "result": {"turn": {"id": turn_id}}}),
                    Steer::AckOnce if !steered => {
                        steered = true;
                        json!({"id": id, "result": {"turn": {"id": turn_id}}})
                    }
                    Steer::FailPreconditionOnce if !steered => {
                        steered = true;
                        json!({"id": id, "error": {
                            "message": format!("{turn_id} is not active")
                        }})
                    }
                    _ => continue,
                }
            }
            Some("thread/turns/list") => {
                let interrupted = behavior.received.lock().is_ok_and(|frames| {
                    frames.iter().any(|frame| {
                        frame.pointer("/method").and_then(Value::as_str) == Some("turn/interrupt")
                    })
                });
                let running = match &behavior.follow_turn {
                    Some(next) if interrupted => Some(next),
                    _ => behavior.outside_turn.as_ref(),
                };
                let data = match running {
                    Some(turn) => json!([{"id": turn, "status": "inProgress", "items": []}]),
                    None => json!([]),
                };
                json!({"id": id, "result": {"data": data, "nextCursor": null}})
            }
            Some("turn/interrupt")
                if behavior.outside_turn.as_deref()
                    == msg.pointer("/params/turnId").and_then(Value::as_str)
                    && behavior.outside_turn.is_some() =>
            {
                if send(&mut sink, json!({"id": id, "result": {}}))
                    .await
                    .is_err()
                {
                    return;
                }
                completed(
                    behavior.outside_turn.as_deref().unwrap_or(""),
                    "interrupted",
                    "",
                )
            }
            Some("turn/interrupt") => match (pending.is_some(), behavior.interrupt) {
                (true, Interrupt::AckThenComplete(delay)) => {
                    tokio::time::sleep(delay).await;
                    let (turn_id, _) = pending.take().expect("just matched");
                    stray = None;
                    if send(&mut sink, json!({"id": id, "result": {}}))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    completed(&turn_id, "interrupted", "")
                }
                (true, Interrupt::AckOnly(delay)) => {
                    tokio::time::sleep(delay).await;
                    json!({"id": id, "result": {}})
                }
                _ => json!({"id": id, "error": {
                    "message": format!("turn-{turn_n} is not active")
                }}),
            },
            Some("project/list") => json!({
                "id": id, "result": {"data": behavior.projects, "nextCursor": null}
            }),
            Some("project/read") => {
                // Model the store: echo the canned project this id names, else
                // a bare project with no roots.
                let pid = msg
                    .pointer("/params/projectId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let project = behavior
                    .projects
                    .iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
                    .cloned()
                    .unwrap_or(json!({"id": pid, "roots": []}));
                json!({"id": id, "result": {"project": project}})
            }
            Some("project/create") => {
                json!({"id": id, "result": {"project": {"id": "proj-created-fno"}}})
            }
            Some("project/update") => json!({"id": id, "result": {"project": {
                "id": msg.pointer("/params/projectId").cloned().unwrap_or(Value::Null)
            }}}),
            _ => continue,
        };
        if send(&mut sink, reply).await.is_err() {
            return;
        }
    }
}

/// The fake's loaded-list answer: the configured ids, minus the fake's own
/// thread id once a successful archive landed. Pure, so the archive model is
/// unit-checkable.
fn loaded_ids_now(configured: &[String], thread_id: &str, archived: bool) -> Vec<String> {
    configured
        .iter()
        .filter(|id| !(archived && id.as_str() == thread_id))
        .cloned()
        .collect()
}

fn completed(turn_id: &str, status: &str, text: &str) -> Value {
    let items = if text.is_empty() {
        json!([])
    } else {
        json!([{"type": "agentMessage", "text": text}])
    };
    json!({"method": "turn/completed", "params": {"turn": {
        "id": turn_id, "status": status, "items": items,
    }}})
}

async fn send(
    sink: &mut crate::codex_inject::AppServerSink,
    frame: Value,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    sink.send(Message::Text(frame.to_string().into())).await
}
