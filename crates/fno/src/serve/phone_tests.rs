use super::*;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
async fn login(access: &Access, req: &Request<Body>) -> Result<String, (StatusCode, &'static str)> {
    access
        .login(
            req.headers(),
            req.extensions()
                .get::<ConnectInfo<std::net::SocketAddr>>()
                .map(|p| p.0),
            req.method() == axum::http::Method::POST,
        )
        .await
}

#[tokio::test]
async fn phone_login_checks_every_network_and_invite_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[[web.invites]]\nemail='operator@example.test'\nscope='*'\nrole='owner'\n",
    )
    .unwrap();
    let access = Access::with_name(TrustedFile::Global(file.clone()), true, "demo.tail.ts.net");
    let mut req = Request::builder()
        .uri("/app")
        .header("host", "demo.tail.ts.net")
        .header("tailscale-user-login", "operator@example.test")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
    ));
    assert!(login(&access, &req).await.is_ok());
    for (key, value) in [
        ("host", "wrong.tail.ts.net"),
        ("origin", "https://foreign.test"),
        ("sec-fetch-site", "cross-site"),
        ("tailscale-user-login", "stranger@example.test"),
    ] {
        let saved = req.headers().get(key).cloned();
        req.headers_mut()
            .insert(key, HeaderValue::from_str(value).unwrap());
        assert!(login(&access, &req).await.is_err(), "{key}");
        if let Some(saved) = saved {
            req.headers_mut().insert(key, saved);
        } else {
            req.headers_mut().remove(key);
        }
    }
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "192.0.2.1:1234".parse::<std::net::SocketAddr>().unwrap(),
    ));
    assert!(login(&access, &req).await.is_err());
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let wide = Access::with_name(TrustedFile::Global(file.clone()), false, "demo.tail.ts.net");
    assert!(login(&wide, &req).await.is_err());
    req.headers_mut()
        .insert("upgrade", HeaderValue::from_static("websocket"));
    assert!(
        login(&access, &req).await.is_err(),
        "socket requires Origin"
    );
    req.headers_mut().insert(
        "origin",
        HeaderValue::from_static("https://demo.tail.ts.net"),
    );
    assert!(login(&access, &req).await.is_ok());
    req.headers_mut().remove("upgrade");
    req.headers_mut().remove("origin");
    *req.method_mut() = axum::http::Method::POST;
    req.headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(
        login(&access, &req).await.is_err(),
        "browser POST requires Origin"
    );
    req.headers_mut().insert(
        "origin",
        HeaderValue::from_static("https://demo.tail.ts.net"),
    );
    assert!(login(&access, &req).await.is_ok());
    for rows in [
        "",
        "[[web.invites]]\nemail='operator@example.test'\nscope='demo-node'\nrole='owner'\n",
        "[[web.invites]]\nemail='operator@example.test'\nscope='*'\nrole='editor'\n",
        "invalid[",
    ] {
        std::fs::write(&file, rows).unwrap();
        assert!(
            login(&access, &req).await.is_err(),
            "missing, scoped, lower role and malformed invites all refuse"
        );
    }
}

#[test]
fn phone_page_uses_only_versioned_data_and_safe_dom() {
    let page = include_str!("phone_app.html");
    assert!(!page.contains("innerHTML"));
    assert!(page.contains("v1/attention/items"));
    assert!(page.contains("v1/chat/"));
    assert!(page.contains("textContent"));
}
#[derive(Default)]
struct TestIo {
    rows: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    permission: bool,
}
impl crate::attention_api::ApiIo for TestIo {
    fn items(&mut self) -> Result<(String, Vec<serde_json::Value>), String> {
        Ok((
            "now".into(),
            vec![
                serde_json::json!({"id":"q-demo","state":"open","kind":"question","title":"Ship the sample?","options":["Yes"],"subject":if self.permission {"sample permission ask 1"}else{"sample"}}),
            ],
        ))
    }
    fn journal_text(&mut self) -> Result<String, String> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .map(|row| format!("{row}\n"))
            .collect())
    }
    fn append_row(&mut self, row: &serde_json::Value) -> Result<(), String> {
        self.rows.lock().unwrap().push(row.clone());
        Ok(())
    }
    fn clear(&mut self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}
fn fixture() -> (tempfile::TempDir, TrustedFile, Arc<Access>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[[web.invites]]\nemail='operator@example.test'\nscope='*'\nrole='owner'\n",
    )
    .unwrap();
    let file = TrustedFile::Global(path);
    let access = Arc::new(Access::with_name(file.clone(), true, "demo.tail.ts.net"));
    (dir, file, access)
}
async fn serve(app: axum::Router) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, server)
}
async fn get(addr: std::net::SocketAddr, path: &str, headers: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    socket.write_all(format!("GET {path} HTTP/1.1\r\nHost: demo.tail.ts.net\r\n{headers}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    reply
}
const LOGIN: &str = "Tailscale-User-Login: operator@example.test\r\n";
#[tokio::test]
async fn phone_router_requires_credentials_on_every_route_and_rechecks_invites() {
    let (_dir, file, access) = fixture();
    let app = crate::attention_api::router_with_access(
        file.clone(),
        Arc::new(|| Box::new(TestIo::default())),
        access,
    );
    let (addr, server) = serve(app).await;
    for path in [
        "/app",
        "/v1",
        "/v1/fleet",
        "/v1/attention/items",
        "/v1/attention/items/q-demo",
        "/v1/chat/claude/demo",
    ] {
        let reply = get(addr, path, "").await;
        assert!(reply.starts_with("HTTP/1.1 401"), "{path}: {reply}");
    }
    let refused = get(addr, "/app", "").await;
    assert!(refused.contains("text/html"));
    assert!(refused.contains("Phone access is unavailable"));
    assert!(refused.contains("Open the address through Tailscale Serve"));
    for path in ["/app", "/v1", "/v1/attention/items"] {
        let reply = get(addr, path, LOGIN).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{path}: {reply}");
        if path == "/v1" {
            assert!(reply.contains("\"api\":1"));
            assert!(reply.contains("/v1/chat/"));
            assert!(reply.contains("/v1/fleet"));
        }
    }
    if let TrustedFile::Global(path) = file {
        std::fs::write(path, "").unwrap();
    }
    assert!(get(addr, "/app", LOGIN).await.starts_with("HTTP/1.1 403"));
    server.abort();
}
#[test]
fn phone_fleet_orders_questions_and_keeps_read_failure_and_remote_reason() {
    let model:Model=serde_json::from_value(serde_json::json!({"age_s":42,"fleet_error":{"reason":"offline"},"waiting":{"questions":[{"id":"q-demo","node":"demo-node"}]},"machines":[{"host":"demo-mac","local":true,"leads":[{"seats":[{"name":"writing","status":"writing"},{"name":"asker","status":"writing","harness":"claude","session_id":"demo","work":{"id":"demo-node","title":"Sample"}},{"name":"blocked","status":"blocked"}]}]},{"host":"other-mac","local":false,"leads":[{"seats":[{"name":"remote","harness":"claude","session_id":"demo"}]}]}]})).unwrap();
    let fleet = project(model);
    assert_eq!(fleet.age_s, Some(42));
    assert_eq!(fleet.error.unwrap().reason, "offline");
    assert_eq!(fleet.seats.first().unwrap().name, "asker");
    assert_eq!(fleet.seats.get(1).unwrap().name, "blocked");
    let remote = fleet.seats.iter().find(|s| s.name == "remote").unwrap();
    assert!(!remote.chat.open);
    assert_eq!(
        remote.chat.reason.as_deref(),
        Some("Chat is on another Mac")
    );
}
#[tokio::test]
async fn phone_notification_keeps_mount_relative_and_encodes_question() {
    let (_dir, file, access) = fixture();
    let (addr, server) = serve(crate::attention_api::router_with_access(
        file,
        Arc::new(|| Box::new(TestIo::default())),
        access,
    ))
    .await;
    let refused = get(addr, "/hq?question=q-demo", "").await;
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    assert!(refused.contains("text/html"));
    assert!(refused.contains("Phone access is unavailable"));
    let reply = get(addr, "/hq?question=q-demo%26x", LOGIN).await;
    assert!(reply.starts_with("HTTP/1.1 307"), "{reply}");
    assert!(
        reply
            .to_ascii_lowercase()
            .contains("location: app?q=q-demo%26x"),
        "{reply}"
    );
    server.abort();
}
#[tokio::test]
async fn phone_chat_closes_after_live_invite_revocation() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let (dir, file, access) = fixture();
    let roots = dir.path().join("projects");
    std::fs::create_dir_all(roots.join("-demo")).unwrap();
    let sid = "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d";
    std::fs::write(roots.join("-demo").join(format!("{sid}.jsonl")),"{\"type\":\"user\",\"uuid\":\"sample\",\"message\":{\"role\":\"user\",\"content\":\"Made-up sample\"}}\n").unwrap();
    let app = crate::chat_ws::router(crate::chat_events::ChatRoots {
        transcripts: vec![roots],
        opencode_stores: vec![],
    })
    .layer(axum::middleware::from_fn(gate))
    .layer(Extension(file.clone()))
    .layer(Extension(access));
    let (addr, server) = serve(app).await;
    let mut req = format!("ws://{addr}/v1/chat/claude/{sid}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("host", HeaderValue::from_static("demo.tail.ts.net"));
    req.headers_mut().insert(
        "origin",
        HeaderValue::from_static("https://demo.tail.ts.net"),
    );
    req.headers_mut().insert(
        "tailscale-user-login",
        HeaderValue::from_static("operator@example.test"),
    );
    let mut missing_origin = req.clone();
    missing_origin.headers_mut().remove("origin");
    let refusal = tokio_tungstenite::connect_async(missing_origin).await;
    assert!(
        matches!(refusal, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == 403)
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(first.to_text().unwrap().contains("Made-up sample"));
    if let TrustedFile::Global(path) = file {
        std::fs::write(path, "").unwrap();
    }
    let closed = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        matches!(closed,tokio_tungstenite::tungstenite::Message::Close(Some(frame)) if u16::from(frame.code)==1008)
    );
    server.abort();
}

#[tokio::test]
async fn phone_answer_records_login_once_and_refuses_permission_without_writing() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_dir, file, access) = fixture();
    let rows = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let mut permission = false;
    for expected in ["200", "403"] {
        let saved = rows.clone();
        let io: crate::attention_api::IoFactory = Arc::new(move || {
            Box::new(TestIo {
                rows: saved.clone(),
                permission,
            })
        });
        let (addr, server) = serve(crate::attention_api::router_with_access(
            file.clone(),
            io,
            access.clone(),
        ))
        .await;
        for _ in 0..2 {
            let body = r#"{"option":1,"idempotency_key":"sample-answer"}"#;
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream.write_all(format!("POST /v1/attention/items/q-demo/answer HTTP/1.1\r\nHost: demo.tail.ts.net\r\n{LOGIN}Origin: https://demo.tail.ts.net\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.unwrap();
            assert!(
                reply.starts_with(&format!("HTTP/1.1 {expected}")),
                "{reply}"
            );
        }
        assert_eq!(rows.lock().unwrap().len(), 1);
        server.abort();
        permission = true;
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        data: Provenance,
    }
    #[derive(serde::Deserialize)]
    struct Provenance {
        sink: String,
        identity: String,
        authority: String,
    }
    let rows = rows.lock().unwrap();
    let row: Envelope = serde_json::from_value(rows.first().unwrap().clone()).unwrap();
    assert_eq!(row.data.sink, "phone");
    assert_eq!(row.data.identity, "operator@example.test");
    assert_eq!(row.data.authority, "sink");
}

#[test]
fn phone_permission_refusal_does_not_remove_sink_deny() {
    let mut io = TestIo {
        permission: true,
        ..Default::default()
    };
    let sinks = [crate::attention_api::SinkAuth {
        name: "ntfy".into(),
        token: "sample".into(),
    }];
    let (status, _) = crate::attention_api::handle_answer(
        &mut io,
        &sinks,
        "q-demo",
        Some("sample"),
        None,
        br#"{"words":"deny","idempotency_key":"sink-deny"}"#,
    );
    assert_eq!(status, 200);
    assert_eq!(io.rows.lock().unwrap().len(), 1);
}

#[test]
fn phone_client_preserves_drafts_retries_and_safe_content() {
    use crate::process_admission::{OutputBounded, LOCAL_SECS};
    let output = std::process::Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/phone-client.mjs"
        ))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/serve/phone_app.html"
        ))
        .output_bounded(LOCAL_SECS)
        .expect("Node is required for the phone client contract tests");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
