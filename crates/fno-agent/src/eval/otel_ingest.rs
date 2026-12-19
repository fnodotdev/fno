//! Localhost OTLP/http-json receiver for reported per-session cost.
//!
//! Claude Code exports an `api_request` log record per API call with
//! `cost_usd_micros`, `session.id` and skill/plugin attribution when
//! `CLAUDE_CODE_ENABLE_TELEMETRY=1` and an OTLP logs exporter points at a
//! collector. fno births every hosted supervisor, so one listener on
//! 127.0.0.1 that the daemon owns turns that on for the whole fleet: the
//! receiver retains every log event in `<agents home>/otel/otel.db`, redacts
//! content, and projects request cost into typed columns. Nothing leaves the
//! machine. Any OTLP speaker can feed the same localhost port.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::paths::AgentsHome;

/// Exporter bodies are bounded; a bigger POST is refused unread.
const MAX_BODY: usize = 4 * 1024 * 1024;

pub(crate) fn receiver_port(port_file: &Path) -> Result<u16, String> {
    match std::fs::read_to_string(port_file) {
        Ok(text) => text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| format!("invalid OTEL port record: {}", port_file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(4318),
        Err(error) => Err(format!("cannot read OTEL port record: {error}")),
    }
}

/// The endpoint record survives shutdown so hosted exporters reconnect to
/// the same listener after a daemon restart. When that port is already
/// taken by another process, the stale record is cleared and republished
/// on a fresh ephemeral port instead of leaving exporters pointed at a
/// stranger.
pub async fn run(home: AgentsHome, shutdown: Arc<AtomicBool>) {
    match receiver_port(&home.otel_dir().join("port")) {
        Ok(port) => run_on_port(home, shutdown, port).await,
        Err(error) => eprintln!("fno OTEL receiver: {error}"),
    }
}

async fn run_on_port(home: AgentsHome, shutdown: Arc<AtomicBool>, port: u16) {
    run_on_port_ready(home, shutdown, port, None).await
}

/// `ready` fires with the bound port once the listener is up and the
/// endpoint record is published. A caller that needs to know when the
/// receiver is actually serving (tests, chiefly) should wait on this
/// signal rather than probe the published port over TCP - a stranger
/// that lands on that port during a restart race can answer a TCP probe
/// without ever being this receiver.
async fn run_on_port_ready(
    home: AgentsHome,
    shutdown: Arc<AtomicBool>,
    port: u16,
    ready: Option<tokio::sync::oneshot::Sender<u16>>,
) {
    let dir = home.otel_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("fno OTEL receiver: cannot create state directory: {error}");
        return;
    }
    let port_file = dir.join("port");
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => listener,
        Err(bind_error) => {
            // The published record may point at the process that just took
            // this port out from under us. Clear it before falling back so
            // no exporter is left pointed at that stranger, then bind a
            // fresh ephemeral port and republish below.
            if let Err(error) = std::fs::remove_file(&port_file) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("fno OTEL receiver: cannot clear stale port record: {error}");
                    return;
                }
            }
            match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await {
                Ok(listener) => listener,
                Err(error) => {
                    eprintln!(
                        "fno OTEL receiver: cannot bind port {port} ({bind_error}) or a fresh ephemeral port: {error}"
                    );
                    return;
                }
            }
        }
    };
    let port = match listener.local_addr() {
        Ok(address) => address.port(),
        Err(error) => {
            eprintln!("fno OTEL receiver: cannot read listener address: {error}");
            return;
        }
    };
    let temporary = dir.join("port.tmp");
    if let Err(error) = std::fs::write(&temporary, port.to_string())
        .and_then(|_| std::fs::rename(&temporary, &port_file))
    {
        eprintln!("fno OTEL receiver: cannot publish endpoint: {error}");
        return;
    }
    if let Some(ready) = ready {
        let _ = ready.send(port);
    }
    let db = dir.join("otel.db");
    let journal = home.events_jsonl();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if shutdown.load(Ordering::SeqCst) { break; }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let db = db.clone();
                        let journal = journal.clone();
                        tokio::spawn(async move {
                            let _handled =
                                tokio::time::timeout(Duration::from_secs(30), handle_conn(stream, db, journal)).await;
                        });
                    }
                    Err(error) => {
                        eprintln!("fno OTEL receiver: accept failed: {error}");
                        break;
                    }
                }
            }
        }
    }
}

/// Daemon entry: spawn the receiver when the machine is not a sandbox and
/// `[telemetry] claude_otel` is on. The returned flag is stored on daemon
/// shutdown to release the listener; the endpoint record remains. `None`
/// means the arm never started.
pub fn spawn_for_daemon(home: &AgentsHome, sandbox: bool) -> Option<Arc<AtomicBool>> {
    if sandbox
        || !crate::agents_config::telemetry_claude_otel(
            &std::env::current_dir().unwrap_or_else(|_| home.root().to_path_buf()),
        )
    {
        return None;
    }
    let shutdown = Arc::new(AtomicBool::new(false));
    let owned = home.clone();
    tokio::spawn(run(owned, Arc::clone(&shutdown)));
    Some(shutdown)
}

async fn handle_conn(mut stream: tokio::net::TcpStream, db: PathBuf, journal: PathBuf) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let content_length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok());
    if content_length.is_some_and(|len| len > MAX_BODY) {
        let _ = stream
            .write_all(
                b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    }
    let mut body = buf[header_end..].to_vec();
    loop {
        if let Some(len) = content_length {
            if body.len() >= len {
                break;
            }
        } else if body.len() > MAX_BODY {
            // No Content-Length: bound the read instead of buffering forever.
            let _ = stream
                .write_all(
                    b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    if let Some(len) = content_length {
        body.truncate(len);
    }
    let status = if method != "POST" || path != "/v1/logs" {
        (404, "Not Found")
    } else {
        match ingest(&db, &journal, &body) {
            Ok(()) => (200, "OK"),
            Err(IngestError::Payload) => (400, "Bad Request"),
            Err(IngestError::Storage(error)) => {
                eprintln!("fno OTEL ingest: storage failed: {error}");
                (503, "Service Unavailable")
            }
        }
    };
    let reason = status.1;
    let _ = stream
        .write_all(
            format!("HTTP/1.1 {} {}\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{}}", status.0, reason)
                .as_bytes(),
        )
        .await;
}

#[derive(Debug)]
enum IngestError {
    Payload,
    Storage(rusqlite::Error),
}

impl From<rusqlite::Error> for IngestError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

fn ingest(db: &Path, journal: &Path, body: &[u8]) -> Result<(), IngestError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| IngestError::Payload)?;
    let records = log_records(&value)?;
    let mut conn = Connection::open(db)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let transaction = conn.transaction()?;
    transaction.execute_batch(crate::otel_read::schema_sql())?;
    for (record, resource) in records {
        store_event(&transaction, record, resource, journal)?;
        if attrs(record).get("event.name").and_then(|v| value_str(v)) == Some("api_request") {
            store_record(&transaction, record)?;
        }
    }
    transaction.commit()?;
    otel_retention(&conn, db);
    Ok(())
}

// ── retention ────────────────────────────────────────────────────────────────

/// The store grew unbounded to 3.5G in 11 days (measured, about
/// 320 MB/day under fleet load): rows older than 14 days delete once an hour
/// on the ingest path, and a file past 2 GiB sheds oldest rows until under
/// it, one VACUUM per pass. The vacuum blocks ingestion, so the hour gate is
/// what keeps it rare. Both ts columns are ISO-8601 UTC strings, so a string
/// cutoff compares correctly.
const OTEL_RETENTION_DAYS: u64 = 14;
const OTEL_MAX_DB_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const OTEL_RETENTION_INTERVAL_SECS: u64 = 3600;
static LAST_OTEL_RETENTION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn otel_retention(conn: &Connection, db: &Path) {
    use std::sync::atomic::Ordering;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if now.saturating_sub(LAST_OTEL_RETENTION.load(Ordering::Relaxed))
        < OTEL_RETENTION_INTERVAL_SECS
    {
        return;
    }
    LAST_OTEL_RETENTION.store(now, Ordering::Relaxed);
    let cutoff = chrono::DateTime::from_timestamp(
        (now.saturating_sub(OTEL_RETENTION_DAYS * 86400)) as i64,
        0,
    )
    .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
    if let Some(cutoff) = cutoff {
        let _ = conn.execute("DELETE FROM api_requests WHERE ts < ?1", [&cutoff]);
        let _ = conn.execute("DELETE FROM otel_events WHERE ts < ?1", [&cutoff]);
    }
    if std::fs::metadata(db).map(|m| m.len()).unwrap_or(0) > OTEL_MAX_DB_BYTES {
        for table in ["otel_events", "api_requests"] {
            let _ = conn.execute(
                &format!(
                    "DELETE FROM {table} WHERE dedupe_key IN \
                     (SELECT dedupe_key FROM {table} ORDER BY ts ASC LIMIT 50000)"
                ),
                [],
            );
        }
        let _ = conn.execute_batch("VACUUM;");
    }
}

fn log_records(value: &Value) -> Result<Vec<(&Value, Option<&Value>)>, IngestError> {
    fn array(value: Option<&Value>) -> Result<&[Value], IngestError> {
        match value {
            None => Ok(&[]),
            Some(Value::Array(values)) => Ok(values),
            _ => Err(IngestError::Payload),
        }
    }
    if !value.is_object() {
        return Err(IngestError::Payload);
    }
    let mut records = Vec::new();
    for resource_log in array(value.get("resourceLogs"))? {
        if !resource_log.is_object() {
            return Err(IngestError::Payload);
        }
        let resource = resource_log.get("resource");
        for scope in array(resource_log.get("scopeLogs"))? {
            if !scope.is_object() {
                return Err(IngestError::Payload);
            }
            for record in array(scope.get("logRecords"))? {
                if !record.is_object() {
                    return Err(IngestError::Payload);
                }
                array(record.get("attributes"))?;
                records.push((record, resource));
            }
        }
    }
    Ok(records)
}

fn content_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "prompt"
            | "prompttext"
            | "userprompt"
            | "response"
            | "body"
            | "bodyref"
            | "toolinput"
            | "toolparameters"
            | "fullcommand"
            | "bashcommand"
            | "command"
            | "processcommandline"
            | "processcommandargs"
            | "content"
            | "diff"
            | "newcontext"
            | "systemreminders"
            | "systempromptpreview"
            | "usersystemprompt"
            | "responsemodeloutput"
            | "hookdefinitions"
            | "managedsettingssettings"
            | "error"
            | "errormessage"
            | "message"
            | "stacktrace"
            | "stdout"
            | "stderr"
    )
}

fn mask(value: &mut Value) {
    *value = if value.get("stringValue").is_some() {
        serde_json::json!({"stringValue": "<REDACTED>"})
    } else {
        Value::String("<REDACTED>".into())
    };
}

fn sanitize_attribute(key: &str, value: &mut Value) {
    if key == "tool_parameters" {
        // Attribution names are metadata; arbitrary tool arguments are content.
        let parameters = value_str(value).and_then(|text| serde_json::from_str::<Value>(text).ok());
        if let Some(Value::Object(mut parameters)) = parameters {
            for (name, parameter) in &mut parameters {
                if !matches!(
                    name.as_str(),
                    "mcp_server_name"
                        | "mcp_tool_name"
                        | "skill_name"
                        | "subagent_type"
                        | "timeout"
                        | "git_commit_id"
                        | "git_branch"
                ) {
                    mask(parameter);
                } else {
                    sanitize(parameter);
                }
            }
            let text = Value::Object(parameters).to_string();
            *value = if value.get("stringValue").is_some() {
                serde_json::json!({"stringValue": text})
            } else {
                Value::String(text)
            };
            return;
        }
    }
    if content_key(key) {
        mask(value);
    } else {
        sanitize(value);
    }
}

fn sanitize(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(sanitize),
        Value::Object(values) => {
            if let Some(key) = values.get("key").and_then(Value::as_str).map(str::to_owned) {
                if let Some(value) = values.get_mut("value") {
                    sanitize_attribute(&key, value);
                }
            } else {
                for (key, value) in values {
                    sanitize_attribute(key, value);
                }
            }
        }
        _ => {}
    }
}

fn store_event(
    conn: &Connection,
    record: &Value,
    resource: Option<&Value>,
    journal: &Path,
) -> rusqlite::Result<()> {
    let attributes = attrs(record);
    let text = |key: &str| attributes.get(key).and_then(|v| value_str(v));
    let mut retained = record
        .get("attributes")
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    let mut resource = resource.cloned().unwrap_or_else(|| serde_json::json!({}));
    sanitize(&mut retained);
    sanitize(&mut resource);
    let retained = retained.to_string();
    let resource = resource.to_string();
    let mut hash = Sha256::new();
    hash.update(retained.as_bytes());
    hash.update([0u8]);
    hash.update(resource.as_bytes());
    // The source clock distinguishes records with identical attribute bags.
    hash.update(
        record
            .get("timeUnixNano")
            .map(Value::to_string)
            .unwrap_or_default()
            .as_bytes(),
    );
    let key = format!("{:x}", hash.finalize());
    let name = text("event.name").unwrap_or("unknown");
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO otel_events (dedupe_key, event_name, ts, session_id, prompt_id, attributes, resource)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![key, name, text("event.timestamp"),
            text("session.id"), text("prompt.id").or_else(|| text("prompt_id")), retained, resource],
    )?;
    // A redelivered batch IGNOREs here, so the alert emits exactly once per
    // first-seen telemetry record.
    if inserted > 0 && name == "api_error" {
        emit_rate_limit(record, journal);
    }
    Ok(())
}

/// One `provider_rate_limited` row per first-seen rate-limited `api_error`
/// (status_code 429 or 529; overloaded detection already lives in the
/// watchdog's outage fold). The declared kind had no emitter, so the
/// scoreboard lanes view counted nothing and a lead never saw a hit.
/// `session_id` and `node_id` ride the event store's own column extraction;
/// the route is stamped because a custom base URL's 529 belongs to that
/// provider, never to the Anthropic account. The attribute bag parses once
/// into typed structs (rust-style R1).
fn emit_rate_limit(record: &Value, journal: &Path) {
    let Ok(parsed) = serde_json::from_value::<AlertRecord>(record.clone()) else {
        return;
    };
    let find = |key: &str| {
        parsed
            .attributes
            .iter()
            .find(|a| a.key == key)
            .map(|a| &a.value)
    };
    let Some(value) = find("status_code").and_then(|v| v.int_value.as_ref()) else {
        return;
    };
    // proto3 JSON maps 64-bit ints to strings; accept both spellings.
    let Some(status) = value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .filter(|s| *s == 429 || *s == 529)
    else {
        return;
    };
    let session = find("session.id")
        .and_then(|v| v.string_value.as_deref())
        .unwrap_or("unknown");
    let mut data = serde_json::json!({
        "session_id": session,
        "status": status,
        "provider": find("anthropropic.provider")
            .and_then(|v| v.string_value.as_deref())
            .unwrap_or("unknown"),
        "model": find("model")
            .and_then(|v| v.string_value.as_deref())
            .unwrap_or("unknown"),
        "custom_base_url": find("anthropropic.custom_base_url")
            .and_then(|v| v.bool_value)
            .unwrap_or(false),
    });
    if let Some(node) = node_for_session(session) {
        if let Some(map) = data.as_object_mut() {
            map.insert("node_id".to_string(), Value::String(node));
        }
    }
    let emitter = crate::runtime::events::EventEmitter::new(journal, "daemon");
    if let Err(error) = emitter.emit("provider_rate_limited", &data) {
        eprintln!("fno OTEL ingest: the provider_rate_limited row did not land: {error}");
    }
}

/// One OTLP log-record attribute, the typed shape `emit_rate_limit` reads
/// (rust-style R1). `int_value` stays a raw JSON value because proto3 maps
/// 64-bit ints to strings and some exporters send numbers.
#[derive(serde::Deserialize)]
struct AlertRecord {
    #[serde(default)]
    attributes: Vec<AlertAttr>,
}

#[derive(serde::Deserialize)]
struct AlertAttr {
    key: String,
    #[serde(default)]
    value: AlertValue,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AlertValue {
    string_value: Option<String>,
    int_value: Option<Value>,
    bool_value: Option<bool>,
}

/// Best-effort node provenance: the claim (live or stale; this is
/// provenance, not liveness) whose harness session matches the exporter's
/// `session.id`. No match names no node, so the row stays session-true.
fn node_for_session(session: &str) -> Option<String> {
    let rows = crate::runtime::claim_store::records_db(None, true, None).ok()?;
    rows.into_iter()
        .find(|r| r.session_id.as_deref() == Some(session))
        .and_then(|r| r.key.strip_prefix("node:").map(str::to_string))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn attrs(record: &Value) -> HashMap<&str, &Value> {
    record
        .get("attributes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| Some((a.get("key")?.as_str()?, a.get("value")?)))
                .collect()
        })
        .unwrap_or_default()
}

/// OTLP http/json scalars: `{"stringValue": "..."}`. A flat string is
/// tolerated so tests and hand-rolled senders both read.
fn value_str(v: &Value) -> Option<&str> {
    v.get("stringValue")
        .and_then(Value::as_str)
        .or_else(|| v.as_str())
}

/// proto3 JSON maps 64-bit ints to strings and floats to doubles; accept
/// all three spellings. Fractional doubles belong to `value_f64`: casting
/// cost_usd 2.5 here before the micros scaling would drop the 50 cents.
fn value_i64(v: &Value) -> Option<i64> {
    v.get("intValue")
        .map(|iv| {
            iv.as_i64()
                .or_else(|| iv.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or_else(|| v.as_i64())
}

/// A float-valued attribute (`doubleValue`, or a bare JSON number).
fn value_f64(v: &Value) -> Option<f64> {
    v.get("doubleValue")
        .and_then(Value::as_f64)
        .or_else(|| {
            v.get("intValue")
                .and_then(|_| value_i64(v))
                .map(|i| i as f64)
        })
        .or_else(|| v.as_f64())
}

#[derive(Clone)]
pub struct Row {
    pub dedupe_key: String,
    pub session_id: String,
    pub ts: Option<String>,
    pub model: Option<String>,
    pub cost_usd_micros: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub skill_name: Option<String>,
    pub plugin_name: Option<String>,
    pub agent_name: Option<String>,
}

fn store_record(conn: &Connection, record: &Value) -> rusqlite::Result<()> {
    let a = attrs(record);
    let str_attr = |k: &str| a.get(k).and_then(|v| value_str(v)).map(str::to_owned);
    let int_attr = |k: &str| a.get(k).and_then(|v| value_i64(v));
    let Some(session_id) = str_attr("session.id") else {
        return Ok(());
    };
    // An exporter retry re-sends the same request_id; `INSERT OR IGNORE` on
    // the dedupe key keeps one row per request. Records without a request_id
    // key on session + sequence + timestamp.
    let dedupe_key = match str_attr("request_id") {
        Some(rid) => format!("rid:{rid}"),
        None => format!(
            "sid:{}:{}:{}",
            session_id,
            str_attr("event.sequence").unwrap_or_default(),
            str_attr("event.timestamp").unwrap_or_default(),
        ),
    };
    // Scale before casting so a fractional dollar amount keeps its cents.
    let cost_usd_micros = int_attr("cost_usd_micros").or_else(|| {
        a.get("cost_usd")
            .and_then(|v| value_f64(v))
            .map(|usd| (usd * 1_000_000.0) as i64)
    });
    let row = Row {
        dedupe_key,
        session_id,
        ts: str_attr("event.timestamp"),
        model: str_attr("model"),
        cost_usd_micros,
        input_tokens: int_attr("input_tokens"),
        output_tokens: int_attr("output_tokens"),
        cache_read_tokens: int_attr("cache_read_tokens"),
        cache_creation_tokens: int_attr("cache_creation_tokens"),
        skill_name: str_attr("skill.name"),
        plugin_name: str_attr("plugin.name"),
        agent_name: str_attr("agent.name"),
    };
    conn.execute(
        "INSERT OR IGNORE INTO api_requests VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        rusqlite::params![
            row.dedupe_key,
            row.session_id,
            row.ts,
            row.model,
            row.cost_usd_micros,
            row.input_tokens,
            row.output_tokens,
            row.cache_read_tokens,
            row.cache_creation_tokens,
            row.skill_name,
            row.plugin_name,
            row.agent_name,
        ],
    )?;
    Ok(())
}

/// Exact session cost in USD from stored OTel rows. `None` when the db is
/// absent or holds no rows for the session - the caller falls back to the
/// ledger estimate.
pub fn session_cost_usd(db: &Path, session_id: &str) -> Option<f64> {
    crate::otel_read::session_cost_usd(db, session_id)
}

/// The `api_requests` rows inside the forward window: dated, at or after
/// `cutoff_ms`, oldest first. Undated rows never forward, because
/// `timeUnixNano` cannot be honest about them. The SQL floor carries a
/// string cutoff (both ts columns are ISO-8601 UTC strings, so a string
/// compare is correct, the same assumption retention deletes on); the
/// parsed filter below stays the exact truth. A missing db reads as no
/// rows (the receiver may never have run); a read error is the typed
/// rusqlite error, for the tick row to name.
pub fn requests_in_window(db: &Path, cutoff_ms: i64) -> Result<Vec<Row>, rusqlite::Error> {
    if !db.exists() {
        return Ok(Vec::new());
    }
    let floor = chrono::DateTime::from_timestamp(cutoff_ms.div_euclid(1000), 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default();
    let conn = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let mut stmt = conn.prepare(
        "SELECT dedupe_key, session_id, ts, model, cost_usd_micros, input_tokens, \
         output_tokens, cache_read_tokens, cache_creation_tokens, skill_name, \
         plugin_name, agent_name FROM api_requests WHERE ts IS NOT NULL AND ts >= ?1",
    )?;
    let mapped = stmt.query_map([&floor], |r| {
        Ok(Row {
            dedupe_key: r.get(0)?,
            session_id: r.get(1)?,
            ts: r.get(2)?,
            model: r.get(3)?,
            cost_usd_micros: r.get(4)?,
            input_tokens: r.get(5)?,
            output_tokens: r.get(6)?,
            cache_read_tokens: r.get(7)?,
            cache_creation_tokens: r.get(8)?,
            skill_name: r.get(9)?,
            plugin_name: r.get(10)?,
            agent_name: r.get(11)?,
        })
    })?;
    let mut pending: Vec<(i64, Row)> = mapped
        .filter_map(|row| row.ok())
        .filter_map(|row| {
            let ts = row.ts.clone()?;
            Some((crate::event_store::parse_rfc3339_ms(&ts)?, row))
        })
        .filter(|(ms, _)| *ms >= cutoff_ms)
        .collect();
    pending.sort_by_key(|(ms, _)| *ms);
    Ok(pending.into_iter().map(|(_, row)| row).collect())
}

#[cfg(test)]
#[path = "otel_ingest_tests.rs"]
mod tests;
