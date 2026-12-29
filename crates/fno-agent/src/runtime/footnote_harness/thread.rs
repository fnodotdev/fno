//! `-H footnote --substrate thread`: one fnh session held open over ACP by
//! an fno-owned host (the worker lane: `fno agent internal runtime worker
//! --footnote-host`). The host is a
//! client of `footnote serve`: it attaches to the live daemon
//! `~/.footnote/serve.json` names and opens the session there with its spec,
//! so the session outlives the host and any client can attach. With no live
//! serve, or one that refuses the spec, the host runs a private
//! `footnote acp <spec.json>` child instead. Either way it answers one JSON line per connection on a
//! unix socket under `<agents home>/fnh/`:
//!
//! - `{"op":"status"}` names the session, whether a turn runs, and any ask.
//! - `{"op":"prompt","text":..,"meta":..}` queues a `session/prompt`. Mail
//!   rides `meta` as `{"footnote/origin":{"kind":"mail",..}}`.
//! - `{"op":"answer","option":"allow_once"|"reject_once"}` answers the
//!   pending `session/request_permission`.
//!
//! SIGINT (what `fno agent session stop` sends the row's pid group) rejects a
//! pending ask, sends `session/cancel`, and closes the connection: on serve
//! that detaches and the daemon lives on; a private child sees its stdin
//! close and ends the session. The socket
//! stays out of `mux/threads/`: stop and mail read a socket there as a pane
//! keeper and would speak the keeper protocol to it.

use crate::pid::Pid;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::{outcome, resolve_footnote_bin, transcript, INSTALL_HINT};
use crate::acp_stdio::{
    session_new_params, AcpError, AcpSession, PermissionAnswerer, PermissionPolicy,
    FOOTNOTE_PROFILE,
};
use crate::claude_ask::AskOutcome;
use crate::footnote_transcript::LaunchSpec;
use crate::paths::AgentsHome;
use crate::protocol::{ErrorCode, Request, Response};
use crate::state::{load_registry, update_registry, RegistryEntry};
use fno_mail::state::{DeliveryState, Parked};

/// fnh rejects an ask nobody answers after 300 s (fnh `src/acp_agent.rs`
/// `ASK_TIMEOUT`). The host gives up first and rejects; neither side allows.
pub const ASK_WINDOW: Duration = Duration::from_secs(290);
const READY_WAIT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

static STOP: AtomicBool = AtomicBool::new(false);

struct Prompt {
    text: String,
    meta: Option<Value>,
}

struct Ask {
    request: Value,
    answer: mpsc::Sender<PermissionPolicy>,
}

#[derive(Default)]
pub struct Host {
    /// `serve` or `child`: what holds the session.
    backend: &'static str,
    queue: Mutex<VecDeque<Prompt>>,
    wake: Condvar,
    busy: AtomicBool,
    gone: AtomicBool,
    /// Wakes the socket loop when fnh's session is lost.
    gone_wake: tokio::sync::Notify,
    ask: Mutex<Option<Ask>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The answerer the ACP session consults on each ask: it parks the ask where
/// an `answer` request finds it and waits up to `window`, then rejects.
pub fn ask_answerer(host: &Arc<Host>, window: Duration) -> PermissionAnswerer {
    let host = Arc::clone(host);
    Box::new(move |request: &Value| {
        let (tx, rx) = mpsc::channel();
        *lock(&host.ask) = Some(Ask {
            request: request.clone(),
            answer: tx,
        });
        let policy = rx
            .recv_timeout(window)
            .unwrap_or(PermissionPolicy::RejectOnce);
        lock(&host.ask).take();
        policy
    })
}

impl Host {
    /// One socket request's reply. `sid` is the session the host holds.
    pub fn reply(&self, sid: &str, req: &Value) -> Value {
        match req["op"].as_str() {
            Some("status") => json!({
                "ok": true,
                "session_id": sid,
                "host": self.backend,
                "busy": self.busy.load(Ordering::SeqCst),
                "queued": lock(&self.queue).len(),
                "ask": lock(&self.ask).as_ref().map(|a| a.request.clone()),
            }),
            Some("prompt") => {
                let text = req["text"].as_str().unwrap_or("");
                if text.is_empty() {
                    return json!({"ok": false, "error": "the prompt carries no text"});
                }
                let meta = req.get("meta").filter(|m| m.is_object()).cloned();
                let mut queue = lock(&self.queue);
                queue.push_back(Prompt {
                    text: text.to_string(),
                    meta,
                });
                self.wake.notify_all();
                json!({"ok": true, "queued": queue.len(), "busy": self.busy.load(Ordering::SeqCst)})
            }
            Some("answer") => {
                let policy = match req["option"].as_str() {
                    Some("allow_once") => PermissionPolicy::AllowOnce,
                    Some("reject_once") => PermissionPolicy::RejectOnce,
                    _ => {
                        return json!({"ok": false, "error": "option must be allow_once or reject_once"})
                    }
                };
                match lock(&self.ask).take() {
                    Some(ask) => {
                        let _ = ask.answer.send(policy);
                        json!({"ok": true})
                    }
                    None => json!({"ok": false, "error": "no permission ask is pending"}),
                }
            }
            _ => json!({"ok": false, "error": "op must be status, prompt or answer"}),
        }
    }

    /// Reject the pending ask, if any, so a turn waiting on it moves on.
    fn reject_pending(&self) {
        if let Some(ask) = lock(&self.ask).take() {
            let _ = ask.answer.send(PermissionPolicy::RejectOnce);
        }
    }
}

/// Run queued prompts one at a time: fnh serves one prompt per connection
/// at a time, and two requests in flight would steal each other's replies.
fn work(session: Arc<AcpSession>, host: Arc<Host>) {
    loop {
        let next = {
            let mut queue = lock(&host.queue);
            loop {
                if STOP.load(Ordering::SeqCst) || host.gone.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(p) = queue.pop_front() {
                    break p;
                }
                queue = host
                    .wake
                    .wait_timeout(queue, Duration::from_millis(250))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        host.busy.store(true, Ordering::SeqCst);
        let meta = next.meta.clone();
        let ran = session.prompt_with_meta(&next.text, next.meta);
        host.busy.store(false, Ordering::SeqCst);
        session.take_notifications();
        match ran {
            Ok(_) => record_mail_state(meta.as_ref(), None),
            // The turn ended badly but the session is still open, so the
            // prompt did reach `session/prompt`.
            Err(e @ (AcpError::Protocol { .. } | AcpError::NoPositiveResult { .. })) => {
                record_mail_state(meta.as_ref(), None);
                eprintln!("footnote-host: turn failed: {e}");
            }
            Err(e) => {
                record_mail_state(meta.as_ref(), Some(&e.to_string()));
                eprintln!("footnote-host: session lost: {e}");
                host.gone.store(true, Ordering::SeqCst);
                host.gone_wake.notify_one();
                return;
            }
        }
    }
}

/// A mail prompt leaves the host queue as its own `session/prompt`: that is
/// the turn record, written here because the deliver RPC answered long ago.
/// It is written after the call, since a lost session can fail it before
/// the request goes out (`failed` with the error). ACP has no steer, so an
/// accepted prompt is always a new turn.
fn record_mail_state(meta: Option<&Value>, lost: Option<&str>) {
    use fno_mail::state::{DeliveryState, Evidence};
    let origin = meta.and_then(|m| m.get("footnote/origin"));
    let Some(id) = origin
        .and_then(|o| o.get("message_id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let from = origin
        .and_then(|o| o.get("sender_session_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let state = match lost {
        Some(reason) => DeliveryState::failed(reason),
        None => DeliveryState::accepted(
            false,
            Evidence {
                record: "acp:session/prompt".to_string(),
                at: crate::graph_store::now_isoformat(),
                ..Evidence::default()
            },
        ),
    };
    crate::mail_receipt::record(id, &state, from, "");
}

/// Answer socket requests until SIGINT, SIGTERM or a lost session.
fn serve_until_stop(listener: UnixListener, host: &Host, sid: &str) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    use tokio::signal::unix::{signal, SignalKind};
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => return eprintln!("footnote-host: no runtime: {e}"),
    };
    rt.block_on(async {
        let _ = listener.set_nonblocking(true);
        let listener = tokio::net::UnixListener::from_std(listener);
        let (int, term) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        );
        let (listener, mut int, mut term) = match (listener, int, term) {
            (Ok(l), Ok(i), Ok(t)) => (l, i, t),
            _ => return eprintln!("footnote-host: the socket or signal setup failed"),
        };
        loop {
            let stream = tokio::select! {
                _ = int.recv() => break,
                _ = term.recv() => break,
                _ = host.gone_wake.notified() => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(_) => continue,
                },
            };
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            let mut reader = tokio::io::BufReader::new(read);
            let read = tokio::time::timeout(CALL_TIMEOUT, reader.read_line(&mut line)).await;
            if !matches!(read, Ok(Ok(_))) {
                continue;
            }
            let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
            let mut out = host.reply(sid, &req).to_string();
            out.push('\n');
            let _ = write.write_all(out.as_bytes()).await;
        }
    });
}

/// `fno agent internal runtime worker --footnote-host <spec> <socket> <name>`: open the
/// session, serve the socket until SIGINT or fnh exits, mark the row.
pub fn run_host(spec_path: &Path, socket: &Path, name: &str) -> i32 {
    let spec: LaunchSpec = match std::fs::read_to_string(spec_path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(s) => s,
        Err(e) => {
            eprintln!("footnote-host: {}: {e}", spec_path.display());
            return 2;
        }
    };
    let opened = match open_on_serve(spec_path, &spec) {
        Ok((session, sid)) => Ok((session, sid, "serve")),
        Err(why) => {
            eprintln!("footnote-host: footnote serve cannot host the session ({why}); using a private footnote acp child");
            open_child(spec_path, &spec).map(|(session, sid)| (session, sid, "child"))
        }
    };
    // fnh has read the spec, and it carries the endpoint key.
    let _ = std::fs::remove_file(spec_path);
    let (session, sid, backend) = match opened {
        Ok(opened) => opened,
        Err(e) => {
            eprintln!("footnote-host: the session did not open: {e}");
            return 2;
        }
    };
    if sid != spec.fno_id {
        eprintln!(
            "footnote-host: fnh opened session {sid}, not the spec's {}",
            spec.fno_id
        );
        return 2;
    }
    let _ = std::fs::remove_file(socket);
    let listener = match UnixListener::bind(socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("footnote-host: {}: {e}", socket.display());
            return 2;
        }
    };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600));
    }
    // Only a private child is ours to reap; on serve there is none, and the
    // daemon is never named here.
    if let Some(pid) = session.child_pid() {
        let start = crate::daemon::process_start_time(pid);
        let _ = std::fs::write(
            child_file(socket),
            json!({"pid": pid, "start": start}).to_string(),
        );
    }
    let session = Arc::new(session);
    let host = Arc::new(Host {
        backend,
        ..Host::default()
    });
    session.set_answerer(ask_answerer(&host, ASK_WINDOW));
    let worker = {
        let (session, host) = (Arc::clone(&session), Arc::clone(&host));
        std::thread::spawn(move || work(session, host))
    };
    serve_until_stop(listener, &host, &sid);
    let _ = std::fs::remove_file(socket);
    STOP.store(true, Ordering::SeqCst);
    host.wake.notify_all();
    // A cancel that reaches fnh before the turn's prompt is cleared when the
    // turn starts, so it repeats until the turn returns.
    let cancel = session.cancel_handle().ok();
    while !worker.is_finished() {
        host.reject_pending();
        if let (true, Some(c)) = (host.busy.load(Ordering::SeqCst), &cancel) {
            let _ = c.cancel();
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = worker.join();
    let stderr = session.stderr_text();
    // The last reference: dropping it closes the wire. A private child ends
    // the session with its terminal record; serve keeps the session until
    // its idle grace and keeps running.
    drop(session);
    let _ = std::fs::remove_file(child_file(socket));
    if !stderr.is_empty() {
        eprintln!("footnote-host: fnh stderr:\n{stderr}");
    }
    let home = AgentsHome::from_env();
    let record = transcript::transcript_file(&spec.session_dir, &spec.fno_id);
    super::mark_row(&home, name, &record, &spec);
    0
}

/// The fallback: a private `footnote acp <spec>` child that dies with the
/// session.
fn open_child(spec_path: &Path, spec: &LaunchSpec) -> Result<(AcpSession, String), AcpError> {
    let argv = vec![
        resolve_footnote_bin().to_string_lossy().into_owned(),
        "acp".into(),
        spec_path.to_string_lossy().into_owned(),
    ];
    let session = AcpSession::start_with_policy(
        &FOOTNOTE_PROFILE,
        argv,
        &spec.cwd,
        None,
        PermissionPolicy::RejectOnce,
    )?;
    session.initialize()?;
    let sid = session.session_new(session_new_params(&spec.cwd, &[]))?;
    Ok((session, sid))
}

/// Open the session on the live `footnote serve`. The spec travels as the
/// file `session/new` names in `_meta["footnote/spec"]`; serve accepts only a
/// 0600 `.tui-<pid>.<generation>.json` inside its sessions store and removes
/// it once read. A serve whose store is not this spec's refuses the path,
/// and the caller falls back. The host never starts a serve: one started on
/// fno's store would refuse every footnote TUI spec, and the TUI has no
/// fallback for that refusal.
fn open_on_serve(spec_path: &Path, spec: &LaunchSpec) -> Result<(AcpSession, String), AcpError> {
    use std::os::unix::fs::OpenOptionsExt;
    let refuse = |why: &str| AcpError::Connect(why.to_string());
    let at = |path: &Path, e: std::io::Error| AcpError::Connect(format!("{}: {e}", path.display()));
    // fnh reads FNO_GRAPH_JSON from its environment only. A declared sandbox
    // anchors the store at the cwd, which one shared daemon cannot carry.
    let sandboxed = ["FNO_STATE_DIR", "FNO_CONFIG"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    if sandboxed {
        return Err(refuse("a declared sandbox names a per-cwd graph store"));
    }
    let dir = serve_dir().ok_or_else(|| refuse("no HOME"))?;
    let (url, token) = live_serve(&dir).ok_or_else(|| refuse("no live footnote serve"))?;
    let root = spec
        .session_dir
        .parent()
        .ok_or_else(|| refuse("the spec names no project session dir"))?;
    std::fs::create_dir_all(root).map_err(|e| at(root, e))?;
    let client = root.join(format!(".tui-{}.0.json", std::process::id()));
    let body = std::fs::read(spec_path).map_err(|e| at(spec_path, e))?;
    // A stale file from an earlier host of this pid; absent is the usual case.
    std::fs::remove_file(&client).ok();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&client)
        .and_then(|mut f| f.write_all(&body))
        .map_err(|e| at(&client, e))?;
    let opened = attach(&url, &token, &client, spec);
    // serve removed it on read, so absent is the usual case; a refusal
    // before the read leaves it here.
    std::fs::remove_file(&client).ok();
    opened
}

fn attach(
    url: &str,
    token: &str,
    client: &Path,
    spec: &LaunchSpec,
) -> Result<(AcpSession, String), AcpError> {
    let session = AcpSession::connect_ws(
        &FOOTNOTE_PROFILE,
        url,
        token,
        &spec.cwd,
        PermissionPolicy::RejectOnce,
    )?;
    session.initialize()?;
    let mut params = session_new_params(&spec.cwd, &[]);
    if let Some(fields) = params.as_object_mut() {
        fields.insert("_meta".into(), json!({"footnote/spec": client}));
    }
    let sid = session.session_new(params)?;
    Ok((session, sid))
}

/// `$HOME/.footnote`, where fnh publishes serve.json.
fn serve_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".footnote"))
}

/// The url and token of the daemon serve.json names, while its pid lives.
fn live_serve(dir: &Path) -> Option<(String, String)> {
    #[derive(serde::Deserialize)]
    struct ServeJson {
        pid: i64,
        url: String,
        token: String,
    }
    let text = std::fs::read_to_string(dir.join("serve.json")).ok()?;
    let found: ServeJson = serde_json::from_str(&text).ok()?;
    let pid = i32::try_from(found.pid).ok().filter(|p| *p > 0)?;
    // SAFETY: signal 0 probes the pid and sends nothing; pid is positive, so
    // it never names a process group.
    let alive = unsafe { libc::kill(pid, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !alive {
        return None;
    }
    Some((found.url, found.token))
}

/// fnh's pid and start token, beside the host socket. A host the stop had to
/// SIGKILL never closed fnh, which leads its own group, so the stop reaps it.
fn child_file(socket: &Path) -> PathBuf {
    socket.with_extension("child")
}

/// Stop a footnote row's pid group. For a thread row, then make sure the
/// host's fnh child is gone too, or it keeps running and holds the session.
pub(crate) async fn stop_row(pid: u32, entry: &RegistryEntry) -> bool {
    let child = host_socket(entry).map(|s| child_file(&s));
    stop_host(pid, entry.pid_start_time, child).await
}

/// Stop a host's pid group, then SIGKILL the group of the child named in
/// `child_file` if it outlived its host. Shared by the footnote and muse
/// thread hosts, which both write that file beside their socket.
pub(crate) async fn stop_host(pid: u32, started: Option<u64>, child_file: Option<PathBuf>) -> bool {
    use crate::daemon::{pid_gone_within, pid_is_ours};
    let stopped = super::stop_confirmed(pid, started).await;
    let Some(file) = child_file else {
        return stopped;
    };
    let child = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| {
            Some((
                u32::try_from(v["pid"].as_u64()?).ok()?,
                v["start"].as_u64()?,
            ))
        });
    if let Some((child, start)) = child {
        let gone = pid_gone_within(child, Some(start), Duration::from_secs(2)).await;
        if !gone && pid_is_ours(child, Some(start)) {
            // The child leads its own group (fnh: FOOTNOTE_PROFILE.own_group;
            // muse serve: process_group(0)), and pid_is_ours rejected pid 0, 1
            // and a recycled pid.
            if let Some(child) = Pid::new(child) {
                let _ = child.signal_group(libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_file(&file);
    }
    stopped
}

/// One request to a host socket, one JSON reply.
pub fn host_call(socket: &Path, req: &Value) -> Result<Value, String> {
    let stream = UnixStream::connect(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(CALL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CALL_TIMEOUT));
    let mut line = req.to_string();
    line.push('\n');
    (&stream)
        .write_all(line.as_bytes())
        .map_err(|e| format!("footnote host write: {e}"))?;
    let mut reply = String::new();
    BufReader::new(&stream)
        .read_line(&mut reply)
        .map_err(|e| format!("footnote host read: {e}"))?;
    serde_json::from_str(reply.trim()).map_err(|e| format!("footnote host reply: {e}"))
}

/// The host socket of a footnote thread row, when the row has one.
pub fn host_socket(entry: &RegistryEntry) -> Option<PathBuf> {
    if entry.harness_name() != "footnote" || entry.substrate.as_deref() != Some("thread") {
        return None;
    }
    entry.messaging_socket_path.as_ref().map(PathBuf::from)
}

fn exists_on_path(bin: &Path) -> bool {
    if bin.components().count() > 1 {
        return bin.is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// `fno agent spawn -H footnote --substrate thread`: start the host, wait
/// until it serves the session, then register the row with its pid.
pub fn dispatch_thread(
    home: &AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    cwd: &Path,
    model: Option<&str>,
    params: &Value,
) -> AskOutcome {
    if let Err(msg) = crate::claude_ask::validate_spawn_inputs(name, from_name) {
        return outcome(2, String::new(), format!("{msg}\n"));
    }
    match load_registry(&home.registry_json()) {
        Ok(reg) if reg.find(name).is_some() => {
            let msg =
                format!("agent {name} already exists; use 'fno agent session rm {name}' first\n");
            return outcome(2, String::new(), msg);
        }
        Err(e) => return outcome(12, String::new(), format!("registry read failed: {e}\n")),
        Ok(_) => {}
    }
    let bin = resolve_footnote_bin();
    if !exists_on_path(&bin) {
        let why = format!(
            "footnote binary not found at {}; {INSTALL_HINT}\n",
            bin.display()
        );
        return outcome(2, String::new(), why);
    }
    let node = params.get("node").and_then(Value::as_str);
    let requested_mode = super::requested_permission_mode(params);
    let mode = requested_mode.as_deref();
    let written = super::write_pane_spec(cwd, model.unwrap_or(""), node, mode, None).and_then(
        |(path, sid)| {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let spec: LaunchSpec = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            Ok((path, sid, spec))
        },
    );
    let (spec_path, sid, spec) = match written {
        Ok(w) => w,
        Err(e) => return outcome(2, String::new(), format!("{e}\n")),
    };
    let record = transcript::transcript_file(&spec.session_dir, &sid);
    let host_dir = home.root().join("fnh");
    let socket = host_dir.join(format!("{}.sock", &sid[..8]));
    let log = host_dir.join(format!("{sid}.log"));
    if let Err(e) = std::fs::create_dir_all(&host_dir) {
        return outcome(12, String::new(), format!("{}: {e}\n", host_dir.display()));
    }
    let log_file = match std::fs::File::create(&log) {
        Ok(f) => f,
        Err(e) => return outcome(12, String::new(), format!("{}: {e}\n", log.display())),
    };
    let worker_launch = match crate::lane::runtime_lane(crate::lane::Lane::Worker) {
        Some(lane) => lane,
        None => {
            return outcome(
                13,
                String::new(),
                "no fno image found; install the runtime first\n".into(),
            );
        }
    };
    let mut cmd = Command::new(&worker_launch.image);
    cmd.args(worker_launch.lane_argv);
    cmd.arg("--footnote-host")
        .args([&spec_path, &socket])
        .arg(name)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(
            log_file
                .try_clone()
                .map(Stdio::from)
                .unwrap_or_else(|_| Stdio::null()),
        )
        .stderr(Stdio::from(log_file));
    crate::claims::scrub_identity_env(&mut cmd);
    // fnh resolves its rules store from FNO_GRAPH_JSON; naming it here keeps
    // the host, and fnh under it, off the $HOME/.fno fallback its own
    // resolver would take.
    cmd.env("FNO_GRAPH_JSON", super::launch_graph_env(cwd));
    // SAFETY: setsid is async-signal-safe; it runs between fork and exec. The
    // host leads its own group, which the stop command signals.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&spec_path);
            return outcome(
                12,
                String::new(),
                format!("cannot start the footnote host: {e}\n"),
            );
        }
    };
    let deadline = Instant::now() + READY_WAIT;
    let backend = loop {
        if let Ok(Some(status)) = child.try_wait() {
            let _ = std::fs::remove_file(&spec_path);
            let tail = std::fs::read_to_string(&log).unwrap_or_default();
            let why =
                format!("the footnote host exited ({status}) before the session opened:\n{tail}");
            return outcome(2, String::new(), why);
        }
        match host_call(&socket, &json!({"op": "status"})) {
            Ok(s) if s.pointer("/session_id").and_then(Value::as_str) == Some(sid.as_str()) => {
                break s.pointer("/host").cloned().unwrap_or(Value::Null)
            }
            _ => {}
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&spec_path);
            let why = format!(
                "the footnote host did not serve its session within {}s; log: {}\n",
                READY_WAIT.as_secs(),
                log.display()
            );
            return outcome(12, String::new(), why);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let pid = child.id();
    // The host runs unwaited; the daemon drain reaps it by pid on exit.
    crate::orphan_reap::release_child(pid);
    let entry = RegistryEntry {
        name: name.to_string(),
        short_id: sid.clone(),
        provider: Some("footnote".into()),
        harness: Some("footnote".into()),
        substrate: Some("thread".into()),
        session_id: Some(sid.clone()),
        harness_session_id: Some(sid.clone()),
        messaging_socket_path: Some(socket.to_string_lossy().into_owned()),
        requested_model: Some(spec.model.clone()),
        requested_permission_mode: spec.permission_mode.clone(),
        route_provider_id: spec.endpoint.provider_id.clone(),
        node: spec.node.clone(),
        cwd: cwd.to_string_lossy().to_string(),
        origin: Some("spawn".into()),
        status: crate::AgentStatus::Live,
        pid: Some(pid),
        pid_start_time: crate::daemon::process_start_time(pid),
        created_at: crate::daemon::now_rfc3339_like(),
        log_path: Some(record.to_string_lossy().to_string()),
        transcript_path: Some(record.to_string_lossy().to_string()),
        account_record_id: Some("default".into()),
        ..RegistryEntry::new(Some(sid.clone()), crate::spawn_lineage::ambient_lineage())
    };
    let registered = update_registry(&home.registry_json(), |reg| {
        if reg.find(name).is_some() {
            return false;
        }
        reg.entries.push(entry.clone());
        true
    });
    if !matches!(registered, Ok(true)) {
        // The host leads its own group (setsid above).
        if let Some(pid) = Pid::new(pid) {
            let _ = pid.signal_group(libc::SIGINT);
        }
        return match registered {
            Ok(_) => outcome(2, String::new(), format!("agent {name} already exists\n")),
            Err(e) => outcome(12, String::new(), format!("registry write failed: {e}\n")),
        };
    }
    let seed = (!message.is_empty())
        .then(|| host_call(&socket, &json!({"op": "prompt", "text": message})));
    let receipt = json!({
        "ok": true,
        "name": name,
        "session_id": sid,
        "substrate": "thread",
        "host_pid": pid,
        "socket": socket,
        "host": backend,
        "log_path": record,
        "host_log": log,
        "seed": seed.map(|s| s.unwrap_or_else(|e| json!({"ok": false, "error": e}))),
    });
    outcome(0, format!("{receipt}\n"), String::new())
}

/// `agent.deliver`, the RPC the Python mail send calls for every harness but
/// claude and opencode. A footnote thread row gets the mail as a
/// `session/prompt` whose origin names the sender's full session id and the
/// message id; any other row answers `delivered: false`.
pub fn deliver_rpc(home: &AgentsHome, req: &Request) -> Response {
    let name = req.params["name"].as_str().unwrap_or("");
    let body = req.params["body"].as_str().unwrap_or("");
    let from = req.params["from_name"].as_str().unwrap_or("");
    let reg = match load_registry(&home.registry_json()) {
        Ok(r) => r,
        Err(e) => return Response::err(req.id, ErrorCode::Internal, e.to_string()),
    };
    let Some(entry) = reg.find(name) else {
        return Response::ok(req.id, failed_answer("no-such-agent"));
    };
    let Some(socket) = host_socket(entry) else {
        return Response::ok(req.id, failed_answer("no-deliver-lane"));
    };
    // The RPC names the sender; its row holds the full id.
    let sender = reg
        .find_name_or_full_session_id(from)
        .and_then(|e| {
            e.harness_session_id
                .clone()
                .or_else(|| e.session_id.clone())
        })
        .unwrap_or_else(|| from.to_string());
    let origin = json!({"footnote/origin": {
        "kind": "mail",
        "sender_session_id": sender,
        "message_id": crate::mail_header::delivered_msg_id(body),
    }});
    let reply = host_call(
        &socket,
        &json!({"op": "prompt", "text": body, "meta": origin}),
    );
    Response::ok(
        req.id,
        match reply {
            Ok(r) if r["ok"] == true => {
                // The host runs one prompt at a time: behind a running turn or
                // another queued prompt, ours waits in the host queue.
                let waiting = r["busy"] == true || r["queued"].as_u64().unwrap_or(0) > 1;
                let state = if waiting {
                    DeliveryState::Parked {
                        where_: Parked::HarnessQueue,
                    }
                } else {
                    DeliveryState::Injected
                };
                let mut v = state.to_json();
                v["delivered"] = json!(true);
                v["queued"] = r["queued"].clone();
                v
            }
            Ok(r) => failed_answer(r["error"].as_str().unwrap_or("host-refused")),
            Err(e) => failed_answer(&format!("footnote-host-unreachable: {e}")),
        },
    )
}

/// The deliver answer for a refusal: `failed` with its reason, plus the
/// `delivered: false` the pre-state readers parse.
fn failed_answer(reason: &str) -> Value {
    let mut v = DeliveryState::failed(reason).to_json();
    v["delivered"] = json!(false);
    v
}

/// The one reply field the ask turns on; a decode failure reads false.
#[derive(serde::Deserialize)]
struct AskOk {
    #[serde(default)]
    ok: bool,
}

/// `fno mail ask <name> [<message>] [--answer allow_once|deny]` on a live
/// footnote thread row: the message queues as a prompt, the answer resolves
/// the pending permission ask, and a person answers it. None when the row
/// has no reachable host, so the caller falls back to a headless resume.
pub fn maybe_ask_host(
    home: &crate::paths::AgentsHome,
    entry: &RegistryEntry,
    params: &Value,
) -> Option<i32> {
    let caller = crate::spawn_gate_admission::AnswerCaller::from_env();
    maybe_ask_host_with_caller(home, entry, params, &caller)
}

/// The crate-private injection seam: tests build the caller directly.
pub(crate) fn maybe_ask_host_with_caller(
    home: &crate::paths::AgentsHome,
    entry: &RegistryEntry,
    params: &Value,
    caller: &crate::spawn_gate_admission::AnswerCaller,
) -> Option<i32> {
    if let Some(choice) = params["answer"].as_str() {
        if let Some(refusal) = caller.allow_refusal(choice) {
            eprintln!("{refusal}");
            return Some(2);
        }
    }
    let socket = host_socket(entry)?;
    let answer = params["answer"].as_str();
    let req = match answer {
        Some("allow_once") => json!({"op": "answer", "option": "allow_once"}),
        Some("deny") => json!({"op": "answer", "option": "reject_once"}),
        Some(other) => {
            eprintln!("fno-agent: --answer takes allow_once or deny, not {other:?}");
            return Some(2);
        }
        None => json!({"op": "prompt", "text": params["message"].as_str().unwrap_or("")}),
    };
    match host_call(&socket, &req) {
        Ok(reply) => {
            println!("{reply}");
            // The one field the ask turns on; a decode failure reads false.
            let ok = serde_json::from_value::<AskOk>(reply)
                .map(|reply| reply.ok)
                .unwrap_or(false);
            if ok {
                if let Some(choice) = answer {
                    crate::claude_ask::emit_event(
                        &home.events_jsonl(),
                        "agent_prompt_answered",
                        &[
                            ("name", entry.name.clone().into()),
                            ("answer", choice.into()),
                            ("short_id", entry.short_id.clone().into()),
                            ("caller", caller.stamp().into()),
                        ],
                    );
                }
            }
            Some(if ok { 0 } else { 2 })
        }
        Err(e) if answer.is_some() => {
            eprintln!(
                "fno-agent: {}: the footnote host is not reachable: {e}",
                entry.name
            );
            Some(2)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;
