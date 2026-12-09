use super::*;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

const KEY: &str = "sk-real-provider-key";

struct Fake {
    sent: Arc<Mutex<Vec<u8>>>,
    reply: Cursor<Vec<u8>>,
}

impl Read for Fake {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reply.read(buf)
    }
}

impl Write for Fake {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.sent.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Rig {
    proxy: KeyProxy,
    sent: Arc<Mutex<Vec<u8>>>,
    dials: Arc<AtomicUsize>,
}

fn rig() -> Rig {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let dials = Arc::new(AtomicUsize::new(0));
    let (s, d) = (sent.clone(), dials.clone());
    let connector: Connector = Arc::new(move |_host: &str| {
        d.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Fake {
            sent: s.clone(),
            reply: Cursor::new(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()),
        }) as Box<dyn Duplex>)
    });
    Rig {
        proxy: KeyProxy::start(connector).unwrap(),
        sent,
        dials,
    }
}

fn call(rig: &Rig, auth: Option<(&str, &str)>) -> String {
    let mut c = TcpStream::connect(rig.proxy.addr).unwrap();
    let mut req =
        String::from("POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n");
    if let Some((k, v)) = auth {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n{}");
    c.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    out
}

/// A call with no token, a made-up token or a revoked token is refused with
/// 401 and the upstream is never dialed, so nothing else on the host can
/// spend the key.
#[test]
fn a_call_without_an_issued_token_is_refused() {
    let r = rig();
    let token = r
        .proxy
        .issue("api.anthropic.com", AuthHeader::XApiKey, KEY.into())
        .unwrap();
    assert!(call(&r, None).starts_with("HTTP/1.1 401"));
    assert!(call(&r, Some(("x-api-key", "forged"))).starts_with("HTTP/1.1 401"));
    r.proxy.revoke(&token);
    assert!(call(&r, Some(("x-api-key", &token))).starts_with("HTTP/1.1 401"));
    assert_eq!(r.dials.load(Ordering::SeqCst), 0);
}

/// The issued token is accepted and the real key reaches the upstream in its
/// place: the token never leaves, the worker's own auth headers are
/// dropped, the request is pinned to the grant's host, and the key appears
/// nowhere the worker sees (token, base URL, reply).
#[test]
fn the_issued_token_is_swapped_for_the_real_key() {
    let r = rig();
    let token = r
        .proxy
        .issue("api.anthropic.com", AuthHeader::XApiKey, KEY.into())
        .unwrap();
    assert!(!token.contains(KEY));
    assert!(!r.proxy.base_url().contains(KEY));
    assert!(r.proxy.base_url().starts_with("http://127.0.0.1:"));
    let reply = call(&r, Some(("x-api-key", &token)));
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let up = String::from_utf8(r.sent.lock().unwrap().clone()).unwrap();
    assert!(up.contains(&format!("x-api-key: {KEY}\r\n")), "{up}");
    assert!(!up.contains(&token), "{up}");
    assert!(up.contains("Host: api.anthropic.com\r\n"), "{up}");
    assert!(!reply.contains(KEY));
}

/// A bearer grant presents the key as a bearer, and a grant for a host
/// outside the allowlist is refused at issue.
#[test]
fn bearer_grants_work_and_only_provider_hosts_are_issuable() {
    let r = rig();
    let token = r
        .proxy
        .issue("api.openai.com", AuthHeader::Bearer, KEY.into())
        .unwrap();
    let reply = call(&r, Some(("Authorization", &format!("Bearer {token}"))));
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let up = String::from_utf8(r.sent.lock().unwrap().clone()).unwrap();
    assert!(
        up.contains(&format!("Authorization: Bearer {KEY}\r\n")),
        "{up}"
    );
    let refusal = r
        .proxy
        .issue("evil.example.com", AuthHeader::Bearer, KEY.into())
        .unwrap_err();
    assert!(
        refusal.0.contains("not a provider API host"),
        "{}",
        refusal.0
    );
}
