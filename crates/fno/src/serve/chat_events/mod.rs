//! Chat event readers: one harness session's transcript as
//! [`ChatEvent`]s, in source order, with a per-stream `seq`.
//!
//! Claude and Codex write JSONL, read line by line past a byte offset. The
//! opencode store is sqlite, read part by part past a watermark
//! (`opencode.rs`). The two reader kinds share one rule: `seq` is a pure
//! function of the source, so a reconnect re-reads from the start and skips
//! `seq < from_seq`. No seq is stored anywhere.

pub mod claude;
pub mod codex;
mod footnote;
pub mod opencode;
pub mod pi;

#[cfg(test)]
mod harness_tests;

use crate::harness::{AsHarness, Harness};
use crate::proto::chat_event::{
    ChatBody, ChatEvent, ContentPart, ImageRef, SessionKey, SourceRef, UserOrigin,
    CHAT_IMAGE_INLINE_MAX,
};
use crate::proto::{read_msg_sync, write_msg_sync, ClientMsg, ProtoError, ServerMsg};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// An image from base64 text, whole: [`SessionReader::poll`] applies the
/// wire cap. Bytes that do not decode still yield an image: its hash covers
/// the text, and no data rides along.
pub(crate) fn image_from_base64(
    media_type: String,
    data: String,
) -> crate::proto::chat_event::ImageRef {
    use crate::proto::chat_event::{decode_base64, ImageRef};
    use sha2::{Digest, Sha256};
    let decoded = decode_base64(&data);
    let bytes = decoded.as_deref().unwrap_or(data.as_bytes());
    let sha256 = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let inline = decoded.is_some();
    ImageRef::Inline {
        media_type,
        bytes_len: bytes.len() as u64,
        sha256,
        data: inline.then_some(data),
    }
}

/// Drop each image's bytes past the wire cap. Only these two bodies hold parts.
fn cap_images(body: &mut ChatBody) {
    let parts = match body {
        ChatBody::UserMessage { parts, .. } => parts,
        ChatBody::ToolFinished { output, .. } => output,
        _ => return,
    };
    for part in parts {
        if let ContentPart::Image {
            image: ImageRef::Inline {
                bytes_len, data, ..
            },
        } = part
        {
            if *bytes_len > CHAT_IMAGE_INLINE_MAX as u64 {
                *data = None;
            }
        }
    }
}

/// One user turn that pasted images, with their bytes whole. Local only:
/// this never goes on the wire.
#[derive(Debug)]
pub(crate) struct PastedTurn {
    pub(crate) at_ms: Option<i64>,
    pub(crate) text: String,
    pub(crate) images: Vec<PastedImage>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct PastedImage {
    pub(crate) number: u64,
    /// `None` for an image the harness kept only as a URL or a path.
    pub(crate) base64: Option<String>,
}

/// Every turn of `key`'s session that pasted images, oldest first. Claude
/// numbers across the session, so its reader keeps the paste ids. Codex and
/// OpenCode number from 1 in each message.
pub(crate) fn pasted_turns(
    key: &SessionKey,
    roots: &ChatRoots,
) -> Result<Vec<PastedTurn>, ChatReadError> {
    let mut reader = SessionReader::open(key, roots, 0)?;
    if key.harness.as_harness() == Harness::Claude {
        if let Source::Lines { path, .. } = &reader.source {
            return Ok(claude::pasted_turns(path)?);
        }
    }
    reader.whole_images = true;
    // Only OpenCode splits a message over events. A Codex row with no id takes
    // its timestamp as one, so two messages can share it.
    let split = key.harness.as_harness() == Harness::Opencode;
    let mut messages: Vec<(String, PastedTurn)> = Vec::new();
    for event in reader.poll()? {
        let ChatBody::UserMessage { id, parts, .. } = event.body else {
            continue;
        };
        let same = messages
            .last()
            .is_some_and(|(last, _)| split && !id.is_empty() && *last == id);
        if !same {
            let turn = PastedTurn {
                at_ms: event.at_ms,
                text: String::new(),
                images: Vec::new(),
            };
            messages.push((id, turn));
        }
        let Some((_, turn)) = messages.last_mut() else {
            continue;
        };
        for part in parts {
            match part {
                // Codex frames each image in tags that repeat its label.
                ContentPart::Text { text }
                    if text.starts_with("<image name=") || text == "</image>" => {}
                ContentPart::Text { text } => {
                    turn.text.push_str(&text);
                    turn.text.push('\n');
                }
                ContentPart::Image { image } => turn.images.push(PastedImage {
                    number: turn.images.len() as u64 + 1,
                    base64: match image {
                        ImageRef::Inline { data, .. } => data,
                        // A transcript never picks a file for the mux to read.
                        ImageRef::Url { .. } | ImageRef::Path { .. } => None,
                    },
                }),
                ContentPart::File { .. } => {}
            }
        }
    }
    let turns = messages.into_iter().map(|(_, turn)| turn);
    Ok(turns.filter(|turn| !turn.images.is_empty()).collect())
}

#[derive(Debug, thiserror::Error)]
pub enum ChatReadError {
    #[error("chat events: harness {0:?} has no reader (claude, codex, opencode, pi, omp and footnote do)")]
    UnsupportedHarness(String),
    #[error("chat events: no {harness} transcript for session {session_id:?}")]
    NotFound { harness: String, session_id: String },
    #[error("chat events: {0}")]
    Io(#[from] std::io::Error),
    #[error("chat events: opencode store: {0}")]
    Store(String),
    #[error("chat events: {0}")]
    Proto(#[from] ProtoError),
    #[error("chat events: the server refused the stream: {0}")]
    Refused(String),
}

/// Where transcripts live. [`ChatRoots::host`] is this machine's; tests
/// point at scratch dirs.
#[derive(Debug, Clone, Default)]
pub struct ChatRoots {
    /// Claude projects dirs and the Codex sessions tree.
    pub transcripts: Vec<PathBuf>,
    pub opencode_stores: Vec<PathBuf>,
}

impl ChatRoots {
    pub fn host() -> Self {
        Self {
            transcripts: crate::transcript_tail::transcript_roots(),
            opencode_stores: opencode::host_stores(),
        }
    }
}

/// One mapped body and its source timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct Mapped {
    pub at_ms: Option<i64>,
    pub body: ChatBody,
}

impl Mapped {
    pub fn new(at_ms: Option<i64>, body: ChatBody) -> Self {
        Self { at_ms, body }
    }
}

/// One harness's JSONL row mapping.
pub trait RowMapper: Send {
    /// The bodies one complete line maps to. `None` holds the line: the
    /// mapper waits for source it needs (a file the harness has not written
    /// yet), and the reader retries the same line on the next poll. A
    /// mapper holds only when `more` is false (it is the last complete
    /// line), and it changes no state when it holds.
    fn map(&mut self, line: &str, more: bool) -> Option<Vec<Mapped>>;
}

enum Source {
    Lines {
        path: PathBuf,
        offset: u64,
        mapper: Box<dyn RowMapper>,
    },
    Store(opencode::StoreTail),
}

pub struct SessionReader {
    source: Source,
    next_seq: u64,
    from_seq: u64,
    /// Set only by [`pasted_turns`], whose answer stays on this machine.
    whole_images: bool,
}

impl SessionReader {
    /// Locate `key`'s source under `roots`. Events below `from_seq` are read
    /// and dropped, never returned.
    pub fn open(key: &SessionKey, roots: &ChatRoots, from_seq: u64) -> Result<Self, ChatReadError> {
        let not_found = || ChatReadError::NotFound {
            harness: key.harness.clone(),
            session_id: key.session_id.clone(),
        };
        let source = match key.harness.as_str() {
            "agy" => {
                return Err(ChatReadError::Refused(
                    "this version does not show agy chats yet".into(),
                ))
            }
            "footnote" | "fnh" => {
                let found = crate::transcript_tail::find_transcripts_in(
                    &roots.transcripts,
                    &[&key.session_id],
                );
                let path = found.get(&key.session_id).cloned().ok_or_else(not_found)?;
                let path = if let Some(child) = &key.subagent {
                    if !crate::transcript_tail::transcript_uuid_shaped(child) {
                        return Err(not_found());
                    }
                    let child = path.with_extension("").join(format!("{child}.jsonl"));
                    if !child.is_file() {
                        return Err(not_found());
                    }
                    child
                } else {
                    path
                };
                Source::Lines {
                    path,
                    offset: 0,
                    mapper: Box::new(footnote::FootnoteMapper::default()),
                }
            }
            "claude" | "codex" => {
                let found = crate::transcript_tail::find_transcripts_in(
                    &roots.transcripts,
                    &[&key.session_id],
                );
                let path = found.get(&key.session_id).cloned().ok_or_else(not_found)?;
                let path = match (&key.subagent, key.harness.as_str()) {
                    (None, _) => path,
                    (Some(agent), "claude") => {
                        claude::subagent_path(&path, agent).ok_or_else(not_found)?
                    }
                    (Some(_), _) => return Err(not_found()),
                };
                let mapper: Box<dyn RowMapper> = if key.harness.as_harness() == Harness::Claude {
                    Box::new(claude::ClaudeMapper::new(&path))
                } else {
                    Box::new(codex::CodexMapper::default())
                };
                Source::Lines {
                    path,
                    offset: 0,
                    mapper,
                }
            }
            // pi has no subagents, so a subagent key never resolves.
            "pi" | "omp" => {
                let found = crate::transcript_tail::find_transcripts_in(
                    &roots.transcripts,
                    &[&key.session_id],
                );
                let path = found.get(&key.session_id).cloned().ok_or_else(not_found)?;
                if key.subagent.is_some() {
                    return Err(not_found());
                }
                Source::Lines {
                    path,
                    offset: 0,
                    mapper: Box::new(pi::PiMapper::default()),
                }
            }
            "opencode" => Source::Store(opencode::StoreTail::open(&roots.opencode_stores, key)?),
            other => return Err(ChatReadError::UnsupportedHarness(other.to_string())),
        };
        Ok(Self {
            source,
            next_seq: 0,
            from_seq,
            whole_images: false,
        })
    }

    /// A reader over one JSONL file with an explicit mapper.
    pub fn lines(path: PathBuf, mapper: Box<dyn RowMapper>, from_seq: u64) -> Self {
        Self {
            source: Source::Lines {
                path,
                offset: 0,
                mapper,
            },
            next_seq: 0,
            from_seq,
            whole_images: false,
        }
    }

    /// Every event the source gained since the last poll. A partial last
    /// line waits for its newline.
    pub fn poll(&mut self) -> Result<Vec<ChatEvent>, ChatReadError> {
        let mapped = match &mut self.source {
            Source::Lines {
                path,
                offset,
                mapper,
            } => poll_lines(path, offset, mapper.as_mut())?,
            Source::Store(store) => store.poll()?,
        };
        let mut out = Vec::with_capacity(mapped.len());
        let split = mapped.into_iter().flat_map(|(source, item)| {
            split_held(item)
                .into_iter()
                .map(move |item| (source.clone(), item))
        });
        for (source, mut item) in split {
            if !self.whole_images {
                cap_images(&mut item.body);
            }
            let seq = self.next_seq;
            self.next_seq += 1;
            if seq >= self.from_seq {
                out.push(ChatEvent {
                    seq,
                    at_ms: item.at_ms,
                    source,
                    body: item.body,
                });
            }
        }
        Ok(out)
    }
}

fn poll_lines(
    path: &Path,
    offset: &mut u64,
    mapper: &mut dyn RowMapper,
) -> Result<Vec<(SourceRef, Mapped)>, ChatReadError> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(*offset))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    // Only newline-terminated chunks are lines; a partial last one waits.
    let mut lines = buf
        .split_inclusive(|b| *b == b'\n')
        .filter(|chunk| chunk.ends_with(b"\n"))
        .peekable();
    let mut out = Vec::new();
    let mut consumed = 0usize;
    while let Some(chunk) = lines.next() {
        let more = lines.peek().is_some();
        let text = String::from_utf8_lossy(chunk.strip_suffix(b"\n").unwrap_or(chunk));
        let line = text.trim_end_matches('\r');
        if !line.trim().is_empty() {
            let Some(items) = mapper.map(line, more) else {
                break;
            };
            let source = SourceRef::Line {
                offset: *offset + consumed as u64,
            };
            out.extend(items.into_iter().map(|m| (source.clone(), m)));
        }
        consumed += chunk.len();
    }
    *offset += consumed as u64;
    Ok(out)
}

/// An ISO 8601 timestamp as epoch milliseconds.
pub(crate) fn iso_ms(text: Option<&str>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text?)
        .ok()
        .map(|t| t.timestamp_millis())
}

/// Harness-injected user text: a tag-led block (`<system-reminder>`, hook
/// output) or the AGENTS.md preamble Codex sends as a user message.
pub(crate) fn injected_text(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with('<') || text.starts_with("# AGENTS.md instructions")
}

/// The origin for a non-meta user text turn: a header-led turn is delivered
/// mail from the named sender, anything else a person typed. The stream
/// knows mail turns here, once, so no client re-derives the header test.
pub(crate) fn typed_or_mail(text: &str) -> UserOrigin {
    let first = text.lines().next().unwrap_or("");
    match fno_mail::delivered::header_of(first) {
        Some(fields) => UserOrigin::Mail {
            sender: fields.sender,
            id: fields.id,
        },
        None => UserOrigin::Typed,
    }
}

/// A held-release turn as one mail turn per held mail, so every client paints
/// senders; the row ids keep the release together. Any other body passes.
fn split_held(item: Mapped) -> Vec<Mapped> {
    let held = match &item.body {
        ChatBody::UserMessage {
            id,
            origin: UserOrigin::Typed,
            parts,
        } => fno_mail::delivered::held_release(first_text(parts)).map(|held| (id.clone(), held)),
        _ => None,
    };
    let Some((base, held)) = held else {
        return vec![item];
    };
    held.mails
        .into_iter()
        .enumerate()
        .map(|(n, mail)| {
            Mapped::new(
                item.at_ms,
                ChatBody::UserMessage {
                    id: fno_mail::delivered::held_row_id(held.count, &held.window, &base, n),
                    origin: UserOrigin::Mail {
                        sender: mail.sender,
                        id: mail.id,
                    },
                    parts: vec![ContentPart::Text { text: mail.body }],
                },
            )
        })
        .collect()
}

/// The first text part's text, for origin classification on a parts list.
pub(crate) fn first_text(parts: &[ContentPart]) -> &str {
    parts
        .iter()
        .find_map(|p| match p {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("")
}

pub const IDLE_POLL: std::time::Duration = std::time::Duration::from_millis(250);
const BATCH_EVENTS: usize = 256;
/// Well under `MAX_MSG_BYTES`, so a batch of inline images still fits.
const BATCH_BYTES: usize = 8 * 1024 * 1024;

/// Split by count and by encoded size.
pub fn batches(events: Vec<ChatEvent>) -> Vec<Vec<ChatEvent>> {
    let mut out = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    for event in events {
        let size = serde_json::to_vec(&event).map(|v| v.len()).unwrap_or(0);
        if !batch.is_empty() && (batch.len() == BATCH_EVENTS || bytes + size > BATCH_BYTES) {
            out.push(std::mem::take(&mut batch));
            bytes = 0;
        }
        bytes += size;
        batch.push(event);
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    out
}

/// Where [`pump`] sends batches: the mux socket and the app WebSocket each
/// implement it, so one loop answers when a chat stream polls and how big a
/// batch is.
pub trait BatchSink: Send {
    /// Deliver one batch. `false` means the client is gone.
    fn send(&mut self, batch: Vec<ChatEvent>) -> impl std::future::Future<Output = bool> + Send;
    /// Wait out one idle poll. `false` means the client is gone.
    fn idle(&mut self) -> impl std::future::Future<Output = bool> + Send;
}

/// Poll `reader` in `spawn_blocking` and feed `sink` until the client leaves
/// (`Ok`) or the source fails (`Err`).
pub async fn pump<S: BatchSink>(
    mut reader: SessionReader,
    sink: &mut S,
) -> Result<(), ChatReadError> {
    loop {
        let polled = tokio::task::spawn_blocking(move || {
            let result = reader.poll();
            (reader, result)
        })
        .await;
        let Ok((back, result)) = polled else {
            return Ok(());
        };
        reader = back;
        let events = result?;
        if events.is_empty() {
            if !sink.idle().await {
                return Ok(());
            }
            continue;
        }
        for batch in batches(events) {
            if !sink.send(batch).await {
                return Ok(());
            }
        }
    }
}

/// A live chat stream from a mux server, read without tokio.
pub struct ChatTail {
    stream: std::os::unix::net::UnixStream,
    done: bool,
}

/// Open `session`'s stream on the server at `socket`, from `from_seq` on.
pub fn tail_sync(
    socket: &Path,
    session: SessionKey,
    from_seq: u64,
) -> Result<ChatTail, ChatReadError> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    write_msg_sync(
        &mut stream,
        &ClientMsg::ChatTail {
            proto: crate::proto::PROTO_VERSION,
            build: crate::proto::BUILD_VERSION.to_string(),
            session,
            from_seq,
        },
    )?;
    Ok(ChatTail {
        stream,
        done: false,
    })
}

impl ChatTail {
    /// Adopt a stream whose ChatTail request was already sent by its transport.
    pub fn from_stream(stream: std::os::unix::net::UnixStream) -> Self {
        Self {
            stream,
            done: false,
        }
    }

    /// A second handle on the socket. Shutting it down ends a `next` that
    /// waits on an idle session, so a reader thread can be stopped.
    pub fn closer(&self) -> std::io::Result<std::os::unix::net::UnixStream> {
        self.stream.try_clone()
    }
}

impl Iterator for ChatTail {
    type Item = Result<Vec<ChatEvent>, ChatReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let refused = |reason: String| Some(Err(ChatReadError::Refused(reason)));
        match read_msg_sync::<_, ServerMsg>(&mut self.stream) {
            Ok(ServerMsg::ChatEvents { events, .. }) => Some(Ok(events)),
            Ok(ServerMsg::Err { msg, .. }) | Ok(ServerMsg::Bye { reason: msg }) => {
                self.done = true;
                refused(msg)
            }
            Ok(_) => {
                self.done = true;
                refused("an unexpected message on a chat stream".to_string())
            }
            Err(ProtoError::Closed) => {
                self.done = true;
                None
            }
            Err(error) => {
                self.done = true;
                Some(Err(error.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::proto::chat_event::{ChatBody, UserOrigin};
    use std::io::Write;

    #[test]
    fn the_wire_keeps_its_image_cap() {
        let big = crate::clipboard::base64(&vec![7u8; CHAT_IMAGE_INLINE_MAX + 1]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let row = serde_json::json!({"type": "user", "uuid": "u", "message": {"role": "user",
            "content": [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": big}}]}});
        std::fs::write(&path, format!("{row}\n")).unwrap();
        let mapper = Box::new(claude::ClaudeMapper::new(&path));
        let events = SessionReader::lines(path, mapper, 0).poll().unwrap();
        let ChatBody::UserMessage { parts, .. } = &events[0].body else {
            panic!("{events:?}");
        };
        assert!(
            matches!(
                &parts[0],
                ContentPart::Image {
                    image: ImageRef::Inline { data: None, .. }
                }
            ),
            "bytes past the cap never ride the wire"
        );
    }

    #[test]
    fn chat_events_seq_is_stable_across_a_chunked_live_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let rows = [
            r#"{"type":"user","uuid":"u1","timestamp":"2026-11-11T10:00:00Z","message":{"role":"user","content":"hello"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","content":[{"type":"text","text":"hi"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}"#,
        ];
        let whole = rows.join("\n") + "\n";
        std::fs::write(&path, &whole).unwrap();
        let mapper = || Box::new(claude::ClaudeMapper::new(&path)) as Box<dyn RowMapper>;
        let replay = SessionReader::lines(path.clone(), mapper(), 0)
            .poll()
            .unwrap();

        let live_path = dir.path().join("live.jsonl");
        std::fs::write(&live_path, "").unwrap();
        let mut live = SessionReader::lines(live_path.clone(), mapper(), 0);
        let cut_a = whole.find("\n").unwrap() + 20;
        let cut_b = whole.rfind("{\"type\":\"user\"").unwrap() + 5;
        let mut got = Vec::new();
        for chunk in [&whole[..cut_a], &whole[cut_a..cut_b], &whole[cut_b..]] {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&live_path)
                .unwrap();
            f.write_all(chunk.as_bytes()).unwrap();
            got.extend(live.poll().unwrap());
        }
        let pairs = |events: &[ChatEvent]| {
            events
                .iter()
                .map(|e| (e.seq, e.body.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(pairs(&got), pairs(&replay));
        assert!(replay.iter().enumerate().all(|(i, e)| e.seq == i as u64));
        assert_eq!(replay.len(), 6, "{replay:#?}");
        assert!(matches!(
            &replay[0].body,
            ChatBody::UserMessage {
                origin: UserOrigin::Typed,
                ..
            }
        ));

        let resumed = SessionReader::lines(path.clone(), mapper(), 3)
            .poll()
            .unwrap();
        assert_eq!(pairs(&resumed), pairs(&replay[3..]));
    }
}
