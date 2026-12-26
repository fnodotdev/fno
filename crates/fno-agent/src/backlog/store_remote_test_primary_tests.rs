//! A sqld stand-in for tests: the Hrana pipeline over HTTP, answered by
//! one SQLite file. Same SQL engine, a real socket.

use super::*;
use std::io::Read;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) struct Primary {
    pub remote: Remote,
    pub db: Arc<Mutex<rusqlite::Connection>>,
    /// A statement reply over this many bytes is refused, the way sqld
    /// refuses one over its response size limit. Unlimited by default.
    pub cap: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl Primary {
    /// The bytes of the reply `sql` would get, measured the way the cap is.
    pub(crate) fn reply_len(&self, sql: &str, args: &[SqlValue]) -> usize {
        let args: Vec<Value> = args.iter().map(SqlValue::to_hrana).collect();
        statement(&self.db.lock().unwrap(), &json!({"sql": sql, "args": args}))
            .unwrap()
            .to_string()
            .len()
    }

    pub(crate) fn set_cap(&self, cap: usize) {
        self.cap.store(cap, Ordering::SeqCst);
    }
}

pub(crate) fn start() -> Primary {
    let (primary, port) = start_on(None);
    Primary {
        remote: Remote::parse(&format!("http://127.0.0.1:{port}"), None).unwrap(),
        ..primary
    }
}

/// The same stand-in behind TLS, serving a `localhost` certificate from
/// a test CA. The remote it returns trusts that CA, and nothing else.
pub(crate) fn start_tls() -> Primary {
    let pem = |name: &str| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store_tls");
        std::fs::read(dir.join(name)).unwrap()
    };
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain = vec![CertificateDer::from_pem_slice(&pem("leaf.pem")).unwrap()];
    let key = PrivateKeyDer::from_pem_slice(&pem("leaf.pk8.pem")).unwrap();
    // ring provider, same rationale as tls_config in store_remote.rs.
    #[allow(deprecated)]
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .unwrap();
    let (primary, port) = start_on(Some(Arc::new(server)));
    Primary {
        remote: Remote::parse(&format!("https://localhost:{port}"), None)
            .unwrap()
            .with_tls_config(test_ca()),
        ..primary
    }
}

/// A client config that trusts only the test CA.
pub(crate) fn test_ca() -> Arc<rustls::ClientConfig> {
    use rustls::pki_types::pem::PemObject;
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store_tls/ca.pem");
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from_pem_file(path).unwrap())
        .unwrap();
    tls_config(roots).unwrap()
}

fn start_on(tls: Option<Arc<rustls::ServerConfig>>) -> (Primary, u16) {
    let dir = tempfile::tempdir().unwrap();
    let connection = rusqlite::Connection::open(dir.path().join("primary.db")).unwrap();
    // The real primary enforces foreign keys.
    connection
        .pragma_update(None, "foreign_keys", true)
        .unwrap();
    let db = Arc::new(Mutex::new(connection));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = Arc::clone(&db);
    let cap = Arc::new(AtomicUsize::new(usize::MAX));
    let limit = Arc::clone(&cap);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let cap = limit.load(Ordering::SeqCst);
            match &tls {
                None => serve(stream, &served, cap),
                // One thread per TLS connection: a client that rejects
                // the certificate aborts its handshake, and that panic
                // must not take the listener down with it.
                Some(config) => {
                    let (config, served) = (Arc::clone(config), Arc::clone(&served));
                    std::thread::spawn(move || {
                        let session = rustls::ServerConnection::new(config).unwrap();
                        serve(rustls::StreamOwned::new(session, stream), &served, cap);
                    });
                }
            }
        }
    });
    let primary = Primary {
        remote: dead(),
        db,
        cap,
        _dir: dir,
    };
    (primary, port)
}

/// A URL with nothing listening behind it.
pub(crate) fn dead() -> Remote {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    Remote::parse(&format!("http://127.0.0.1:{port}"), None).unwrap()
}

fn serve(stream: impl Read + Write, db: &Mutex<rusqlite::Connection>, cap: usize) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    let connection = db.lock().unwrap();
    let results: Vec<Value> = request["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| answer(&connection, r, cap))
        .collect();
    let reply = json!({"baton": null, "results": results}).to_string();
    let stream = reader.get_mut();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    )
    .and_then(|()| stream.flush())
    .unwrap();
}

/// A Hrana batch: steps run in order, each only when its condition
/// holds, and every step reports a result or an error.
fn batch(connection: &rusqlite::Connection, steps: &[Value]) -> Value {
    let mut outcomes: Vec<Option<bool>> = Vec::new();
    let (mut results, mut errors) = (Vec::new(), Vec::new());
    for step in steps {
        if !step["condition"].is_null() && !holds(&step["condition"], &outcomes) {
            outcomes.push(None);
            results.push(Value::Null);
            errors.push(Value::Null);
            continue;
        }
        match statement(connection, &step["stmt"]) {
            Ok(result) => {
                outcomes.push(Some(true));
                results.push(result);
                errors.push(Value::Null);
            }
            Err(e) => {
                outcomes.push(Some(false));
                results.push(Value::Null);
                errors.push(json!({"message": e.to_string()}));
            }
        }
    }
    json!({"type": "ok", "response": {"type": "batch", "result": {
        "step_results": results, "step_errors": errors,
    }}})
}

fn holds(condition: &Value, outcomes: &[Option<bool>]) -> bool {
    let step = |c: &Value| {
        outcomes
            .get(c["step"].as_u64().unwrap() as usize)
            .copied()
            .flatten()
    };
    match condition["type"].as_str() {
        Some("ok") => step(condition) == Some(true),
        Some("error") => step(condition) == Some(false),
        Some("not") => !holds(&condition["cond"], outcomes),
        Some("and") => condition["conds"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| holds(c, outcomes)),
        Some("or") => condition["conds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| holds(c, outcomes)),
        other => panic!("unknown condition {other:?}"),
    }
}

fn statement(connection: &rusqlite::Connection, stmt: &Value) -> rusqlite::Result<Value> {
    let args: Vec<SqlValue> = stmt["args"]
        .as_array()
        .map(|args| {
            args.iter()
                .map(|v| SqlValue::from_hrana(v).unwrap())
                .collect()
        })
        .unwrap_or_default();
    let mut statement = connection.prepare(stmt["sql"].as_str().unwrap())?;
    let cols: Vec<Value> = statement
        .column_names()
        .map(|n| json!({"name": n}))
        .collect();
    let width = cols.len();
    let mut rows = statement.query(rusqlite::params_from_iter(args.iter()))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(
            (0..width)
                .map(|i| Ok(SqlValue::from(row.get_ref(i)?).to_hrana()))
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    drop(rows);
    Ok(json!({"cols": cols, "rows": out, "affected_row_count": connection.changes()}))
}

fn answer(connection: &rusqlite::Connection, request: &Value, cap: usize) -> Value {
    let failed = |e: rusqlite::Error| json!({"type": "error", "error": {"message": e.to_string()}});
    match request["type"].as_str() {
        Some("batch") => batch(connection, request["batch"]["steps"].as_array().unwrap()),
        Some("sequence") => match connection.execute_batch(request["sql"].as_str().unwrap()) {
            Ok(()) => json!({"type": "ok", "response": {"type": "sequence"}}),
            Err(e) => failed(e),
        },
        Some("execute") => match statement(connection, &request["stmt"]) {
            Ok(result) if result.to_string().len() > cap => {
                json!({"type": "error", "error": {"message": "Response is too large"}})
            }
            Ok(result) => {
                json!({"type": "ok", "response": {"type": "execute", "result": result}})
            }
            Err(e) => failed(e),
        },
        _ => json!({"type": "ok", "response": {"type": "close"}}),
    }
}
