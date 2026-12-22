//! The session link: the mux messages a client and a server trade, apart
//! from the transport that carries them, and the hello that opens one
//! through the remote gateway.
//!
//! A local client speaks [`ClientMsg`] and [`ServerMsg`] over the mux's Unix
//! socket. A paired device speaks the same messages through the gateway,
//! which seals each one as the body of one Noise frame. The gateway first
//! reads one [`GatewayOpen`] and answers one [`GatewayVerdict`]; after an
//! `Accepted` for [`GatewayTarget::Mux`], every frame is one mux message.

use crate::{read_msg, write_msg, ClientMsg, ProtoError, ServerMsg};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

/// Version of the gateway hello, apart from the mux wire's `PROTO_VERSION`.
pub const GATEWAY_PROTO: u32 = 3;
/// The oldest gateway hello this build answers.
pub const GATEWAY_MIN_PROTO: u32 = 1;

/// The first frame a device sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayOpen {
    pub proto: u32,
    /// The client's build, for the refusal text only.
    pub build: String,
    pub target: GatewayTarget,
}

/// What the device wants to open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GatewayTarget {
    /// One mux session. `first` is the message a local client would send
    /// first: an `Attach` or a `ChatTail`.
    Mux {
        session: String,
        first: Box<ClientMsg>,
    },
    /// The daemon's allow-listed fleet reads, one request per frame.
    Daemon,
    /// The HQ model: each frame the device sends asks for a fresh one.
    Hq,
    /// Individually authorized writes.
    Act,
}

/// One write, with a device-scoped id that survives reconnects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActRequest {
    pub id: String,
    pub act: GatewayAct,
}

/// The existing door the device asks to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum GatewayAct {
    Launch(RemoteLaunch),
    Stop {
        harness: String,
        session: String,
    },
    Approve {
        item: String,
        option: u32,
    },
    PaneAnswer {
        session: String,
        pane: u64,
        fingerprint: [u8; 32],
        option: u32,
    },
    Message {
        harness: String,
        session: String,
        text: String,
    },
    Answer {
        item: String,
        option: u32,
    },
}

/// The remote launch vocabulary excludes local override and routing flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteLaunch {
    pub folder: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub message: String,
    pub worktree: bool,
}

/// The durable outcome of a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActReply {
    Done { receipt: ActReceipt },
    Refused { reason: String },
    Unknown,
}

/// A door's receipt, preserving queued mail as a distinct result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActReceipt {
    Launched(String),
    Stopped(String),
    Delivered(String),
    Queued(String),
    Answered(String),
}

/// The gateway's answer to a [`GatewayOpen`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatewayVerdict {
    Accepted { proto: u32, build: String },
    Refused { reason: String },
}

/// A hello below the floor. `Display` names both versions, like
/// [`crate::AttachRefused`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayRefused {
    pub client_proto: u32,
    pub client_build: String,
    pub server_build: String,
}

impl std::fmt::Display for GatewayRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "gateway version mismatch: client {} speaks v{}, gateway {} speaks \
             v{GATEWAY_PROTO}. The client is below the compatibility floor \
             v{GATEWAY_MIN_PROTO} - update it and connect again.",
            self.client_build, self.client_proto, self.server_build
        )
    }
}

impl std::error::Error for GatewayRefused {}

/// The version decision for one hello, the twin of
/// [`crate::check_attach_version`].
pub fn check_gateway_version(
    client_proto: u32,
    client_build: &str,
    server_build: &str,
) -> Result<(), GatewayRefused> {
    if client_proto >= GATEWAY_MIN_PROTO {
        return Ok(());
    }
    Err(GatewayRefused {
        client_proto,
        client_build: client_build.to_owned(),
        server_build: server_build.to_owned(),
    })
}

/// One open session, whatever carries it.
pub trait SessionLink {
    fn send(
        &mut self,
        msg: &ClientMsg,
    ) -> impl std::future::Future<Output = Result<(), ProtoError>> + Send;
    fn recv(&mut self) -> impl std::future::Future<Output = Result<ServerMsg, ProtoError>> + Send;
}

/// The mux socket's framing over any byte stream.
pub struct StreamLink<S>(pub S);

impl<S> SessionLink for StreamLink<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    async fn send(&mut self, msg: &ClientMsg) -> Result<(), ProtoError> {
        write_msg(&mut self.0, msg).await
    }

    async fn recv(&mut self) -> Result<ServerMsg, ProtoError> {
        read_msg(&mut self.0).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_acts_and_legacy_hello_have_distinct_wire_shapes() {
        let legacy: GatewayOpen =
            serde_json::from_str(r#"{"proto":1,"build":"old","target":"Hq"}"#).unwrap();
        assert_eq!(legacy.target, GatewayTarget::Hq);
        assert!(check_gateway_version(1, "old", "new").is_ok());
        let request: ActRequest =
            serde_json::from_str(r#"{"id":"r1","act":{"Answer":{"item":"q1","option":2}}}"#)
                .unwrap();
        assert_eq!(
            request.act,
            GatewayAct::Answer {
                item: "q1".into(),
                option: 2
            }
        );
        let launch = r#"{"id":"r2","act":{"Launch":{"folder":"/tmp","harness":"codex","model":null,"effort":null,"message":"hello","worktree":false}}}"#;
        assert!(serde_json::from_str::<ActRequest>(launch).is_ok());
        for forbidden in ["force", "extra_flags", "permission_mode", "host"] {
            let body = format!(
                r#"{{"id":"r2","act":{{"Launch":{{"folder":"/tmp","harness":"codex","model":null,"effort":null,"message":"hello","worktree":false,"{forbidden}":null}}}}}}"#
            );
            assert!(serde_json::from_str::<ActRequest>(&body).is_err());
        }
        assert_eq!(
            serde_json::to_string(&ActReply::Unknown).unwrap(),
            r#""Unknown""#
        );
        assert_eq!(
            serde_json::to_string(&GatewayTarget::Act).unwrap(),
            r#""Act""#
        );
    }
}
