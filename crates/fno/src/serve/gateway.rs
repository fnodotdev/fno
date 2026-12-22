//! The remote gateway: `fno mux serve --gateway`, one loopback WebSocket
//! listener that `tailscale serve` puts on the tailnet name at
//! [`gateway_link::PATH`]. It carries a mux session, the daemon's fleet
//! reads and the HQ model to a paired device. Rulings D2503 (Noise IK,
//! pairing, allow list) and D2513 (tailnet only, no relay).
//!
//! It is a client of the mux, never a second server: a session bridges to
//! the mux's own Unix socket ([`gateway_bridge`]), so version checks,
//! layouts and frame coalescing stay the server's. Per connection it runs
//! the Noise handshake against the device store, reads one hello, checks
//! the device's grant, and only then opens anything on this machine.
//!
//! [`gateway_link::PATH`]: super::gateway_link::PATH
//! [`gateway_bridge`]: super::gateway_bridge

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use fno_agent::paths::AgentsHome;
use fno_agent::remote::audit::{self, Entry};
use fno_agent::remote::channel::{self, Channel, ChannelError, Keypair};
use fno_agent::remote::door::{self, HANDSHAKE_BOUND};
use fno_agent::remote::grant::{self, Capability, GrantRefusal, Place, Scope, Target};
use fno_agent::remote::pairing::{self, Device, Transport};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::gateway_bridge::{self, End};
use super::gateway_link::{self, WsStream};
use super::gateway_reads::{self, HqReads};
use crate::proto::chat_event::SessionKey;
use crate::proto::session_link::{
    check_gateway_version, GatewayOpen, GatewayRefused, GatewayTarget, GatewayVerdict,
    GATEWAY_PROTO,
};
use crate::proto::{ClientMsg, BUILD_VERSION};

/// The `state` word a serving gateway beats.
pub const RUNNING: &str = "running";

/// Parsed `fno mux serve --gateway` arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatewayArgs {
    pub bind: IpAddr,
    pub port: u16,
}

impl Default for GatewayArgs {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: gateway_link::DEFAULT_PORT,
        }
    }
}

/// `fno mux serve --gateway`: run until killed; the process exit code.
pub fn serve(args: GatewayArgs) -> i32 {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => return fail(e),
    };
    runtime.block_on(async {
        let addr = SocketAddr::new(args.bind, args.port);
        let listener = match door::bind(addr).await {
            Ok(l) => l,
            Err(e) => return fail(e),
        };
        match run(listener, AgentsHome::from_env()).await {
            Ok(()) => 0,
            Err(e) => fail(e),
        }
    })
}

fn fail(e: impl std::fmt::Display) -> i32 {
    eprintln!("fno mux serve --gateway: {e}");
    1
}

/// What every session of one gateway shares.
pub(super) struct Shared {
    pub home: AgentsHome,
    daemon: Keypair,
    pub hq: HqReads,
}

/// Serve a bound listener, beating the status file.
async fn run(listener: TcpListener, home: AgentsHome) -> Result<(), door::DoorError> {
    let daemon = pairing::load_or_create_daemon_key(&home)?;
    let local = listener
        .local_addr()
        .map_err(|e| door::DoorError::Bind(SocketAddr::from(([127, 0, 0, 1], 0)), e))?;
    let shared = Arc::new(Shared {
        home,
        daemon,
        hq: HqReads::default(),
    });
    eprintln!("fno mux serve --gateway: listening on {local}");
    let beat = shared.clone();
    tokio::spawn(async move {
        let path = door::gateway_status_path(&beat.home);
        let mut tick = tokio::time::interval(door::BEAT);
        loop {
            // The first tick is immediate. The tailnet name belongs to
            // `fno config remote status`, which reads it live.
            tick.tick().await;
            door::write_status(&beat.home, &path, RUNNING, local, &None);
        }
    });
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let shared = shared.clone();
                tokio::spawn(async move {
                    // A refusal can name what the device sent, and a log is
                    // read in a terminal.
                    let line = session(stream, &shared).await;
                    let line = line.replace(char::is_control, " ");
                    eprintln!("fno mux serve --gateway: {line}");
                });
            }
            Err(e) => {
                eprintln!("fno mux serve --gateway: accept: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// Why an open session lost its right to go on.
#[derive(Debug, thiserror::Error)]
pub(super) enum Lost {
    #[error("this device is revoked")]
    Revoked,
    #[error(transparent)]
    Grant(#[from] GrantRefusal),
}

/// Why JSON from a device did not parse, by place and not by content:
/// serde's own text quotes the input, and this goes to the audit trail.
pub(super) fn unreadable(what: &str, e: &serde_json::Error) -> String {
    format!(
        "unreadable {what}: {:?} error at column {}",
        e.classify(),
        e.column()
    )
}

/// Why a hello opened nothing.
#[derive(Debug, thiserror::Error)]
enum BadHello {
    #[error("{}", unreadable("hello", .0))]
    Unreadable(#[from] serde_json::Error),
    #[error(transparent)]
    Version(#[from] GatewayRefused),
    #[error("a mux session opens with Attach or ChatTail")]
    NotAnOpen,
}

/// One device's checked right to one target, re-read while the session
/// runs.
pub(super) struct Pass {
    pub device: Device,
    pub target: Target,
}

impl Pass {
    pub fn entry(&self, action: &str) -> Entry {
        Entry::new(Transport::Gateway, action)
            .device(&self.device.id)
            .target(&self.target)
    }

    /// Whether the device may still read this target. A revoke, a narrower
    /// grant or an unreadable store ends the session, with an audit row.
    pub fn check(&self, home: &AgentsHome) -> Result<(), Lost> {
        let right = pairing::live_device(home, &self.device.id, pairing::now_unix())
            .ok_or(Lost::Revoked)
            .and_then(|dev| Ok(grant::decide(&dev, Capability::Observe, &self.target)?));
        if let Err(lost) = &right {
            audit::record(home, &self.entry("session").refused(&lost.to_string()));
        }
        right
    }
}

fn close_expired_offer(home: &AgentsHome, offer: &str, expires_at: u64) {
    if pairing::now_unix() < expires_at {
        return;
    }
    if let Err(error) = pairing::refuse(home, offer) {
        eprintln!("fno gateway: could not close expired pairing offer: {error}");
    }
}

async fn await_pairing<S>(
    ch: &mut Channel<WsStream<S>>,
    home: &AgentsHome,
    admission: pairing::Admission,
) -> Result<Device, channel::Rejection>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match admission {
        pairing::Admission::Paired(device) => Ok(device),
        pairing::Admission::Pending {
            offer,
            device,
            attempt,
            expires_at,
        } => {
            match pairing::record_code(home, &offer, &device, attempt, ch.pairing_code()) {
                Ok(true) => (),
                _ => return Err(channel::Rejection("pairing request changed".into())),
            }
            loop {
                match timeout(
                    std::time::Duration::from_secs(expires_at.saturating_sub(pairing::now_unix())),
                    ch.stream_mut().ping(),
                )
                .await
                {
                    Ok(Ok(())) => (),
                    _ => {
                        close_expired_offer(home, &offer, expires_at);
                        return Err(channel::Rejection("pairing ping failed or expired".into()));
                    }
                }
                let state = pairing::with_store(home, |s| {
                    s.offers.iter().find(|o| o.secret_sha256 == offer).cloned()
                });
                match state {
                    Ok(Some(row))
                        if row
                            .pending
                            .as_ref()
                            .is_some_and(|p| p.device.id == device && p.attempts == attempt)
                            && pairing::now_unix() < expires_at
                            && row.used_at.is_none() =>
                    {
                        ()
                    }
                    Ok(Some(row))
                        if row.approved.as_ref().is_some_and(|(id, approved_attempt)| {
                            id == &device && *approved_attempt == attempt
                        }) =>
                    {
                        match pairing::live_device(home, &device, pairing::now_unix())
                            .filter(|d| d.confirmed)
                        {
                            Some(device) => break Ok(device),
                            None => return Err(channel::Rejection("pairing refused".into())),
                        }
                    }
                    _ => {
                        close_expired_offer(home, &offer, expires_at);
                        return Err(channel::Rejection("pairing expired or changed".into()));
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
}

/// Run one connection to its end and return the line the log keeps.
async fn session<S>(stream: S, shared: &Shared) -> String
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let home = &shared.home;
    let shaken = timeout(HANDSHAKE_BOUND, async {
        let ws = WsStream::accept(stream).await?;
        channel::respond_pending(ws, &shared.daemon, |key, claim| {
            pairing::prepare(home, key, claim).map(|admission| {
                let pending = matches!(&admission, pairing::Admission::Pending { .. });
                (admission, pending)
            })
        })
        .await
    });
    let (mut ch, device) = match shaken.await {
        Err(_) => return "refused: handshake timed out".into(),
        Ok(Err(e)) => return format!("handshake: {e}"),
        Ok(Ok(open)) => open,
    };
    let device = match await_pairing(&mut ch, home, device).await {
        Ok(device) => device,
        Err(error) => return error.to_string(),
    };
    let id = device.id.clone();
    let hello = match timeout(HANDSHAKE_BOUND, ch.recv()).await {
        Err(_) => return format!("device {id}: sent no hello"),
        Ok(Err(e)) => return format!("device {id}: hello: {e}"),
        Ok(Ok(body)) => body,
    };
    let asked = match read_hello(&hello) {
        Ok(open) => target_of(&device, &open.target).await.map(|t| (open, t)),
        Err(e) => Err(e),
    };
    let (open, target) = match asked {
        Ok(asked) => asked,
        Err(e) => {
            let entry = Entry::new(Transport::Gateway, "open").device(&id);
            return refuse(&mut ch, home, entry, &e.to_string()).await;
        }
    };
    let pass = Pass { device, target };
    let entry = if matches!(open.target, GatewayTarget::Act) {
        pass.entry("open")
    } else {
        pass.entry("open").needs(Capability::Observe)
    };
    if !matches!(open.target, GatewayTarget::Act) {
        if let Err(refusal) = grant::decide(&pass.device, Capability::Observe, &pass.target) {
            return refuse(&mut ch, home, entry, &refusal.to_string()).await;
        }
    }
    let end = match open.target {
        GatewayTarget::Mux { session, first } => {
            let mux = match gateway_bridge::connect(&session).await {
                Ok(mux) => mux,
                Err(e) => return refuse(&mut ch, home, entry, &e.to_string()).await,
            };
            match accept(&mut ch, home, &entry).await {
                Ok(()) => gateway_bridge::run(ch, mux, *first, home, &pass).await,
                Err(e) => End::from(e),
            }
        }
        GatewayTarget::Act => match accept(&mut ch, home, &entry).await {
            Ok(()) => super::gateway_acts::run(&mut ch, home, &id).await,
            Err(e) => End::from(e),
        },
        GatewayTarget::Daemon => match accept(&mut ch, home, &entry).await {
            Ok(()) => gateway_reads::daemon(&mut ch, home, &pass).await,
            Err(e) => End::from(e),
        },
        GatewayTarget::Hq => match accept(&mut ch, home, &entry).await {
            Ok(()) => gateway_reads::hq(&mut ch, shared, &pass).await,
            Err(e) => End::from(e),
        },
    };
    format!("device {id}: {}: {end}", pass.target)
}

/// The hello, with its version checked before its target is parsed: an old
/// client may name a target this build cannot read.
fn read_hello(body: &[u8]) -> Result<GatewayOpen, BadHello> {
    #[derive(serde::Deserialize)]
    struct Version {
        proto: u32,
        #[serde(default)]
        build: String,
    }
    let v: Version = serde_json::from_slice(body)?;
    check_gateway_version(v.proto, &v.build, BUILD_VERSION)?;
    Ok(serde_json::from_slice(body)?)
}

/// What a hello reaches, for the grant check.
async fn target_of(device: &Device, open: &GatewayTarget) -> Result<Target, BadHello> {
    Ok(match open {
        GatewayTarget::Mux { session, first } => match &**first {
            ClientMsg::Attach { .. } => Target::MuxSession(session.clone()),
            ClientMsg::ChatTail { session, .. } => Target::Chat {
                key: format!("{}/{}", session.harness, session.session_id),
                // A whole-machine device needs no place, so it pays no read.
                place: if device.scopes.contains(&Scope::All) {
                    None
                } else {
                    place_of(session.clone()).await
                },
            },
            _ => return Err(BadHello::NotAnOpen),
        },
        GatewayTarget::Act => Target::Machine("acts"),
        GatewayTarget::Daemon => door::FLEET,
        GatewayTarget::Hq => Target::Machine("HQ"),
    })
}

/// Where a chat session runs, from its registry row. None, which no narrow
/// scope covers, when the registry cannot be read or names no such session.
pub(super) async fn place_of(key: SessionKey) -> Option<Place> {
    // The project read runs git.
    tokio::task::spawn_blocking(move || {
        let raw = crate::agents_view::registry_text().ok()?;
        let rows = crate::agents_view::derive_rows(&raw, pairing::now_unix())?;
        let row = rows
            .into_iter()
            .filter(|r| {
                r.harness_session_id.as_ref() == Some(&key.session_id)
                    && r.harness.as_ref() == Some(&key.harness)
            })
            // An exited spelling can keep a stale pane ref.
            .max_by_key(|r| (!r.exited, r.mux.is_some()))?;
        let project = crate::server::agent_rows_apply::resolve_project(&row.cwd);
        Some(Place {
            project_root: project.root,
            project_id: project.id,
            folder: row.cwd,
            session: row.mux.map(|(session, _pane)| session),
        })
    })
    .await
    .ok()?
}

async fn accept<S>(
    ch: &mut Channel<S>,
    home: &AgentsHome,
    entry: &Entry,
) -> Result<(), ChannelError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    audit::record(home, entry);
    let verdict = GatewayVerdict::Accepted {
        proto: GATEWAY_PROTO,
        build: BUILD_VERSION.to_string(),
    };
    let body = serde_json::to_vec(&verdict).expect("a verdict serializes");
    ch.send(&body).await
}

/// Tell the device why, record it, and return the log line.
async fn refuse<S>(ch: &mut Channel<S>, home: &AgentsHome, entry: Entry, reason: &str) -> String
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let device = entry.device.clone().unwrap_or_default();
    audit::record(home, &entry.refused(reason));
    let verdict = GatewayVerdict::Refused {
        reason: reason.to_string(),
    };
    let body = serde_json::to_vec(&verdict).expect("a verdict serializes");
    match ch.send(&body).await {
        Ok(()) => format!("device {device}: refused: {reason}"),
        Err(e) => format!("device {device}: refused: {reason} (not told: {e})"),
    }
}
