//! Device acts use the real gateway; only the mail executable is a counting boundary.
#![allow(clippy::disallowed_methods)]
mod common;
use common::{Scratch, ServerProc};
use fno::proto::session_link::{ActReceipt, ActReply, ActRequest, GatewayAct, GatewayTarget};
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
                        script
                    },
                )
                .env("ACT_CALLS", scratch.0.join("calls"))
                .env("ACT_STARTED", scratch.0.join("started"))
                .env("ACT_RELEASE", scratch.0.join("release"))
                .env(
                    "FNO_AGENT_BIN",
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../fno-agent/target/debug/fno-agent"),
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
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        timeout(
            BOUND,
            GatewayLink::open(
                stream,
                &format!("ws://127.0.0.1:{}/", self.port),
                &d.key,
                &d.gateway,
                &d.claim,
                GatewayTarget::Act,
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
