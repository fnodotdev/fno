//! The egress key proxy: a worker holds a per-worker token, never a provider
//! key. The host binds this proxy to loopback, the worker's base URL points
//! at it, and each request leaves with the real key swapped in.
//!
//! Three refusals hold it shut. A request whose token this proxy did not
//! issue is refused before any dial. A grant names one upstream host from
//! [`ALLOWED_HOSTS`], so the proxy never forwards by a client-chosen name.
//! The listener binds `127.0.0.1` only. API-key lanes only: a subscription
//! login is not a key this proxy can swap.

use super::{Refusal, Res};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The only upstream hosts a grant may name.
pub const ALLOWED_HOSTS: [&str; 4] = [
    "api.anthropic.com",
    "api.openai.com",
    "generativelanguage.googleapis.com",
    "api.z.ai",
];

const HEAD_CAP: usize = 64 * 1024;
const BODY_CAP: usize = 32 * 1024 * 1024;
const IO_BOUND: Duration = Duration::from_secs(600);

/// How the provider reads its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthHeader {
    /// `x-api-key: <key>`
    XApiKey,
    /// `Authorization: Bearer <key>`
    Bearer,
}

struct Grant {
    host: &'static str,
    header: AuthHeader,
    key: String,
}

type Table = Arc<Mutex<HashMap<[u8; 32], Grant>>>;

/// A bidirectional upstream byte stream.
pub trait Duplex: Read + Write + Send {}
impl<T: Read + Write + Send> Duplex for T {}

/// Opens the upstream stream for an allowlisted host.
pub type Connector = Arc<dyn Fn(&str) -> Res<Box<dyn Duplex>> + Send + Sync>;

/// The production connector: a checked dial of port 443, then TLS.
pub fn tls_connector() -> Connector {
    Arc::new(|host: &str| {
        let config = crate::backlog::store_remote::system_tls().map_err(Refusal)?;
        let tcp = super::egress::dial(host, 443, &super::egress::host_addresses())?;
        tcp.set_read_timeout(Some(IO_BOUND)).ok();
        tcp.set_write_timeout(Some(IO_BOUND)).ok();
        let name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|e| Refusal(format!("bad server name {host}: {e}")))?;
        let session = rustls::ClientConnection::new(config, name)
            .map_err(|e| Refusal(format!("tls {host}: {e}")))?;
        Ok(Box::new(rustls::StreamOwned::new(session, tcp)) as Box<dyn Duplex>)
    })
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// The running proxy.
pub struct KeyProxy {
    table: Table,
    addr: SocketAddr,
}

impl KeyProxy {
    /// Bind `127.0.0.1:0` and serve on a thread.
    pub fn start(connector: Connector) -> Res<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| Refusal(format!("key proxy bind: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| Refusal(format!("key proxy addr: {e}")))?;
        let table: Table = Arc::default();
        let served = table.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (table, connector) = (served.clone(), connector.clone());
                std::thread::spawn(move || serve(&table, &connector, conn));
            }
        });
        Ok(Self { table, addr })
    }

    /// The base URL a worker's harness is pointed at.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Mint a token for one worker. The grant binds the token to one
    /// allowlisted upstream and the key the proxy swaps in.
    pub fn issue(&self, host: &str, header: AuthHeader, key: String) -> Res<String> {
        let host = ALLOWED_HOSTS
            .iter()
            .copied()
            .find(|h| *h == host)
            .ok_or_else(|| {
                Refusal(format!(
                    "{} is not a provider API host the key proxy forwards to",
                    host.escape_debug()
                ))
            })?;
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| Refusal(format!("token entropy: {e}")))?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        self.table
            .lock()
            .map_err(|_| Refusal("key proxy table poisoned".into()))?
            .insert(digest(&token), Grant { host, header, key });
        Ok(token)
    }

    /// A connection to this proxy's own loopback listener.
    pub fn dial(&self) -> Res<TcpStream> {
        TcpStream::connect(self.addr).map_err(|e| Refusal(format!("key proxy dial: {e}")))
    }

    /// Drop a worker's grant. Its token stops working at once.
    pub fn revoke(&self, token: &str) {
        if let Ok(mut t) = self.table.lock() {
            t.remove(&digest(token));
        }
    }
}

/// A parsed request head: the request line and its headers.
struct Head {
    line: String,
    headers: Vec<(String, String)>,
}

fn parse_head(raw: &str) -> Option<Head> {
    let mut lines = raw.split("\r\n");
    let line = lines.next()?.to_string();
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if method.is_empty() || !target.starts_with('/') || !version.starts_with("HTTP/1.") {
        return None;
    }
    let headers = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Some(Head { line, headers })
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The token the worker presented, from `x-api-key` or a bearer.
    fn token(&self) -> Option<&str> {
        self.header("x-api-key").or_else(|| {
            self.header("authorization")
                .and_then(|v| v.strip_prefix("Bearer "))
        })
    }
}

/// The upstream request head: the worker's own headers minus every auth and
/// hop header, plus the real key and the pinned host.
fn rewrite(head: &Head, grant: &Grant) -> String {
    const DROP: [&str; 7] = [
        "x-api-key",
        "authorization",
        "proxy-authorization",
        "host",
        "connection",
        "accept-encoding",
        "expect",
    ];
    let mut out = format!(
        "{}\r\nHost: {}\r\nConnection: close\r\n",
        head.line, grant.host
    );
    out.push_str("Accept-Encoding: identity\r\n");
    match grant.header {
        AuthHeader::XApiKey => out.push_str(&format!("x-api-key: {}\r\n", grant.key)),
        AuthHeader::Bearer => out.push_str(&format!("Authorization: Bearer {}\r\n", grant.key)),
    }
    for (k, v) in &head.headers {
        if !DROP.iter().any(|d| k.eq_ignore_ascii_case(d)) {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    out.push_str("\r\n");
    out
}

fn refuse(conn: &mut TcpStream, code: &str, why: &str) {
    let body = format!("fno key proxy refused: {why}\n");
    write!(
        conn,
        "HTTP/1.1 {code}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .ok();
}

/// Read until the blank line, returning the head text and any body bytes
/// that arrived with it.
fn read_head(conn: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(buf.get(..i + 4)?.to_vec()).ok()?;
            return Some((head, buf.get(i + 4..)?.to_vec()));
        }
        if buf.len() > HEAD_CAP {
            return None;
        }
        let n = conn.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(chunk.get(..n)?);
    }
}

fn serve(table: &Table, connector: &Connector, mut conn: TcpStream) {
    conn.set_read_timeout(Some(IO_BOUND)).ok();
    let Some((raw, mut body)) = read_head(&mut conn) else {
        return refuse(&mut conn, "400 Bad Request", "unreadable request head");
    };
    let Some(head) = parse_head(&raw) else {
        return refuse(&mut conn, "400 Bad Request", "malformed request line");
    };
    let grant = head.token().and_then(|t| {
        let table = table.lock().ok()?;
        let g = table.get(&digest(t))?;
        // A grant's host re-checks against the allowlist at forward time.
        ALLOWED_HOSTS.contains(&g.host).then(|| Grant {
            host: g.host,
            header: g.header,
            key: g.key.clone(),
        })
    });
    let Some(grant) = grant else {
        return refuse(&mut conn, "401 Unauthorized", "no token this proxy issued");
    };
    if head.header("transfer-encoding").is_some() {
        return refuse(&mut conn, "501 Not Implemented", "chunked request bodies");
    }
    let want: usize = head
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if want > BODY_CAP {
        return refuse(
            &mut conn,
            "413 Payload Too Large",
            "request body over the cap",
        );
    }
    let expects = head
        .header("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"));
    if expects && body.len() < want {
        conn.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok();
    }
    while body.len() < want {
        let mut chunk = [0u8; 8192];
        match conn.read(&mut chunk) {
            Ok(0) | Err(_) => return refuse(&mut conn, "400 Bad Request", "short body"),
            Ok(n) => body.extend_from_slice(chunk.get(..n).unwrap_or_default()),
        }
    }
    body.truncate(want);
    let mut upstream = match connector(grant.host) {
        Ok(u) => u,
        Err(e) => return refuse(&mut conn, "502 Bad Gateway", &super::escape(&e.0, 200)),
    };
    let sent = upstream
        .write_all(rewrite(&head, &grant).as_bytes())
        .and_then(|()| upstream.write_all(&body))
        .and_then(|()| upstream.flush());
    if let Err(e) = sent {
        return refuse(
            &mut conn,
            "502 Bad Gateway",
            &super::escape(&e.to_string(), 200),
        );
    }
    // Connection: close upstream, so EOF ends the reply; a stream passes
    // through as it arrives.
    let mut chunk = [0u8; 8192];
    while let Ok(n) = upstream.read(&mut chunk) {
        let bytes = chunk.get(..n).unwrap_or_default();
        if bytes.is_empty() || conn.write_all(bytes).is_err() {
            break;
        }
        conn.flush().ok();
    }
}

#[cfg(test)]
#[path = "keyproxy_tests.rs"]
mod tests;
