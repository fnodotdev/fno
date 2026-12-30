//! The session link contract: a client sees the same mux session over the
//! local Unix socket and over the remote gateway. Every scenario runs once
//! per transport against one real server and one real
//! `fno mux serve --gateway`, and asserts equal results. The security cases
//! at the end have only a gateway side.

// Test harness: these children are the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
mod common;

use std::time::{Duration, Instant};

use common::{spawn_server, FakeClient, Scratch, ServerProc};
use fno::proto::chat_event::{ChatEvent, SessionKey};
use fno::proto::session_link::{
    GatewayOpen, GatewayTarget, SessionLink, StreamLink, GATEWAY_PROTO,
};
use fno::proto::{
    AnchoredLayoutSpec, ClientMsg, Command, ControlCommand, Frame, LayoutBinding, LayoutSlot,
    LayoutTreeSpec, PaneTarget, ProtoError, ServerMsg, BUILD_VERSION, PROTO_VERSION,
};
use fno::serve::gateway_link::{GatewayLink, LinkError, PATH};
use fno::vt::frame_text;
use fno_agent::paths::AgentsHome;
use fno_agent::protocol::{Request, Response};
use fno_agent::remote::audit::{Entry, Outcome};
use fno_agent::remote::channel::{self, ChannelError, Keypair};
use fno_agent::remote::door::{self, DoorStatus};
use fno_agent::remote::grant::{Capability, Grant};
use fno_agent::remote::pairing::{self, Endpoint};
use tokio::net::{TcpStream, UnixStream};
use tokio::time::timeout;

const CHAT: &str = "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d";
const PATIENCE: Duration = Duration::from_secs(30);

/// One mux server with a live terminal on it, and one gateway.
struct World {
    // Drop order: the children go before the scratch that holds their files.
    term: FakeClient,
    pane: u64,
    _gateway: ServerProc,
    _server: ServerProc,
    port: u16,
    home: AgentsHome,
    scratch: Scratch,
}

impl World {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let claude = scratch.0.join("home/.claude");
        let project = claude.join("projects/-repo");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{CHAT}.jsonl")),
            concat!(
                r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"hello"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","content":[{"type":"text","text":"hi"}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let claude = claude.to_string_lossy().into_owned();
        let server = spawn_server(
            &scratch.main_sock(),
            &[("SHELL", "/bin/sh"), ("CLAUDE_CONFIG_DIR", &claude)],
        );
        let mut term = FakeClient::attach(&scratch.main_sock(), 24, 80, &scratch.home_cwd());
        let pane = term
            .wait_layout(20, "a pane", |l| !l.panes.is_empty())
            .focus;
        term.wait_prompt(pane);

        let home = AgentsHome::at(scratch.0.join("iso-agents"));
        let log = std::fs::File::create(scratch.0.join("gateway.log")).unwrap();
        let gateway = scratch
            .command()
            .args(["mux", "serve", "--gateway", "--port", "0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let gateway = ServerProc(gateway);
        let until = Instant::now() + PATIENCE;
        let port = loop {
            let beat = std::fs::read(door::gateway_status_path(&home))
                .ok()
                .and_then(|b| serde_json::from_slice::<DoorStatus>(&b).ok());
            if let Some(beat) = beat {
                assert_eq!(beat.state, "running");
                break beat.port;
            }
            assert!(
                Instant::now() < until,
                "no gateway beat; its log: {}",
                std::fs::read_to_string(scratch.0.join("gateway.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        Self {
            term,
            pane,
            _gateway: gateway,
            _server: server,
            port,
            home,
            scratch,
        }
    }

    /// A device holding a fresh offer for `scope`. Its first open pairs it.
    fn device(&self, scope: &str) -> Device {
        self.device_capable(scope, vec![Capability::Observe])
    }

    /// A device paired with every capability the store knows (AC10): proves
    /// a refusal is structural, not a missing grant.
    fn device_every_capability(&self, scope: &str) -> Device {
        self.device_capable(scope, Capability::ALL.to_vec())
    }

    fn device_capable(&self, scope: &str, capabilities: Vec<Capability>) -> Device {
        let grant = Grant {
            capabilities,
            scopes: vec![scope.parse().unwrap()],
        };
        let at = Endpoint {
            host: "mac.tail1.ts.net",
            port: 443,
            gateway: Some((PATH, grant)),
        };
        let ticket = pairing::new_offer(&self.home, at, 600, pairing::now_unix()).unwrap();
        let offer = pairing::parse_offer(&ticket.url).unwrap();
        let key = channel::generate_keypair().unwrap();
        let id = pairing::device_id(&key.public);
        assert!(matches!(
            pairing::prepare(&self.home, &key.public, &offer.claim("test")).unwrap(),
            pairing::Admission::Pending { .. }
        ));
        assert!(pairing::record_code(&self.home, &ticket.offer, &id, 0, "123456").unwrap());
        assert!(pairing::confirm(&self.home, &ticket.offer, &id, "123456").unwrap());
        Device {
            port: self.port,
            key,
            gateway: offer.daemon_public,
            claim: offer.claim("test"),
        }
    }

    async fn unix(&self, first: &ClientMsg) -> StreamLink<UnixStream> {
        let mut link = StreamLink(UnixStream::connect(self.scratch.main_sock()).await.unwrap());
        link.send(first).await.unwrap();
        link
    }

    fn audit(&self) -> Vec<Entry> {
        std::fs::read_to_string(self.home.remote_audit_jsonl())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn refusals(&self, action: &str) -> Vec<Entry> {
        let mut rows = self.audit();
        rows.retain(|r| r.action == action && r.result == Outcome::Refused);
        rows
    }
}

struct Device {
    port: u16,
    key: Keypair,
    gateway: [u8; 32],
    claim: Vec<u8>,
}

impl Device {
    async fn open(&self, target: GatewayTarget) -> Result<GatewayLink<TcpStream>, LinkError> {
        let hello = GatewayOpen {
            proto: GATEWAY_PROTO,
            build: BUILD_VERSION.into(),
            target,
        };
        self.open_as(&hello).await
    }

    async fn open_as(&self, hello: &GatewayOpen) -> Result<GatewayLink<TcpStream>, LinkError> {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let uri = format!("ws://127.0.0.1:{}/", self.port);
        let open = GatewayLink::open_as(stream, &uri, &self.key, &self.gateway, &self.claim, hello);
        timeout(PATIENCE, open).await.expect("the gateway answers")
    }

    async fn mux(&self, first: &ClientMsg) -> GatewayLink<TcpStream> {
        self.open(mux(first)).await.unwrap()
    }

    async fn refusal(&self, target: GatewayTarget) -> String {
        match self.open(target).await {
            Err(LinkError::Refused(reason)) => reason,
            Err(e) => panic!("expected a refusal, got {e}"),
            Ok(_) => panic!("expected a refusal, got a session"),
        }
    }
}

fn mux(first: &ClientMsg) -> GatewayTarget {
    GatewayTarget::Mux {
        session: "main".into(),
        first: Box::new(first.clone()),
    }
}

fn attach(proto: u32, rows: u16, cols: u16, cwd: String) -> ClientMsg {
    ClientMsg::Attach {
        proto,
        build: BUILD_VERSION.into(),
        rows,
        cols,
        cwd,
    }
}

fn tail(proto: u32, from_seq: u64) -> ClientMsg {
    ClientMsg::ChatTail {
        proto,
        build: BUILD_VERSION.into(),
        session: SessionKey {
            harness: "claude".into(),
            session_id: CHAT.into(),
            subagent: None,
        },
        from_seq,
    }
}

/// Read until `want` yields.
async fn read<L: SessionLink, T>(
    link: &mut L,
    what: &str,
    mut want: impl FnMut(ServerMsg) -> Option<T>,
) -> T {
    let reading = async {
        loop {
            match link.recv().await {
                Ok(msg) => {
                    if let Some(got) = want(msg) {
                        return got;
                    }
                }
                Err(e) => panic!("the link closed before {what}: {e}"),
            }
        }
    };
    timeout(PATIENCE, reading)
        .await
        .unwrap_or_else(|_| panic!("never saw {what}"))
}

/// What a watcher sees first: the layout's shape and the pane's frame.
async fn first_look<L: SessionLink>(link: &mut L, pane: u64) -> (serde_json::Value, Frame) {
    let mut layout = None;
    let mut frame = None;
    read(link, "a layout and a frame", |msg| {
        match msg {
            ServerMsg::Layout {
                squads,
                active_squad,
                panes,
                focus,
                area,
                proto,
                ..
            } => {
                layout = Some(serde_json::json!([
                    squads,
                    active_squad,
                    panes,
                    focus,
                    area,
                    proto
                ]))
            }
            ServerMsg::Frame { pane_id, frame: f } if pane_id == pane => frame = Some(f),
            _ => {}
        }
        Some((layout.clone()?, frame.clone()?))
    })
    .await
}

async fn events<L: SessionLink>(link: &mut L, count: usize) -> Vec<ChatEvent> {
    let mut got = Vec::new();
    read(link, "the chat events", |msg| {
        if let ServerMsg::ChatEvents { events, .. } = msg {
            got.extend(events);
        }
        (got.len() >= count).then(|| std::mem::take(&mut got))
    })
    .await
}

async fn bye<L: SessionLink>(link: &mut L) -> String {
    read(link, "a bye", |msg| match msg {
        ServerMsg::Bye { reason } => Some(reason),
        _ => None,
    })
    .await
}

// Attach, first layout, frames and a reconnect: both transports show one
// session. The device asks for a 50x190 screen, and no pane takes that size.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_links_watch_one_session_and_resize_nothing() {
    let mut w = World::new("link-attach");
    w.term.input(b"echo link-ok\r");
    w.term.wait_pane_text(20, w.pane, |t| t.contains("link-ok"));
    w.term.pump(Duration::from_secs(1));
    let (rows, cols) = w
        .term
        .frames
        .get(&w.pane)
        .map(|f| (f.rows, f.cols))
        .unwrap();
    let cwd = w.scratch.home_cwd();
    let device = w.device("*");

    let mut looks = Vec::new();
    for _connect in 0..2 {
        let mut unix = w.unix(&attach(PROTO_VERSION, 0, 0, cwd.clone())).await;
        looks.push(first_look(&mut unix, w.pane).await);
        let asked = attach(PROTO_VERSION, 50, 190, cwd.clone());
        let mut remote = device.mux(&asked).await;
        looks.push(first_look(&mut remote, w.pane).await);
    }
    let (layout, frame) = looks.first().unwrap();
    for (n, (l, f)) in looks.iter().enumerate() {
        assert_eq!(l, layout, "look {n}");
        assert_eq!(frame_text(f), frame_text(frame), "look {n}");
        assert_eq!((f.rows, f.cols), (rows, cols), "look {n}");
    }
    assert!(frame_text(frame).contains("link-ok"));
}

// A chat tail resumes at the sequence the client names, with the same
// events on both transports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_links_resume_a_chat_from_the_same_sequence() {
    let w = World::new("link-chat");
    let device = w.device("*");
    let from = tail(PROTO_VERSION, 0);
    let all = events(&mut w.unix(&from).await, 4).await;
    assert_eq!(all, events(&mut device.mux(&from).await, 4).await);

    let held = all.get(1).unwrap().seq;
    let resume = tail(PROTO_VERSION, held + 1);
    let rest = events(&mut w.unix(&resume).await, 2).await;
    assert!(rest.iter().all(|e| e.seq > held), "{rest:?}");
    assert_eq!(rest, events(&mut device.mux(&resume).await, 2).await);
}

// A client below the mux floor reads the server's own refusal on either
// transport, and a hello below the gateway floor names both versions too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_links_refuse_an_old_client_with_both_versions() {
    let w = World::new("link-version");
    let device = w.device("*");
    for old in [attach(1, 0, 0, w.scratch.home_cwd()), tail(1, 0)] {
        let local = bye(&mut w.unix(&old).await).await;
        assert!(
            local.contains("speaks v1,") && local.contains(&format!("speaks v{PROTO_VERSION}")),
            "{local}"
        );
        assert_eq!(local, bye(&mut device.mux(&old).await).await);
    }
    let hello = GatewayOpen {
        proto: 0,
        build: "0.0.1".into(),
        target: GatewayTarget::Daemon,
    };
    match device.open_as(&hello).await {
        Err(LinkError::Refused(reason)) => assert!(
            reason.contains("speaks v0,") && reason.contains(&format!("speaks v{GATEWAY_PROTO}")),
            "{reason}"
        ),
        Err(e) => panic!("expected a refusal, got {e}"),
        Ok(_) => panic!("an old hello opened a session"),
    }
}

// A watcher's writes reach no pane on either transport. The gateway also
// answers each one and records the capability it lacks, and the session
// goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neither_link_lets_a_watcher_write() {
    let mut w = World::new("link-write");
    let watch = attach(PROTO_VERSION, 0, 0, w.scratch.home_cwd());
    let typed = ClientMsg::Input(b"echo leaked\r".to_vec());

    let mut unix = w.unix(&watch).await;
    first_look(&mut unix, w.pane).await;
    unix.send(&typed).await.unwrap();

    let device = w.device("*");
    let mut remote = device.mux(&watch).await;
    first_look(&mut remote, w.pane).await;
    let writes = [
        (typed, Capability::Terminal),
        (ClientMsg::Command(Command::ClosePane), Capability::Terminal),
        (ClientMsg::KillServer, Capability::Terminal),
        (ClientMsg::DraftHint { pane: w.pane }, Capability::Message),
        (
            ClientMsg::DispatchNext { account: None },
            Capability::Launch,
        ),
    ];
    for (msg, needs) in &writes {
        remote.send(msg).await.unwrap();
        let reason = read(&mut remote, "a refusal", |msg| match msg {
            ServerMsg::Err { msg, .. } => Some(msg),
            _ => None,
        })
        .await;
        assert!(reason.contains(needs.word()), "{reason}");
    }
    let recorded: Vec<_> = w.refusals("send").iter().map(|r| r.capability).collect();
    let expected: Vec<_> = writes.iter().map(|(_, needs)| Some(*needs)).collect();
    assert_eq!(recorded, expected);

    // The pane is still there, still takes the terminal's keys, and never
    // saw the watchers'.
    w.term.input(b"echo still-here\r");
    let text = w
        .term
        .wait_pane_text(20, w.pane, |t| t.contains("still-here"));
    assert!(!text.contains("leaked"), "{text}");
}

// AC10-ERR: a paired device holding EVERY capability still cannot graft a
// layout. The gateway opens a session with Attach or ChatTail only; a later
// Control message falls into route()'s one unforwarded bucket, so the
// refusal is structural, never a missing grant, and the layout never moves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pack_layout_graft_refuses_even_a_device_with_every_capability() {
    let w = World::new("link-layout-graft");
    let watch = attach(PROTO_VERSION, 0, 0, w.scratch.home_cwd());
    let device = w.device_every_capability("*");
    let mut remote = device.mux(&watch).await;
    first_look(&mut remote, w.pane).await;

    let spec = AnchoredLayoutSpec {
        version: 1,
        tree: LayoutTreeSpec::Slot("a".into()),
        slots: vec![LayoutSlot::new("a".into(), LayoutBinding::Shell)],
    };
    let graft = ClientMsg::Control {
        proto: PROTO_VERSION,
        build: BUILD_VERSION.into(),
        command: ControlCommand::LayoutGraft {
            squad: PaneTarget::CurrentRoute,
            anchor: w.pane,
            spec,
            focus: false,
        },
    };
    remote.send(&graft).await.unwrap();
    let reason = read(&mut remote, "a refusal", |msg| match msg {
        ServerMsg::Err { msg, .. } => Some(msg),
        _ => None,
    })
    .await;
    assert!(reason.contains(Capability::Terminal.word()), "{reason}");
    assert!(
        reason.contains("carries no"),
        "a device with every capability must be refused for lacking none: {reason}"
    );

    let recorded = w.refusals("send");
    assert!(
        recorded
            .iter()
            .any(|r| r.capability == Some(Capability::Terminal)),
        "{recorded:?}"
    );
}

// Nothing opens for a key nobody paired, or outside a device's scope, and
// each refusal is on the audit trail. A scoped device still gets its own
// session, without the rest of the machine's rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_gateway_refuses_strangers_and_narrow_scopes() {
    let w = World::new("link-scope");
    let watch = attach(PROTO_VERSION, 0, 0, w.scratch.home_cwd());

    let mut stranger = w.device("*");
    stranger.key = channel::generate_keypair().unwrap();
    stranger.claim.clear();
    match stranger.open(mux(&watch)).await {
        Err(LinkError::Channel(ChannelError::Refused(reason))) => {
            assert!(reason.contains("not paired"), "{reason}")
        }
        Err(e) => panic!("expected a refused handshake, got {e}"),
        Ok(_) => panic!("a stranger opened a session"),
    }
    assert_eq!(w.refusals("handshake").len(), 1);

    let elsewhere = w.device("session:work");
    let targets = [
        mux(&watch),
        mux(&tail(PROTO_VERSION, 0)),
        GatewayTarget::Daemon,
        GatewayTarget::Hq,
    ];
    for target in targets.clone() {
        let reason = elsewhere.refusal(target).await;
        assert!(reason.contains("outside this device's scope"), "{reason}");
    }
    let reasons = w.refusals("open");
    assert_eq!(reasons.len(), targets.len());
    assert!(reasons
        .iter()
        .all(|r| r.capability == Some(Capability::Observe) && r.target.is_some()));

    let here = w.device("session:main");
    let mut link = here.mux(&watch).await;
    let (agents, backlog) = read(&mut link, "a layout", |msg| match msg {
        ServerMsg::Layout {
            agents, backlog, ..
        } => Some((agents, backlog)),
        _ => None,
    })
    .await;
    assert!(agents.iter().all(|a| a.pane_id.is_some()), "{agents:?}");
    assert!(backlog.is_empty());

    // The registry places the chat in this session and this folder.
    let folder = w.scratch.home_cwd();
    let row = serde_json::json!({
        "name": "chatty", "harness": "claude", "harness_session_id": CHAT,
        "cwd": folder, "status": "live",
        "mux": {"session": "main", "pane_id": w.pane},
    });
    let registry = serde_json::json!({"schema_version": 6, "agents": [row]});
    std::fs::write(w.home.registry_json(), registry.to_string()).unwrap();
    let chat = tail(PROTO_VERSION, 0);
    for scope in [String::from("session:main"), format!("folder:{folder}")] {
        let got = events(&mut w.device(&scope).mux(&chat).await, 4).await;
        assert_eq!(got.len(), 4, "{scope}");
    }
    let beside = w.device(&format!("folder:{folder}-other"));
    let reason = beside.refusal(mux(&chat)).await;
    assert!(reason.contains("outside this device's scope"), "{reason}");

    let no_such = GatewayTarget::Mux {
        session: "../main".into(),
        first: Box::new(watch),
    };
    let whole = w.device("*");
    assert!(whole.refusal(no_such).await.contains("not a mux session"));
}

// The machine-wide reads: the daemon's own allow list answers, and HQ is a
// read-only model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_machine_device_reads_the_fleet_and_hq() {
    let w = World::new("link-reads");
    let device = w.device("*");
    let mut fleet = device.open(GatewayTarget::Daemon).await.unwrap();
    // The world runs no daemon, so an allowed method reaches the forward and
    // names that; a method off the list never does.
    for (method, says) in [
        ("agent.list", door::DAEMON_DOWN),
        ("agent.spawn", "not on the remote allow list"),
    ] {
        let request = Request::new(1, method, serde_json::json!({}));
        let body = serde_json::to_vec(&request).unwrap();
        let resp: Response = serde_json::from_slice(&fleet.call(&body).await.unwrap()).unwrap();
        let error = resp.error().map(|e| e.message.clone()).unwrap_or_default();
        assert!(error.contains(says), "{method}: {error}");
    }
    assert_eq!(w.refusals("request").len(), 1);

    let mut hq = device.open(GatewayTarget::Hq).await.unwrap();
    let body = timeout(Duration::from_secs(120), hq.call(b"{}"))
        .await
        .expect("HQ answers")
        .unwrap();
    let model: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(model.pointer("/writable"), Some(&false.into()), "{model}");
}

// A revoke ends a session whose device sends nothing, and the listener
// binds loopback only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_ends_a_silent_session_and_the_bind_stays_loopback() {
    let w = World::new("link-revoke");
    let watch = attach(PROTO_VERSION, 0, 0, w.scratch.home_cwd());
    let device = w.device("*");
    let mut link = device.mux(&watch).await;
    first_look(&mut link, w.pane).await;

    let id = pairing::device_id(&device.key.public);
    assert!(pairing::revoke(&w.home, &id, pairing::now_unix()).unwrap());
    let revoked = Instant::now();
    let ended = async {
        loop {
            match link.recv().await {
                Ok(ServerMsg::Bye { reason }) => return reason,
                Ok(_) => {}
                Err(ProtoError::Closed) => return "closed".into(),
                Err(e) => panic!("the session broke: {e}"),
            }
        }
    };
    let reason: String = timeout(PATIENCE, ended).await.expect("the session ends");
    assert!(reason.contains("revoked") || reason == "closed", "{reason}");
    // Five seconds is the promise; the rest is a loaded runner.
    assert!(revoked.elapsed() < Duration::from_secs(15));
    assert_eq!(w.refusals("session").len(), 1);
    assert!(matches!(
        device.open(mux(&watch)).await,
        Err(LinkError::Channel(ChannelError::Refused(_)))
    ));

    let out = w
        .scratch
        .command()
        .args([
            "mux",
            "serve",
            "--gateway",
            "--bind",
            "0.0.0.0",
            "--port",
            "0",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("loopback only"), "{said}");
}
