//! The app API's version document and chat stream, served on the attention
//! door. `GET /v1` names the API; `GET /v1/chat/{harness}/{session_id}` is a
//! WebSocket over the same readers and the same poll loop the mux socket's
//! `ChatTail` uses, so a phone or browser reads what the desktop app reads.

use super::phone::{Access, Caller};
use crate::attention_api::bearer;
use crate::chat_events::{pump, BatchSink, ChatReadError, ChatRoots, SessionReader, IDLE_POLL};
use crate::proto::chat_event::{ChatEvent, SessionKey};
use crate::proto::{BUILD_VERSION, PROTO_VERSION};
use crate::trusted_config::TrustedFile;
use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Every `/v1` path the door serves: the list `GET /v1` returns.
const ROUTES: &[&str] = &[
    "/v1",
    "/v1/fleet",
    "/v1/attention/items",
    "/v1/attention/items/{id}",
    "/v1/attention/items/{id}/answer",
    "/v1/chat/{harness}/{session_id}",
];

/// The WebSocket subprotocol the server selects. A browser also offers
/// `bearer.<token>`, because it cannot set an `Authorization` header.
const SUBPROTOCOL: &str = "fno.v1";
const TOKEN_PREFIX: &str = "bearer.";
const INBOUND_CAP: usize = 64 * 1024;
/// A quiet session still pings, so a proxy on the path keeps the socket.
const PING_EVERY: Duration = Duration::from_secs(30);

pub fn router(roots: ChatRoots) -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route("/v1", get(version))
        .route("/v1/chat/{harness}/{session_id}", get(chat))
        .with_state(roots)
}

async fn version(axum::Extension(_caller): axum::Extension<Caller>) -> Response {
    crate::attention_api::to_response((
        200,
        json!({"api":1,"build":BUILD_VERSION,"proto":PROTO_VERSION,"routes":ROUTES}),
    ))
}

/// The token a WebSocket client sent: the bearer header (native clients), or
/// the `bearer.<token>` subprotocol (browsers). Never the query string.
pub(super) fn ws_token(headers: &HeaderMap) -> Option<String> {
    bearer(headers).or_else(|| {
        headers
            .get_all("sec-websocket-protocol")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .find_map(|p| p.trim().strip_prefix(TOKEN_PREFIX))
            .map(str::to_string)
    })
}

#[derive(Deserialize)]
struct ChatQuery {
    since: Option<u64>,
    subagent: Option<String>,
    tail: Option<usize>,
}

async fn chat(
    ws: WebSocketUpgrade,
    Path((harness, session_id)): Path<(String, String)>,
    Query(query): Query<ChatQuery>,
    axum::Extension(file): axum::Extension<TrustedFile>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(access): axum::Extension<Arc<Access>>,
    State(roots): State<ChatRoots>,
) -> Response {
    let ws = ws.protocols([SUBPROTOCOL]).max_message_size(INBOUND_CAP);
    let key = SessionKey {
        harness,
        session_id,
        subagent: query.subagent,
    };
    let since = query.since.unwrap_or(0);
    ws.on_upgrade(move |socket| stream(socket, roots, key, since, query.tail, access, caller, file))
}

#[allow(clippy::too_many_arguments)]
async fn stream(
    mut socket: WebSocket,
    roots: ChatRoots,
    key: SessionKey,
    since: u64,
    tail: Option<usize>,
    access: Arc<Access>,
    caller: Caller,
    file: TrustedFile,
) {
    if !access.still_allowed(&caller, &file) {
        // Revocation can land after upgrade and before the first reader poll.
        drop(
            socket
                .send(Message::Close(Some(CloseFrame {
                    code: close_code::POLICY,
                    reason: "invite or token revoked".into(),
                })))
                .await,
        );
        return;
    }
    tokio::select! {
        _ = stream_data(&mut socket,roots,key,since,tail) => {},
        _ = revoked(&access,&caller,&file) => {
            // A failed close means the peer already left.
            drop(socket.send(Message::Close(Some(CloseFrame {code:close_code::POLICY,reason:"invite or token revoked".into()}))).await);
        }
    }
}
async fn revoked(access: &Access, caller: &Caller, file: &TrustedFile) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !access.still_allowed(caller, file) {
            return;
        }
    }
}
async fn stream_data(
    socket: &mut WebSocket,
    roots: ChatRoots,
    key: SessionKey,
    since: u64,
    tail: Option<usize>,
) {
    let open_key = key.clone();
    let opened =
        tokio::task::spawn_blocking(move || SessionReader::open(&open_key, &roots, since)).await;
    let mut reader = match opened {
        Ok(Ok(reader)) => reader,
        Ok(Err(error)) => return fail(socket, &error).await,
        Err(_) => return,
    };
    let initial = tokio::task::spawn_blocking(move || {
        let events = reader.poll();
        (reader, events)
    })
    .await;
    let Ok((reader, events)) = initial else {
        return;
    };
    let events = match events {
        Ok(events) => events,
        Err(error) => return fail(socket, &error).await,
    };
    let (events, earlier) = tail_events(events, tail);
    let mut sink = WsSink {
        socket,
        key,
        last_ping: Instant::now(),
    };
    if earlier
        && sink
            .socket
            .send(Message::Text(
                json!({"v":1,"earlier":true}).to_string().into(),
            ))
            .await
            .is_err()
    {
        return;
    }
    for batch in crate::chat_events::batches(events) {
        if !sink.send(batch).await {
            return;
        }
    }
    if let Err(error) = pump(reader, &mut sink).await {
        fail(socket, &error).await;
    }
}

/// One error frame, then close 1011.
async fn fail(socket: &mut WebSocket, error: &ChatReadError) {
    socket
        .send(Message::Text(error_frame(error).into()))
        .await
        .ok();
    socket
        .send(Message::Close(Some(CloseFrame {
            code: close_code::ERROR,
            reason: "chat stream failed".into(),
        })))
        .await
        .ok();
}

struct WsSink<'a> {
    socket: &'a mut WebSocket,
    key: SessionKey,
    last_ping: Instant,
}

fn tail_events(mut events: Vec<ChatEvent>, tail: Option<usize>) -> (Vec<ChatEvent>, bool) {
    let count = tail.unwrap_or(0);
    let earlier = count > 0 && events.len() > count;
    if earlier {
        events.drain(..events.len() - count);
    }
    (events, earlier)
}
impl BatchSink for WsSink<'_> {
    async fn send(&mut self, batch: Vec<ChatEvent>) -> bool {
        let frame = event_frame(&self.key, &batch);
        self.socket.send(Message::Text(frame.into())).await.is_ok()
    }

    async fn idle(&mut self) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(IDLE_POLL) => {
                if self.last_ping.elapsed() < PING_EVERY {
                    return true;
                }
                self.last_ping = Instant::now();
                self.socket.send(Message::Ping(Vec::new().into())).await.is_ok()
            }
            // Read-only: inbound messages are dropped; a close or error ends the stream.
            inbound = self.socket.recv() => {
                matches!(inbound, Some(Ok(m)) if !matches!(m, Message::Close(_)))
            }
        }
    }
}

fn event_frame(session: &SessionKey, events: &[ChatEvent]) -> String {
    json!({"v": 1, "session": session, "events": events}).to_string()
}

fn error_frame(error: &ChatReadError) -> String {
    let kind = match error {
        ChatReadError::UnsupportedHarness(_) => "unsupported_harness",
        ChatReadError::NotFound { .. } | ChatReadError::NoAgyTranscript => "not_found",
        _ => "io",
    };
    json!({"v": 1, "error": {"kind": kind, "message": error.to_string()}}).to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::chat_events::batches;
    use axum::http::HeaderValue;
    use serde_json::Value;

    const SID: &str = "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d";

    fn key(harness: &str) -> SessionKey {
        SessionKey {
            harness: harness.into(),
            session_id: SID.into(),
            subagent: None,
        }
    }

    #[test]
    fn ws_token_reads_header_then_subprotocol_never_a_query() {
        let mut headers = HeaderMap::new();
        assert_eq!(ws_token(&headers), None);
        headers.insert(
            "sec-websocket-protocol",
            HeaderValue::from_static("fno.v1, bearer.abc123"),
        );
        assert_eq!(ws_token(&headers).as_deref(), Some("abc123"));
        headers.insert("authorization", HeaderValue::from_static("Bearer hdr"));
        assert_eq!(ws_token(&headers).as_deref(), Some("hdr"));
    }

    #[test]
    fn phone_chat_tail_resumes_and_reports_unsupported_harness() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(projects.join("-repo")).unwrap();
        std::fs::write(
            projects.join("-repo").join(format!("{SID}.jsonl")),
            concat!(
                r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"hello"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","content":[{"type":"text","text":"hi"}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let roots = ChatRoots {
            transcripts: vec![projects],
            opencode_stores: Vec::new(),
        };
        let seqs = |since: u64| -> Vec<u64> {
            let mut reader = SessionReader::open(&key("claude"), &roots, since)
                .ok()
                .unwrap();
            batches(reader.poll().unwrap())
                .iter()
                .flat_map(|b| {
                    let frame: Value =
                        serde_json::from_str(&event_frame(&key("claude"), b)).unwrap();
                    assert_eq!(frame["v"], 1);
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|e| e["seq"].as_u64().unwrap())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let mut reader = SessionReader::open(&key("claude"), &roots, 0).unwrap();
        let (last, earlier) = tail_events(reader.poll().unwrap(), Some(2));
        assert!(earlier);
        assert_eq!(last.len(), 2);
        let all = seqs(0);
        assert_eq!(all, (0..all.len() as u64).collect::<Vec<_>>());
        assert_eq!(last[0].seq, all.len() as u64 - 2);
        let tail = all.len() as u64 - 2;
        assert_eq!(seqs(tail), vec![tail, tail + 1]);

        let refused = SessionReader::open(&key("unknown-harness"), &roots, 0)
            .err()
            .unwrap();
        let frame: Value = serde_json::from_str(&error_frame(&refused)).unwrap();
        assert_eq!(frame["error"]["kind"], "unsupported_harness");
    }
    #[tokio::test]
    async fn phone_revocation_between_upgrade_and_first_frame_sends_policy_close() {
        use futures_util::StreamExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[[web.invites]]\nemail='operator@example.test'\nscope='*'\nrole='owner'\n",
        )
        .unwrap();
        let file = TrustedFile::Global(path.clone());
        let access = Arc::new(Access::new(file.clone(), dir.path(), true));
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move |ws: WebSocketUpgrade| {
                let access = access.clone();
                let file = file.clone();
                let path = path.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        std::fs::write(path, "").unwrap();
                        stream(
                            socket,
                            ChatRoots {
                                transcripts: vec![],
                                opencode_stores: vec![],
                            },
                            key("claude"),
                            0,
                            None,
                            access,
                            Caller::Phone("operator@example.test".into()),
                            file,
                        )
                        .await;
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/"))
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap();
        assert!(
            matches!(&received,Some(Ok(tokio_tungstenite::tungstenite::Message::Close(Some(frame)))) if u16::from(frame.code)==1008),
            "{received:?}"
        );
        server.abort();
    }
}
