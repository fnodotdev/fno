//! The app's one connection to the mux: attach over the session socket, a
//! reader thread that forwards server messages, and one shared writer.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use fno::proto::{
    self, AgentLaunchUpdate, AgentRow, ClientMsg, Frame, ProtoError, ServerMsg, SquadMeta,
    BUILD_VERSION, PROTO_VERSION,
};
use fno::tree::Rect;

#[derive(Clone)]
pub enum Target {
    Local {
        session: String,
    },
    Remote {
        host: fno::app_api::gateway_dial::PairedHost,
        session: String,
    },
}
impl Target {
    pub fn local(session: &str) -> Self {
        Self::Local {
            session: session.into(),
        }
    }
    pub fn session(&self) -> &str {
        match self {
            Self::Local { session } | Self::Remote { session, .. } => session,
        }
    }
    pub fn remote_name(&self) -> Option<&str> {
        match self {
            Self::Local { .. } => None,
            Self::Remote { host, .. } => Some(&host.name),
        }
    }
    pub fn open(&self, first: &ClientMsg) -> Result<UnixStream, LinkError> {
        match self {
            Self::Local { session } => {
                let path = proto::socket_path(session).map_err(LinkError::Session)?;
                let mut stream = proto::connect_unix_timeout(&path, CONNECT_TIMEOUT)
                    .map_err(|source| LinkError::Connect { path, source })?;
                check_server_wire(
                    "",
                    fno::app_api::proto::server_wire(session),
                    MIN_SERVER_PROTO,
                )?;
                proto::write_msg_sync(&mut stream, first).map_err(|source| LinkError::Write {
                    what: "open",
                    source,
                })?;
                Ok(stream)
            }
            Self::Remote { host, session } => {
                use fno::app_api::gateway_dial::{dial, Endpoint, Keypair};
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|source| LinkError::Io {
                        what: "gateway runtime",
                        source,
                    })?;
                rt.block_on(dial(
                    Endpoint {
                        host: &host.host,
                        port: host.port,
                        path: &host.path,
                        session,
                    },
                    &Keypair {
                        private: host.device_private,
                        public: [0; 32],
                    },
                    &host.gateway_public,
                    &[],
                    first,
                ))
                .map_err(LinkError::Gateway)
            }
        }
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// The oldest server wire the app drives. `PaneInset` (v131) is the newest
/// message it sends; the pane commands it binds sit at v124 and below.
pub const MIN_SERVER_PROTO: u32 = 131;

/// A live server that stamps an older wire than the app needs, or none.
#[derive(Debug, PartialEq, Eq)]
pub struct ServerTooOld {
    pub session: String,
    pub found: Option<u32>,
    pub need: u32,
}

impl std::fmt::Display for ServerTooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.session.is_empty() {
            write!(
                f,
                "The mux on this Mac is too old for this app. Update fno, then restart it."
            )?;
        } else {
            write!(
                f,
                "fno on {} is too old for this app. Update fno there, then restart it.",
                self.session
            )?;
        }
        let found = self.found.map_or_else(
            || "unstamped (predates the version stamp)".into(),
            |v| format!("v{v}"),
        );
        write!(
            f,
            "\nServer {found}; app needs v{} or newer. Restart with `fno restart --mux`.",
            self.need
        )
    }
}
impl std::error::Error for ServerTooOld {}

/// Refuse a server older than `need`. A missing stamp is an older server:
/// callers reach this only after a live connect, so it never reads "no
/// server running" as "too old".
pub fn check_server_wire(session: &str, found: Option<u32>, need: u32) -> Result<(), ServerTooOld> {
    match found {
        Some(v) if v >= need => Ok(()),
        _ => Err(ServerTooOld {
            session: session.to_string(),
            found,
            need,
        }),
    }
}

/// The parts of a server `Layout` the app draws.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub squads: Vec<SquadMeta>,
    pub active_squad: u64,
    pub panes: Vec<(u64, Rect)>,
    pub focus: u64,
    pub area: (u16, u16),
    pub agents: Vec<AgentRow>,
}

/// What the reader thread hands the UI.
#[derive(Debug)]
pub enum Event {
    Layout(Layout),
    Frame(u64, Frame),
    Modes(Vec<u8>),
    Notice(String),
    /// A desktop notice from the daemon, a pane's OSC hook or `fno notify`.
    /// The window renders it as the corner toast; in the background a title
    /// naming no known agent OS-notifies (alerts.rs carries the rule).
    Desktop {
        title: String,
        body: String,
    },
    /// Text the server copied (a selection release or Cmd+C) for the
    /// clipboard.
    Copy(String),
    /// A link the user clicked in a pane.
    OpenLink(String),
    /// The reply to the app's own `SearchOpen`/`SearchStep` (v12): the pane,
    /// the match total and the 1-based current position.
    SearchResult {
        pane: u64,
        total: u32,
        current: u32,
    },
    /// The server ended the connection (`Bye`) or the socket failed. The
    /// reader has stopped.
    Closed(String),
    /// One launch attempt's progress, correlated by `request_id`.
    Launch(AgentLaunchUpdate),
    /// The reply to a row menu's Peek: the agent and its recent transcript.
    Peek {
        name: String,
        lines: Vec<String>,
    },
    /// The directory a row menu's Diff asked for, or why there is none.
    ChangesDir {
        agent: Option<String>,
        dir: Option<String>,
        why: String,
    },
}

/// Map one server message to an app event. `None` for messages the app
/// does not use and for frames that break the `rows * cols` invariant: a
/// bad frame is dropped so the pane keeps its last good one.
fn to_event(msg: ServerMsg) -> Option<Event> {
    match msg {
        ServerMsg::Layout {
            squads,
            active_squad,
            panes,
            focus,
            area,
            agents,
            ..
        } => Some(Event::Layout(Layout {
            squads,
            active_squad,
            panes,
            focus,
            area,
            agents,
        })),
        ServerMsg::Copy { text } => Some(Event::Copy(text)),
        ServerMsg::OpenLink { url } => Some(Event::OpenLink(url)),
        ServerMsg::SearchResult {
            pane_id,
            total,
            current,
        } => Some(Event::SearchResult {
            pane: pane_id,
            total,
            current,
        }),
        ServerMsg::Frame { pane_id, frame } if frame.geometry_ok() => {
            Some(Event::Frame(pane_id, frame))
        }
        ServerMsg::ModeSync { bytes } => Some(Event::Modes(bytes)),
        ServerMsg::Notice { text } => Some(Event::Notice(text)),
        ServerMsg::DesktopNotice { title, body } => Some(Event::Desktop { title, body }),
        ServerMsg::PaneInputResult(r) => r
            .result
            .err()
            .map(|why| Event::Notice(format!("send to pane {} failed: {why}", r.pane_id))),
        ServerMsg::Bye { reason } => Some(Event::Closed(reason)),
        ServerMsg::AgentLaunch(u) => Some(Event::Launch(u)),
        ServerMsg::PeekBody { name, lines, .. } => Some(Event::Peek { name, lines }),
        ServerMsg::ChangesDir {
            agent, dir, why, ..
        } => Some(Event::ChangesDir { agent, dir, why }),
        _ => None,
    }
}

/// Why an attach or a write failed. Each variant's text is what the window
/// shows and what `--probe` prints.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error(transparent)]
    Gateway(#[from] fno::app_api::gateway_dial::DialError),
    #[error("{0}")]
    Session(String),
    #[error(transparent)]
    TooOld(#[from] ServerTooOld),
    #[error("cannot connect to session socket {}: {source}\n  is the mux server running? start one with `fno mux`.", path.display())]
    Connect {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{what} failed: {source}")]
    Io {
        what: &'static str,
        source: std::io::Error,
    },
    #[error("{what} failed: {source}")]
    Write {
        what: &'static str,
        source: ProtoError,
    },
    #[error("this link only watches the remote host")]
    Watching,
    #[error("the socket writer lock was poisoned")]
    Poisoned,
    #[error("no layout arrived within the warm budget")]
    NoLayout,
    #[error("{0}")]
    Closed(String),
}

/// Connect and send `Attach`. `rows`/`cols` (0, 0) attach as an observer,
/// which never resizes a pane: the probe uses that so it cannot disturb the
/// user's layout.
fn attach(session: &str, rows: u16, cols: u16) -> Result<UnixStream, LinkError> {
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    Target::Local {
        session: session.into(),
    }
    .open(&ClientMsg::Attach {
        proto: PROTO_VERSION,
        build: BUILD_VERSION.into(),
        rows,
        cols,
        cwd,
    })
}

/// A live attach. Every write goes through the one locked stream.
#[derive(Clone)]
pub struct Link {
    writer: Arc<Mutex<UnixStream>>,
    watching: bool,
}

fn read_remote_layout(stream: &mut UnixStream, host: &str) -> Result<Vec<Event>, LinkError> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut initial = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LinkError::NoLayout);
        }
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|source| LinkError::Io {
                what: "layout deadline",
                source,
            })?;
        let msg =
            proto::read_msg_sync::<_, ServerMsg>(stream).map_err(|source| LinkError::Write {
                what: "first layout",
                source,
            })?;
        let layout = if let ServerMsg::Layout { proto, .. } = &msg {
            check_server_wire(host, *proto, MIN_SERVER_PROTO)?;
            true
        } else {
            false
        };
        match to_event(msg) {
            Some(Event::Closed(reason)) => return Err(LinkError::Closed(reason)),
            Some(event) => initial.push(event),
            None => {}
        }
        if layout {
            stream
                .set_read_timeout(None)
                .map_err(|source| LinkError::Io {
                    what: "layout deadline",
                    source,
                })?;
            return Ok(initial);
        }
    }
}

impl LinkError {
    pub fn retryable(&self) -> bool {
        match self {
            Self::TooOld(_) | Self::Session(_) | Self::Watching => false,
            Self::Gateway(error) => error.retryable(),
            _ => true,
        }
    }
}

impl Link {
    /// Attach with the window's content size and start the reader thread.
    pub fn connect(
        session: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(Link, UnboundedReceiver<Event>), LinkError> {
        Self::connect_target(
            &Target::Local {
                session: session.into(),
            },
            rows,
            cols,
        )
    }

    pub fn connect_target(
        target: &Target,
        rows: u16,
        cols: u16,
    ) -> Result<(Link, UnboundedReceiver<Event>), LinkError> {
        let mut stream = if target.remote_name().is_some() {
            target.open(&ClientMsg::Attach {
                proto: PROTO_VERSION,
                build: BUILD_VERSION.into(),
                rows: 0,
                cols: 0,
                cwd: String::new(),
            })?
        } else {
            attach(target.session(), rows, cols)?
        };
        let initial = if let Some(host) = target.remote_name() {
            read_remote_layout(&mut stream, host)?
        } else {
            Vec::new()
        };
        let reader = stream.try_clone().map_err(|source| LinkError::Io {
            what: "socket clone",
            source,
        })?;
        let (tx, rx) = unbounded_channel();
        for event in initial {
            drop(tx.send(event));
        }
        std::thread::Builder::new()
            .name("fno-app-reader".into())
            .spawn(move || read_loop(reader, tx))
            .map_err(|source| LinkError::Io {
                what: "reader thread start",
                source,
            })?;
        Ok((
            Link {
                writer: Arc::new(Mutex::new(stream)),
                watching: target.remote_name().is_some(),
            },
            rx,
        ))
    }

    /// A link over a stream the test holds the other end of: no attach
    /// and no reader thread.
    #[cfg(test)]
    pub fn over(stream: UnixStream) -> Link {
        Link {
            writer: Arc::new(Mutex::new(stream)),
            watching: false,
        }
    }

    pub fn close(&self) {
        if let Ok(stream) = self.writer.lock() {
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
    }

    pub fn send(&self, msg: &ClientMsg) -> Result<(), LinkError> {
        if self.watching {
            match msg {
                ClientMsg::Observe(_) | ClientMsg::Detach => {}
                ClientMsg::Resize { .. } | ClientMsg::PaneInset { .. } => return Ok(()),
                _ => return Err(LinkError::Watching),
            }
        }
        let mut w = self.writer.lock().map_err(|_| LinkError::Poisoned)?;
        proto::write_msg_sync(&mut *w, msg).map_err(|source| LinkError::Write {
            what: "write",
            source,
        })
    }
}

/// The link already connected and drained to the world's first layout:
/// what the shot path hands the root, so the one frame gpui paints
/// synchronously at open carries the world's data.
pub struct WarmedLink {
    /// The live link the root adopts.
    pub link: Link,
    /// Events drained before the layout (early frames and modes the
    /// root still applies).
    pub early: Vec<Event>,
    /// The stream from the layout onward.
    pub rest: UnboundedReceiver<Event>,
}

/// The seat a shot takes in the session it photographs, as the dims its
/// attach carries. The server reads `(0, 0)` as an observer and any other
/// pair as a client that may drive the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seat {
    /// The server births no squad for an observer, spawns it no shell, and
    /// drops every message of its that would touch a pane.
    Observer,
    /// The world's one driving client: its attach births the world's squad
    /// with a shell, which the overlay shots type into.
    Driver,
}

impl Seat {
    /// `Driver` only for a shot whose caller built the world the session
    /// runs in and tears it down after.
    pub fn for_shot(own_world: bool) -> Seat {
        if own_world {
            Seat::Driver
        } else {
            Seat::Observer
        }
    }

    /// The `(rows, cols)` the attach carries. A driver keeps the shot's old pair.
    pub fn dims(self) -> (u16, u16) {
        match self {
            Seat::Observer => (0, 0),
            Seat::Driver => (80, 24),
        }
    }
}

/// Connect in `seat` and poll until the first `Layout` arrives or `budget`
/// elapses. The reader thread fills the channel while the caller
/// sleeps between polls, so no event is lost.
pub fn connect_warmed(
    session: &str,
    budget: Duration,
    seat: Seat,
) -> Result<WarmedLink, LinkError> {
    let (rows, cols) = seat.dims();
    let (link, mut rx) = Link::connect(session, rows, cols)?;
    let deadline = std::time::Instant::now() + budget;
    let mut early = Vec::new();
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(LinkError::NoLayout);
        }
        match rx.try_recv() {
            Ok(Event::Layout(_)) => {
                return Ok(WarmedLink {
                    link,
                    early,
                    rest: rx,
                })
            }
            Ok(ev) => early.push(ev),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                return Err(LinkError::Closed("the world closed the link".into()));
            }
        }
    }
}

fn read_loop(mut stream: UnixStream, tx: UnboundedSender<Event>) {
    loop {
        let event = match proto::read_msg_sync::<_, ServerMsg>(&mut stream) {
            Ok(msg) => match to_event(msg) {
                Some(e) => e,
                None => continue,
            },
            Err(ProtoError::Closed) => Event::Closed("the mux server closed the connection".into()),
            Err(e) => Event::Closed(format!("read failed: {e}")),
        };
        let closed = matches!(event, Event::Closed(_));
        if tx.send(event).is_err() || closed {
            return;
        }
    }
}

/// `--probe`: attach as an observer, wait up to `budget` for a `Layout`
/// and a frame for each of its panes, print one line, and return the exit
/// code with the layout read. No window is opened.
pub fn probe(session: &str, budget: Duration) -> (i32, Option<Layout>) {
    probe_target(&Target::local(session), budget)
}

pub fn probe_target(target: &Target, budget: Duration) -> (i32, Option<Layout>) {
    let session = target.session();
    let mut stream = match target.open(&ClientMsg::Attach {
        proto: PROTO_VERSION,
        build: BUILD_VERSION.into(),
        rows: 0,
        cols: 0,
        cwd: String::new(),
    }) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("fno-app: {e}");
            return (1, None);
        }
    };
    let deadline = Instant::now() + budget;
    let mut layout: Option<Layout> = None;
    let mut frames: BTreeMap<u64, usize> = BTreeMap::new();
    let done = |layout: &Option<Layout>, frames: &BTreeMap<u64, usize>| {
        layout
            .as_ref()
            .is_some_and(|l| l.panes.iter().all(|(id, _)| frames.contains_key(id)))
    };
    let mut failure: Option<String> = None;
    while !done(&layout, &frames) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            failure = Some("timed out waiting for a frame from every pane".into());
            break;
        }
        let _ = stream.set_read_timeout(Some(left));
        match proto::read_msg_sync::<_, ServerMsg>(&mut stream) {
            Ok(msg) => {
                if target.remote_name().is_some() {
                    if let ServerMsg::Layout { proto, .. } = &msg {
                        if let Err(e) = check_server_wire(
                            target.remote_name().unwrap_or(session),
                            *proto,
                            MIN_SERVER_PROTO,
                        ) {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                }
                match to_event(msg) {
                    Some(Event::Layout(l)) => layout = Some(l),
                    Some(Event::Frame(id, _)) => *frames.entry(id).or_default() += 1,
                    Some(Event::Closed(reason)) => {
                        failure = Some(reason);
                        break;
                    }
                    _ => {}
                }
            }
            Err(ProtoError::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                failure = Some(format!("read failed: {e}"));
                break;
            }
        }
    }
    let _ = proto::write_msg_sync(&mut stream, &ClientMsg::Detach);
    let Some(layout) = layout else {
        eprintln!(
            "fno-app: no layout from session {session}: {}",
            failure.unwrap_or_default()
        );
        return (1, None);
    };
    let counted: usize = layout
        .panes
        .iter()
        .map(|(id, _)| frames.get(id).copied().unwrap_or(0))
        .sum();
    println!(
        "attached session={session} panes={} frames={counted}",
        layout.panes.len()
    );
    let code = match failure {
        Some(why) => {
            eprintln!("fno-app: {why}");
            1
        }
        None => 0,
    };
    (code, Some(layout))
}

#[cfg(test)]
mod launch_arm_tests {
    use super::*;
    use fno::proto::{AgentLaunchUpdate, LaunchState};

    #[test]
    fn launch_maps_with_its_reason_and_other_messages_map_as_before() {
        // AC3: a refusal rides Event::Launch with its reason intact.
        let update = AgentLaunchUpdate {
            request_id: 9,
            state: LaunchState::Refused {
                reason: "project path /gone does not exist".into(),
            },
        };
        // AC3: the refusal's reason rides intact.
        match to_event(ServerMsg::AgentLaunch(update.clone())) {
            Some(Event::Launch(u)) => assert_eq!(u, update),
            other => panic!("expected a launch event, got {other:?}"),
        }
        // AC4: a message the app mapped before still maps.
        match to_event(ServerMsg::Notice { text: "hi".into() }) {
            Some(Event::Notice(text)) => assert_eq!(text, "hi"),
            other => panic!("expected a notice event, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod seat_tests {
    use super::*;

    #[test]
    fn a_shot_drives_only_the_world_its_caller_built() {
        // The server births a squad and a shell for every attach but an
        // observer's, so these dims decide what a shot leaves behind.
        assert_eq!(Seat::for_shot(false), Seat::Observer);
        assert_eq!(Seat::Observer.dims(), (0, 0));
        assert_eq!(Seat::for_shot(true), Seat::Driver);
        assert_ne!(Seat::Driver.dims(), (0, 0));
    }
}

#[cfg(test)]
mod server_wire_tests {
    use super::*;

    #[test]
    fn server_wire_below_need_refuses() {
        let err =
            check_server_wire("main", Some(MIN_SERVER_PROTO - 1), MIN_SERVER_PROTO).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains(&format!("v{}", MIN_SERVER_PROTO - 1)),
            "{text}"
        );
        assert!(
            text.contains(&format!("v{MIN_SERVER_PROTO} or newer")),
            "{text}"
        );
        assert!(text.contains("fno restart --mux"), "{text}");
    }

    #[test]
    fn server_wire_missing_refuses() {
        let err = check_server_wire("main", None, MIN_SERVER_PROTO).unwrap_err();
        assert!(err.to_string().contains("predates the version stamp"));
    }

    #[test]
    fn server_wire_at_need_passes() {
        assert_eq!(
            check_server_wire("main", Some(MIN_SERVER_PROTO), MIN_SERVER_PROTO),
            Ok(())
        );
        assert_eq!(
            check_server_wire("main", Some(MIN_SERVER_PROTO + 5), MIN_SERVER_PROTO),
            Ok(())
        );
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    #[test]
    fn remote_watch_gate_keeps_link_open_without_writes() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let mut link = Link::over(stream);
        link.watching = true;
        assert!(matches!(
            link.send(&ClientMsg::Input(vec![b'x'])),
            Err(LinkError::Watching)
        ));
        link.send(&ClientMsg::Resize { rows: 20, cols: 80 })
            .unwrap();
        let mut byte = [0];
        assert!(std::io::Read::read(&mut peer, &mut byte).is_err());
        link.send(&ClientMsg::Detach).unwrap();
        assert!(matches!(
            proto::read_msg_sync::<_, ClientMsg>(&mut peer).unwrap(),
            ClientMsg::Detach
        ));
    }
}

#[cfg(test)]
mod remote_layout_tests {
    use super::*;
    #[test]
    fn remote_first_layout_enforces_wire_before_exposing_events() {
        for (wire, accepted) in [
            (serde_json::Value::Null, false),
            (130.into(), false),
            (131.into(), true),
        ] {
            let (mut client, mut server) = UnixStream::pair().unwrap();
            let message = serde_json::from_value::<ServerMsg>(serde_json::json!({
                "Layout": { "squads": [], "active_squad": 0, "panes": [], "focus": 0,
                "area": [20,80], "agents": [], "proto": wire }
            }));
            let layout = message.expect("layout fixture matches wire");
            proto::write_msg_sync(&mut server, &layout).unwrap();
            let result = read_remote_layout(&mut client, "test-host");
            assert_eq!(result.is_ok(), accepted);
            if !accepted {
                assert!(
                    matches!(result, Err(LinkError::TooOld(ServerTooOld { session, .. })) if session == "test-host")
                );
            }
        }
    }
}
