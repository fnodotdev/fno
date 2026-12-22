//! Device acts use the real gateway; only the mail executable is a counting boundary.
#![allow(clippy::disallowed_methods)]
mod common;
use common::{spawn_server, FakeClient, Scratch, ServerProc};
use fno::proto::session_link::{
    ActReceipt, ActReply, ActRequest, GatewayAct, GatewayTarget, RemoteLaunch, SessionLink,
};
use fno::serve::gateway_link::{GatewayLink, PATH};
use fno_agent::paths::AgentsHome;
use fno_agent::remote::{
    audit::{Entry, Outcome},
    channel::{self, Keypair},
    door::{self, DoorStatus},
    grant::{Capability, Grant},
    pairing::{self, Endpoint},
};
use std::time::{Duration, Instant};
use tokio::{net::TcpStream, time::timeout};
const BOUND: Duration = Duration::from_secs(30);
struct World {
    _gateway: ServerProc,
    scratch: Scratch,
    home: AgentsHome,
    port: u16,
}
struct Device {
    key: Keypair,
    gateway: [u8; 32],
    claim: Vec<u8>,
}
impl World {
    fn new(tag: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new(tag);
        let script = scratch.0.join("mail");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$ACT_CALLS\"\nfor arg do last=$arg; done\ncase \"$last\" in signal) kill -TERM $$;; timeout) exec sleep 30;; esac\nif [ \"$last\" = inflight ]; then touch \"$ACT_STARTED\"; while [ ! -f \"$ACT_RELEASE\" ]; do sleep 0.05; done; fi\necho queued\nexit 14\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let original = std::fs::read_to_string(&script).unwrap();
        std::fs::write(&script, original.replacen("#!/bin/sh\n", concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" = needs ]; then cat \"$ACT_QUESTIONS\"; exit 0; fi\n",
            "if [ \"$ACT_TAG\" = act-launch ]; then printf '%s\\n' \"$@\" >> \"$ACT_CALLS\"; cat >/dev/null; echo '{\"name\":\"remote-worker\",\"short_id\":\"ab12cd34\",\"status\":\"live\"}'; exit 0; fi\n",
            "if [ \"$1\" = stop ] || [ \"$1\" = ask ]; then printf '%s\\n' \"$@\" >> \"$ACT_CALLS\"; echo done; exit 0; fi\n"
        ), 1)).unwrap();
        std::fs::write(scratch.0.join("items.json"), r#"{"items":[{"id":"q-permission","kind":"question","subject":"worker permission ask request","title":"permission","state":"open","options":[{"n":1,"text":"allow_once"},{"n":2,"text":"allow_always"},{"n":3,"text":"deny"}],"asker":{"handle":"worker","harness":"claude","session_id":"s1"}}]}"#).unwrap();
        let home = AgentsHome::at(scratch.0.join("iso-agents"));
        let log = std::fs::File::create(scratch.0.join("gateway.log")).unwrap();
        let gateway = ServerProc(
            scratch
                .command()
                .args(["mux", "serve", "--gateway", "--port", "0"])
                .env(
                    "FNO_BIN",
                    if tag == "act-answer" {
                        std::path::PathBuf::from(env!("CARGO_BIN_EXE_fno"))
                    } else {
                        script.clone()
                    },
                )
                .env("ACT_TAG", tag)
                .env("ACT_QUESTIONS", scratch.0.join("items.json"))
                .env("ACT_CALLS", scratch.0.join("calls"))
                .env("ACT_STARTED", scratch.0.join("started"))
                .env("ACT_RELEASE", scratch.0.join("release"))
                .env(
                    "FNO_AGENT_BIN",
                    if tag == "act-stop" || tag.starts_with("act-approve") {
                        script
                    } else {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../fno-agent/target/debug/fno-agent")
                    },
                )
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + BOUND;
        let port = loop {
            if let Ok(bytes) = std::fs::read(door::gateway_status_path(&home)) {
                if let Ok(status) = serde_json::from_slice::<DoorStatus>(&bytes) {
                    break status.port;
                }
            }
            assert!(Instant::now() < until, "gateway did not start");
            std::thread::sleep(Duration::from_millis(50));
        };
        Self {
            _gateway: gateway,
            scratch,
            home,
            port,
        }
    }
    fn device(&self, capabilities: Vec<Capability>, scope: &str) -> Device {
        let grant = Grant {
            capabilities,
            scopes: vec![scope.parse().unwrap()],
        };
        let ticket = pairing::new_offer(
            &self.home,
            Endpoint {
                host: "test.tail.ts.net",
                port: 443,
                gateway: Some((PATH, grant)),
            },
            600,
            pairing::now_unix(),
        )
        .unwrap();
        let offer = pairing::parse_offer(&ticket.url).unwrap();
        let key = channel::generate_keypair().unwrap();
        let id = pairing::device_id(&key.public);
        pairing::prepare(&self.home, &key.public, &offer.claim("test")).unwrap();
        assert!(pairing::record_code(&self.home, &ticket.offer, &id, 0, "123456").unwrap());
        assert!(pairing::confirm(&self.home, &ticket.offer, &id, "123456").unwrap());
        Device {
            key,
            gateway: offer.daemon_public,
            claim: offer.claim("test"),
        }
    }
    async fn open(&self, d: &Device) -> GatewayLink<TcpStream> {
        self.open_target(d, GatewayTarget::Act).await
    }
    async fn open_target(&self, d: &Device, target: GatewayTarget) -> GatewayLink<TcpStream> {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        timeout(
            BOUND,
            GatewayLink::open(
                stream,
                &format!("ws://127.0.0.1:{}/", self.port),
                &d.key,
                &d.gateway,
                &d.claim,
                target,
            ),
        )
        .await
        .unwrap()
        .unwrap()
    }
}
fn message() -> ActRequest {
    ActRequest {
        id: "message-1".into(),
        act: GatewayAct::Message {
            harness: "claude".into(),
            session: "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d".into(),
            text: "private-text".into(),
        },
    }
}
#[tokio::test]
async fn message_allowed() {
    let w = World::new("act-message");
    let d = w.device(vec![Capability::Message], "*");
    let req = message();
    let mut ch = w.open(&d).await;
    let reply = ch.act(&req).await.unwrap();
    assert!(matches!(
        &reply,
        ActReply::Done {
            receipt: ActReceipt::Queued(_)
        }
    ));
    drop(ch);
    let mut ch = w.open(&d).await;
    assert_eq!(ch.act(&req).await.unwrap(), reply);
    let calls = std::fs::read_to_string(w.scratch.0.join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|s| *s == "send").count(), 1);
    let sender = format!("device-{}", pairing::device_id(&d.key.public));
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "agents",
            "mail",
            "send",
            "--from-name",
            sender.as_str(),
            "--",
            "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d",
            "private-text",
        ]
    );
    let mut changed = req;
    changed.act = GatewayAct::Message {
        harness: "claude".into(),
        session: "other".into(),
        text: "changed".into(),
    };
    assert!(matches!(
        ch.act(&changed).await.unwrap(),
        ActReply::Refused { .. }
    ));
    assert!(!std::fs::read_to_string(w.home.remote_audit_jsonl())
        .unwrap()
        .contains("private-text"));
    let mut crashed = message();
    crashed.id = "crashed".into();
    fno_agent::remote::ledger::begin(
        &w.home,
        &pairing::device_id(&d.key.public),
        &crashed.id,
        &crashed.act,
        pairing::now_unix(),
    )
    .unwrap();
    assert_eq!(ch.act(&crashed).await.unwrap(), ActReply::Unknown);
    for outcome in ["signal", "timeout"] {
        let mut uncertain = message();
        uncertain.id = outcome.into();
        if let GatewayAct::Message { text, .. } = &mut uncertain.act {
            *text = outcome.into();
        }
        assert_eq!(
            timeout(BOUND, ch.act(&uncertain)).await.unwrap().unwrap(),
            ActReply::Unknown
        );
        drop(ch);
        ch = w.open(&d).await;
        assert_eq!(ch.act(&uncertain).await.unwrap(), ActReply::Unknown);
        let calls = std::fs::read_to_string(w.scratch.0.join("calls")).unwrap();
        assert_eq!(calls.lines().filter(|s| *s == outcome).count(), 1);
    }
    pairing::revoke(
        &w.home,
        &pairing::device_id(&d.key.public),
        pairing::now_unix(),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(5500)).await;
    assert!(timeout(Duration::from_secs(2), ch.act(&message()))
        .await
        .unwrap()
        .is_err());
}
#[tokio::test]
async fn message_refused() {
    let w = World::new("act-denied-message");
    for (caps, scope) in [(vec![], "*"), (vec![Capability::Message], "session:other")] {
        let d = w.device(caps, scope);
        let mut ch = w.open(&d).await;
        assert!(matches!(
            ch.act(&message()).await.unwrap(),
            ActReply::Refused { .. }
        ));
    }
    assert!(!w.scratch.0.join("calls").exists());
}
#[tokio::test]
async fn answer_refused() {
    let w = World::new("act-denied-answer");
    let d = w.device(vec![], "*");
    let mut ch = w.open(&d).await;
    let r = ch
        .act(&ActRequest {
            id: "a1".into(),
            act: GatewayAct::Answer {
                item: "q-test".into(),
                option: 2,
            },
        })
        .await
        .unwrap();
    assert!(matches!(r,ActReply::Refused{reason} if reason.contains("answer")));
}

#[tokio::test]
async fn answer_allowed() {
    let w = World::new("act-answer");
    let registry = serde_json::json!({"schema_version":6,"agents":[{"name":"worker","harness":"claude","harness_session_id":"s1","cwd":"/repo/fno","status":"live","mux":{"session":"main","pane_id":1}}]});
    fno_agent::registry_store::replace_document(&w.home.registry_json(), registry);
    let path = w.scratch.0.join("questions.jsonl");
    for (id, subject) in [
        ("q-act", "choose"),
        ("q-permission", "worker permission ask request"),
    ] {
        let row = serde_json::json!({"ts":"2026-12-22T00:00:00Z","type":"operator_question","source":"test","data":{"question_id":id,"subject":subject,"question":"pick one","ask":"pick one","session_id":"s1","context":{"harness":"claude"},"cwd":"/repo/fno","asker":"worker","node":"x-1","options":["a","b"]}});
        fno_agent::event_store::append_envelope(&path, &row.to_string(), None).unwrap();
    }
    let d = w.device(vec![Capability::Answer], "session:main");
    let mut ch = w.open(&d).await;
    let req = ActRequest {
        id: "answer-1".into(),
        act: GatewayAct::Answer {
            item: "q-act".into(),
            option: 2,
        },
    };
    let reply = ch.act(&req).await.unwrap();
    assert!(
        matches!(
            &reply,
            ActReply::Done {
                receipt: ActReceipt::Answered(_)
            }
        ),
        "reply: {reply:?}\ngateway: {}",
        std::fs::read_to_string(w.scratch.0.join("gateway.log")).unwrap()
    );
    let denied = ch
        .act(&ActRequest {
            id: "permission-1".into(),
            act: GatewayAct::Answer {
                item: "q-permission".into(),
                option: 2,
            },
        })
        .await
        .unwrap();
    assert!(matches!(denied,ActReply::Refused{reason} if reason.contains("permission")));
    let raw = fno_agent::event_store::journal_text(&path, &["attention_answer"]);
    #[derive(serde::Deserialize)]
    struct Answer {
        sink: String,
        device: String,
        option: u32,
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        data: Answer,
    }
    let mut rows = raw
        .lines()
        .map(|line| serde_json::from_str::<Envelope>(line).unwrap());
    let row = rows.next().expect("the allowed answer landed");
    assert!(rows.next().is_none(), "the permission ask wrote no answer");
    assert_eq!(row.data.sink, "remote");
    assert_eq!(row.data.device, pairing::device_id(&d.key.public));
    assert_eq!(row.data.option, 2);
    let close = serde_json::json!({"ts":"2026-12-22T00:01:00Z","type":"operator_question_closed","source":"test","data":{"question_id":"q-act","answer":"b"}});
    fno_agent::event_store::append_envelope(&path, &close.to_string(), None).unwrap();
    fno_agent::registry_store::replace_document(
        &w.home.registry_json(),
        serde_json::json!({"schema_version":6,"agents":[]}),
    );
    drop(ch);
    let mut ch = w.open(&d).await;
    assert_eq!(ch.act(&req).await.unwrap(), reply);
}

#[tokio::test]
async fn revoke_does_not_recall_an_act_inside_the_door() {
    let w = World::new("act-inflight");
    let d = w.device(vec![Capability::Message], "*");
    let mut ch = w.open(&d).await;
    let mut req = message();
    if let GatewayAct::Message { text, .. } = &mut req.act {
        *text = "inflight".into();
    }
    let task = tokio::spawn(async move { ch.act(&req).await });
    let until = Instant::now() + BOUND;
    while !w.scratch.0.join("started").exists() {
        assert!(Instant::now() < until, "mail did not enter door");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    pairing::revoke(
        &w.home,
        &pairing::device_id(&d.key.public),
        pairing::now_unix(),
    )
    .unwrap();
    std::fs::write(w.scratch.0.join("release"), "").unwrap();
    assert!(matches!(
        timeout(BOUND, task).await.unwrap().unwrap().unwrap(),
        ActReply::Done {
            receipt: ActReceipt::Queued(_)
        }
    ));
    let raw = std::fs::read_to_string(w.home.remote_audit_jsonl()).unwrap();
    assert!(raw
        .lines()
        .filter_map(|l| serde_json::from_str::<Entry>(l).ok())
        .any(|r| r.action == "act" && r.result == Outcome::Ok));
}

fn launch(w: &World) -> ActRequest {
    ActRequest {
        id: "launch-1".into(),
        act: GatewayAct::Launch(RemoteLaunch {
            folder: w.scratch.home_cwd(),
            harness: "codex".into(),
            model: Some("gpt-test".into()),
            effort: Some("high".into()),
            message: "seed-private".into(),
            worktree: false,
        }),
    }
}
#[tokio::test]
async fn launch_allowed() {
    let w = World::new("act-launch");
    let d = w.device(
        vec![Capability::Launch],
        &format!("folder:{}", w.scratch.home_cwd()),
    );
    let req = launch(&w);
    let mut ch = w.open(&d).await;
    let reply = ch.act(&req).await.unwrap();
    assert!(
        matches!(&reply, ActReply::Done { receipt: ActReceipt::Launched(name) } if name == "remote-worker"),
        "{reply:?}"
    );
    drop(ch);
    assert_eq!(w.open(&d).await.act(&req).await.unwrap(), reply);
    let calls = std::fs::read_to_string(w.scratch.0.join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|l| *l == "spawn").count(), 1);
    for forbidden in ["--force", "--permission-mode", "--name"] {
        assert!(!calls.lines().any(|l| l == forbidden));
    }
    assert!(!std::fs::read_to_string(w.home.remote_audit_jsonl())
        .unwrap()
        .contains("seed-private"));
}
#[tokio::test]
async fn launch_refused() {
    use std::os::unix::fs::symlink;
    let w = World::new("act-launch-refused");
    let d = w.device(vec![Capability::Observe], "*");
    let mut ch = w.open(&d).await;
    assert!(
        matches!(ch.act(&launch(&w)).await.unwrap(), ActReply::Refused { reason } if reason.contains("launch"))
    );
    let scoped = w.scratch.0.join("scope");
    std::fs::create_dir(&scoped).unwrap();
    symlink(w.scratch.0.join("home"), scoped.join("escape")).unwrap();
    let d = w.device(
        vec![Capability::Launch],
        &format!("folder:{}", scoped.display()),
    );
    let mut req = launch(&w);
    if let GatewayAct::Launch(l) = &mut req.act {
        l.folder = scoped.join("escape").to_string_lossy().into_owned();
    }
    assert!(
        matches!(w.open(&d).await.act(&req).await.unwrap(), ActReply::Refused { reason } if reason.contains("scope"))
    );
    assert!(!w.scratch.0.join("calls").exists());
    let d = w.device(vec![Capability::Launch], "*");
    let mut ch = w.open(&d).await;
    for field in ["id", "harness", "model", "effort", "session", "item"] {
        for bad in [
            String::new(),
            "-force".to_owned(),
            "has space".into(),
            "has\ncontrol".into(),
            "x".repeat(129),
        ] {
            let mut req = launch(&w);
            if field == "id" {
                req.id = bad;
            } else if field == "session" {
                req.act = GatewayAct::Stop {
                    harness: "codex".into(),
                    session: bad,
                };
            } else if field == "item" {
                req.act = GatewayAct::Approve {
                    item: bad,
                    option: 3,
                };
            } else if let GatewayAct::Launch(l) = &mut req.act {
                match field {
                    "harness" => l.harness = bad,
                    "model" => l.model = Some(bad),
                    _ => l.effort = Some(bad),
                }
            }
            assert!(
                matches!(ch.act(&req).await.unwrap(), ActReply::Refused { reason } if reason.starts_with("invalid")),
                "accepted {field}"
            );
        }
    }
    assert!(!w.scratch.0.join("calls").exists());
}
fn stop() -> ActRequest {
    ActRequest {
        id: "stop-1".into(),
        act: GatewayAct::Stop {
            harness: "claude".into(),
            session: "s1".into(),
        },
    }
}
#[tokio::test]
async fn stop_allowed() {
    let w = World::new("act-stop");
    fno_agent::registry_store::replace_document(
        &w.home.registry_json(),
        serde_json::json!({"schema_version":6,"agents":[{"name":"worker","harness":"claude","harness_session_id":"s1","cwd":w.scratch.home_cwd(),"status":"live"}]}),
    );
    let d = w.device(vec![Capability::Launch], "*");
    let reply = w.open(&d).await.act(&stop()).await.unwrap();
    assert!(
        matches!(
            reply,
            ActReply::Done {
                receipt: ActReceipt::Stopped(_)
            }
        ),
        "{reply:?}"
    );
    assert_eq!(
        std::fs::read_to_string(w.scratch.0.join("calls")).unwrap(),
        "stop\ns1\n"
    );
}
#[tokio::test]
async fn stop_refused() {
    let w = World::new("act-stop-refused");
    let d = w.device(vec![Capability::Observe], "*");
    assert!(
        matches!(w.open(&d).await.act(&stop()).await.unwrap(), ActReply::Refused { reason } if reason.contains("launch"))
    );
    assert!(!w.scratch.0.join("calls").exists());
}
fn approve(option: u32) -> ActRequest {
    ActRequest {
        id: format!("approve-{option}"),
        act: GatewayAct::Approve {
            item: "q-permission".into(),
            option,
        },
    }
}
#[tokio::test]
async fn approve_allowed() {
    let w = World::new("act-approve");
    let d = w.device(vec![Capability::Approve], "*");
    let reply = w.open(&d).await.act(&approve(3)).await.unwrap();
    assert!(
        matches!(
            reply,
            ActReply::Done {
                receipt: ActReceipt::Answered(_)
            }
        ),
        "{reply:?}"
    );
    assert_eq!(
        std::fs::read_to_string(w.scratch.0.join("calls")).unwrap(),
        "ask\ns1\n--answer\ndeny\n"
    );
}
#[tokio::test]
async fn approve_refused() {
    let w = World::new("act-approve-refused");
    let d = w.device(
        vec![
            Capability::Approve,
            Capability::Answer,
            Capability::Launch,
            Capability::Terminal,
            Capability::Observe,
        ],
        "*",
    );
    let identity = pairing::device_id(&d.key.public);
    let mut ch = w.open(&d).await;
    for option in [1, 2] {
        assert!(
            matches!(ch.act(&approve(option)).await.unwrap(), ActReply::Refused { reason } if reason.contains("only permits deny"))
        );
    }
    let d = w.device(vec![Capability::Answer], "*");
    assert!(
        matches!(w.open(&d).await.act(&approve(3)).await.unwrap(), ActReply::Refused { reason } if reason.contains("approve"))
    );
    assert!(!w.scratch.0.join("calls").exists());
    let audit = std::fs::read_to_string(w.home.remote_audit_jsonl()).unwrap();
    let denied: Vec<Entry> = audit
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|e: &Entry| e.reason.as_deref() == Some("remote thread approval only permits deny"))
        .collect();
    assert_eq!(denied.len(), 2);
    assert!(denied
        .iter()
        .all(|e| e.target.as_deref() == Some("q-permission")
            && e.device.as_deref() == Some(identity.as_str())));
}
fn mux_target() -> GatewayTarget {
    GatewayTarget::Mux {
        session: "main".into(),
        first: Box::new(fno::proto::ClientMsg::Attach {
            proto: fno::proto::PROTO_VERSION,
            build: fno::proto::BUILD_VERSION.into(),
            rows: 60,
            cols: 200,
            cwd: String::new(),
        }),
    }
}
fn pane_link(pane: u64) -> fno::proto::ClientMsg {
    fno::proto::ClientMsg::Link(fno::proto::LinkHello {
        name: "untrusted".into(),
        pane,
        identity: "untrusted".into(),
        rows: 99,
        cols: 199,
    })
}
#[tokio::test]
async fn terminal_allowed() {
    let w = World::new("act-terminal");
    let _server = spawn_server(&w.scratch.main_sock(), &[("SHELL", "/bin/sh")]);
    let mut term = FakeClient::attach(&w.scratch.main_sock(), 24, 80, &w.scratch.home_cwd());
    let pane = term.wait_layout(20, "pane", |l| !l.panes.is_empty()).focus;
    term.wait_prompt(pane);
    let frame = term.frames.get(&pane).expect("prompt frame exists");
    let size = (frame.rows, frame.cols);
    let d = w.device(vec![Capability::Observe, Capability::Terminal], "*");
    let mut ch = w.open_target(&d, mux_target()).await;
    ch.send(&pane_link(pane)).await.unwrap();
    ch.send(&fno::proto::ClientMsg::Input(
        b"printf 'remote-%s\\n' marker\r".to_vec(),
    ))
    .await
    .unwrap();
    term.wait_pane_text(20, pane, |text| text.contains("remote-marker"));
    let frame = term.frames.get(&pane).expect("output frame exists");
    assert_eq!((frame.rows, frame.cols), size);
    pairing::revoke(
        &w.home,
        &pairing::device_id(&d.key.public),
        pairing::now_unix(),
    )
    .unwrap();
    timeout(Duration::from_secs(7), async {
        while ch.recv().await.is_ok() {}
    })
    .await
    .unwrap();
    let audit = std::fs::read_to_string(w.home.remote_audit_jsonl()).unwrap();
    assert!(audit.contains("terminal end bytes"));
    assert!(!audit.contains("remote-marker"));
}
#[tokio::test]
async fn terminal_refused() {
    let w = World::new("act-terminal-refused");
    let _server = spawn_server(&w.scratch.main_sock(), &[("SHELL", "/bin/sh")]);
    let mut term = FakeClient::attach(&w.scratch.main_sock(), 24, 80, &w.scratch.home_cwd());
    let pane = term.wait_layout(20, "pane", |l| !l.panes.is_empty()).focus;
    term.wait_prompt(pane);
    let d = w.device(vec![Capability::Observe], "*");
    let mut ch = w.open_target(&d, mux_target()).await;
    ch.send(&pane_link(pane)).await.unwrap();
    timeout(BOUND, async {
        loop {
            if let fno::proto::ServerMsg::Err { msg, .. } = ch.recv().await.unwrap() {
                assert!(msg.contains("terminal"));
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(std::fs::read_to_string(w.home.remote_audit_jsonl())
        .unwrap()
        .contains("terminal"));
}

#[tokio::test]
async fn pane_approval_uses_published_keys_and_refuses_a_stale_prompt() {
    use fno::proto::{self, AgentRow, AnswerOption, AnswerablePrompt, ClientMsg, ServerMsg};
    let w = World::new("act-pane-approval");
    let listener = tokio::net::UnixListener::bind(w.scratch.main_sock()).unwrap();
    let mux = tokio::spawn(async move {
        for (stale, notice) in [
            (false, "answer sent"),
            (false, "unrelated notice"),
            (false, "prompt changed - focus to answer"),
            (true, ""),
        ] {
            let (mut listing, _) = listener.accept().await.unwrap();
            assert!(matches!(
                proto::read_msg::<_, ClientMsg>(&mut listing).await.unwrap(),
                ClientMsg::Control {
                    command: proto::ControlCommand::PaneLs,
                    ..
                }
            ));
            let pane = serde_json::from_value(serde_json::json!({"pane_id":1,"squad_id":1,"tab_id":1,"cwd":"/tmp","child_pid":42,"title":null})).unwrap();
            proto::write_msg(&mut listing, &ServerMsg::PaneList { panes: vec![pane] })
                .await
                .unwrap();
            drop(listing);
            let (mut connection, _) = listener.accept().await.unwrap();
            assert!(matches!(
                proto::read_msg::<_, ClientMsg>(&mut connection)
                    .await
                    .unwrap(),
                ClientMsg::Attach {
                    rows: 0,
                    cols: 0,
                    ..
                }
            ));
            let row = AgentRow {
                pane_id: Some(1),
                answerable: Some(AnswerablePrompt {
                    prompt: "pick".into(),
                    fingerprint: [7; 32],
                    region_lines: 2,
                    options: vec![AnswerOption {
                        idx: "1".into(),
                        label: "yes".into(),
                        keystroke: b"pinned-option".to_vec(),
                    }],
                }),
                ..Default::default()
            };
            let layout: ServerMsg = serde_json::from_value(serde_json::json!({"Layout":{"squads":[],"active_squad":1,"panes":[],"focus":1,"area":[24,80],"agents":[row]}})).unwrap();
            proto::write_msg(&mut connection, &layout).await.unwrap();
            if stale {
                assert!(
                    proto::read_msg::<_, ClientMsg>(&mut connection)
                        .await
                        .is_err(),
                    "stale fingerprint writes no link or keys"
                );
            } else {
                match proto::read_msg::<_, ClientMsg>(&mut connection)
                    .await
                    .unwrap()
                {
                    ClientMsg::Link(hello) => {
                        assert_eq!(hello.identity, "pid:42");
                        assert_eq!((hello.rows, hello.cols), (0, 0));
                    }
                    other => panic!("expected link, got {other:?}"),
                }
                match proto::read_msg::<_, ClientMsg>(&mut connection)
                    .await
                    .unwrap()
                {
                    ClientMsg::PaneAnswer {
                        pane,
                        fingerprint,
                        region_lines,
                        keystroke,
                    } => {
                        assert_eq!((pane, fingerprint, region_lines), (1, [7; 32], 2));
                        assert_eq!(keystroke, b"pinned-option");
                    }
                    other => panic!("expected answer, got {other:?}"),
                }
                proto::write_msg(
                    &mut connection,
                    &ServerMsg::Notice {
                        text: notice.into(),
                    },
                )
                .await
                .unwrap();
            }
        }
    });
    let d = w.device(vec![Capability::Approve], "*");
    let mut ch = w.open(&d).await;
    for (id, fingerprint) in [
        ("pane-current", [7; 32]),
        ("pane-notice", [7; 32]),
        ("pane-refused", [7; 32]),
        ("pane-stale", [8; 32]),
    ] {
        let reply = ch
            .act(&ActRequest {
                id: id.into(),
                act: GatewayAct::PaneAnswer {
                    session: "main".into(),
                    pane: 1,
                    fingerprint,
                    option: 1,
                },
            })
            .await
            .unwrap();
        if id == "pane-current" {
            assert!(matches!(reply, ActReply::Done { .. }));
        } else if id == "pane-notice" {
            assert_eq!(reply, ActReply::Unknown);
        } else {
            assert!(
                matches!(reply, ActReply::Refused { reason } if reason.contains("prompt changed"))
            );
        }
    }
    timeout(BOUND, mux).await.unwrap().unwrap();
}
