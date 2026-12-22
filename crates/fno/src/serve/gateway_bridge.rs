//! One device session bridged to the mux's own Unix socket: sealed frames
//! on one side, the mux's length-prefixed JSON on the other. It holds no
//! queue. Each message is one awaited write, so a slow phone slows the
//! socket read, and the server's newest-frame-wins map does the dropping.
//!
//! An attach at 0x0 resizes nothing. A device with terminal permission can
//! link to one pane. Other writes use the act channel.

use std::time::Duration;

use fno_agent::paths::AgentsHome;
use fno_agent::protocol::MAX_FRAME_BYTES;
use fno_agent::remote::audit;
use fno_agent::remote::channel::{Channel, ChannelError, Receiver, Sender};
use fno_agent::remote::grant::{self, Capability, Scope};
use fno_agent::remote::pairing;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{watch as grant_watch, Mutex};
use tokio::time::timeout;

use super::gateway::{unreadable, Lost, Pass};
use crate::proto::{self, err_code, ClientMsg, ServerMsg};

/// How long the mux may take to accept a connection.
const CONNECT_BOUND: Duration = Duration::from_secs(5);
/// A revoke reaches a session that only streams within this long.
const LIVE_CHECK: Duration = Duration::from_secs(5);
/// A device that takes no byte for this long is gone.
const SEND_BOUND: Duration = Duration::from_secs(60);
/// How long the parting reason may take to leave.
const BYE_BOUND: Duration = Duration::from_secs(1);

/// Why a session ended, for the log.
#[derive(Debug, thiserror::Error)]
pub(super) enum End {
    #[error("the device closed it")]
    DeviceLeft,
    #[error("the mux closed it")]
    MuxLeft,
    #[error("ended: {0}")]
    Lost(Lost),
    #[error("idle")]
    Idle,
    #[error("the device took no data for {}s", SEND_BOUND.as_secs())]
    Stalled,
    #[error("a mux message of {0} bytes is over the channel's {MAX_FRAME_BYTES}-byte cap")]
    TooLarge(usize),
    #[error("mux: {0}")]
    Mux(proto::ProtoError),
    #[error("channel: {0}")]
    Channel(ChannelError),
}

impl From<ChannelError> for End {
    fn from(e: ChannelError) -> Self {
        if e.is_eof() {
            Self::DeviceLeft
        } else {
            Self::Channel(e)
        }
    }
}

impl From<proto::ProtoError> for End {
    fn from(e: proto::ProtoError) -> Self {
        match e {
            proto::ProtoError::Closed => Self::MuxLeft,
            e => Self::Mux(e),
        }
    }
}

/// Why no mux session answered. The text goes to the device, so it names
/// the session and no path.
#[derive(Debug, thiserror::Error)]
pub(super) enum NoMux {
    #[error("{0:?} is not a mux session name")]
    BadName(String),
    #[error("no mux server answers session {0:?}")]
    NotRunning(String),
}

/// Dial one session's socket.
pub(super) async fn connect(session: &str) -> Result<UnixStream, NoMux> {
    let path = proto::socket_path(session).map_err(|_| NoMux::BadName(session.to_string()))?;
    match timeout(CONNECT_BOUND, UnixStream::connect(path)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(_)) | Err(_) => Err(NoMux::NotRunning(session.to_string())),
    }
}

/// What the gateway does with one message from the device.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    Forward,
    /// A second open. The mux drops a client that sends one.
    Reopen,
    /// A write outside the terminal link stream, and its capability.
    Write(Capability),
}

fn route(msg: &ClientMsg) -> Route {
    match msg {
        ClientMsg::Observe(_) | ClientMsg::Detach => Route::Forward,
        ClientMsg::Attach { .. } | ClientMsg::ChatTail { .. } => Route::Reopen,
        ClientMsg::AgentLaunch(_) | ClientMsg::DispatchNext { .. } => {
            Route::Write(Capability::Launch)
        }
        ClientMsg::DraftHint { .. } => Route::Write(Capability::Message),
        ClientMsg::PaneAnswer { .. } => Route::Write(Capability::Approve),
        // Everything else drives a pane, the layout or the server.
        _ => Route::Write(Capability::Terminal),
    }
}

fn terminal_message(msg: &ClientMsg, linked: Option<u64>) -> bool {
    match msg {
        ClientMsg::Link(_) => linked.is_none(),
        ClientMsg::Input(_) => linked.is_some(),
        ClientMsg::Mouse { pane, .. }
        | ClientMsg::PaneScroll { pane, .. }
        | ClientMsg::PaneScrollEdge { pane, .. } => Some(*pane) == linked,
        _ => false,
    }
}

/// The attach a device opens with, made an observer's.
fn observer(first: ClientMsg) -> ClientMsg {
    match first {
        ClientMsg::Attach {
            proto, build, cwd, ..
        } => ClientMsg::Attach {
            proto,
            build,
            rows: 0,
            cols: 0,
            cwd,
        },
        other => other,
    }
}

/// Bridge an accepted session until either side leaves or the device loses
/// its right to it.
pub(super) async fn run<S>(
    ch: Channel<S>,
    mux: UnixStream,
    first: ClientMsg,
    home: &AgentsHome,
    pass: &Pass,
) -> End
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (from_mux, mut to_mux) = mux.into_split();
    if let Err(e) = proto::write_msg(&mut to_mux, &observer(first)).await {
        return e.into();
    }
    let (from_device, to_device) = ch.into_split();
    let to_device = Mutex::new(to_device);
    let (grant_tx, grant_rx) = grant_watch::channel(pass.device.clone());
    // Each arm runs for the whole session, so the select drops a half-read
    // message only when the session is over.
    let end = tokio::select! {
        end = device_to_mux(from_device, to_mux, &to_device, home, pass) => end,
        end = mux_to_device(from_mux, &to_device, &grant_rx) => end,
        end = watch(home, pass, grant_tx) => end,
    };
    if let End::Lost(lost) = &end {
        let bye = ServerMsg::Bye {
            reason: lost.to_string(),
        };
        // Best effort: a device cut off mid-frame cannot read it, and its
        // session is over either way.
        if let Ok(Err(e)) = timeout(BYE_BOUND, send(&to_device, &encode(&bye))).await {
            eprintln!("fno mux serve --gateway: the parting reason did not leave: {e}");
        }
    }
    end
}

fn encode(msg: &ServerMsg) -> Vec<u8> {
    serde_json::to_vec(msg).expect("a server message serializes")
}

async fn send<S: AsyncWrite>(to: &Mutex<Sender<S>>, body: &[u8]) -> Result<(), End> {
    if body.len() > MAX_FRAME_BYTES as usize {
        return Err(End::TooLarge(body.len()));
    }
    let mut to = to.lock().await;
    match timeout(SEND_BOUND, to.send(body)).await {
        Ok(sent) => sent.map_err(End::from),
        Err(_) => Err(End::Stalled),
    }
}

struct TerminalAudit<'a> {
    home: &'a AgentsHome,
    pass: &'a Pass,
    bytes: usize,
    started: bool,
}
impl Drop for TerminalAudit<'_> {
    fn drop(&mut self) {
        if self.started {
            audit::record(
                self.home,
                &self
                    .pass
                    .entry(&format!("terminal end bytes {}", self.bytes))
                    .needs(Capability::Terminal),
            );
        }
    }
}

async fn device_to_mux<S>(
    mut from: Receiver<S>,
    mut mux: OwnedWriteHalf,
    to: &Mutex<Sender<S>>,
    home: &AgentsHome,
    pass: &Pass,
) -> End
where
    S: AsyncRead + AsyncWrite,
{
    let mut linked = None;
    let mut terminal_audit = TerminalAudit {
        home,
        pass,
        bytes: 0,
        started: false,
    };
    loop {
        let body = match from.recv().await {
            Ok(body) => body,
            Err(e) => return e.into(),
        };
        if let Err(lost) = pass.check(home) {
            return End::Lost(lost);
        }
        let Some(device) = pairing::live_device(home, &pass.device.id, pairing::now_unix()) else {
            return End::DeviceLeft;
        };
        let entry = pass.entry("send");
        let (entry, reason) = match serde_json::from_slice::<ClientMsg>(&body) {
            Err(e) => (entry, unreadable("message", &e)),
            Ok(msg) if terminal_message(&msg, linked) => {
                if let Err(error) = grant::decide(&device, Capability::Terminal, &pass.target) {
                    (entry.needs(Capability::Terminal), error.to_string())
                } else {
                    let msg = if let ClientMsg::Link(asked) = msg {
                        let session = match &pass.target {
                            grant::Target::MuxSession(s) => s,
                            _ => return End::DeviceLeft,
                        };
                        match super::gateway_terminal::hello(session, asked.pane, &device.id).await
                        {
                            Ok(hello) => {
                                linked = Some(hello.pane);
                                terminal_audit.started = true;
                                audit::record(
                                    home,
                                    &pass.entry("terminal start").needs(Capability::Terminal),
                                );
                                ClientMsg::Link(hello)
                            }
                            Err(error) => {
                                audit::record(
                                    home,
                                    &entry
                                        .needs(Capability::Terminal)
                                        .refused(&error.to_string()),
                                );
                                if let Err(end) = send(
                                    to,
                                    &encode(&ServerMsg::Err {
                                        code: err_code::BAD_REQUEST,
                                        msg: error.to_string(),
                                    }),
                                )
                                .await
                                {
                                    return end;
                                }
                                continue;
                            }
                        }
                    } else {
                        msg
                    };
                    if let ClientMsg::Input(data) = &msg {
                        terminal_audit.bytes += data.len();
                    }
                    if let Err(error) = proto::write_msg(&mut mux, &msg).await {
                        return error.into();
                    }

                    continue;
                }
            }
            Ok(msg) => match route(&msg) {
                Route::Forward => {
                    if let Err(e) = proto::write_msg(&mut mux, &msg).await {
                        return e.into();
                    }
                    continue;
                }
                Route::Reopen => (entry, "this session is already open".to_string()),
                Route::Write(need) if device.capabilities.contains(&need) => (
                    entry.needs(need),
                    format!("the gateway carries no {need} messages yet"),
                ),
                Route::Write(need) => (
                    entry.needs(need),
                    format!("this device lacks the {need} capability"),
                ),
            },
        };
        audit::record(home, &entry.refused(&reason));
        let refusal = ServerMsg::Err {
            code: err_code::BAD_REQUEST,
            msg: reason,
        };
        if let Err(end) = send(to, &encode(&refusal)).await {
            return end;
        }
    }
}

async fn mux_to_device<S: AsyncWrite>(
    mut from: OwnedReadHalf,
    to: &Mutex<Sender<S>>,
    grant: &grant_watch::Receiver<pairing::Device>,
) -> End {
    loop {
        let body = match proto::read_frame(&mut from).await {
            Ok(body) => body,
            Err(e) => return e.into(),
        };
        let whole = grant.borrow().scopes.contains(&Scope::All);
        let body = if whole {
            body
        } else {
            match serde_json::from_slice::<ServerMsg>(&body) {
                Ok(msg) => match within_session(msg) {
                    Some(msg) => encode(&msg),
                    None => continue,
                },
                Err(e) => return End::Mux(proto::ProtoError::Malformed(e)),
            }
        };
        if let Err(end) = send(to, &body).await {
            return end;
        }
    }
}

/// What a scoped device may see of one server message. A layout also lists
/// agents of other sessions and the machine's backlog, so those go. A
/// message kind not named here is dropped.
fn within_session(mut msg: ServerMsg) -> Option<ServerMsg> {
    match &mut msg {
        ServerMsg::Layout {
            agents,
            backlog,
            backlog_lanes,
            sweep_dead_count,
            ..
        } => {
            agents.retain(|a| a.pane_id.is_some());
            backlog.clear();
            backlog_lanes.clear();
            *sweep_dead_count = 0;
        }
        ServerMsg::Frame { .. }
        | ServerMsg::ModeSync { .. }
        | ServerMsg::Bye { .. }
        | ServerMsg::Err { .. }
        | ServerMsg::ChatEvents { .. } => {}
        _ => return None,
    }
    Some(msg)
}

/// Re-read the device's right while the session only streams.
async fn watch(
    home: &AgentsHome,
    pass: &Pass,
    grant_tx: grant_watch::Sender<pairing::Device>,
) -> End {
    let mut tick = tokio::time::interval(LIVE_CHECK);
    loop {
        tick.tick().await;
        let right = pairing::live_device(home, &pass.device.id, pairing::now_unix())
            .ok_or(Lost::Revoked)
            .and_then(|device| {
                grant::decide(&device, Capability::Observe, &pass.target)
                    .map(|()| device)
                    .map_err(Lost::from)
            });
        match right {
            Ok(device) => {
                grant_tx.send_replace(device);
            }
            Err(lost) => {
                audit::record(home, &pass.entry("session").refused(&lost.to_string()));
                return End::Lost(lost);
            }
        }
    }
}
