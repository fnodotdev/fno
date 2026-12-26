#![cfg(feature = "app")]

use fno::app_api::gateway_dial::*;
use fno::proto::{ClientMsg, ServerMsg};
use std::sync::Arc;
use tokio_rustls::rustls::{
    self,
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
};

fn fixture() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
    let pem = |name: &str| {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../fno-agent/tests/fixtures/store_tls")
                .join(name),
        )
        .unwrap()
    };
    // The fixture pins ring to match the gateway client under the app feature.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(&pem("leaf.pem")).unwrap()],
            PrivateKeyDer::from_pem_slice(&pem("leaf.pk8.pem")).unwrap(),
        )
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&pem("ca.pem")).unwrap())
        .unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(server), Arc::new(client))
}

#[tokio::test]
async fn remote_certificate_name_refuses_before_noise() {
    let (server, client) = fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        assert!(tokio_rustls::TlsAcceptor::from(server)
            .accept(stream)
            .await
            .is_err());
    });
    let device = generate_keypair().unwrap();
    let result = connect_with_tls(
        Endpoint {
            host: "127.0.0.1",
            port,
            path: "/gateway",
            session: "default",
        },
        &device,
        &device.public,
        &[],
        &ClientMsg::Detach,
        |_| {},
        client,
    )
    .await;
    assert!(matches!(result, Err(DialError::Certificate(_))));
    task.await.unwrap();
}

mod common;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_tls_tunnel_matches_real_mux_layout_frames_and_chat() {
    use common::{spawn_server, FakeClient, Scratch};
    use fno::proto::chat_event::{ChatEvent, SessionKey};
    use fno::proto::{BUILD_VERSION, PROTO_VERSION};
    use fno_agent::remote::channel;
    use std::time::Duration;
    let scratch = Scratch::new("tls-tunnel-contract");
    let chat_id = "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d";
    let claude = scratch.0.join("home/.claude");
    let project = claude.join("projects/-repo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(format!("{chat_id}.jsonl")), concat!(r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"hello"}}"#, "\n", r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","content":[{"type":"text","text":"hi"}]}}"#, "\n")).unwrap();
    let _server = spawn_server(
        &scratch.main_sock(),
        &[
            ("SHELL", "/bin/sh"),
            ("CLAUDE_CONFIG_DIR", &claude.to_string_lossy()),
        ],
    );
    let mut term = FakeClient::attach(&scratch.main_sock(), 24, 80, &scratch.home_cwd());
    let pane = term
        .wait_layout(20, "pane", |layout| !layout.panes.is_empty())
        .focus;
    term.wait_prompt(pane);
    term.input(b"echo tunnel-contract\r");
    term.wait_pane_text(20, pane, |text| text.contains("tunnel-contract"));
    term.pump(Duration::from_secs(1));
    let original = term
        .frames
        .get(&pane)
        .map(|frame| (frame.rows, frame.cols))
        .unwrap();
    let (server_config, client_config) = fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let gateway = generate_keypair().unwrap();
    let public = gateway.public;
    let socket = scratch.main_sock();
    let tls_proxy = tokio::spawn(async move {
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let tls = tokio_rustls::TlsAcceptor::from(server_config.clone())
                .accept(stream)
                .await
                .unwrap();
            let ws = WsStream::accept(tls).await.unwrap();
            let (mut channel, ()) = channel::respond(ws, &gateway, |_, _| Ok(())).await.unwrap();
            let hello: GatewayOpen =
                serde_json::from_slice(&channel.recv().await.unwrap()).unwrap();
            let GatewayTarget::Mux { first, .. } = hello.target else {
                panic!("mux target required")
            };
            let mut mux = tokio::net::UnixStream::connect(&socket).await.unwrap();
            fno::proto::write_msg(&mut mux, &*first).await.unwrap();
            channel
                .send(
                    &serde_json::to_vec(&fno::proto::session_link::GatewayVerdict::Accepted {
                        proto: 1,
                        build: "fixture".into(),
                    })
                    .unwrap(),
                )
                .await
                .unwrap();
            tokio::spawn(async move {
                let (mut read, mut write) = tokio::io::split(mux);
                let (mut receiver, mut sender) = channel.into_split();
                let incoming = async {
                    loop {
                        let body = receiver.recv().await?;
                        let message: ClientMsg = serde_json::from_slice(&body).unwrap();
                        fno::proto::write_msg(&mut write, &message).await.unwrap();
                    }
                    #[allow(unreachable_code)]
                    Ok::<(), channel::ChannelError>(())
                };
                let outgoing = async {
                    loop {
                        let message: ServerMsg = fno::proto::read_msg(&mut read).await.unwrap();
                        sender.send(&serde_json::to_vec(&message).unwrap()).await?;
                    }
                    #[allow(unreachable_code)]
                    Ok::<(), channel::ChannelError>(())
                };
                tokio::select! { _ = incoming => {}, _ = outgoing => {} }
            });
        }
    });
    let device = generate_keypair().unwrap();
    let firsts = [
        ClientMsg::Attach {
            proto: PROTO_VERSION,
            build: BUILD_VERSION.into(),
            rows: 0,
            cols: 0,
            cwd: scratch.home_cwd(),
        },
        ClientMsg::ChatTail {
            proto: PROTO_VERSION,
            build: BUILD_VERSION.into(),
            session: SessionKey {
                harness: "claude".into(),
                session_id: chat_id.into(),
                subagent: None,
            },
            from_seq: 0,
        },
    ];
    for first in firsts {
        let mut local = tokio::net::UnixStream::connect(scratch.main_sock())
            .await
            .unwrap();
        fno::proto::write_msg(&mut local, &first).await.unwrap();
        let (app, relay) = connect_with_tls(
            Endpoint {
                host: "localhost",
                port,
                path: "/gateway",
                session: "main",
            },
            &device,
            &public,
            &[],
            &first,
            |_| {},
            client_config.clone(),
        )
        .await
        .unwrap();
        app.set_nonblocking(true).unwrap();
        let mut remote = tokio::net::UnixStream::from_std(app).unwrap();
        if matches!(first, ClientMsg::Attach { .. }) {
            async fn look(
                stream: &mut tokio::net::UnixStream,
                pane: u64,
            ) -> (serde_json::Value, fno::proto::Frame) {
                tokio::time::timeout(Duration::from_secs(30), async {
                    let (mut layout, mut frame) = (None, None);
                    loop {
                        match fno::proto::read_msg::<_, ServerMsg>(stream).await.unwrap() {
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
                            ServerMsg::Frame {
                                pane_id,
                                frame: got,
                            } if pane_id == pane => frame = Some(got),
                            _ => {}
                        }
                        if layout.is_some() && frame.is_some() {
                            return (layout.unwrap(), frame.unwrap());
                        }
                    }
                })
                .await
                .unwrap()
            }
            let (left, right) = tokio::join!(look(&mut local, pane), look(&mut remote, pane));
            assert_eq!(left.0, right.0);
            assert!(fno::vt::frame_text(&right.1).contains("tunnel-contract"));
            assert_eq!(fno::vt::frame_text(&left.1), fno::vt::frame_text(&right.1));
            assert_eq!((right.1.rows, right.1.cols), original);
        } else {
            async fn chat(stream: &mut tokio::net::UnixStream) -> Vec<ChatEvent> {
                tokio::time::timeout(Duration::from_secs(30), async {
                    let mut all = Vec::new();
                    loop {
                        if let ServerMsg::ChatEvents { events, .. } =
                            fno::proto::read_msg::<_, ServerMsg>(stream).await.unwrap()
                        {
                            all.extend(events);
                            if all.len() >= 4 {
                                return all;
                            }
                        }
                    }
                })
                .await
                .unwrap()
            }
            let (left, right) = tokio::join!(chat(&mut local), chat(&mut remote));
            assert_eq!(left, right);
        }
        drop(remote);
        relay.abort();
    }
    tls_proxy.await.unwrap();
    term.pump(Duration::from_millis(100));
    assert_eq!(
        term.frames
            .get(&pane)
            .map(|frame| (frame.rows, frame.cols))
            .unwrap(),
        original
    );
}

async fn pairing_fixture(
    reason: Option<&'static str>,
) -> (ParsedOffer, tokio::task::JoinHandle<String>) {
    use fno_agent::remote::channel;
    let (server, _) = fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let gateway = generate_keypair().unwrap();
    let offer = ParsedOffer {
        host: "localhost".into(),
        port,
        path: "/gateway".into(),
        daemon_public: gateway.public,
        secret: [3; 32],
        expires_at: now_unix() + 600,
    };
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(server)
            .accept(tcp)
            .await
            .unwrap();
        let ws = WsStream::accept(tls).await.unwrap();
        let (mut channel, ()) = channel::respond_pending(ws, &gateway, |_, claim| {
            assert!(!claim.is_empty());
            Ok(((), true))
        })
        .await
        .unwrap();
        let code = channel.pairing_code().to_string();
        let hello: GatewayOpen = serde_json::from_slice(&channel.recv().await.unwrap()).unwrap();
        assert!(
            matches!(hello.target, GatewayTarget::Mux { first, .. } if matches!(*first, ClientMsg::Attach { rows: 0, cols: 0, .. }))
        );
        if reason == Some("owner refused") {
            return code;
        }
        let verdict = match reason {
            Some(reason) => fno::proto::session_link::GatewayVerdict::Refused {
                reason: reason.into(),
            },
            None => fno::proto::session_link::GatewayVerdict::Accepted {
                proto: 1,
                build: "fixture".into(),
            },
        };
        channel
            .send(&serde_json::to_vec(&verdict).unwrap())
            .await
            .unwrap();
        code
    });
    (offer, task)
}

#[tokio::test]
async fn remote_pairing_shows_code_and_stores_accepted_host() {
    let (_, config) = fixture();
    let (offer, server) = pairing_fixture(None).await;
    let dir = tempfile::tempdir().unwrap();
    let store = HostStore::new(dir.path().join("hosts.json"));
    let mut code = String::new();
    let host = pair_with_tls(
        offer.clone(),
        &store,
        &std::sync::atomic::AtomicBool::new(false),
        |shown| {
            assert!(store.load().unwrap().is_empty());
            code = shown.into();
        },
        config,
    )
    .await
    .unwrap();
    assert_eq!(code, server.await.unwrap());
    assert_eq!(code.len(), 6);
    assert_eq!(host.host.host, offer.host);
    assert!(host.refusal.is_none());
    assert_eq!(
        store.load().unwrap().first().unwrap().gateway_public,
        offer.daemon_public
    );
}

#[tokio::test]
async fn remote_pairing_refusals_store_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = HostStore::new(dir.path().join("hosts.json"));
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let (_, config) = fixture();
    let (offer, server) = pairing_fixture(Some("owner refused")).await;
    let error = pair_with_tls(offer, &store, &cancelled, |_| {}, config)
        .await
        .err()
        .unwrap();
    assert!(error
        .to_string()
        .contains("The other Mac refused the pairing, or it expired"));
    assert!(store.load().unwrap().is_empty());
    server.await.unwrap();
    for (path, expires_at) in [("/gateway", 0), ("", now_unix() + 600)] {
        let (_, config) = fixture();
        let offer = ParsedOffer {
            host: "localhost".into(),
            port: 1,
            path: path.into(),
            daemon_public: [1; 32],
            secret: [2; 32],
            expires_at,
        };
        assert!(pair_with_tls(
            offer,
            &store,
            &cancelled,
            |_| panic!("invalid offer reached handshake"),
            config
        )
        .await
        .is_err());
        assert!(store.load().unwrap().is_empty());
    }
    assert!(!store.path().exists());
}

#[tokio::test]
async fn remote_pairing_keeps_approved_key_when_mux_target_is_refused() {
    let (_, config) = fixture();
    let (offer, server) = pairing_fixture(Some("no default mux")).await;
    let dir = tempfile::tempdir().unwrap();
    let store = HostStore::new(dir.path().join("hosts.json"));
    let outcome = pair_with_tls(
        offer,
        &store,
        &std::sync::atomic::AtomicBool::new(false),
        |_| {},
        config,
    )
    .await
    .unwrap();
    assert_eq!(outcome.refusal.as_deref(), Some("no default mux"));
    assert_eq!(
        store.load().unwrap().first().unwrap().device_private,
        outcome.host.device_private
    );
    server.await.unwrap();
}
