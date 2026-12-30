//! In-process mux pane client: one control round trip to the mux server's socket, no `fno mux pane` subprocess. [`NoReply`] keeps "no server listens" apart from "the question went unanswered", so a caller never reads a silent server as a dead pane. A CLI caller gets the socket dir from the front door, which exports `FNO_MUX_DIR` to every `fno-agent` it execs.
//!
//! The socket dir comes from `FNO_MUX_DIR` alone. The `fno` front door owns the full resolution (config state root, legacy fallback) and exports its answer where it launches the daemon. With the variable unset the client answers nothing and says so once through a `mux_dir_unset` event, so a missing export reads as a loud gap and never as a silent skip.

use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fno_proto::{
    is_retryable, read_msg_sync, write_msg_sync, ClientMsg, ControlCommand, PaneInfo, ProtoError,
    ServerMsg, PROTO_VERSION,
};

pub(crate) const DEFAULT_SESSION: &str = "main";
const SERVER_ENV: &str = "FNO_SERVER";
const LEGACY_SERVER_ENV: &str = "FNO_SESSION";
const MUX_DIR_ENV: &str = "FNO_MUX_DIR";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const REPLY_DEADLINE: Duration = Duration::from_secs(30);

/// Why a control round trip produced no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoReply {
    /// No server listens for the session: its socket is missing or refuses the connect.
    NoServer,
    /// Nothing is proven: an unset mux dir, a bad session name, or a server that did not answer.
    Unanswered,
}

fn nonempty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// The session a call addresses: the explicit name, else `FNO_SERVER`, else the legacy `FNO_SESSION`, else the default.
fn resolve_session(explicit: Option<&str>) -> String {
    explicit
        .map(str::to_string)
        .or_else(|| nonempty_env(SERVER_ENV))
        .or_else(|| nonempty_env(LEGACY_SERVER_ENV))
        .unwrap_or_else(|| DEFAULT_SESSION.to_string())
}

/// The socket path for `session` under `dir`. A name with a separator or NUL is refused so it cannot leave the mux dir.
fn socket_in(dir: &str, session: &str) -> Option<PathBuf> {
    if session.is_empty() || session.contains('/') || session.contains('\0') {
        return None;
    }
    Some(PathBuf::from(dir).join(format!("{session}.sock")))
}

fn warn_mux_dir_unset() {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        let home = crate::paths::AgentsHome::from_env();
        let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
        emitter
            .emit(
                "mux_dir_unset",
                &serde_json::json!({
                    "env": MUX_DIR_ENV,
                    "effect": "in-process pane send, read and listing answer nothing until the launcher exports it",
                }),
            )
            .ok();
    });
}

/// Write one control command and read exactly one reply. Never re-sends: a read that times out keeps polling until the deadline, because the server may already be acting on the command.
pub(crate) fn round_trip(
    session: Option<&str>,
    command: ControlCommand,
) -> Result<ServerMsg, NoReply> {
    let Some(dir) = nonempty_env(MUX_DIR_ENV) else {
        warn_mux_dir_unset();
        return Err(NoReply::Unanswered);
    };
    let sock = socket_in(&dir, &resolve_session(session)).ok_or(NoReply::Unanswered)?;
    let stream = UnixStream::connect(sock).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => NoReply::NoServer,
        _ => NoReply::Unanswered,
    })?;
    exchange(stream, command).ok_or(NoReply::Unanswered)
}

fn exchange(stream: UnixStream, command: ControlCommand) -> Option<ServerMsg> {
    let mut writer = stream.try_clone().ok()?;
    write_msg_sync(
        &mut writer,
        &ClientMsg::Control {
            proto: PROTO_VERSION,
            build: env!("CARGO_PKG_VERSION").to_string(),
            command,
        },
    )
    .ok()?;
    let mut reader = stream;
    reader.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let deadline = Instant::now() + REPLY_DEADLINE;
    loop {
        match read_msg_sync::<_, ServerMsg>(&mut reader) {
            Ok(msg) => return Some(msg),
            Err(ProtoError::Io(e)) if is_retryable(&e) && e.kind() != ErrorKind::UnexpectedEof => {
                if Instant::now() >= deadline {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

/// Write `bytes` to a pane's PTY, the same unguarded raw write `fno mux pane send --raw` makes. True when the server acknowledged it.
pub(crate) fn pane_send(session: Option<&str>, pane: u64, bytes: &[u8]) -> bool {
    matches!(
        round_trip(
            session,
            ControlCommand::PaneSend {
                pane,
                bytes: bytes.to_vec(),
                guarded: false,
                expected_identity: None,
                hold_pass: false,
            },
        ),
        Ok(ServerMsg::Ok)
    )
}

/// A pane's visible grid text, the same read `fno mux pane read` makes. `None` when the dir is unset, the server is down, or the pane is gone.
pub(crate) fn pane_read(session: Option<&str>, pane: u64) -> Option<String> {
    match round_trip(
        session,
        ControlCommand::PaneRead {
            pane,
            lines: None,
            block: None,
        },
    )
    .ok()?
    {
        ServerMsg::PaneText { text, .. } => Some(text),
        _ => None,
    }
}

/// Every pane the session's server hosts, the same read `fno mux pane ls --json` makes. `None` when the dir is unset, the server is down, or the reply is not a pane list.
pub(crate) fn pane_ls(session: Option<&str>) -> Option<Vec<PaneInfo>> {
    match round_trip(session, ControlCommand::PaneLs).ok()? {
        ServerMsg::PaneList { panes } => Some(panes),
        _ => None,
    }
}

#[cfg(test)]
#[path = "mux_client_tests.rs"]
mod tests;
