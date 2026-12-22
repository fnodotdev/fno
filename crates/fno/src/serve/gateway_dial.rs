//! TLS gateway transport presented as the app's ordinary mux socket.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use fno_agent::remote::channel::KEY_LEN;
pub use fno_agent::remote::channel::{generate_keypair, Keypair};
pub use fno_agent::remote::hosts::{HostStore, PairedHost};
pub use fno_agent::remote::pairing::{now_unix, parse_offer, ParsedOffer};
use tokio::net::TcpStream;
use tokio_rustls::{rustls::pki_types::ServerName, TlsConnector};

pub use super::gateway_link::{GatewayLink, LinkError, WsStream};
pub use crate::proto::session_link::{GatewayOpen, GatewayTarget};
use crate::proto::{ClientMsg, ServerMsg};

pub struct Endpoint<'a> {
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
    pub session: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("gateway unreachable: {0}")]
    Unreachable(#[from] std::io::Error),
    #[error("gateway certificate: {0}")]
    Certificate(String),
    #[error(transparent)]
    Gateway(#[from] super::gateway_link::LinkError),
    #[error("gateway closed: {0}")]
    Closed(#[from] crate::proto::ProtoError),
}

impl DialError {
    pub fn retryable(&self) -> bool {
        !matches!(
            self,
            Self::Certificate(_)
                | Self::Gateway(super::gateway_link::LinkError::Refused(_))
                | Self::Gateway(super::gateway_link::LinkError::Channel(
                    fno_agent::remote::channel::ChannelError::Refused(_)
                ))
        )
    }
}

pub async fn dial(
    endpoint: Endpoint<'_>,
    device: &Keypair,
    public: &[u8; KEY_LEN],
    claim: &[u8],
    first: &ClientMsg,
) -> Result<UnixStream, DialError> {
    dial_with_code(endpoint, device, public, claim, first, |_| {}).await
}

pub async fn dial_with_code(
    endpoint: Endpoint<'_>,
    device: &Keypair,
    public: &[u8; KEY_LEN],
    claim: &[u8],
    first: &ClientMsg,
    on_code: impl FnOnce(&str),
) -> Result<UnixStream, DialError> {
    let host = endpoint.host.to_owned();
    let port = endpoint.port;
    let path = endpoint.path.to_owned();
    let session = endpoint.session.to_owned();
    let device = device.clone();
    let public = *public;
    let claim = claim.to_vec();
    let first = first.clone();
    let (mut result_tx, result_rx) = tokio::sync::oneshot::channel();
    let (code_tx, mut code_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("gateway-tunnel".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Err(e) => {
                    drop(result_tx.send(Err(DialError::Unreachable(e))));
                }
                Ok(runtime) => runtime.block_on(async move {
                    let endpoint = Endpoint {
                        host: &host,
                        port,
                        path: &path,
                        session: &session,
                    };
                    let connection = connect(endpoint, &device, &public, &claim, &first, move |code| {
                        drop(code_tx.send(code.to_owned()));
                    })
                    ;
                    let connection = tokio::select! { result = connection => result, _ = result_tx.closed() => return };
                    match connection {
                        Err(e) => {
                            drop(result_tx.send(Err(e)));
                        }
                        Ok((app, task)) => {
                            drop(result_tx.send(Ok(app)));
                            drop(task.await);
                        }
                    }
                }),
            }
        })?;
    tokio::pin!(result_rx);
    let mut on_code = Some(on_code);
    loop {
        tokio::select! {
            result = &mut result_rx => return result.map_err(|_| std::io::Error::other("gateway worker closed"))?,
            Some(code) = code_rx.recv() => { if let Some(callback) = on_code.take() { callback(&code); } }
        }
    }
}

async fn connect(
    endpoint: Endpoint<'_>,
    device: &Keypair,
    public: &[u8; KEY_LEN],
    claim: &[u8],
    first: &ClientMsg,
    on_code: impl FnOnce(&str),
) -> Result<(UnixStream, tokio::task::JoinHandle<()>), DialError> {
    let config = fno_agent::backlog::store_remote::system_tls().map_err(DialError::Certificate)?;
    connect_with_tls(endpoint, device, public, claim, first, on_code, config).await
}

pub async fn connect_with_tls(
    endpoint: Endpoint<'_>,
    device: &Keypair,
    public: &[u8; KEY_LEN],
    claim: &[u8],
    first: &ClientMsg,
    on_code: impl FnOnce(&str),
    config: std::sync::Arc<tokio_rustls::rustls::ClientConfig>,
) -> Result<(UnixStream, tokio::task::JoinHandle<()>), DialError> {
    let tcp = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((endpoint.host, endpoint.port)),
    )
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "gateway dial exceeded 10 seconds",
        )
    })??;
    socket2::SockRef::from(&tcp).set_tcp_keepalive(
        &socket2::TcpKeepalive::new()
            .with_time(Duration::from_secs(30))
            .with_interval(Duration::from_secs(10)),
    )?;
    let name = ServerName::try_from(endpoint.host.to_owned())
        .map_err(|e| DialError::Certificate(e.to_string()))?;
    let tls = tokio::time::timeout(
        Duration::from_secs(10),
        TlsConnector::from(config).connect(name, tcp),
    )
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "TLS handshake exceeded 10 seconds",
        )
    })?
    .map_err(|error| {
        if error
            .get_ref()
            .is_some_and(|cause| cause.is::<tokio_rustls::rustls::Error>())
        {
            DialError::Certificate(error.to_string())
        } else {
            DialError::Unreachable(error)
        }
    })?;
    let uri = format!("wss://{}:{}{}", endpoint.host, endpoint.port, endpoint.path);
    let hello = GatewayOpen {
        proto: crate::proto::session_link::GATEWAY_PROTO,
        build: crate::proto::BUILD_VERSION.to_owned(),
        target: GatewayTarget::Mux {
            session: endpoint.session.to_owned(),
            first: Box::new(first.clone()),
        },
    };
    let link =
        GatewayLink::open_with_code(tls, &uri, device, public, claim, &hello, on_code).await?;
    let (app, relay) = UnixStream::pair()?;
    relay.set_nonblocking(true)?;
    let relay = tokio::net::UnixStream::from_std(relay)?;
    let (mut local_read, mut local_write) = relay.into_split();
    let (mut remote_read, mut remote_write) = link.into_split();
    let task = tokio::spawn(async move {
        let outbound = async {
            loop {
                let msg: ClientMsg = crate::proto::read_msg(&mut local_read).await?;
                let bytes =
                    serde_json::to_vec(&msg).map_err(crate::proto::ProtoError::Malformed)?;
                remote_write
                    .send(&bytes)
                    .await
                    .map_err(|e| crate::proto::ProtoError::Io(std::io::Error::other(e)))?;
            }
            #[allow(unreachable_code)]
            Ok::<(), crate::proto::ProtoError>(())
        };
        let inbound = async {
            loop {
                let bytes = remote_read
                    .recv()
                    .await
                    .map_err(|e| crate::proto::ProtoError::Io(std::io::Error::other(e)))?;
                let msg: ServerMsg =
                    serde_json::from_slice(&bytes).map_err(crate::proto::ProtoError::Malformed)?;
                crate::proto::write_msg(&mut local_write, &msg).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), crate::proto::ProtoError>(())
        };
        tokio::select! { _ = outbound => {}, _ = inbound => {} }
    });
    Ok((app, task))
}

pub struct PairOutcome {
    pub host: PairedHost,
    pub refusal: Option<String>,
}

/// Pair a fresh app key and persist it only after owner acceptance.
pub async fn pair_with_tls(
    offer: ParsedOffer,
    store: &HostStore,
    cancelled: &std::sync::atomic::AtomicBool,
    on_code: impl FnOnce(&str),
    config: std::sync::Arc<tokio_rustls::rustls::ClientConfig>,
) -> Result<PairOutcome, Box<dyn std::error::Error + Send + Sync>> {
    use std::sync::atomic::Ordering;
    if offer.path.is_empty() || offer.expires_at <= now_unix() {
        return Err("The pairing link is expired or does not name a gateway".into());
    }
    let key = generate_keypair()?;
    let claim = offer.claim("fno-app");
    let connection = connect_with_tls(
        Endpoint {
            host: &offer.host,
            port: offer.port,
            path: &offer.path,
            session: "default",
        },
        &key,
        &offer.daemon_public,
        &claim,
        &ClientMsg::Attach {
            proto: crate::proto::PROTO_VERSION,
            build: crate::proto::BUILD_VERSION.into(),
            rows: 0,
            cols: 0,
            cwd: String::new(),
        },
        on_code,
        config,
    );
    tokio::pin!(connection);
    let refusal = loop {
        tokio::select! {
            result = &mut connection => {
                match result {
                    Ok((stream, relay)) => { drop(stream); relay.abort(); break None; }
                    Err(DialError::Gateway(super::gateway_link::LinkError::Refused(reason))) => break Some(reason),
                    Err(error) => return Err(error.into()),
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => if cancelled.load(Ordering::Relaxed) { return Err("Pairing cancelled".into()); }
        }
    };
    let host = PairedHost {
        name: offer.host.clone(),
        host: offer.host.clone(),
        port: offer.port,
        path: offer.path.clone(),
        gateway_public: offer.daemon_public,
        device_private: key.private,
        session: "default".into(),
        paired_at: now_unix(),
    };
    if cancelled.load(Ordering::Relaxed) {
        return Err("Pairing cancelled".into());
    }
    store.upsert(host.clone())?;
    Ok(PairOutcome { host, refusal })
}

pub fn pair(
    offer: ParsedOffer,
    store: &HostStore,
    cancelled: &std::sync::atomic::AtomicBool,
    on_code: impl FnOnce(&str),
) -> Result<PairOutcome, Box<dyn std::error::Error + Send + Sync>> {
    let config = fno_agent::backlog::store_remote::system_tls().map_err(std::io::Error::other)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(pair_with_tls(offer, store, cancelled, on_code, config))
}
