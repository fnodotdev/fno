use super::*;
use crate::authorized_merge::{Probes, RealProbes};
use std::sync::{Arc, Mutex};

static TEST_LOCK: Mutex<()> = Mutex::new(());

type Answer = Box<dyn Fn(&Request) -> Result<Response, Fault> + Send + Sync>;

struct Fake {
    seen: Mutex<Vec<(String, String, Option<String>)>>,
    answer: Answer,
}

impl Transport for Fake {
    fn token(&self) -> Option<String> {
        Some("user-token".to_string())
    }
    fn app_token(&self, _args: &[String], _cwd: &Path) -> Option<String> {
        None
    }
    fn send(&self, request: &Request, _secs: u64) -> Result<Response, Fault> {
        self.seen.lock().unwrap().push((
            request.method.clone(),
            request.target.clone(),
            request.body.clone(),
        ));
        (self.answer)(request)
    }
}

struct Installed(Arc<Fake>);

impl Installed {
    fn new(answer: Answer) -> Self {
        let fake = Arc::new(Fake {
            seen: Mutex::new(Vec::new()),
            answer,
        });
        *OVERRIDE.lock().unwrap() = Some(fake.clone() as Arc<dyn Transport>);
        Self(fake)
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        *OVERRIDE.lock().unwrap() = None;
    }
}

fn resp(status: u16, headers: &[(&str, &str)], body: &str) -> Result<Response, Fault> {
    Ok(Response {
        status,
        reason: "R".to_string(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: body.to_string(),
    })
}

struct EnvGuard(&'static str, Option<std::ffi::OsString>);

impl EnvGuard {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let prior = std::env::var_os(key);
        std::env::set_var(key, value);
        Self(key, prior)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.1 {
            Some(v) => std::env::set_var(self.0, v),
            None => std::env::remove_var(self.0),
        }
    }
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn gh(args: &[&str], cwd: &Path) -> Command {
    let mut cmd = Command::new("gh");
    cmd.args(args).current_dir(cwd);
    cmd
}

fn init_repo(dir: &Path) {
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", "https://github.com/o/r.git"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
fn merge_flow_reads_and_writes_launch_no_gh() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let work = tempfile::tempdir().unwrap();
    init_repo(work.path());
    let stub = tempfile::tempdir().unwrap();
    let launches = stub.path().join("launches");
    crate::write_exec_stub(
        stub.path(),
        "gh",
        &format!("#!/bin/sh\necho x >> '{}'\nexit 9\n", launches.display()),
    );
    let path = format!(
        "{}:{}",
        stub.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let facts = tempfile::tempdir().unwrap();
    let _path = EnvGuard::set("PATH", std::ffi::OsStr::new(&path));
    let _facts = EnvGuard::set("FNO_GH_FACTS_DIR", facts.path().as_os_str());
    let _token = EnvGuard::set("GH_TOKEN", std::ffi::OsStr::new("env-token"));
    let fake = Installed::new(Box::new(|r| match (r.method.as_str(), r.target.as_str()) {
        ("GET", "/repos/o/r/pulls/7") => resp(
            200,
            &[("ETag", "\"e1\"")],
            r#"{"state":"open","merged":false,"head":{"ref":"feat","sha":"abc"}}"#,
        ),
        ("GET", "/repos/o/r/pulls/7/reviews?per_page=100") => resp(
            200,
            &[(
                "Link",
                "<https://api.github.com/repositories/1/pulls/7/reviews?page=2>; rel=\"next\"",
            )],
            "[1]",
        ),
        ("GET", "/repositories/1/pulls/7/reviews?page=2") => resp(200, &[], "[2]"),
        ("GET", "/repos/o/r/compare/main...abc") => resp(200, &[], r#"{"behind_by":3}"#),
        ("PUT", "/repos/o/r/pulls/7/merge") => resp(200, &[], r#"{"merged":true}"#),
        ("PUT", "/repos/o/r/pulls/7/update-branch") => resp(202, &[], "{}"),
        _ => resp(404, &[], r#"{"message":"Not Found"}"#),
    }));
    let probes = RealProbes;
    let run = |args: &[&str]| probes.run_gh(work.path(), &argv(args)).unwrap();

    let (ok, body) = run(&["api", "repos/o/r/pulls/7"]);
    assert!(ok && body.contains(r#""sha":"abc""#), "{body}");
    let (ok, body) = run(&[
        "api",
        "--paginate",
        "--slurp",
        "repos/o/r/pulls/7/reviews?per_page=100",
    ]);
    assert!(ok && body.contains("[[1],[2]]"), "{body}");
    let (ok, body) = run(&[
        "api",
        "repos/{owner}/{repo}/compare/main...abc",
        "--jq",
        ".behind_by",
    ]);
    assert!(ok && body.trim() == "3", "{body}");
    let (ok, body) = run(&["pr", "view", "7", "--json", "headRefName,headRefOid,state"]);
    assert!(ok, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"headRefName": "feat", "headRefOid": "abc", "state": "OPEN"})
    );
    let (ok, _) = run(&["pr", "merge", "7", "--squash", "--match-head-commit", "abc"]);
    assert!(ok);
    let (ok, _) = run(&[
        "api",
        "-X",
        "PUT",
        "repos/{owner}/{repo}/pulls/7/update-branch",
        "-f",
        "expected_head_sha=abc",
    ]);
    assert!(ok);

    let seen = fake.0.seen.lock().unwrap();
    let merge = seen
        .iter()
        .find(|(m, t, _)| m == "PUT" && t.ends_with("/merge"))
        .expect("merge sent");
    assert_eq!(
        serde_json::from_str::<Value>(merge.2.as_deref().unwrap()).unwrap(),
        json!({"merge_method": "squash", "sha": "abc"})
    );
    assert!(!launches.exists(), "gh was launched");
}

#[test]
fn the_token_fallback_runs_at_most_once_per_process() {
    let cell = OnceLock::new();
    let launches = std::sync::atomic::AtomicUsize::new(0);
    let read = || {
        launches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some("t".to_string())
    };
    assert_eq!(resolve_once(&cell, read).as_deref(), Some("t"));
    assert_eq!(resolve_once(&cell, read).as_deref(), Some("t"));
    assert_eq!(launches.load(std::sync::atomic::Ordering::SeqCst), 1);
    let empty = OnceLock::new();
    assert_eq!(resolve_once(&empty, || None), None);
    assert_eq!(resolve_once(&empty, read), None, "a miss is cached too");
    assert_eq!(launches.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn unserved_shapes_and_unsent_requests_fall_back_to_the_spawn() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cwd = std::env::temp_dir();
    let t = Installed::new(Box::new(|_: &Request| {
        Err(Fault::Unavailable("tls".into()))
    }));
    for args in [
        &[
            "pr",
            "merge",
            "7",
            "--squash",
            "--auto",
            "--match-head-commit",
            "a",
        ][..],
        &["api", "graphql", "-f", "query=x"][..],
        &["api", "repos/o/r/pulls/7", "--jq", "map(.x)"][..],
        &["pr", "view", "7", "--json", "title"][..],
        &["api", "repos/o/r/pulls/7"][..],
    ] {
        assert!(
            serve_with(&gh(args, &cwd), 5, t.0.as_ref()).is_none(),
            "{args:?}"
        );
    }
}

#[test]
fn a_sent_write_that_fails_is_reported_never_replayed() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cwd = std::env::temp_dir();
    let t = Installed::new(Box::new(|_: &Request| {
        Err(Fault::Failed("no answer".into()))
    }));
    let args = ["api", "-X", "PUT", "repos/o/r/pulls/7/merge", "-f", "sha=a"];
    let out = serve_with(&gh(&args, &cwd), 5, t.0.as_ref()).expect("answered");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no answer"));
    assert_eq!(t.0.seen.lock().unwrap().len(), 1);
}

#[test]
fn an_http_error_reads_like_gh_stderr() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cwd = std::env::temp_dir();
    let t = Installed::new(Box::new(|_: &Request| {
        resp(404, &[], r#"{"message":"Not Found"}"#)
    }));
    let out = serve_with(&gh(&["api", "repos/o/r/pulls/9"], &cwd), 5, t.0.as_ref()).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "gh: Not Found (HTTP 404)\n"
    );
}

#[test]
fn wire_answers_parse_chunked_and_sized_bodies() {
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nETag: \"x\"\r\n\r\n5\r\nhello\r\n4;e=1\r\n wor\r\n0\r\n\r\n";
    let parsed = parse_response(chunked).unwrap();
    assert_eq!((parsed.status, parsed.body.as_str()), (200, "hello wor"));
    assert_eq!(header(&parsed, "etag"), Some("\"x\""));
    let sized =
        parse_response(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 2\r\n\r\nokEXTRA").unwrap();
    assert_eq!((sized.status, sized.body.as_str()), (304, "ok"));
}
