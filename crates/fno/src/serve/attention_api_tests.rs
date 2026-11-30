//! The GET item routes' sink-token gate: a request without a valid
//! bearer is refused, and the documented ntfy tap fallback still opens the
//! one-item route through the `t=` query form. Each test sends bytes over
//! TCP to [`super::router_with_io`] with an in-memory IO and starts no
//! process.

use super::tests::{item_json, MemIo};
use super::{router_with_io, SharedIo};
use crate::trusted_config::TrustedFile;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The suite's handler IO: `MemIo` behind a mutex, so the shared router
/// extension can take it mutably per request.
struct SharedMem(Mutex<MemIo>);

impl super::ApiIo for SharedMem {
    fn items(&mut self) -> Result<(String, Vec<Value>), String> {
        self.0.lock().unwrap().items()
    }
    fn journal_text(&mut self) -> Result<String, String> {
        self.0.lock().unwrap().journal_text()
    }
    fn append_row(&mut self, row: &Value) -> Result<(), String> {
        self.0.lock().unwrap().append_row(row)
    }
    fn clear(&mut self, id: &str, answer_text: &str) -> Result<(), String> {
        self.0.lock().unwrap().clear(id, answer_text)
    }
}

async fn get(addr: std::net::SocketAddr, target: &str, token: Option<&str>) -> String {
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let head =
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

/// One global sink whose token is `HOME` (always set, never carries a
/// space, so the `t=` form stays a legal request target); `PATH` forges.
async fn served() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("config.toml");
    std::fs::write(
        &global,
        "[[attention.sinks]]\nname = \"phone\"\ntype = \"webhook\"\nurl = \"https://phone.example\"\ntoken_env = \"HOME\"\n",
    )
    .unwrap();
    let io: SharedIo = Arc::new(SharedMem(Mutex::new(MemIo {
        items: vec![item_json("q-1", "question", 2)],
        ..MemIo::default()
    })));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // The tempdir must outlive the requests: move it into the server task.
    let server = tokio::spawn(async move {
        let _dir = dir;
        axum::serve(listener, router_with_io(TrustedFile::Global(global), io))
            .await
            .unwrap();
    });
    (addr, server)
}

/// Both GET item doors refuse a missing or unmatched bearer, and
/// the tap fallback (`t=`) still returns the item.
#[tokio::test]
async fn get_items_check_the_sink_token_and_the_tap_fallback_still_works() {
    let (addr, server) = served().await;
    let trusted = std::env::var("HOME").unwrap();
    let forged = std::env::var("PATH").unwrap();

    for target in ["/v1/attention/items", "/v1/attention/items/q-1"] {
        for token in [None, Some(forged.as_str())] {
            let text = get(addr, target, token).await;
            assert!(
                text.starts_with("HTTP/1.1 401"),
                "{target} token={token:?}: {text}"
            );
        }
    }

    // The documented fallback: a tap opens the JSON route with `t=` and no
    // header; the header form still reads the list.
    let text = get(addr, &format!("/v1/attention/items/q-1?t={trusted}"), None).await;
    assert!(text.starts_with("HTTP/1.1 200"), "tap fallback: {text}");
    assert!(text.contains("title q-1"), "the item body: {text}");
    let text = get(addr, "/v1/attention/items", Some(&trusted)).await;
    assert!(text.starts_with("HTTP/1.1 200"), "bearer list: {text}");
    assert!(text.contains("q-1"), "{text}");
    server.abort();
}
