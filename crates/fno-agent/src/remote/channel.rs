//! The device channel: Noise IK over one TCP stream.
//!
//! The daemon side is the responder and holds a static key. A device is the
//! initiator and already knows the daemon's public key from the pairing QR,
//! which is what IK needs. Rulings D2503 (Noise IK through `snow`) and D2513
//! (tailnet, no relay).
//!
//! Wire: every Noise message travels as a 4-byte little-endian length, then
//! that many bytes (at most 65,535, the Noise limit). The handshake is two
//! messages. msg1 carries the device's claim (empty for a paired device, a
//! pairing secret for a new one); msg2 carries the door's verdict, so a
//! refused device learns why. After that, the plaintext stream is the
//! daemon's own frame format (protocol.rs: 4-byte LE length, then JSON),
//! sealed in chunks of at most [`CHUNK_PLAIN_MAX`] bytes.

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::json;
use snow::{Builder, TransportState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};

use crate::protocol::MAX_FRAME_BYTES;

/// The one Noise suite the door speaks.
pub const PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
/// Both ends mix this into the handshake hash: a peer on another wire
/// version fails the handshake instead of misreading frames.
pub const PROLOGUE: &[u8] = b"fno-remote/1";
/// Noise's own cap on one message, ciphertext included.
pub const NOISE_MAX: usize = 65_535;
/// ChaChaPoly's tag rides on every transport message.
const TAG_LEN: usize = 16;
/// The most plaintext one transport message seals.
pub const CHUNK_PLAIN_MAX: usize = NOISE_MAX - TAG_LEN;
/// X25519 key length.
pub const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("noise: {0}")]
    Noise(#[from] snow::Error),
    #[error("wire message of {0} bytes is over the 65535-byte noise limit")]
    TooLong(usize),
    #[error("frame of {0} bytes is over the daemon frame cap")]
    FrameTooLarge(usize),
    #[error("a sealed chunk ran past the end of its frame")]
    Overrun,
    #[error("the handshake carried no usable static key")]
    NoStaticKey,
    #[error("refused: {0}")]
    Refused(String),
}

/// The door's reason for turning a device away. msg2 carries its text to
/// that device, so it must never hold a local path or other detail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Rejection(pub String);

/// The first `n` bytes of `buf`. Snow never reports more than it wrote,
/// so a miss is a fault, not a panic.
fn upto(buf: &[u8], n: usize) -> Result<&[u8], ChannelError> {
    buf.get(..n).ok_or(ChannelError::TooLong(n))
}

impl ChannelError {
    /// The peer hung up between messages: a normal end, not a fault.
    pub fn is_eof(&self) -> bool {
        matches!(self, ChannelError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof)
    }
}

/// An X25519 static keypair.
#[derive(Clone)]
pub struct Keypair {
    pub private: [u8; KEY_LEN],
    pub public: [u8; KEY_LEN],
}

fn params() -> snow::params::NoiseParams {
    PATTERN.parse().expect("the static noise pattern parses")
}

/// A 32-byte key from a slice, or None at any other length.
pub fn key32(bytes: &[u8]) -> Option<[u8; KEY_LEN]> {
    bytes.try_into().ok()
}

/// A fresh static keypair from the OS random source.
pub fn generate_keypair() -> Result<Keypair, ChannelError> {
    let kp = Builder::new(params()).generate_keypair()?;
    match (key32(&kp.private), key32(&kp.public)) {
        (Some(private), Some(public)) => Ok(Keypair { private, public }),
        _ => Err(ChannelError::NoStaticKey),
    }
}

async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, bytes: &[u8]) -> Result<(), ChannelError> {
    if bytes.len() > NOISE_MAX {
        return Err(ChannelError::TooLong(bytes.len()));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
    w.write_all(bytes).await?;
    w.flush().await?;
    Ok(())
}

async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>, ChannelError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > NOISE_MAX {
        return Err(ChannelError::TooLong(len));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    Ok(body)
}

/// The transport state both directions share. Sealing and opening keep
/// separate keys and counters inside it, and each call is short and never
/// awaits, so one lock serves a session read and written at the same time.
#[derive(Clone)]
struct Noise(Arc<Mutex<TransportState>>);

impl Noise {
    fn new(state: TransportState) -> Self {
        Self(Arc::new(Mutex::new(state)))
    }

    fn state(&self) -> MutexGuard<'_, TransportState> {
        self.0
            .lock()
            .expect("no holder of the noise state can panic")
    }

    /// Seal one frame body and write it, split at the Noise limit.
    async fn seal<W: AsyncWrite + Unpin>(
        &self,
        stream: &mut W,
        body: &[u8],
    ) -> Result<(), ChannelError> {
        if body.len() > MAX_FRAME_BYTES as usize {
            return Err(ChannelError::FrameTooLarge(body.len()));
        }
        let mut plain = Vec::with_capacity(4 + body.len());
        plain.extend_from_slice(&(body.len() as u32).to_le_bytes());
        plain.extend_from_slice(body);
        let mut out = vec![0u8; NOISE_MAX];
        for chunk in plain.chunks(CHUNK_PLAIN_MAX) {
            let n = self.state().write_message(chunk, &mut out)?;
            write_msg(stream, upto(&out, n)?).await?;
        }
        Ok(())
    }

    /// Read and open one frame body. A chunk that fails to decrypt is an
    /// error, and nothing from it is returned.
    async fn open<R: AsyncRead + Unpin>(&self, stream: &mut R) -> Result<Vec<u8>, ChannelError> {
        let mut plain: Vec<u8> = Vec::new();
        let mut want: Option<usize> = None;
        let mut buf = vec![0u8; NOISE_MAX];
        loop {
            let msg = read_msg(stream).await?;
            let n = self.state().read_message(&msg, &mut buf)?;
            plain.extend_from_slice(upto(&buf, n)?);
            if want.is_none() {
                if let [a, b, c, d, ..] = plain.as_slice() {
                    let len = u32::from_le_bytes([*a, *b, *c, *d]);
                    if len > MAX_FRAME_BYTES {
                        return Err(ChannelError::FrameTooLarge(len as usize));
                    }
                    want = Some(4 + len as usize);
                }
            }
            match want {
                Some(w) if plain.len() == w => return Ok(plain.split_off(4)),
                Some(w) if plain.len() > w => return Err(ChannelError::Overrun),
                _ => {}
            }
        }
    }
}

/// An open session: one stream, one Noise transport state.
pub struct Channel<S> {
    stream: S,
    noise: Noise,
    code: String,
    pending: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Channel<S> {
    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn pairing_code(&self) -> &str {
        &self.code
    }
    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }
    /// Seal one frame body and send it.
    pub async fn send(&mut self, body: &[u8]) -> Result<(), ChannelError> {
        self.noise.seal(&mut self.stream, body).await
    }

    /// Read and open one frame body.
    pub async fn recv(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.noise.open(&mut self.stream).await
    }

    /// The peer's static public key, proven by the handshake.
    pub fn remote_static(&self) -> Option<[u8; KEY_LEN]> {
        self.noise.state().get_remote_static().and_then(key32)
    }

    /// Both directions as separate halves, for a session that streams while
    /// it listens.
    pub fn into_split(self) -> (Receiver<S>, Sender<S>) {
        let (read, write) = tokio::io::split(self.stream);
        let receiver = Receiver {
            stream: read,
            noise: self.noise.clone(),
        };
        let sender = Sender {
            stream: write,
            noise: self.noise,
        };
        (receiver, sender)
    }
}

/// The reading half of a [`Channel`]. A `recv` dropped halfway loses the
/// frame, so a caller never races it inside a loop.
pub struct Receiver<S> {
    stream: ReadHalf<S>,
    noise: Noise,
}

impl<S: AsyncRead> Receiver<S> {
    pub async fn recv(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.noise.open(&mut self.stream).await
    }
}

/// The writing half of a [`Channel`].
pub struct Sender<S> {
    stream: WriteHalf<S>,
    noise: Noise,
}

impl<S: AsyncWrite> Sender<S> {
    pub async fn send(&mut self, body: &[u8]) -> Result<(), ChannelError> {
        self.noise.seal(&mut self.stream, body).await
    }
}

/// The door's msg2 payload as the device reads it.
#[derive(serde::Deserialize)]
struct Verdict {
    ok: bool,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    reason: Option<String>,
}

/// The door's msg2 payload: accept, or a refusal reason the device shows.
fn verdict_payload(refusal: Option<&Rejection>, pending: bool) -> Vec<u8> {
    let v = match refusal {
        None => json!({"ok": true, "pending": pending}),
        Some(r) => json!({"ok": false, "reason": r.0}),
    };
    v.to_string().into_bytes()
}

fn pairing_code(hash: &[u8]) -> String {
    let mut digest = blake3::Hasher::new();
    digest.update(b"fno-remote-pairing-code/1");
    digest.update(hash);
    let bytes = digest.finalize();
    let n = u32::from_be_bytes(bytes.as_bytes()[..4].try_into().expect("four bytes"));
    format!("{:06}", n % 1_000_000)
}

/// Device side: open a session to the door at the other end of `stream`.
/// `claim` is the msg1 payload: empty for a paired device, the pairing
/// claim for a new one. A refusal comes back as [`ChannelError::Refused`].
pub async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    device: &Keypair,
    daemon_public: &[u8; KEY_LEN],
    claim: &[u8],
) -> Result<Channel<S>, ChannelError> {
    let mut hs = Builder::new(params())
        .local_private_key(&device.private)?
        .remote_public_key(daemon_public)?
        .prologue(PROLOGUE)?
        .build_initiator()?;
    let mut buf = vec![0u8; NOISE_MAX];
    let n = hs.write_message(claim, &mut buf)?;
    write_msg(&mut stream, upto(&buf, n)?).await?;
    let msg = read_msg(&mut stream).await?;
    let mut reply = vec![0u8; NOISE_MAX];
    let m = hs.read_message(&msg, &mut reply)?;
    let verdict: Verdict = serde_json::from_slice(upto(&reply, m)?)
        .map_err(|e| ChannelError::Refused(format!("unreadable door verdict: {e}")))?;
    if !verdict.ok {
        let reason = verdict.reason.unwrap_or_else(|| "no reason given".into());
        return Err(ChannelError::Refused(reason));
    }
    Ok(Channel {
        stream,
        pending: verdict.pending,
        code: pairing_code(hs.get_handshake_hash()),
        noise: Noise::new(hs.into_transport_mode()?),
    })
}

/// Door side: answer one handshake. `authorize` sees the device's proven
/// static key and its msg1 claim, and decides. A refusal still answers
/// msg2 (sealed to that device alone) so the device can show the reason,
/// then the session ends.
pub async fn respond<S, T, F>(
    stream: S,
    daemon: &Keypair,
    authorize: F,
) -> Result<(Channel<S>, T), ChannelError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&[u8; KEY_LEN], &[u8]) -> Result<T, Rejection>,
{
    respond_pending(stream, daemon, |key, claim| {
        authorize(key, claim).map(|t| (t, false))
    })
    .await
}

pub async fn respond_pending<S, T, F>(
    mut stream: S,
    daemon: &Keypair,
    authorize: F,
) -> Result<(Channel<S>, T), ChannelError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&[u8; KEY_LEN], &[u8]) -> Result<(T, bool), Rejection>,
{
    let mut hs = Builder::new(params())
        .local_private_key(&daemon.private)?
        .prologue(PROLOGUE)?
        .build_responder()?;
    let msg = read_msg(&mut stream).await?;
    let mut claim = vec![0u8; NOISE_MAX];
    let n = hs.read_message(&msg, &mut claim)?;
    let remote = hs
        .get_remote_static()
        .and_then(key32)
        .ok_or(ChannelError::NoStaticKey)?;
    let outcome = authorize(&remote, upto(&claim, n)?);
    let mut out = vec![0u8; NOISE_MAX];
    let pending = outcome.as_ref().is_ok_and(|(_, pending)| *pending);
    let m = hs.write_message(&verdict_payload(outcome.as_ref().err(), pending), &mut out)?;
    write_msg(&mut stream, upto(&out, m)?).await?;
    match outcome {
        Ok((t, _)) => Ok((
            Channel {
                stream,
                pending,
                code: pairing_code(hs.get_handshake_hash()),
                noise: Noise::new(hs.into_transport_mode()?),
            },
            t,
        )),
        Err(reason) => Err(ChannelError::Refused(reason.0)),
    }
}

#[cfg(test)]
#[path = "channel_tests.rs"]
mod tests;
