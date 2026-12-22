//! Phone access on the loopback attention door. Sink tokens retain their
//! existing authority; a proxy login needs a live, machine-wide owner invite.
use crate::remote::tailnet::{CliTailnet, Tailnet};
use crate::trusted_config::TrustedFile;
use crate::web_invites::{InviteSource, Role};
use axum::{
    body::Body,
    extract::{ConnectInfo, Extension},
    http::{Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) enum Caller {
    Sink(crate::attention_api::SinkAuth),
    Phone(String),
}

pub(super) struct Access {
    invites: InviteSource,
    loopback: bool,
    name: tokio::sync::Mutex<(Option<String>, Instant)>,
}
impl Access {
    pub(super) fn new(file: TrustedFile, startup: &std::path::Path, loopback: bool) -> Self {
        Self {
            invites: InviteSource::for_bridge(file, startup),
            loopback,
            name: tokio::sync::Mutex::new((None, Instant::now() - Duration::from_secs(61))),
        }
    }
    #[cfg(test)]
    fn with_name(file: TrustedFile, loopback: bool, name: &str) -> Self {
        Self {
            invites: InviteSource::at_bind(file, &[]).0,
            loopback,
            name: tokio::sync::Mutex::new((Some(name.into()), Instant::now())),
        }
    }
    async fn host(&self, host: &str) -> bool {
        let mut cached = self.name.lock().await;
        if cached.0.as_deref() == Some(host) && cached.1.elapsed() < Duration::from_secs(60) {
            return true;
        }
        if cached.1.elapsed() >= Duration::from_secs(60) {
            cached.1 = Instant::now();
            cached.0 =
                tokio::task::spawn_blocking(|| CliTailnet.status().ok().and_then(|s| s.dns_name))
                    .await
                    .unwrap_or_default();
        }
        cached.0.as_deref() == Some(host)
    }
    fn invited(&self, login: &str) -> bool {
        self.invites.read().list().is_some_and(|rows| {
            rows.iter()
                .any(|i| i.email == login && i.scope == "*" && i.role == Role::Owner)
        })
    }
    async fn login(&self, req: &Request<Body>) -> Result<String, (StatusCode, &'static str)> {
        let h = req.headers();
        let Some(login) = h
            .get("tailscale-user-login")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim().to_ascii_lowercase())
        else {
            return Err((
                StatusCode::UNAUTHORIZED,
                "a sink token or invited tailnet login is required",
            ));
        };
        if !self.loopback
            || !req
                .extensions()
                .get::<ConnectInfo<std::net::SocketAddr>>()
                .is_some_and(|p| p.0.ip().is_loopback())
        {
            return Err((
                StatusCode::FORBIDDEN,
                "phone login requires a loopback bind and peer",
            ));
        }
        let host = h.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !self.host(host).await {
            return Err((
                StatusCode::FORBIDDEN,
                "Host does not name this machine's tailnet name",
            ));
        }
        browser_guard(h, req.method() == axum::http::Method::POST)?;
        if !self.invited(&login) {
            return Err((
                StatusCode::FORBIDDEN,
                "phone access requires a live owner invite with scope *",
            ));
        }
        Ok(login)
    }
    pub(super) fn still_allowed(&self, caller: &Caller, file: &TrustedFile) -> bool {
        match caller {
            Caller::Phone(login) => self.loopback && self.invited(login),
            Caller::Sink(sink) => crate::attention_api::authorize(
                &crate::attention_api::load_sink_auth(file),
                Some(&sink.token),
            )
            .is_ok(),
        }
    }
}
fn browser_guard(h: &axum::http::HeaderMap, post: bool) -> Result<(), (StatusCode, &'static str)> {
    if h.get("sec-fetch-site").is_some_and(|v| v == "cross-site") {
        return Err((StatusCode::FORBIDDEN, "cross-site requests are refused"));
    }
    let socket = h
        .get("upgrade")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let browser = h.contains_key("sec-fetch-site")
        || h.contains_key("sec-fetch-mode")
        || h.contains_key("origin");
    if (socket || (post && browser)) && !h.contains_key("origin") {
        return Err((StatusCode::FORBIDDEN, "Origin is required"));
    }
    if crate::web_answer::same_origin(h).is_err() {
        return Err((StatusCode::FORBIDDEN, "Origin does not match Host"));
    }
    Ok(())
}
pub(super) async fn gate(
    Extension(access): Extension<Arc<Access>>,
    Extension(file): Extension<TrustedFile>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    if let Err(e) = browser_guard(req.headers(), req.method() == axum::http::Method::POST) {
        return crate::attention_api::to_response((e.0.as_u16(),serde_json::json!({"detail":e.1})));
    }
    let token = crate::chat_ws::ws_token(req.headers()).or_else(|| {
        let path = req.uri().path();
        if req.method() == axum::http::Method::GET
            && path.starts_with("/v1/attention/items/")
            && !path.ends_with("/answer")
        {
            axum::extract::Query::<crate::attention_api::TapQuery>::try_from_uri(req.uri())
                .ok()
                .and_then(|q| q.t)
        } else {
            None
        }
    });
    let caller = if let Some(token) = token {
        let sinks = crate::attention_api::load_sink_auth(&file);
        match crate::attention_api::authorize(&sinks, Some(&token)) {
            Ok(s) => Caller::Sink(s.clone()),
            Err(e) => return crate::attention_api::to_response(e),
        }
    } else {
        match access.login(&req).await {
            Ok(login) => Caller::Phone(login),
            Err((code, text)) => {
                return crate::attention_api::to_response((
                    code.as_u16(),
                    serde_json::json!({"detail":text}),
                ))
            }
        }
    };
    req.extensions_mut().insert(caller);
    next.run(req).await
}
pub(super) fn router() -> axum::Router {
    axum::Router::new()
        .route("/app", axum::routing::get(page))
        .route("/hq", axum::routing::get(notification))
        .route("/v1/fleet", axum::routing::get(fleet))
}
async fn page() -> Response {
    crate::web::html_response(crate::web_core::house(include_str!("phone_app.html")))
}
async fn notification(
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut target = String::from("app");
    if let Some(id) = q.get("question") {
        target.push_str("?q=");
        for b in id.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                target.push(char::from(b));
            } else {
                target.push_str(&format!("%{b:02X}"));
            }
        }
    }
    axum::response::Redirect::temporary(&target).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Model {
    measured_at: Option<u64>,
    age_s: Option<u64>,
    fleet_error: Option<FleetError>,
    seat_error: Option<String>,
    machines: Vec<Machine>,
    waiting: Waiting,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Waiting {
    questions: Vec<Question>,
}
#[derive(Deserialize)]
struct Question {
    id: String,
    node: Option<String>,
}
#[derive(Deserialize, Serialize)]
struct FleetError {
    reason: String,
}
#[derive(Deserialize)]
struct Machine {
    host: String,
    local: bool,
    leads: Vec<Lead>,
}
#[derive(Deserialize)]
struct Lead {
    seats: Vec<RawSeat>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawSeat {
    name: String,
    role: Option<String>,
    harness: Option<String>,
    session_id: Option<String>,
    status: String,
    status_age_s: Option<i64>,
    work: Option<Work>,
    progress: Option<String>,
}
#[derive(Deserialize)]
struct Work {
    id: String,
    title: Option<String>,
}
#[derive(Serialize)]
struct Seat {
    machine: String,
    local: bool,
    name: String,
    role: Option<String>,
    harness: Option<String>,
    session_id: Option<String>,
    title: Option<String>,
    node: Option<String>,
    state: String,
    state_age_s: Option<i64>,
    question: Option<String>,
    chat: Chat,
}
#[derive(Serialize)]
struct Chat {
    open: bool,
    reason: Option<String>,
}
#[derive(Serialize)]
struct Fleet {
    v: u8,
    measured_at: Option<u64>,
    age_s: Option<u64>,
    error: Option<FleetError>,
    seats: Vec<Seat>,
}
fn project(model: Model) -> Fleet {
    let mut seats = Vec::new();
    for m in model.machines {
        for l in m.leads {
            for s in l.seats {
                let question = s
                    .work
                    .as_ref()
                    .and_then(|w| {
                        model
                            .waiting
                            .questions
                            .iter()
                            .find(|q| q.node.as_deref() == Some(&w.id))
                    })
                    .map(|q| q.id.clone());
                let reason = if !m.local {
                    Some("Chat is on another Mac")
                } else if !matches!(s.harness.as_deref(), Some("claude" | "codex" | "opencode")) {
                    Some("This harness has no chat reader")
                } else if s.session_id.is_none() {
                    Some("No harness session id")
                } else {
                    None
                };
                seats.push(Seat {
                    machine: m.host.clone(),
                    local: m.local,
                    name: s.name,
                    role: s.role,
                    harness: s.harness,
                    session_id: s.session_id,
                    title: s.work.as_ref().and_then(|w| w.title.clone()),
                    node: s.work.map(|w| w.id),
                    state: if s.progress.as_deref() == Some("refused") {
                        "blocked".into()
                    } else {
                        s.status
                    },
                    state_age_s: s.status_age_s,
                    question,
                    chat: Chat {
                        open: reason.is_none(),
                        reason: reason.map(str::to_owned),
                    },
                });
            }
        }
    }
    seats.sort_by_key(|s| {
        (
            s.question.is_none(),
            match s.state.as_str() {
                "blocked" => 0,
                "quiet" => 1,
                "parked" => 2,
                _ => 3,
            },
            std::cmp::Reverse(s.state_age_s.unwrap_or(0)),
        )
    });
    Fleet {
        v: 1,
        measured_at: model.measured_at,
        age_s: model.age_s,
        error: model
            .fleet_error
            .or_else(|| model.seat_error.map(|reason| FleetError { reason })),
        seats,
    }
}
async fn fleet(Extension(reads): Extension<super::gateway_reads::HqReads>) -> Response {
    match serde_json::from_value::<Model>(reads.model().await) {
        Ok(model) => {
            let fleet = tokio::task::spawn_blocking(move || {
                let mut fleet = project(model);
                let roots = crate::chat_events::ChatRoots::host();
                for seat in &mut fleet.seats {
                    if seat.chat.open {
                        let key = crate::proto::chat_event::SessionKey {
                            harness: seat.harness.clone().unwrap_or_default(),
                            session_id: seat.session_id.clone().unwrap_or_default(),
                            subagent: None,
                        };
                        if let Err(error) = crate::chat_events::SessionReader::open(&key, &roots, 0)
                        {
                            seat.chat = Chat {
                                open: false,
                                reason: Some(error.to_string()),
                            };
                        }
                    }
                }
                fleet
            })
            .await;
            match fleet {
                Ok(fleet) => axum::Json(fleet).into_response(),
                Err(error) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(serde_json::json!({"detail":error.to_string()})),
                )
                    .into_response(),
            }
        }
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({"detail":format!("fleet model unreadable: {e}")})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderValue, Request};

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
        assert!(access.login(&req).await.is_ok());
        for (key, value) in [
            ("host", "wrong.tail.ts.net"),
            ("origin", "https://foreign.test"),
            ("sec-fetch-site", "cross-site"),
            ("tailscale-user-login", "stranger@example.test"),
        ] {
            let saved = req.headers().get(key).cloned();
            req.headers_mut()
                .insert(key, HeaderValue::from_str(value).unwrap());
            assert!(access.login(&req).await.is_err(), "{key}");
            if let Some(saved) = saved {
                req.headers_mut().insert(key, saved);
            } else {
                req.headers_mut().remove(key);
            }
        }
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "192.0.2.1:1234".parse::<std::net::SocketAddr>().unwrap(),
        ));
        assert!(access.login(&req).await.is_err());
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
        ));
        assert!(
            Access::with_name(TrustedFile::Global(file.clone()), false, "demo.tail.ts.net")
                .login(&req)
                .await
                .is_err()
        );
        req.headers_mut()
            .insert("upgrade", HeaderValue::from_static("websocket"));
        assert!(access.login(&req).await.is_err(), "socket requires Origin");
        req.headers_mut().insert(
            "origin",
            HeaderValue::from_static("https://demo.tail.ts.net"),
        );
        assert!(access.login(&req).await.is_ok());
        std::fs::write(&file, "").unwrap();
        assert!(access.login(&req).await.is_err(), "revoked invite");
    }

    #[test]
    fn phone_page_uses_only_versioned_data_and_safe_dom() {
        let page = include_str!("phone_app.html");
        assert!(!page.contains("innerHTML"));
        assert!(page.contains("v1/attention/items"));
        assert!(page.contains("v1/chat/"));
        assert!(page.contains("textContent"));
    }
    struct TestIo;
    impl crate::attention_api::ApiIo for TestIo {
        fn items(&mut self) -> Result<(String, Vec<serde_json::Value>), String> {
            Ok((
                "now".into(),
                vec![
                    serde_json::json!({"id":"q-demo","state":"open","kind":"question","title":"Ship the sample?","options":["Yes"]}),
                ],
            ))
        }
        fn journal_text(&mut self) -> Result<String, String> {
            Ok(String::new())
        }
        fn append_row(&mut self, _: &serde_json::Value) -> Result<(), String> {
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
            Arc::new(|| Box::new(TestIo)),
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
        for path in ["/app", "/v1", "/v1/attention/items"] {
            let reply = get(addr, path, LOGIN).await;
            assert!(reply.starts_with("HTTP/1.1 200"), "{path}: {reply}");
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
        assert_eq!(fleet.seats[0].name, "asker");
        assert_eq!(fleet.seats[1].name, "blocked");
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
            Arc::new(|| Box::new(TestIo)),
            access,
        ))
        .await;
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
}
