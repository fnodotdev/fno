//! Connection admission and request framing for the daemon's local socket.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Ordinary work is bounded so registry-lock waits cannot grow the blocking
/// pool without limit. Stop requests use their own small lane so ordinary
/// work cannot occupy every thread needed to stop a worker.
pub(super) const ORDINARY_REQUEST_SLOTS: usize = 32;
pub(super) const STOP_REQUEST_SLOTS: usize = 4;

pub(super) struct RequestAdmission {
    ordinary: Arc<Semaphore>,
    stop: Arc<Semaphore>,
}

impl Default for RequestAdmission {
    fn default() -> Self {
        Self {
            ordinary: Arc::new(Semaphore::new(ORDINARY_REQUEST_SLOTS)),
            stop: Arc::new(Semaphore::new(STOP_REQUEST_SLOTS)),
        }
    }
}

impl RequestAdmission {
    fn try_acquire(&self, method: &str) -> Result<OwnedSemaphorePermit, ()> {
        let lane = if method == "agent.stop" {
            Arc::clone(&self.stop)
        } else {
            Arc::clone(&self.ordinary)
        };
        lane.try_acquire_owned().map_err(|_| ())
    }
}

/// Idle cap for the first read on a connection: a client that connects but
/// never sends a frame self-terminates rather than holding the task forever.
const CONN_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Which of the daemon's sockets a request came in on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Door {
    Main,
    Sandboxed,
}

/// What the socket for sandboxed workers answers. Each of these reads, or
/// records only what the daemon has checked itself. None starts, stops or
/// changes a worker. Everything else is refused there, a new request too.
pub(super) const SANDBOXED: [&str; 5] = [
    "agent.list",
    "agent.status",
    "agent.truth",
    "agent.watch",
    crate::trust_broker::METHOD,
];

/// Bind the main socket. On Linux it is in [`AgentsHome::main_dir`] with a link
/// at its known name. Where that fails, for example because the path gets too
/// long, it is at the known name itself.
pub(super) fn bind_main(home: &AgentsHome) -> std::io::Result<UnixListener> {
    let sock = home.supervisor_sock();
    if cfg!(target_os = "linux") {
        let real = main_socket(home);
        let bound = std::fs::create_dir_all(home.main_dir())
            .and_then(|()| paths::set_dir_mode_0700(&home.main_dir()))
            .and_then(|()| {
                std::fs::remove_file(&real).ok();
                let listener = UnixListener::bind(&real)?;
                std::os::unix::fs::symlink("main/supervisor.sock", &sock)?;
                Ok(listener)
            });
        match bound {
            Ok(listener) => return Ok(listener),
            Err(e) => eprintln!("daemon: no socket in {}: {e}", home.main_dir().display()),
        }
        std::fs::remove_file(&real).ok();
    }
    UnixListener::bind(&sock)
}

fn main_socket(home: &AgentsHome) -> PathBuf {
    home.main_dir().join("supervisor.sock")
}

/// Remove the daemon's sockets when it ends.
pub(super) fn remove_sockets(home: &AgentsHome) {
    for path in [
        home.supervisor_sock(),
        main_socket(home),
        home.sandboxed_sock(),
    ] {
        std::fs::remove_file(path).ok();
    }
}

/// The sockets that the daemon listens on.
pub(super) struct Doors {
    main: UnixListener,
    sandboxed: Option<UnixListener>,
}

impl Doors {
    /// Open the second socket beside `main`. The caller holds the singleton
    /// lock, so a file that is there is a dead daemon's. The daemon serves
    /// without this socket when it does not open.
    pub(super) fn open(main: UnixListener, home: &AgentsHome) -> Self {
        let path = home.sandboxed_sock();
        std::fs::remove_file(&path).ok();
        let bound = UnixListener::bind(&path).and_then(|listener| {
            paths::set_file_mode_0600(&path)?;
            Ok(listener)
        });
        if let Err(e) = &bound {
            std::fs::remove_file(&path).ok();
            eprintln!("daemon: no socket for sandboxed workers: {e}");
        }
        Self {
            main,
            sandboxed: bound.ok(),
        }
    }

    pub(super) async fn accept(&self) -> std::io::Result<(UnixStream, Door)> {
        let sandboxed = async {
            match &self.sandboxed {
                Some(listener) => listener.accept().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            accepted = self.main.accept() => accepted.map(|(stream, _)| (stream, Door::Main)),
            accepted = sandboxed => accepted.map(|(stream, _)| (stream, Door::Sandboxed)),
        }
    }
}

/// Serve one accepted connection in its own task, so a slow or hung client
/// cannot block the accept loop, SIGTERM, or other clients. `live` counts it
/// until it ends.
pub(super) fn serve(
    ctx: &Arc<Ctx>,
    admission: &Arc<RequestAdmission>,
    live: &Arc<AtomicUsize>,
    stream: UnixStream,
    door: Door,
) {
    let (ctx, admission, live) = (Arc::clone(ctx), Arc::clone(admission), Arc::clone(live));
    live.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move {
        serve_connection(ctx, admission, stream, door).await;
        live.fetch_sub(1, Ordering::SeqCst);
    });
}

pub(super) async fn serve_connection(
    ctx: Arc<Ctx>,
    admission: Arc<RequestAdmission>,
    mut stream: UnixStream,
    door: Door,
) {
    // One request per accepted connection (clients open per RPC). A read fault
    // is mapped to a structured error response so callers get a deterministic
    // error code rather than a transport EOF (Codex P2): only a clean hangup
    // (UnexpectedEof) is silent. A silent client is bounded by the timeout.
    let req = match tokio::time::timeout(CONN_READ_TIMEOUT, read_request(&mut stream)).await {
        Err(_elapsed) => return, // client sent nothing within the window; drop
        Ok(Ok(r)) => r,
        Ok(Err(crate::protocol::ProtocolError::UnexpectedEof)) => return, // clean hangup
        Ok(Err(e)) => {
            // Malformed / oversized frame: we could not parse a request id, so
            // reply against id 0 with a structured MalformedFrame error.
            let resp = Response::err(0, ErrorCode::MalformedFrame, format!("{e}"));
            let _ = write_response(&mut stream, &resp).await;
            return;
        }
    };

    // Before every branch below: some of them answer without `dispatch`.
    if door == Door::Sandboxed && !SANDBOXED.contains(&req.method.as_str()) {
        let why = format!(
            "the daemon does not take `{}` from a sandboxed worker. Ask your lead by mail",
            req.method
        );
        let response = Response::err(req.id, ErrorCode::InvalidStatus, why);
        let _ = write_response(&mut stream, &response).await;
        return;
    }

    let _permit = match admission.try_acquire(&req.method) {
        Ok(permit) => permit,
        Err(()) => {
            let lane = if req.method == "agent.stop" {
                "stop"
            } else {
                "ordinary"
            };
            let response = Response::err(
                req.id,
                ErrorCode::Busy,
                format!("daemon {lane} request capacity is full; retry"),
            );
            let _ = write_response(&mut stream, &response).await;
            return;
        }
    };

    // `agent.logs` (with --follow) upgrades the same stream to a WebSocket and
    // streams appended log lines until the client detaches; it does not fit the
    // one-request/one-response shape.
    if req.method == "agent.logs" {
        crate::logs::handle_logs(&ctx.home, &req, stream).await;
        return;
    }
    // The broker needs the caller's process, which only the stream names.
    if req.method == crate::trust_broker::METHOD {
        let peer = stream.peer_cred().ok().and_then(|cred| cred.pid());
        let id = req.id;
        let answer =
            tokio::task::spawn_blocking(move || crate::trust_broker::handle(&req, peer)).await;
        let response = answer
            .unwrap_or_else(|_| Response::err(id, ErrorCode::Internal, "the trust broker failed"));
        let _ = write_response(&mut stream, &response).await;
        return;
    }
    let response = super::dispatch(&ctx, &req).await;
    let _ = write_response(&mut stream, &response).await;
}
