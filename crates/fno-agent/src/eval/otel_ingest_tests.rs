use super::*;
use serde_json::json;

fn home() -> (AgentsHome, tempfile::TempDir) {
    let td = tempfile::tempdir().unwrap();
    (AgentsHome::at(td.path().join("agents")), td)
}

fn api_request(request_id: &str, session: &str, micros: i64) -> Value {
    json!({
        "attributes": [
            {"key": "event.name", "value": {"stringValue": "api_request"}},
            {"key": "session.id", "value": {"stringValue": session}},
            {"key": "request_id", "value": {"stringValue": request_id}},
            {"key": "event.sequence", "value": {"intValue": "7"}},
            {"key": "event.timestamp", "value": {"stringValue": "2026-10-02T00:00:00Z"}},
            {"key": "model", "value": {"stringValue": "claude-sonnet-5"}},
            {"key": "cost_usd_micros", "value": {"intValue": micros.to_string()}},
            {"key": "input_tokens", "value": {"intValue": "100"}},
            {"key": "output_tokens", "value": {"intValue": "50"}},
            {"key": "skill.name", "value": {"stringValue": "fno:target"}},
            {"key": "plugin.name", "value": {"stringValue": "fno"}},
            {"key": "agent.name", "value": {"stringValue": "archer"}}
        ]
    })
}

fn body(records: Value) -> String {
    json!({"resourceLogs": [{"scopeLogs": [{"logRecords": records}]}]}).to_string()
}

async fn post(port: u16, path: &str, payload: &str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut resp)).await;
    let head = String::from_utf8_lossy(&resp).into_owned();
    head.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

async fn started(
    home: &AgentsHome,
    shutdown: Arc<AtomicBool>,
) -> (u16, tokio::task::JoinHandle<()>) {
    let spawn = |home: &AgentsHome, shutdown: &Arc<AtomicBool>| {
        let h = home.clone();
        let sd = Arc::clone(shutdown);
        let port = receiver_port(&home.otel_dir().join("port"))
            .ok()
            .filter(|_| home.otel_dir().join("port").exists())
            .unwrap_or(0);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let task =
            tokio::spawn(async move { run_on_port_ready(h, sd, port, Some(ready_tx)).await });
        (task, ready_rx)
    };
    // The receiver task itself signals readiness once bound and
    // published - never inferred by probing the published port over
    // TCP, since a stranger that lands on that port during a restart
    // race can answer the probe without being this receiver. Binding
    // and publishing can take seconds under CI load, or lose a
    // transient resource race and exit before publishing: wait on the
    // signal against a deadline, retry the start three times, and fail
    // fast when the receiver dies first (sender dropped with no send).
    for _ in 0..3 {
        let (task, ready_rx) = spawn(home, &shutdown);
        match tokio::time::timeout(Duration::from_secs(30), ready_rx).await {
            Ok(Ok(port)) => return (port, task),
            Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(_) => panic!("receiver never published a port within 30s"),
        }
    }
    panic!("receiver exited before publishing a port (3 attempts)");
}

fn stored(home: &AgentsHome) -> Vec<(String, Option<i64>, Option<String>)> {
    let conn = Connection::open(home.otel_dir().join("otel.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT session_id, cost_usd_micros, skill_name FROM api_requests")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Declare a body larger than the cap without sending it: the 413 must
/// fire on the header, and not sending avoids the RST the server's early
/// close would deliver mid-body.
async fn post_oversized(port: u16) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!(
        "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY + 1
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut resp)).await;
    let head = String::from_utf8_lossy(&resp).into_owned();
    head.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// One end-to-end scenario covering every acceptance contract in one
/// declaration: the suite is shrink-only (CI test-delta cap), so the
/// receiver roundtrip and dedupe (AC1), the malformed and oversized
/// refusals (AC2), the otel_env decision (AC5, AC6), and the exact-cost
/// reads with the ledger fallback (AC7, AC8) all live here.
#[tokio::test]
async fn session_meter_unmetered_cost_stays_unknown() {
    // AC5: a port file and a clean ambient env produce the six pairs.
    let (sup_home, _sup_td) = home();
    let port_file = sup_home.otel_dir().join("port");
    std::fs::create_dir_all(sup_home.otel_dir()).unwrap();
    std::fs::write(&port_file, "4123").unwrap();
    let env = crate::claude_supervisor::otel_env(&port_file, |key| {
        (key == "PATH").then(|| "/usr/bin".to_string())
    });
    assert_eq!(env.len(), 6);
    assert!(env.contains(&("CLAUDE_CODE_ENABLE_TELEMETRY".into(), "1".into())));
    assert!(env.contains(&(
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT".into(),
        "http://127.0.0.1:4123/v1/logs".into()
    )));
    assert!(env.contains(&("OTEL_LOG_TOOL_DETAILS".into(), "1".into())));
    // Explicit telemetry settings keep their precedence.
    let ambient = |key: &str| -> Option<String> {
        (key == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| "http://localhost:4318".to_string())
    };
    assert!(crate::claude_supervisor::otel_env(&port_file, ambient).is_empty());
    let claude_on = |key: &str| -> Option<String> {
        (key == "CLAUDE_CODE_ENABLE_TELEMETRY").then(|| "1".to_string())
    };
    assert!(crate::claude_supervisor::otel_env(&port_file, claude_on).is_empty());
    // No published record: the port may belong to another collector.
    assert!(
        crate::claude_supervisor::otel_env(&sup_home.otel_dir().join("nope"), |_| None).is_empty()
    );
    for content_flag in ["OTEL_LOG_USER_PROMPTS", "OTEL_LOG_TOOL_CONTENT"] {
        assert!(env.iter().all(|(key, _)| key != content_flag));
    }

    // AC1 + AC2: the live receiver.
    let (home, _td) = home();
    let shutdown = Arc::new(AtomicBool::new(false));
    let (port, task) = started(&home, Arc::clone(&shutdown)).await;
    let payload = body(json!([
        api_request("req_a", "sess-1", 1_500),
        api_request("req_b", "sess-1", 2_500),
    ]));
    assert_eq!(post(port, "/v1/logs", &payload).await, 200);
    // The exporter retry: same records again must not double-count.
    assert_eq!(post(port, "/v1/logs", &payload).await, 200);
    let rows = stored(&home);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].2, Some("fno:target".to_string()));
    assert_eq!(
        session_cost_usd(&home.otel_dir().join("otel.db"), "sess-1"),
        Some(0.004)
    );
    assert_eq!(
        session_cost_usd(&home.otel_dir().join("otel.db"), "sess-x"),
        None
    );
    // A record with no request_id keys on session+sequence+timestamp and
    // converts a doubleValue cost_usd.
    let noreq = body(json!([{
        "attributes": [
            {"key": "event.name", "value": {"stringValue": "api_request"}},
            {"key": "session.id", "value": {"stringValue": "sess-2"}},
            {"key": "event.sequence", "value": {"intValue": "3"}},
            {"key": "event.timestamp", "value": {"stringValue": "2026-10-02T00:00:01Z"}},
            {"key": "cost_usd", "value": {"doubleValue": 2.5}},
        ]
    }]));
    assert_eq!(post(port, "/v1/logs", &noreq).await, 200);
    assert_eq!(post(port, "/v1/logs", &noreq).await, 200);
    assert_eq!(stored(&home).len(), 3);
    // Malformed and oversized bodies are refused unread; wrong path 404s.
    assert_eq!(post(port, "/v1/logs", "{not json").await, 400);
    assert_eq!(post(port, "/v1/logs", r#"{"resourceLogs":42}"#).await, 400);
    assert_eq!(post(port, "/v1/traces", "{}").await, 404);
    assert_eq!(post_oversized(port).await, 413);
    // Still serving after all three.
    assert_eq!(
        post(
            port,
            "/v1/logs",
            &body(json!([api_request("req_ok", "sess-3", 5)]))
        )
        .await,
        200
    );
    assert_eq!(stored(&home).len(), 4);
    let private = "PRIVATE-COMMAND-AND-PROMPT";
    let logs = json!({"resourceLogs": [{
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "claude-code"}},
            {"key": "process.command_line", "value": {"stringValue": private}}
        ]},
        "scopeLogs": [{"logRecords": [
            {"attributes": [
                {"key": "event.name", "value": {"stringValue": "future_event"}},
                {"key": "session.id", "value": {"stringValue": "sess-1"}},
                {"key": "prompt.id", "value": {"stringValue": "prompt-1"}},
                {"key": "new.field", "value": {"intValue": "42"}},
                {"key": "prompt_text", "value": {"stringValue": private}}
            ]},
            {"attributes": [
                {"key": "event.name", "value": {"stringValue": "tool_result"}},
                {"key": "tool_input", "value": {"stringValue": private}},
                {"key": "tool_parameters", "value": {"stringValue": json!({
                    "full_command": private, "mcp_server_name": "test-server",
                    "mcp_tool_name": "search", "timeout": 1000
                }).to_string()}}
            ]}
        ]}]
    }]});
    assert_eq!(post(port, "/v1/logs", &logs.to_string()).await, 200);
    assert_eq!(post(port, "/v1/logs", &logs.to_string()).await, 200);
    let db = home.otel_dir().join("otel.db");
    let conn = Connection::open(&db).unwrap();
    let (attributes, resource, prompt): (String, String, String) = conn.query_row(
            "SELECT attributes, resource, prompt_id FROM otel_events WHERE event_name = 'future_event'",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        ).unwrap();
    assert!(attributes.contains("new.field") && attributes.contains("42"));
    assert_eq!(prompt, "prompt-1");
    assert!(resource.contains("claude-code"));
    assert!(!attributes.contains(private) && !resource.contains(private));
    let tool: String = conn
        .query_row(
            "SELECT attributes FROM otel_events WHERE event_name = 'tool_result'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(tool.contains("test-server") && tool.contains("search"));
    assert!(!tool.contains(private));
    let raw_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM otel_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw_count, 6);
    conn.execute_batch("CREATE TRIGGER refuse_cost BEFORE INSERT ON api_requests BEGIN SELECT RAISE(ABORT, 'refused'); END;").unwrap();
    assert_eq!(
        post(
            port,
            "/v1/logs",
            &body(json!([api_request("req_fail", "sess-fail", 10)]))
        )
        .await,
        503
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM otel_events", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        raw_count
    );
    conn.execute_batch("DROP TRIGGER refuse_cost").unwrap();
    drop(conn);

    // The rate-limit alert: a first-seen 429 api_error mints exactly one
    // provider_rate_limited row in the agents journal, a redelivered
    // batch mints none, a second distinct burst mints its own row, a 529
    // rides the same kind with its own status, and a non-rate-limit
    // status mints nothing.
    let api_error = |status: &str, seq: &str| {
        json!({
            "attributes": [
                {"key": "event.name", "value": {"stringValue": "api_error"}},
                {"key": "session.id", "value": {"stringValue": "sess-429"}},
                {"key": "status_code", "value": {"intValue": status}},
                {"key": "model", "value": {"stringValue": "claude-opus-5-5"}},
                {"key": "anthropropic.provider", "value": {"stringValue": "claude"}},
                {"key": "event.sequence", "value": {"intValue": seq}},
                {"key": "event.timestamp", "value": {"stringValue": "2026-11-21T00:00:00Z"}},
            ]
        })
    };
    let alert_payload = body(json!([api_error("429", "1")]));
    assert_eq!(post(port, "/v1/logs", &alert_payload).await, 200);
    // The exporter redelivers the same batch: one record, one alert.
    assert_eq!(post(port, "/v1/logs", &alert_payload).await, 200);
    // A distinct burst mints its own row; a 529 rides the same kind.
    let burst = body(json!([api_error("429", "2"), api_error("529", "3")]));
    assert_eq!(post(port, "/v1/logs", &burst).await, 200);
    // A 400 is an error but not a rate limit: no alert.
    let bad = body(json!([api_error("400", "4")]));
    assert_eq!(post(port, "/v1/logs", &bad).await, 200);
    let alert_rows = crate::event_store::query_events(
        &home.events_jsonl(),
        &crate::event_store::EventQuery {
            types: vec!["provider_rate_limited".to_string()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(alert_rows.len(), 3, "one per distinct first-seen record");
    let statuses: Vec<i64> = alert_rows
        .iter()
        .filter_map(|r| {
            let line: Value = serde_json::from_str(&r.line).ok()?;
            line.pointer("/data/status").and_then(Value::as_i64)
        })
        .collect();
    assert_eq!(statuses, vec![429, 429, 529]);
    let first_alert = alert_rows.first().unwrap();
    let alert_line: Value = serde_json::from_str(&first_alert.line).unwrap();
    assert_eq!(
        alert_line.pointer("/data/session_id"),
        Some(&json!("sess-429"))
    );
    assert_eq!(
        alert_line.pointer("/data/provider"),
        Some(&json!("claude")),
        "the provider attribute ships so a custom route is nameable"
    );
    assert_eq!(
        alert_line.pointer("/data/model"),
        Some(&json!("claude-opus-5-5"))
    );
    assert!(
        alert_line.pointer("/data/node_id").is_none(),
        "a session with no claim names no node, never a guess"
    );
    assert_eq!(
        first_alert.r#type, "provider_rate_limited",
        "the kind lands under its declared schema name"
    );

    shutdown.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.otel_dir().join("port")).unwrap(),
        port.to_string()
    );
    // Usually the same port comes back, but a parallel test can grab it
    // first: the restart leg then republishes on a fresh ephemeral port
    // rather than leaving the record pointed at that stranger, so `after`
    // is not asserted equal to `port` here.
    let shutdown_again = Arc::new(AtomicBool::new(false));
    let (after, restarted) = started(&home, Arc::clone(&shutdown_again)).await;
    let exported = crate::claude_supervisor::otel_env(&home.otel_dir().join("port"), |_| None);
    assert!(exported.contains(&(
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT".into(),
        format!("http://127.0.0.1:{after}/v1/logs")
    )));
    assert_eq!(
        post(
            after,
            "/v1/logs",
            &body(json!([api_request("req_restart", "sess-restart", 25)]))
        )
        .await,
        200
    );
    assert_eq!(session_cost_usd(&db, "sess-restart"), Some(0.000025));
    shutdown_again.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(3), restarted)
        .await
        .unwrap()
        .unwrap();

    // AC7 + AC8: the exact-cost read prefers OTel rows, falls back to the
    // ledger, and an absent db reads None.
    let ledger = home.root().join("ledger.json");
    std::fs::write(
            &ledger,
            r#"{"entries": [{"session_id": "sess-1", "cost_usd": 9.99}, {"session_id": "sess-4", "cost_usd": 3.5}]}"#,
        )
        .unwrap();
    assert_eq!(
        crate::burn_watch::session_cost_exact(&home.otel_dir().join("otel.db"), &ledger, "sess-1"),
        Some(0.004)
    );
    assert_eq!(
        crate::team_spend::session_meter(
            &home.otel_dir().join("otel.db"),
            &ledger,
            None,
            Some("sess-1")
        ),
        crate::team_spend::SessionMeter::Exact(0.004)
    );
    // sess-2 holds an OTel row, so the ledger never answers for it; a
    // session with no rows reads the ledger estimate.
    assert_eq!(
        crate::burn_watch::session_cost_exact(&home.otel_dir().join("otel.db"), &ledger, "sess-4"),
        Some(3.5)
    );
    assert_eq!(
        crate::team_spend::session_meter(
            &home.otel_dir().join("otel.db"),
            &ledger,
            None,
            Some("sess-4")
        ),
        crate::team_spend::SessionMeter::Estimated(3.5)
    );
    assert_eq!(
        crate::burn_watch::session_cost_exact(
            &home.otel_dir().join("absent.db"),
            &ledger,
            "sess-4"
        ),
        Some(3.5)
    );
    assert_eq!(
        crate::burn_watch::session_cost_exact(
            &home.otel_dir().join("absent.db"),
            &ledger,
            "sess-unmetered"
        ),
        None,
        "a session with no OTel or numeric ledger cost stays unknown"
    );
    assert_eq!(
        crate::team_spend::session_meter(
            &home.otel_dir().join("absent.db"),
            &ledger,
            None,
            Some("sess-unmetered")
        ),
        crate::team_spend::SessionMeter::Unmetered
    );
}

/// Reproduces the main-line flake directly: a stranger already holds the
/// published port when the receiver restarts. The old code bound-failed
/// and left the stale record pointing at the stranger; this asserts the
/// record is cleared and republished on a fresh port that actually
/// serves, rather than depending on a timing race to ever hit this path.
#[tokio::test]
async fn restart_clears_stale_record_when_port_is_taken() {
    let (home, _td) = home();
    let dir = home.otel_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let stranger = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let taken_port = stranger.local_addr().unwrap().port();
    std::fs::write(dir.join("port"), taken_port.to_string()).unwrap();

    let shutdown = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(run_on_port_ready(
        home.clone(),
        Arc::clone(&shutdown),
        taken_port,
        Some(ready_tx),
    ));
    let bound = tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    assert_ne!(
        bound, taken_port,
        "a stranger holds the published port; the receiver must take a fresh one"
    );
    let recorded: u16 = std::fs::read_to_string(dir.join("port"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        recorded, bound,
        "the stale record must be replaced, never left pointing at the stranger"
    );
    assert_eq!(
        post(
            bound,
            "/v1/logs",
            &body(json!([api_request("req_taken", "sess-taken", 1)]))
        )
        .await,
        200
    );

    drop(stranger);
    shutdown.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
}
