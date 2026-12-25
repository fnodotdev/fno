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
    async fn login(
        &self,
        h: &axum::http::HeaderMap,
        peer: Option<std::net::SocketAddr>,
        post: bool,
    ) -> Result<String, (StatusCode, &'static str)> {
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
        if !self.loopback || !peer.is_some_and(|p| p.ip().is_loopback()) {
            return Err((
                StatusCode::FORBIDDEN,
                "phone login requires a loopback bind and peer",
            ));
        }
        let host = h
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !self.host(host).await {
            return Err((
                StatusCode::FORBIDDEN,
                "Host does not name this machine's tailnet name",
            ));
        }
        browser_guard(h, post, true)?;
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
fn browser_guard(
    h: &axum::http::HeaderMap,
    post: bool,
    require_origin: bool,
) -> Result<(), (StatusCode, &'static str)> {
    if h.get("sec-fetch-site").is_some_and(|v| v == "cross-site") {
        return Err((StatusCode::FORBIDDEN, "cross-site requests are refused"));
    }
    let socket = h
        .get(axum::http::header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let browser = h.contains_key("sec-fetch-site")
        || h.contains_key("sec-fetch-mode")
        || h.contains_key("origin");
    if require_origin && (socket || (post && browser)) && !h.contains_key("origin") {
        return Err((StatusCode::FORBIDDEN, "Origin is required"));
    }
    if h.get(axum::http::header::ORIGIN)
        .is_some_and(|v| v.to_str().is_err())
        || crate::web_answer::same_origin(h).is_err()
    {
        return Err((StatusCode::FORBIDDEN, "Origin does not match Host"));
    }
    Ok(())
}
fn refusal(req: &Request<Body>, status: u16, detail: &str) -> Response {
    if !matches!(req.uri().path(), "/app" | "/hq") {
        return crate::attention_api::to_response((status, serde_json::json!({"detail":detail})));
    }
    let message = if status == 401 {
        "This request has no Tailscale login. Open the address through Tailscale Serve."
    } else if detail.contains("owner invite") {
        "This Tailscale account is not on the invite list for this Mac."
    } else {
        "This address or browser request did not pass the phone access checks."
    };
    let data = serde_json::json!({"message":message,"detail":format!("web.invites · {detail}")})
        .to_string()
        .replace('<', "\\u003c");
    let body = crate::web_core::house(include_str!("phone_refusal.html")).replacen(
        "__REFUSAL__",
        &data,
        1,
    );
    let mut response = crate::web::html_response(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
    response
}
pub(super) async fn gate(
    Extension(access): Extension<Arc<Access>>,
    Extension(file): Extension<TrustedFile>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let token = crate::chat_ws::ws_token(req.headers()).or_else(|| {
        let path = req.uri().path();
        if req.method() == axum::http::Method::GET
            && path.starts_with("/v1/attention/items/")
            && !path.ends_with("/answer")
        {
            axum::extract::Query::<crate::attention_api::TapQuery>::try_from_uri(req.uri())
                .ok()
                .and_then(|axum::extract::Query(q)| q.t)
        } else {
            None
        }
    });
    if let Err(e) = browser_guard(
        req.headers(),
        req.method() == axum::http::Method::POST,
        token.is_none(),
    ) {
        return refusal(&req, e.0.as_u16(), e.1);
    }
    let caller = if let Some(token) = token {
        let sinks = crate::attention_api::load_sink_auth(&file);
        match crate::attention_api::authorize(&sinks, Some(&token)) {
            Ok(s) => Caller::Sink(s.clone()),
            Err(e) => {
                #[derive(Deserialize)]
                struct Problem {
                    detail: String,
                }
                let detail = serde_json::from_value::<Problem>(e.1)
                    .map(|p| p.detail)
                    .unwrap_or_else(|_| "invalid bearer token".into());
                return refusal(&req, e.0, &detail);
            }
        }
    } else {
        match access
            .login(
                req.headers(),
                req.extensions()
                    .get::<ConnectInfo<std::net::SocketAddr>>()
                    .map(|p| p.0),
                req.method() == axum::http::Method::POST,
            )
            .await
        {
            Ok(login) => Caller::Phone(login),
            Err((code, text)) => return refusal(&req, code.as_u16(), text),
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
#[derive(Deserialize)]
struct Notification {
    question: Option<String>,
}
async fn notification(axum::extract::Query(q): axum::extract::Query<Notification>) -> Response {
    let mut target = String::from("app");
    if let Some(id) = q.question {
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
#[path = "phone_tests.rs"]
mod tests;
