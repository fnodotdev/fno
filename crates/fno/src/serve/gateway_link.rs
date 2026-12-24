//! The device's end of the remote gateway, and the WebSocket both ends
//! speak: dial, prove the device key, open one target, trade mux messages.
//!
//! A WebSocket carries the gateway because a browser can open no raw TCP
//! socket and `tailscale serve` passes the upgrade through on a path. Each
//! binary message holds one Noise message with the door's 4-byte length in
//! front, so [`channel`] runs unchanged on top.

use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use fno_agent::remote::channel::{self, Channel, ChannelError, Keypair, KEY_LEN, NOISE_MAX};
use futures_util::{Sink, Stream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;

use crate::proto::session_link::{
    ActReply, ActRequest, GatewayOpen, GatewayTarget, GatewayVerdict, SessionLink, GATEWAY_PROTO,
};
use crate::proto::{ClientMsg, ProtoError, ServerMsg, BUILD_VERSION};

/// The gateway's port when none is given: after the door's 8725.
pub const DEFAULT_PORT: u16 = 8726;
/// The path `tailscale serve` maps to the gateway on the tailnet name. It
/// strips the path, so the listener sees `/`.
pub const PATH: &str = "/gateway";

/// One Noise message and its length prefix. A peer that has proven nothing
/// yet can make the other end hold no more than this.
const MAX_WS_MESSAGE: usize = 4 + NOISE_MAX;

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_MESSAGE))
}

fn ws_io(e: WsError) -> io::Error {
    match e {
        WsError::Io(e) => e,
        // A peer that dropped the socket reads as a hang-up, the way a raw
        // stream reports one.
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
            io::Error::new(io::ErrorKind::UnexpectedEof, e)
        }
        e => io::Error::other(e),
    }
}

/// A WebSocket read and written as bytes. Written bytes leave as one binary
/// message per flush.
pub struct WsStream<S> {
    ws: WebSocketStream<S>,
    unread: Bytes,
    unsent: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsStream<S> {
    pub async fn ping(&mut self) -> io::Result<()> {
        use futures_util::SinkExt;
        self.ws
            .send(Message::Ping(Bytes::new()))
            .await
            .map_err(ws_io)
    }

    fn new(ws: WebSocketStream<S>) -> Self {
        Self {
            ws,
            unread: Bytes::new(),
            unsent: Vec::new(),
        }
    }

    /// Answer the HTTP upgrade on a fresh connection.
    pub async fn accept(stream: S) -> io::Result<Self> {
        tokio_tungstenite::accept_async_with_config(stream, Some(ws_config()))
            .await
            .map(Self::new)
            .map_err(ws_io)
    }

    /// Ask for the upgrade. `uri` is `ws://` on loopback; over the tailnet
    /// the caller hands in a TLS stream and a `wss://` uri.
    pub async fn connect(stream: S, uri: &str) -> io::Result<Self> {
        tokio_tungstenite::client_async_with_config(uri, stream, Some(ws_config()))
            .await
            .map(|(ws, _response)| Self::new(ws))
            .map_err(ws_io)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            if !self.unread.is_empty() {
                let n = buf.remaining().min(self.unread.len());
                buf.put_slice(&self.unread.split_to(n));
                return Poll::Ready(Ok(()));
            }
            match ready!(Pin::new(&mut self.ws).poll_next(cx)) {
                Some(Ok(Message::Binary(bytes))) => self.unread = bytes,
                Some(Ok(Message::Text(_))) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the gateway speaks binary messages only",
                    )))
                }
                // tungstenite answers a ping itself.
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Close(_))) | None => return Poll::Ready(Ok(())),
                Some(Err(e)) => return Poll::Ready(Err(ws_io(e))),
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        // The channel flushes after each Noise message, so this holds at
        // most one.
        self.unsent.extend_from_slice(bytes);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.unsent.is_empty() {
            ready!(Pin::new(&mut self.ws).poll_ready(cx)).map_err(ws_io)?;
            let message = Message::Binary(std::mem::take(&mut self.unsent).into());
            Pin::new(&mut self.ws).start_send(message).map_err(ws_io)?;
        }
        Pin::new(&mut self.ws).poll_flush(cx).map_err(ws_io)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        Pin::new(&mut self.ws).poll_close(cx).map_err(ws_io)
    }
}

/// Why a device could not open its session.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("websocket: {0}")]
    WebSocket(#[from] io::Error),
    /// Includes a refused handshake, with the gateway's reason.
    #[error(transparent)]
    Channel(#[from] ChannelError),
    #[error("the gateway refused: {0}")]
    Refused(String),
    #[error("unreadable gateway message: {0}")]
    Unreadable(#[from] serde_json::Error),
}

/// An open gateway session on the device's side.
pub struct GatewayLink<S> {
    ch: Channel<WsStream<S>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> GatewayLink<S> {
    /// Upgrade `stream`, run the Noise handshake as `device` and open
    /// `target`. `claim` is a new device's pairing claim, else empty.
    pub async fn open(
        stream: S,
        uri: &str,
        device: &Keypair,
        gateway_public: &[u8; KEY_LEN],
        claim: &[u8],
        target: GatewayTarget,
    ) -> Result<Self, LinkError> {
        let hello = GatewayOpen {
            proto: GATEWAY_PROTO,
            build: BUILD_VERSION.to_string(),
            target,
        };
        Self::open_as(stream, uri, device, gateway_public, claim, &hello).await
    }

    /// [`GatewayLink::open`] with the whole hello given, version included.
    pub async fn open_as(
        stream: S,
        uri: &str,
        device: &Keypair,
        gateway_public: &[u8; KEY_LEN],
        claim: &[u8],
        hello: &GatewayOpen,
    ) -> Result<Self, LinkError> {
        Self::open_with_code(stream, uri, device, gateway_public, claim, hello, |_| {}).await
    }

    pub async fn open_with_code(
        stream: S,
        uri: &str,
        device: &Keypair,
        gateway_public: &[u8; KEY_LEN],
        claim: &[u8],
        hello: &GatewayOpen,
        on_code: impl FnOnce(&str),
    ) -> Result<Self, LinkError> {
        let ws = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            WsStream::connect(stream, uri),
        )
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "gateway upgrade exceeded 10 seconds",
            )
        })??;
        let mut ch = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            channel::initiate(ws, device, gateway_public, claim),
        )
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "gateway Noise handshake exceeded 10 seconds",
            )
        })??;
        if ch.pending() {
            on_code(ch.pairing_code());
        }
        ch.send(&serde_json::to_vec(hello)?)
            .await
            .map_err(|error| pending_error(ch.pending(), error))?;
        let bound = if ch.pending() {
            std::time::Duration::from_secs(600)
        } else {
            std::time::Duration::from_secs(10)
        };
        let body = tokio::time::timeout(bound, ch.recv())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "gateway verdict timed out"))?;
        let body = body.map_err(|error| pending_error(ch.pending(), error))?;
        let verdict: GatewayVerdict = serde_json::from_slice(&body)?;
        match verdict {
            GatewayVerdict::Accepted { .. } => Ok(Self { ch }),
            GatewayVerdict::Refused { reason } => Err(LinkError::Refused(reason)),
        }
    }

    pub fn into_split(self) -> (channel::Receiver<WsStream<S>>, channel::Sender<WsStream<S>>) {
        self.ch.into_split()
    }

    /// Send one write on an Act session and read its typed receipt.
    pub async fn act(&mut self, request: &ActRequest) -> Result<ActReply, LinkError> {
        let body = serde_json::to_vec(request)?;
        let reply = self.call(&body).await?;
        Ok(serde_json::from_slice(&reply)?)
    }

    /// One frame out and one back: a daemon request or an HQ read.
    pub async fn call(&mut self, body: &[u8]) -> Result<Vec<u8>, ChannelError> {
        self.ch.send(body).await?;
        self.ch.recv().await
    }
}

fn pending_error(pending: bool, error: ChannelError) -> ChannelError {
    let disconnected = matches!(&error, ChannelError::Io(error) if matches!(error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset |
        io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe));
    if pending && disconnected {
        ChannelError::Refused("The other Mac refused the pairing, or it expired".into())
    } else {
        error
    }
}

fn link_error(e: ChannelError) -> ProtoError {
    if e.is_eof() {
        ProtoError::Closed
    } else {
        ProtoError::Io(io::Error::other(e))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> SessionLink for GatewayLink<S> {
    async fn send(&mut self, msg: &ClientMsg) -> Result<(), ProtoError> {
        let body = serde_json::to_vec(msg).map_err(ProtoError::Malformed)?;
        self.ch.send(&body).await.map_err(link_error)
    }

    async fn recv(&mut self) -> Result<ServerMsg, ProtoError> {
        let body = self.ch.recv().await.map_err(link_error)?;
        serde_json::from_slice(&body).map_err(ProtoError::Malformed)
    }
}
