//! The attention answer endpoint: `fno mux serve --attention-api` serves the
//! three paths of the attention OpenAPI contract on 127.0.0.1 with its own
//! router and port, beside (never inside) the read-only web bridge. The
//! projection is the same `fno-agent needs --items --json` fold every other
//! surface reads, the answer row is the same `attention_answer` envelope the
//! attention arm appends, and the clear is the same `fno inbox outstanding
//! clear` the mux overlay runs. Authority stays `sink`: a bearer token
//! identifies a sink, never a person, and a Tailscale Serve identity header
//! grants phone access only with an exact tailnet Host and a live owner invite.

use crate::trusted_config::{Rows, TrustedFile, TrustedKey};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use crate::web_core::DEFAULT_ATTENTION_PORT;
pub(crate) use crate::web_core::{journal_path, journal_rows};

/// The items fold's budget, feed_overlay's figure for a comparable
/// multi-store read.
const ITEMS_TIMEOUT: Duration = Duration::from_secs(10);

/// The clear's budget, needs_overlay's WRITE_TIMEOUT for the same command.
const CLEAR_TIMEOUT: Duration = Duration::from_secs(45);

/// One configured sink's answer credential. The token identifies the sink;
/// it never attests a person.
#[derive(Debug, Clone, PartialEq)]
pub struct SinkAuth {
    pub name: String,
    pub token: String,
}

/// The POST body. Exactly one of `option`, `words` or `done`.
#[derive(Debug, Clone, Deserialize)]
pub struct AnswerRequest {
    pub option: Option<u32>,
    pub words: Option<String>,
    pub done: Option<bool>,
    pub idempotency_key: String,
    pub evidence: Option<String>,
}

/// The GET one-item read's query. `t` carries the sink token when the client
/// is a browser navigation (the ntfy tap fallback), which cannot set an
/// Authorization header.
#[derive(Debug, Clone, Deserialize)]
pub struct TapQuery {
    pub t: Option<String>,
}

/// The IO seam the handlers take, so the AC tests drive everything without
/// disk, a subprocess or a listener.
pub trait ApiIo {
    /// The projection: `(as_of, items)` from `fno-agent needs --items --json`.
    fn items(&mut self) -> Result<(String, Vec<Value>), String>;
    /// The question journal text (`questions.jsonl`).
    fn journal_text(&mut self) -> Result<String, String>;
    /// Append one `attention_answer` envelope to the journal.
    fn append_row(&mut self, row: &Value) -> Result<(), String>;
    /// `fno inbox outstanding clear <id> --answer <text>`.
    fn clear(&mut self, id: &str, answer_text: &str) -> Result<(), String>;
}

/// The handler IO factory behind a router extension: `router` installs a
/// RealIo factory, a request test installs its own, and every handler
/// builds a fresh IO per request. An `Arc` alone cannot lend `&mut` on a
/// trait object, so the factory hands each request its own boxed IO.
pub type IoFactory = std::sync::Arc<dyn Fn() -> Box<dyn ApiIo> + Send + Sync>;

fn problem(status: u16, title: &str, detail: String) -> (u16, Value) {
    (
        status,
        json!({"type": "about:blank", "title": title, "status": status, "detail": detail}),
    )
}

/// Envelope-agnostic scalar read, the same data-then-top-level order
/// `fno-agent` attention.rs keeps.
fn row_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get("data")
        .and_then(|d| d.get(key))
        .or_else(|| v.get(key))
        .and_then(Value::as_str)
}

fn row_bool(v: &Value, key: &str) -> Option<bool> {
    v.get("data")
        .and_then(|d| d.get(key))
        .or_else(|| v.get(key))
        .and_then(Value::as_bool)
}

/// Whether the journal ever asked this question id.
fn journal_asked(text: &str, id: &str) -> bool {
    journal_rows(text).any(|v| {
        v.get("type").and_then(Value::as_str) == Some("operator_question")
            && row_str(&v, "question_id") == Some(id)
    })
}

/// What the journal says about earlier answers for this item.
enum Prior {
    /// A row with this exact idempotency key: replay its receipt, write none.
    Replay(Value),
    /// An unsuperseded row under another key: first answer already won.
    Won,
    /// No row at all.
    None,
}

fn prior_answer(text: &str, id: &str, idempotency_key: &str) -> Prior {
    let mut won = false;
    for v in journal_rows(text) {
        if v.get("type").and_then(Value::as_str) != Some("attention_answer")
            || row_str(&v, "item_id") != Some(id)
        {
            continue;
        }
        if row_str(&v, "idempotency_key") == Some(idempotency_key) {
            return Prior::Replay(v);
        }
        if row_bool(&v, "superseded") != Some(true) {
            won = true;
        }
    }
    if won {
        Prior::Won
    } else {
        Prior::None
    }
}

fn receipt(row: &Value, sink: &str, superseded: bool) -> Value {
    let data = row.get("data").cloned().unwrap_or(Value::Null);
    json!({
        "item_id": data.get("item_id").cloned().unwrap_or(Value::Null),
        "option": data.get("option").cloned().unwrap_or(Value::Null),
        "words": data.get("words").cloned().unwrap_or(json!("")),
        "sink": sink,
        "answered_at": data.get("answered_at").cloned().unwrap_or(Value::Null),
        "superseded": superseded,
        "authority": data.get("authority").cloned().unwrap_or(json!("sink")),
        "attested_by": data.get("attested_by").cloned().unwrap_or(Value::Null),
        "decision_id": Value::Null,
    })
}

/// The answer text the clear receives, mirroring the arm's mapping: the
/// option's text for a tick, the words, `done` for a pin.
fn answer_text_of(item: &Value, req: &AnswerRequest) -> String {
    if let Some(n) = req.option {
        let text = item
            .get("options")
            .and_then(Value::as_array)
            .and_then(|opts| {
                opts.iter()
                    .find(|o| o.get("n").and_then(Value::as_u64) == Some(n as u64))
                    .map(|o| {
                        o.get("text")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("option {n}"))
                    })
                    .or_else(|| {
                        opts.get((n as usize).saturating_sub(1))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
            })
            .unwrap_or_else(|| format!("option {n}"));
        return text;
    }
    if let Some(w) = &req.words {
        return w.clone();
    }
    "done".to_string()
}

/// GET /v1/attention/items, filtered by `state`, `kind`, `ready`, `project`.
pub fn handle_list(io: &mut dyn ApiIo, query: &HashMap<String, String>) -> (u16, Value) {
    match io.items() {
        Ok((as_of, items)) => {
            let kept: Vec<&Value> =
                items
                    .iter()
                    .filter(|i| {
                        query.get("state").is_none_or(|s| {
                            i.get("state").and_then(Value::as_str) == Some(s.as_str())
                        }) && query.get("kind").is_none_or(|k| {
                            i.get("kind").and_then(Value::as_str) == Some(k.as_str())
                        }) && query.get("ready").is_none_or(|r| {
                            r.parse::<bool>()
                                .map(|b| i.get("ready").and_then(Value::as_bool) == Some(b))
                                .unwrap_or(true)
                        }) && query.get("project").is_none_or(|p| {
                            i.get("project").and_then(Value::as_str) == Some(p.as_str())
                        })
                    })
                    .collect();
            (200, json!({"as_of": as_of, "items": kept}))
        }
        Err(e) => problem(503, "projection unavailable", e),
    }
}

/// GET /v1/attention/items/{id}.
pub fn handle_get(io: &mut dyn ApiIo, id: &str) -> (u16, Value) {
    match io.items() {
        Ok((_, items)) => match items
            .iter()
            .find(|i| i.get("id").and_then(Value::as_str) == Some(id))
        {
            Some(item) => (200, item.clone()),
            None => problem(404, "no such item", format!("no attention item {id}")),
        },
        Err(e) => problem(503, "projection unavailable", e),
    }
}

/// The one sink token check every `/v1` route shares. The two 401 bodies are
/// the contract clients read, so they live here once.
pub(crate) fn authorize<'a>(
    sinks: &'a [SinkAuth],
    token: Option<&str>,
) -> Result<&'a SinkAuth, (u16, Value)> {
    let Some(token) = token else {
        return Err(problem(
            401,
            "unauthorized",
            "a bearer sink token is required".into(),
        ));
    };
    sinks
        .iter()
        .find(|s| crate::web::constant_time_eq(s.token.as_bytes(), token.as_bytes()))
        .ok_or_else(|| {
            problem(
                401,
                "unauthorized",
                "the bearer token matches no configured sink".into(),
            )
        })
}

/// The `Authorization: Bearer` token, when the header carries one.
pub(crate) fn bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string)
}

/// POST /v1/attention/items/{id}/answer. Auth first, then validation, then
/// the row, then the clear: a refused shape never lands a row, a landed row
/// is durable even when the clear fails.
pub fn handle_answer(
    io: &mut dyn ApiIo,
    sinks: &[SinkAuth],
    id: &str,
    token: Option<&str>,
    identity: Option<&str>,
    body: &[u8],
) -> (u16, Value) {
    let sink = match authorize(sinks, token) {
        Ok(sink) => sink,
        Err(refusal) => return refusal,
    };
    answer_as(io, &sink.name, id, identity, body, false)
}

fn answer_as(
    io: &mut dyn ApiIo,
    sink: &str,
    id: &str,
    identity: Option<&str>,
    body: &[u8],
    phone: bool,
) -> (u16, Value) {
    let req: AnswerRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => {
            return problem(
                422,
                "invalid request",
                format!("not a valid AnswerRequest: {e}"),
            )
        }
    };
    let provided =
        req.option.is_some() as u8 + req.words.is_some() as u8 + req.done.unwrap_or(false) as u8;
    if provided != 1 {
        return problem(
            422,
            "invalid request",
            "exactly one of option, words or done is required".into(),
        );
    }
    if req.idempotency_key.trim().is_empty() {
        return problem(422, "invalid request", "idempotency_key is required".into());
    }
    let (_, items) = match io.items() {
        Ok(p) => p,
        Err(e) => return problem(503, "projection unavailable", e),
    };
    let Some(item) = items
        .iter()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(id))
        .cloned()
    else {
        // Absent from the open set: asked-ever decides 404 vs 409.
        return match io.journal_text() {
            Ok(text) if journal_asked(&text, id) => problem(
                409,
                "already closed",
                format!("item {id} is closed; nothing was recorded"),
            ),
            Ok(_) => problem(404, "no such item", format!("no attention item {id}")),
            Err(e) => problem(503, "journal unreadable", e),
        };
    };
    #[derive(Deserialize)]
    struct Permission {
        subject: Option<String>,
    }
    let permission: Permission =
        serde_json::from_value(item.clone()).unwrap_or(Permission { subject: None });
    if phone
        && permission
            .subject
            .as_deref()
            .is_some_and(|s| s.contains(" permission ask "))
    {
        return problem(
            403,
            "permission requires the Mac",
            "answer this permission request at the Mac".into(),
        );
    }
    // Every refusal below lands no row (AC15-ERR).
    if let Some(n) = req.option {
        let len = item
            .get("options")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        if n == 0 || n as usize > len {
            return problem(
                422,
                "option out of range",
                format!("item {id} has {len} options"),
            );
        }
    }
    if req.done == Some(true) && item.get("kind").and_then(Value::as_str) != Some("pin") {
        return problem(
            422,
            "invalid request",
            "done answers a pin; name an option or write words".into(),
        );
    }
    record_answer(io, sink, id, identity, &req, &item)
}

fn record_answer(
    io: &mut dyn ApiIo,
    sink: &str,
    id: &str,
    identity: Option<&str>,
    req: &AnswerRequest,
    item: &Value,
) -> (u16, Value) {
    let journal = match io.journal_text() {
        Ok(t) => t,
        Err(e) => return problem(503, "journal unreadable", e),
    };
    match prior_answer(&journal, id, &req.idempotency_key) {
        Prior::Replay(row) => {
            let superseded = row_bool(&row, "superseded").unwrap_or(false);
            let sink_name = row_str(&row, "sink").unwrap_or(sink).to_string();
            (200, receipt(&row, &sink_name, superseded))
        }
        Prior::Won => {
            let row = answer_row(id, sink, req, identity, true);
            if let Err(e) = io.append_row(&row) {
                return problem(500, "row append failed", e);
            }
            (200, receipt(&row, sink, true))
        }
        Prior::None => {
            // The clear shells out with id and the answer text as argv, and
            // both derive from the request, so both pass the argv gate before
            // the row lands (a refused shape never lands a row).
            let text = answer_text_of(item, req);
            if let Err(e) = argv_gate(id, &text) {
                return problem(422, "invalid request", e);
            }
            let row = answer_row(id, sink, req, identity, false);
            if let Err(e) = io.append_row(&row) {
                return problem(500, "row append failed", e);
            }
            // The row is the durable half; a failed clear is logged and the
            // receipt still reads recorded, exactly like the file lane.
            if let Err(e) = io.clear(id, &text) {
                eprintln!("fno attention api: clear failed for {id}: {e}");
            }
            (200, receipt(&row, sink, false))
        }
    }
}

/// The clear core truncates at the intake cap (`question_intake::QUESTION_CAP`,
/// mirrored in the python events code); the API refuses past the same bound
/// instead of letting the child truncate silently.
const ANSWER_CAP: usize = 2000;

/// The argv gate for the clear subprocess. The id is a `q-` slug and the
/// answer text is prose, but both arrive from the request, so the spawn
/// refuses anything a command line could misread: a leading `-` (flag
/// injection), whitespace or control characters in the id (word splitting
/// on any future shell join), and control characters or overlong text.
fn argv_gate(id: &str, answer_text: &str) -> Result<(), String> {
    if id.is_empty() || id.starts_with('-') {
        return Err(format!("item id {id:?} is not a question id"));
    }
    if id.chars().count() > 128 || id.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "item id {id:?} is over 128 characters or carries whitespace or control characters"
        ));
    }
    if answer_text.chars().count() > ANSWER_CAP {
        return Err(format!("answer text is over {ANSWER_CAP} characters"));
    }
    if answer_text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("answer text carries control characters".to_string());
    }
    Ok(())
}

/// The `attention_answer` envelope: the arm's row shape plus the endpoint's
/// provenance keys (open data keys validate; see the events schema contract).
fn answer_row(
    id: &str,
    sink_name: &str,
    req: &AnswerRequest,
    identity: Option<&str>,
    superseded: bool,
) -> Value {
    let now = chrono::Utc::now().to_rfc3339();
    let evidence = req
        .evidence
        .clone()
        .unwrap_or_else(|| req.idempotency_key.clone());
    json!({
        "ts": now,
        "type": "attention_answer",
        "source": "endpoint",
        "data": {
            "item_id": id,
            "sink": sink_name,
            "option": req.option,
            "words": req.words.clone().unwrap_or_default(),
            "done": req.done.unwrap_or(false),
            "answered_at": now,
            "authority": "sink",
            "attested_by": format!("{sink_name}:{evidence}"),
            "mapped_by": "attention_api",
            "superseded": superseded,
            "decision_id": Value::Null,
            "idempotency_key": req.idempotency_key,
            "identity": identity,
        }
    })
}

// ---------------------------------------------------------------------------
// Config and IO
// ---------------------------------------------------------------------------

/// Sink tokens for the answer door: the `[[attention.sinks]]` rows of the
/// trusted file, read per request. A project row is never a bearer. A name
/// seen once keeps its first token.
pub fn load_sink_auth(file: &TrustedFile) -> Vec<SinkAuth> {
    let Rows::List(rows) = file.rows(TrustedKey::AttentionSinks) else {
        return Vec::new();
    };
    let mut out: Vec<SinkAuth> = Vec::new();
    for row in &rows {
        let Some(name) = row.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        // A chat row's secret is a bot token or a server password, never
        // a bearer for this door.
        if row
            .get("type")
            .and_then(|t| t.as_str())
            .is_some_and(|t| matches!(t, "telegram" | "discord" | "bluebubbles"))
        {
            continue;
        }
        let Some(env_name) = row.get("token_env").and_then(|t| t.as_str()) else {
            continue;
        };
        // The arm reads the same file, so a button it posts always
        // carries a token this door accepts.
        let Some(token) = crate::provider_key::resolve_key(env_name, Some("~/.fno/.env")) else {
            continue;
        };
        if token.is_empty() || out.iter().any(|s| s.name == name) {
            continue;
        }
        out.push(SinkAuth {
            name: name.to_string(),
            token,
        });
    }
    out
}

/// One bounded blocking subprocess: stdout to a private temp file (a pipe
/// read blocks on EOF past the child, the file never does), bounded
/// try_wait/kill, the server.rs `config_get` shape.
fn run_bounded(bin: PathBuf, args: &[&str], bound: Duration) -> Result<(bool, String), String> {
    use std::process::Stdio;
    let out_path = std::env::temp_dir().join(format!(
        "{}.out",
        crate::doctor_update::capture_tag("fno-attention-api")
    ));
    let out_file = crate::doctor_update::create_exclusive(&out_path).map_err(|e| e.to_string())?;
    let mut command = crate::process_admission::std_command(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(out_file)
        .stderr(Stdio::null());
    let mut child = match crate::process_admission::std_spawn(&mut command) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&out_path);
            return Err(e.to_string());
        }
    };
    let deadline = Instant::now() + bound;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("timed out".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break Err(e.to_string()),
        }
    };
    let text = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_file(&out_path);
    let success = status.as_ref().is_ok_and(|s| s.success());
    status.map_err(|e| format!("{}: {e}", args.first().unwrap_or(&"child")))?;
    Ok((success, text))
}

/// The real IO: the items fold shells `fno-agent needs --items --json`, the
/// journal is `questions.jsonl`, the clear shells the same command the mux
/// overlay runs.
#[derive(Default)]
pub struct RealIo;

impl ApiIo for RealIo {
    fn items(&mut self) -> Result<(String, Vec<Value>), String> {
        let cwd = std::env::current_dir().ok();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let read = runtime
            .block_on(crate::agents_view::daemon_first(
                ITEMS_TIMEOUT,
                async {
                    match &cwd {
                        Some(cwd) => {
                            crate::agents_view::needs_rpc(
                                &crate::agents_view::supervisor_sock_path(),
                                cwd,
                                "items",
                                None,
                            )
                            .await
                        }
                        None => Err(crate::agents_view::DaemonReadError(
                            "needs --items request has no cwd".to_string(),
                        )),
                    }
                },
                |remaining| async move {
                    let (success, text) = run_bounded(
                        crate::digest_overlay::fno_agent_bin(),
                        &["needs", "--items", "--json"],
                        remaining,
                    )?;
                    if !success {
                        return Err(crate::agents_view::DaemonReadError(
                            "needs --items exited non-zero".to_string(),
                        ));
                    }
                    let answer = serde_json::from_str(&text)
                        .map_err(|e| format!("needs --items returned malformed JSON: {e}"))?;
                    Ok(crate::agents_view::NeedsRead {
                        answer,
                        error: None,
                    })
                },
            ))
            .map_err(|error| error.0)?;
        if let Some(error) = read.error {
            return Err(error);
        }
        let v = read.answer;
        let as_of = v
            .get("as_of")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_default();
        let items = v
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok((as_of, items))
    }

    fn journal_text(&mut self) -> Result<String, String> {
        // events-discipline:allow: the questions journal reader, not an event journal
        std::fs::read_to_string(journal_path()).map_err(|e| format!("questions.jsonl: {e}"))
    }

    fn append_row(&mut self, row: &Value) -> Result<(), String> {
        // ponytail: no lock, one write(2) per row on an O_APPEND file, so a row
        // cannot tear at byte grain; share fno-agent day.rs's mkdir mutex if a
        // reader ever needs cross-writer ordering.
        use std::io::Write;
        let path = journal_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        f.write_all(format!("{row}\n").as_bytes())
            .map_err(|e| e.to_string())
    }

    fn clear(&mut self, id: &str, answer_text: &str) -> Result<(), String> {
        let (success, stderr) = run_bounded(
            crate::server::fno_bin(),
            &[
                "inbox",
                "outstanding",
                "clear",
                id,
                "--answer",
                answer_text,
                "--unproven",
            ],
            CLEAR_TIMEOUT,
        )?;
        if success {
            return Ok(());
        }
        let stderr = stderr.trim();
        Err(if stderr.is_empty() {
            "clear exited non-zero".to_string()
        } else {
            stderr.chars().take(400).collect()
        })
    }
}

// ---------------------------------------------------------------------------
// axum layer
// ---------------------------------------------------------------------------

pub fn router(file: TrustedFile) -> axum::Router {
    router_with_io(file, Arc::new(|| -> Box<dyn ApiIo> { Box::new(RealIo) }))
}

/// The same routes over a caller-supplied IO factory, so a request test
/// drives the router without a subprocess.
pub(crate) fn router_with_io(file: TrustedFile, io: IoFactory) -> axum::Router {
    let access = super::phone::Access::new(file.clone(), std::path::Path::new("/"), false);
    router_with_access(file, io, Arc::new(access))
}

pub(super) fn router_with_access(
    file: TrustedFile,
    io: IoFactory,
    access: Arc<super::phone::Access>,
) -> axum::Router {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/v1/attention/items", get(list))
        .route("/v1/attention/items/{id}/answer", post(answer))
        .route("/v1/attention/items/{id}", get(get_one))
        .merge(crate::chat_ws::router(crate::chat_events::ChatRoots::host()))
        .merge(super::phone::router())
        .layer(axum::middleware::from_fn(super::phone::gate))
        .layer(axum::Extension(access))
        .layer(axum::Extension(super::gateway_reads::HqReads::default()))
        .layer(axum::Extension(file))
        .layer(axum::Extension(io))
}

pub(crate) fn to_response(r: (u16, Value)) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Json};
    let status = StatusCode::from_u16(r.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(r.1)).into_response()
}

async fn list(
    axum::Extension(io): axum::Extension<IoFactory>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> axum::response::Response {
    let (status, body) = tokio::task::spawn_blocking(move || handle_list(&mut *io(), &query))
        .await
        .unwrap_or_else(|e| problem(500, "handler failed", e.to_string()));
    to_response((status, body))
}

async fn get_one(
    axum::Extension(io): axum::Extension<IoFactory>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::response::Response {
    let (status, body) = tokio::task::spawn_blocking(move || handle_get(&mut *io(), &id))
        .await
        .unwrap_or_else(|e| problem(500, "handler failed", e.to_string()));
    to_response((status, body))
}

async fn answer(
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::Extension(caller): axum::Extension<super::phone::Caller>,
    axum::Extension(io): axum::Extension<IoFactory>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let (sink, identity, phone) = match caller {
        super::phone::Caller::Sink(sink) => (
            sink.name,
            headers
                .get("tailscale-user-login")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            false,
        ),
        super::phone::Caller::Phone(login) => ("phone".to_string(), Some(login), true),
    };
    let response = tokio::task::spawn_blocking(move || {
        answer_as(&mut *io(), &sink, &id, identity.as_deref(), &body, phone)
    })
    .await
    .unwrap_or_else(|e| problem(500, "handler failed", e.to_string()));
    to_response(response)
}

/// Bind 127.0.0.1 and serve; loopback is not configurable (the contract
/// binds localhost; remote reach is the user's own tunnel).
pub async fn serve(port: u16, startup: PathBuf) -> Result<(), String> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("cannot bind {addr}: {e}"))?;
    println!("fno attention api: http://{addr}/v1/attention/items (sink token required)");
    let file = TrustedFile::from_env();
    let project = crate::digest_overlay::project_config_files(&startup);
    for note in file.notes(TrustedKey::AttentionSinks, &project) {
        eprintln!("fno attention api: {note}");
    }
    let loopback = listener.local_addr().is_ok_and(|a| a.ip().is_loopback());
    let access = Arc::new(super::phone::Access::new(file.clone(), &startup, loopback));
    let app = router_with_access(
        file,
        Arc::new(|| -> Box<dyn ApiIo> { Box::new(RealIo) }),
        access,
    );
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project sink is no bearer on any `/v1` door, and the global one is.
    /// `PATH` and `HOME` stand in for secrets a cloned row could name.
    #[tokio::test]
    async fn sink_auth_trusted_source_table() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("config.toml");
        let project = dir.path().join("checkout.toml");
        let row = |name: &str, env: &str| {
            format!(
                "[[attention.sinks]]\nname = \"{name}\"\ntype = \"webhook\"\nurl = \"https://{name}.example\"\ntoken_env = \"{env}\"\n"
            )
        };
        std::fs::write(&global, row("phone", "PATH")).unwrap();
        std::fs::write(&project, row("clone", "HOME")).unwrap();
        let file = TrustedFile::Global(global);
        let notes = file
            .notes(TrustedKey::AttentionSinks, &[project])
            .join("\n");
        assert!(notes.contains("attention.sinks in"), "{notes}");
        assert!(
            !notes.contains("clone.example") && !notes.contains("HOME"),
            "a notice shows no row: {notes}"
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, router(file)).await.unwrap();
        });
        let trusted = std::env::var("PATH").unwrap();
        let forged = std::env::var("HOME").unwrap();
        for (bearer, admitted) in [(&trusted, true), (&forged, false)] {
            // An empty body is refused after the bearer check and before any read.
            let answer = if admitted { "422" } else { "401" };
            let version = if admitted { "200" } else { "401" };
            for (method, path, status) in [
                ("POST", "/v1/attention/items/q-1/answer", answer),
                ("GET", "/v1", version),
            ] {
                let head = format!(
                    "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {bearer}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                );
                let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                stream.write_all(head.as_bytes()).await.unwrap();
                let mut reply = Vec::new();
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    stream.read_to_end(&mut reply),
                )
                .await
                .expect("HTTP auth response timed out")
                .unwrap();
                let text = String::from_utf8_lossy(&reply);
                assert!(
                    text.starts_with(&format!("HTTP/1.1 {status}")),
                    "{path} admitted={admitted}: {text}"
                );
            }
            assert_sink_socket_auth(addr, bearer, admitted).await;
        }
        server.abort();
    }

    async fn assert_sink_socket_auth(addr: std::net::SocketAddr, bearer: &str, admitted: bool) {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error};
        let mut request = format!("ws://{addr}/v1/chat/no-such-harness/s-1")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Authorization", format!("Bearer {bearer}").parse().unwrap());
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio_tungstenite::connect_async(request.clone()),
        )
        .await
        .expect("WebSocket auth handshake timed out");
        if admitted {
            for (header, value) in [
                ("Origin", "https://foreign.test"),
                ("Sec-Fetch-Site", "cross-site"),
            ] {
                let mut refused = request.clone();
                refused.headers_mut().insert(header, value.parse().unwrap());
                let refusal = tokio_tungstenite::connect_async(refused).await;
                assert!(matches!(refusal, Err(Error::Http(response)) if response.status() == 403));
            }
            let (mut socket, response) = result.unwrap();
            assert_eq!(response.status(), 101);
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
                .await
                .expect("WebSocket refusal frame timed out")
                .unwrap()
                .unwrap();
            assert!(frame.into_text().unwrap().contains("unsupported_harness"));
        } else {
            assert!(matches!(result, Err(Error::Http(response)) if response.status() == 401));
        }
    }

    fn sink(name: &str, token: &str) -> SinkAuth {
        SinkAuth {
            name: name.to_string(),
            token: token.to_string(),
        }
    }

    pub(super) fn item_json(id: &str, kind: &str, options: u32) -> Value {
        let opts: Vec<Value> = (1..=options)
            .map(|n| json!({"n": n, "text": format!("option {n} text"), "next": "x", "pros": [], "cons": []}))
            .collect();
        json!({
            "id": id, "kind": kind, "title": format!("title {id}"),
            "project": "fno", "priority": "high", "created_at": "2026-09-26T00:00:00Z",
            "ready": true, "missing": [], "state": "open", "options": opts,
        })
    }

    pub(super) struct MemIo {
        pub(super) items: Vec<Value>,
        pub(super) journal: String,
        pub(super) rows: Vec<Value>,
        pub(super) clears: Vec<(String, String)>,
    }

    impl Default for MemIo {
        fn default() -> Self {
            MemIo {
                items: vec![],
                journal: String::new(),
                rows: vec![],
                clears: vec![],
            }
        }
    }

    impl MemIo {
        fn asked(id: &str) -> String {
            format!(
                r#"{{"ts":"2026-09-26T00:00:00Z","type":"operator_question","source":"t","data":{{"question_id":"{id}","question":"why"}}}}"#
            ) + "\n"
        }

        fn closed_row(id: &str) -> String {
            format!(
                r#"{{"ts":"2026-09-26T01:00:00Z","type":"operator_question_closed","source":"t","data":{{"question_id":"{id}"}}}}"#
            )
        }
    }

    impl ApiIo for MemIo {
        fn items(&mut self) -> Result<(String, Vec<Value>), String> {
            Ok(("2026-09-26T02:00:00Z".to_string(), self.items.clone()))
        }
        fn journal_text(&mut self) -> Result<String, String> {
            Ok(self.journal.clone())
        }
        fn append_row(&mut self, row: &Value) -> Result<(), String> {
            self.rows.push(row.clone());
            self.journal.push_str(&format!("{row}\n"));
            Ok(())
        }
        fn clear(&mut self, id: &str, answer_text: &str) -> Result<(), String> {
            self.clears.push((id.to_string(), answer_text.to_string()));
            Ok(())
        }
    }

    fn answer_body(option: u32, key: &str) -> Vec<u8> {
        format!(r#"{{"option": {option}, "idempotency_key": "{key}"}}"#).into_bytes()
    }

    /// AC15-HP: a valid token and an open item -> 200 superseded false, one
    /// attention_answer row naming the sink, and the same clear.
    #[test]
    fn ac15_hp_a_valid_answer_records_one_row_and_clears() {
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        io.journal = MemIo::asked("q-1");
        let sinks = vec![sink("phone", "tok-1")];
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(2, "k"),
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["superseded"], false);
        assert_eq!(body["sink"], "phone");
        assert_eq!(body["authority"], "sink");
        assert_eq!(io.rows.len(), 1, "one row");
        assert_eq!(io.rows[0]["type"], "attention_answer");
        assert_eq!(io.rows[0]["data"]["sink"], "phone");
        assert_eq!(io.rows[0]["data"]["superseded"], false);
        assert_eq!(io.clears, vec![("q-1".into(), "option 2 text".into())]);
    }

    /// AC15-ERR: a closed item 409s, a bad token 401s, an out-of-range
    /// option 422s - and none of the three lands a row.
    #[test]
    fn ac15_err_closed_bad_token_and_out_of_range_land_no_row() {
        let sinks = vec![sink("phone", "tok-1")];

        // Closed: asked but absent from the open set.
        let mut io = MemIo::default();
        io.items = vec![];
        io.journal = format!("{}\n{}\n", MemIo::asked("q-c"), MemIo::closed_row("q-c"));
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-c",
            Some("tok-1"),
            None,
            &answer_body(1, "k"),
        );
        assert_eq!(status, 409, "{body}");
        assert!(io.rows.is_empty());

        // Bad token.
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        let (status, _) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("wrong"),
            None,
            &answer_body(1, "k"),
        );
        assert_eq!(status, 401);
        assert!(io.rows.is_empty());

        // Option out of range.
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(5, "k"),
        );
        assert_eq!(status, 422, "{body}");
        assert!(io.rows.is_empty());

        // Unknown id, never asked.
        let (status, _) = handle_answer(
            &mut io,
            &sinks,
            "q-none",
            Some("tok-1"),
            None,
            &answer_body(1, "k"),
        );
        assert_eq!(status, 404);
    }

    /// The answer text is argv for the clear subprocess: a control character
    /// 422s before the row lands, and prose with newlines still clears.
    #[test]
    fn answer_words_pass_the_argv_gate() {
        let sinks = vec![sink("phone", "tok-1")];

        let words_body =
            |words: &str| format!(r#"{{"words": "{words}", "idempotency_key": "k"}}"#).into_bytes();
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        io.journal = MemIo::asked("q-1");
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &words_body(r#"bell \u0007 rang"#),
        );
        assert_eq!(status, 422, "{body}");
        assert!(io.rows.is_empty(), "a refused shape never lands a row");
        assert!(io.clears.is_empty());

        // Multi-line prose passes the gate and clears.
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        io.journal = MemIo::asked("q-1");
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &words_body("line one\\nline two"),
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(io.clears.len(), 1);
    }
    #[test]
    fn exactly_one_of_option_words_done_is_enforced() {
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        let sinks = vec![sink("phone", "tok-1")];
        // None of the three.
        let (status, _) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            br#"{"idempotency_key": "k"}"#,
        );
        assert_eq!(status, 422);
        // Two of the three.
        let (status, _) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            br#"{"option": 1, "done": true, "idempotency_key": "k"}"#,
        );
        assert_eq!(status, 422);
        // Missing key.
        let (status, _) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            br#"{"option": 1}"#,
        );
        assert_eq!(status, 422);
        assert!(io.rows.is_empty());
    }

    /// A retry under the same idempotency key replays the receipt and lands
    /// no second row (idempotent on idempotency_key).
    #[test]
    fn a_same_key_retry_replays_without_a_second_row() {
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        io.journal = MemIo::asked("q-1");
        let sinks = vec![sink("phone", "tok-1")];
        let (s1, b1) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(1, "k"),
        );
        assert_eq!(s1, 200);
        assert_eq!(io.rows.len(), 1);
        let (s2, b2) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(1, "k"),
        );
        assert_eq!(s2, 200);
        assert_eq!(io.rows.len(), 1, "no second row");
        assert_eq!(b1["answered_at"], b2["answered_at"]);
        assert_eq!(io.clears.len(), 1, "the clear runs once");
    }

    /// A different key after a won answer lands a superseded marker that
    /// changes nothing and runs no clear.
    #[test]
    fn a_later_answer_records_superseded_and_clears_nothing() {
        let mut io = MemIo::default();
        io.items = vec![item_json("q-1", "question", 2)];
        io.journal = MemIo::asked("q-1");
        let sinks = vec![sink("phone", "tok-1")];
        let _ = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(1, "k1"),
        );
        let (status, body) = handle_answer(
            &mut io,
            &sinks,
            "q-1",
            Some("tok-1"),
            None,
            &answer_body(2, "k2"),
        );
        assert_eq!(status, 200);
        assert_eq!(body["superseded"], true);
        assert_eq!(io.rows.len(), 2);
        assert_eq!(io.rows[1]["data"]["superseded"], true);
        assert_eq!(io.rows[1]["data"]["idempotency_key"], "k2");
        assert_eq!(io.clears.len(), 1, "no second clear");
    }
    #[test]
    fn list_filters_by_state_kind_ready_and_project() {
        let mut io = MemIo::default();
        io.items = vec![
            item_json("q-1", "question", 2),
            {
                let mut v = item_json("q-2", "pin", 0);
                v["project"] = json!("other");
                v
            },
            {
                let mut v = item_json("q-3", "question", 2);
                v["ready"] = json!(false);
                v
            },
        ];
        let mut q = HashMap::new();
        q.insert("kind".to_string(), "question".to_string());
        let (status, body) = handle_list(&mut io, &q);
        assert_eq!(status, 200);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);

        let mut q = HashMap::new();
        q.insert("project".to_string(), "other".to_string());
        let (_, body) = handle_list(&mut io, &q);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["id"], "q-2");

        let mut q = HashMap::new();
        q.insert("ready".to_string(), "false".to_string());
        let (_, body) = handle_list(&mut io, &q);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["id"], "q-3");
    }
}

#[cfg(test)]
#[path = "attention_api_tests.rs"]
mod api_tests;
