//! A transport-neutral session link envelope for remote gateway clients.

use crate::{read_msg, write_msg, ClientMsg, ProtoError, ServerMsg};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

/// Version of the gateway envelope, independent of the mux wire version.
pub const GATEWAY_PROTO: u32 = 1;

/// First request carried by a gateway connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GatewayOpen {
    Mux { session: String, first: ClientMsg },
    Daemon,
    Hq,
}

/// Gateway's response to an open request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GatewayVerdict {
    Accepted {
        proto: u32,
    },
    Refused {
        client_proto: u32,
        server_proto: u32,
        reason: String,
    },
}

/// A link that carries the existing mux messages over a byte stream.
pub trait SessionLink {
    fn send(
        &mut self,
        msg: &ClientMsg,
    ) -> impl std::future::Future<Output = Result<(), ProtoError>> + Send;
    fn recv(&mut self) -> impl std::future::Future<Output = Result<ServerMsg, ProtoError>> + Send;
}

/// Length-prefixed JSON link over any async stream.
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
