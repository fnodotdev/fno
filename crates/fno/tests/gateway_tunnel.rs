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

#[tokio::test]
async fn remote_tls_tunnel_preserves_messages_and_close() {
    use fno_agent::remote::channel;
    let (server, client) = fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let gateway = generate_keypair().unwrap();
    let public = gateway.public;
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(server)
            .accept(stream)
            .await
            .unwrap();
        let ws = WsStream::accept(tls).await.unwrap();
        let (mut ch, ()) = channel::respond(ws, &gateway, |_, _| Ok(())).await.unwrap();
        let _: GatewayOpen = serde_json::from_slice(&ch.recv().await.unwrap()).unwrap();
        ch.send(
            &serde_json::to_vec(&fno::proto::session_link::GatewayVerdict::Accepted {
                proto: 1,
                build: "fixture".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(matches!(
            serde_json::from_slice::<ClientMsg>(&ch.recv().await.unwrap()).unwrap(),
            ClientMsg::Detach
        ));
        ch.send(
            &serde_json::to_vec(&ServerMsg::Bye {
                reason: "fixture-close".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    });
    let device = generate_keypair().unwrap();
    let (app, relay) = connect_with_tls(
        Endpoint {
            host: "localhost",
            port,
            path: "/gateway",
            session: "default",
        },
        &device,
        &public,
        &[],
        &ClientMsg::Detach,
        |_| {},
        client,
    )
    .await
    .unwrap();
    app.set_nonblocking(true).unwrap();
    let mut stream = tokio::net::UnixStream::from_std(app).unwrap();
    assert!(
        matches!(fno::proto::read_msg::<_, ServerMsg>(&mut stream).await.unwrap(), ServerMsg::Bye { reason } if reason == "fixture-close")
    );
    task.await.unwrap();
    relay.await.unwrap();
}
