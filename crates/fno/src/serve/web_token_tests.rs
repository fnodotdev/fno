//! The bridge token stays out of the address bar and every copyable link.
//! The page shells serve with no token and hold no data; the nav script
//! moves the token into tab storage.

use super::tests::{answer_state, lift_js_fn, raw_request, seed_model, serve_state};
use super::*;

/// The shipped `fnoTakeToken`, run under node: `#t=` beats `?t=` beats the
/// stored token, and the clean URL drops only `t`.
#[test]
fn nav_token_handoff_strips_and_keeps_keys() {
    let asserts = r#"
const eq = (got, want, what) => {
  const g = JSON.stringify(got), w = JSON.stringify(want);
  if (g !== w) { console.error("FAIL " + what + ": got " + g + " want " + w); process.exit(1); }
};
eq(fnoTakeToken("http://h/backlog?project=p#t=abc&k=z", ""), {token: "abc", clean: "http://h/backlog?project=p#k=z"}, "fragment token, other keys kept");
eq(fnoTakeToken("http://h/backlog?t=abc&project=p&node=x-1", ""), {token: "abc", clean: "http://h/backlog?project=p&node=x-1"}, "old bookmark query token");
eq(fnoTakeToken("http://h/?pane=3#t=tok", ""), {token: "tok", clean: "http://h/?pane=3"}, "empty fragment dropped");
eq(fnoTakeToken("http://h/hq#t=new", "old"), {token: "new", clean: "http://h/hq"}, "a new printed URL replaces a stale stored token");
eq(fnoTakeToken("http://h/hq?t=q#t=f", ""), {token: "f", clean: "http://h/hq"}, "fragment beats query");
eq(fnoTakeToken("http://h/backlog?project=p", "old"), {token: "old", clean: "http://h/backlog?project=p"}, "reload reads the stored token");
eq(fnoTakeToken("http://h/hq", ""), {token: "", clean: "http://h/hq"}, "no token anywhere");
console.log("fnoTakeToken: 7 cases ok");
"#;
    let src = format!("{}\n{asserts}", lift_js_fn(NAV_JS, "fnoTakeToken"));
    let path = std::env::temp_dir().join(format!("fno-nav-token-{}.mjs", std::process::id()));
    std::fs::write(&path, src).expect("temp dir writable");
    let out = std::process::Command::new("node").arg(&path).output();
    let _ = std::fs::remove_file(&path);
    match out {
        Err(e) => {
            // A skip that reads as a pass on CI is the failure this guards.
            assert!(
                std::env::var_os("CI").is_none(),
                "node is required on CI to exercise the shipped fnoTakeToken: {e}"
            );
            println!("SKIPPED nav_token_handoff_strips_and_keeps_keys: node not runnable ({e})");
        }
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            assert!(
                stdout.contains("fnoTakeToken: 7 cases ok"),
                "the shipped fnoTakeToken did not clear every case:\n{}{}",
                stdout,
                String::from_utf8_lossy(&o.stderr)
            );
        }
    }
}

/// A page request with no token gets a shell with no data, a wrong token
/// still fails loudly, and the data routes keep the token wall.
#[tokio::test]
async fn token_less_page_routes_serve_shells() {
    let dir = tempfile::tempdir().unwrap();
    let rundown = dir.path().join("rundown.html");
    std::fs::write(&rundown, "<body><p>PRIVATE-TEAM-MARKER</p></body>").unwrap();
    let mut st = answer_state(true, None);
    st.rundown_html = rundown;
    st.rundown_republish = false;
    seed_model(
        &mut st,
        vec![serde_json::json!({"id": "x-secret-9", "status": "ready"})],
    )
    .await;
    let (addr, server) = serve_state(st).await;
    let get = |path: &str| {
        let head = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        async move { raw_request(addr, &head, b"").await }
    };

    for (path, current) in [
        ("/backlog", "backlog"),
        ("/hq", "hq"),
        ("/trace?node=x-secret-9", "hq"),
    ] {
        let reply = get(path).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{path}: {reply}");
        assert!(
            reply.contains(&format!("data-current=\"{current}\"")),
            "{path}: the shell carries the nav"
        );
        assert!(
            !reply.contains("x-secret-9\"") && !reply.contains("id=\"fno-snapshot\""),
            "{path}: the shell holds no board data"
        );
    }
    for path in ["/team", "/rundown"] {
        let reply = get(path).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{path}: {reply}");
        assert!(
            reply.contains("fno-team-note"),
            "{path}: the loader answers"
        );
        assert!(!reply.contains("PRIVATE-TEAM-MARKER"), "{path}: {reply}");
    }
    let reply = get("/team?t=right").await;
    assert!(reply.contains("PRIVATE-TEAM-MARKER"), "{reply}");

    for path in [
        "/backlog?t=wrong",
        "/hq?t=wrong",
        "/trace?t=wrong&node=x-1",
        "/team?t=wrong",
        "/rundown?t=wrong",
        "/backlog/model.json",
        "/hq/model.json",
    ] {
        let reply = get(path).await;
        assert!(reply.starts_with("HTTP/1.1 401"), "{path}: {reply}");
        assert!(reply.contains("invalid or missing token"), "{path}");
    }
    let reply = get("/backlog/model.json?t=right").await;
    assert!(reply.contains("x-secret-9"), "{reply}");
    server.abort();
}

/// No served page reads the token from the location or builds a link,
/// history entry or new-tab URL with it. Fetch and websocket URLs keep `?t=`:
/// nobody sees or copies them.
#[test]
fn pages_build_no_token_links() {
    let pages = [
        ("web_page.html", PAGE),
        ("web_backlog.html", BACKLOG_PAGE),
        ("web_hq.html", HQ_PAGE),
        ("web_trace.html", TRACE_PAGE),
        ("web_team_loader.html", TEAM_LOADER),
    ];
    for (name, src) in pages {
        assert!(!src.contains("get(\"t\")"), "{name} reads t from the URL");
        assert!(
            !src.contains("delete(\"t\")"),
            "{name} strips a token it never holds"
        );
        assert!(
            src.contains("fnoTokenRejected"),
            "{name} clears a rejected token"
        );
        for line in src.lines() {
            let builds_link = [
                ".href =",
                "replaceState",
                "pushState",
                "window.open",
                "row(",
            ]
            .iter()
            .any(|m| line.contains(m));
            let names_token = ["?t=", "&t=", "t: token", "\"t\", t"]
                .iter()
                .any(|m| line.contains(m));
            assert!(!(builds_link && names_token), "{name}: {line}");
        }
    }
    for (name, src) in &pages[..4] {
        assert!(
            src.contains("window.fnoToken ? window.fnoToken() : \"\""),
            "{name} reads the token from the nav helper"
        );
    }
    // The nav writes token-free hrefs and keeps the project filter.
    assert!(NAV_JS.contains("a.href=base+(page===\"live\"?\"\":page)+(pj?\"?project=\""));
    assert!(!NAV_JS.contains("\"?t=\""));
    // A new tab gets the token through the storage copy, never its URL.
    assert!(NAV_JS.contains("window.open(u.href,\"_blank\");if(w)w.opener=null;"));
}
