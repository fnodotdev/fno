//! In-process GitHub REST transport for the gate's `gh` argv.
//!
//! Every `gh` launch costs a process start plus the proxy hop, and on a
//! loaded machine one launch takes 5-46s while a TLS request to
//! api.github.com takes tens of milliseconds. The merge flow made dozens of
//! launches and overran its ceiling. This door serves the argv shapes the
//! gate actually sends (plain `api` REST reads and writes under `repos/`,
//! `pr view --json` over three fields, `pr merge` with a pinned head) as
//! direct HTTPS calls and hands back the `Output` the spawn would have
//! produced. Any other shape, a missing token, or a failure before the
//! request leaves the process falls through to the real `gh` spawn. A write
//! that was sent is never replayed.

#![cfg_attr(test, allow(dead_code))]

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::time::Duration;

const HOST: &str = "api.github.com";
const PAGE_CAP: usize = 50;
const CONNECT_WAIT: Duration = Duration::from_secs(10);
const AUTH_TOKEN_SECS: u64 = 20;
/// gh's own flag, not fno's machine-output request: `-J` is no gh spelling.
const GH_JSON: &str = "--json";
const PR_VIEW_FIELDS: [&str; 3] = ["headRefName", "headRefOid", "state"];

pub(crate) struct Request {
    pub method: String,
    pub target: String,
    pub token: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

pub(crate) struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Why a request produced no response. `Unavailable` happened before any
/// byte of the request left the process, so the spawn can still serve it.
/// `Failed` happened after the send: the call may have taken effect.
#[derive(Debug)]
pub(crate) enum Fault {
    Unavailable(String),
    Failed(String),
}

impl Fault {
    fn into_message(self) -> String {
        match self {
            Fault::Unavailable(why) | Fault::Failed(why) => why,
        }
    }
}

pub(crate) trait Transport: Send + Sync {
    /// The user's token: env, hosts.yml, then one cached `gh auth token`.
    fn token(&self) -> Option<String>;
    /// The installation token for a read argv, when the App sees the repo.
    fn app_token(&self, args: &[String], cwd: &Path) -> Option<String>;
    fn send(&self, request: &Request, secs: u64) -> Result<Response, Fault>;
}

enum Shape {
    Api,
    PrView(Vec<String>),
    PrMerge,
}

struct Call {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    jq: Option<String>,
    paginate: bool,
    include: bool,
    shape: Shape,
}

#[cfg(test)]
pub(crate) static OVERRIDE: std::sync::Mutex<Option<std::sync::Arc<dyn Transport>>> =
    std::sync::Mutex::new(None);

/// The `Output` a `gh` spawn of `cmd` would have produced, answered over
/// HTTPS, or `None` when the spawn must run. A unit-test build serves only
/// through an installed [`OVERRIDE`] transport, never the network.
pub(crate) fn serve(cmd: &Command, secs: u64) -> Option<Output> {
    #[cfg(test)]
    {
        let transport = OVERRIDE.lock().ok()?.clone()?;
        return serve_with(cmd, secs, transport.as_ref());
    }
    #[cfg(not(test))]
    serve_with(cmd, secs, &HttpsTransport)
}

fn serve_with(cmd: &Command, secs: u64, transport: &dyn Transport) -> Option<Output> {
    if Path::new(cmd.get_program()).file_name()? != "gh" {
        return None;
    }
    // Another GitHub host is gh's to reach; this door speaks api.github.com.
    if std::env::var_os("GH_HOST").is_some()
        || cmd
            .get_envs()
            .any(|(key, _)| key == std::ffi::OsStr::new("GH_HOST"))
    {
        return None;
    }
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let cwd = cmd
        .get_current_dir()
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())?;
    let call = parse(&args)?;
    let path = crate::pr_push::literalize(&cwd, &call.path);
    if path.contains('{') {
        return None;
    }
    let (token, channel) = pick_token(cmd, &args, &cwd, transport, &call)?;
    let mut pages: Vec<Response> = Vec::new();
    let mut target = format!("/{path}");
    for _ in 0..PAGE_CAP {
        let request = Request {
            method: call.method.clone(),
            target: target.clone(),
            token: token.clone(),
            headers: call.headers.clone(),
            body: call.body.clone(),
        };
        let response = match transport.send(&request, secs) {
            Ok(response) => response,
            Err(Fault::Unavailable(_)) if pages.is_empty() => return None,
            Err(Fault::Unavailable(why) | Fault::Failed(why)) => {
                return Some(finished(1, String::new(), format!("gh: {why}\n")));
            }
        };
        observe(&response);
        if !(response.status < 300 || response.status == 304) {
            return Some(http_failure(&call, &response, channel));
        }
        let next = if call.paginate {
            next_link(&response)
        } else {
            None
        };
        pages.push(response);
        match next {
            Some(next) => target = next,
            None => break,
        }
    }
    Some(match render(&call, &pages) {
        Ok(stdout) => finished(0, stdout, String::new()),
        Err(fault) => finished(1, String::new(), format!("gh: {}\n", fault.into_message())),
    })
}

/// The token this call rides and the budget channel it counts against: a
/// token the caller placed on the command, the installation token for a
/// read the App serves, then the user's own.
fn pick_token(
    cmd: &Command,
    args: &[String],
    cwd: &Path,
    transport: &dyn Transport,
    call: &Call,
) -> Option<(String, &'static str)> {
    let placed = cmd.get_envs().find_map(|(key, value)| {
        (key == std::ffi::OsStr::new("GH_TOKEN"))
            .then(|| value.map(|v| v.to_string_lossy().into_owned()))
            .flatten()
    });
    if let Some(token) = placed.filter(|t| !t.is_empty()) {
        return Some((token, "unknown"));
    }
    if call.method == "GET" && !crate::gh_budget::app_channel_held() {
        if let Some(token) = transport.app_token(args, cwd) {
            return Some((token, "app"));
        }
    }
    transport.token().map(|token| (token, "user"))
}

fn finished(code: i32, stdout: String, stderr: String) -> Output {
    Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.into_bytes(),
        stderr: stderr.into_bytes(),
    }
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// A core response's rate headers keep the fleet ledger current, as the
/// conditional door's do.
fn observe(response: &Response) {
    if !crate::gh_budget::admission_armed()
        || header(response, "x-ratelimit-resource") != Some("core")
    {
        return;
    }
    let number = |name: &str| header(response, name).and_then(|v| v.parse::<i64>().ok());
    if let (Some(remaining), Some(reset)) =
        (number("x-ratelimit-remaining"), number("x-ratelimit-reset"))
    {
        crate::gh_budget::record_core_observation(remaining, reset);
    }
}

fn message_of(response: &Response) -> String {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        message: String,
    }
    serde_json::from_str::<Body>(&response.body)
        .ok()
        .map(|b| b.message)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| response.reason.clone())
}

#[derive(Deserialize, Default)]
struct PullHead {
    #[serde(default, rename = "ref")]
    name: String,
    #[serde(default)]
    sha: String,
}

#[derive(Deserialize)]
struct PullFacts {
    #[serde(default)]
    state: String,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    head: PullHead,
}

fn http_failure(call: &Call, response: &Response, channel: &str) -> Output {
    let message = message_of(response);
    let low = message.to_lowercase();
    if matches!(response.status, 403 | 429)
        && low.contains("rate limit")
        && crate::gh_budget::admission_armed()
    {
        let kind = if low.contains("secondary") {
            "secondary"
        } else if low.contains("abuse") {
            "abuse"
        } else {
            "core"
        };
        crate::gh_budget::record_refusal_real(crate::gh_budget::now_ms(), kind, channel)
            .unwrap_or(());
    }
    let stdout = if call.include {
        with_head(response)
    } else {
        response.body.clone()
    };
    finished(
        1,
        stdout,
        format!("gh: {message} (HTTP {})\n", response.status),
    )
}

fn with_head(response: &Response) -> String {
    let mut text = format!("HTTP/2.0 {} {}\r\n", response.status, response.reason);
    for (key, value) in &response.headers {
        text.push_str(&format!("{key}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(&response.body);
    text
}

fn render(call: &Call, pages: &[Response]) -> Result<String, Fault> {
    let failed = |why: String| Fault::Failed(why);
    let first = pages
        .first()
        .ok_or_else(|| failed("no response".to_string()))?;
    match &call.shape {
        Shape::PrMerge => Ok(String::new()),
        Shape::PrView(fields) => {
            let pr: PullFacts = serde_json::from_str(&first.body)
                .map_err(|e| failed(format!("pull request read was not JSON: {e}")))?;
            let state = if pr.merged || pr.merged_at.is_some() {
                "MERGED".to_string()
            } else {
                pr.state.to_uppercase()
            };
            let mut out = Map::new();
            for field in fields {
                let value = match field.as_str() {
                    "headRefName" => json!(pr.head.name),
                    "headRefOid" => json!(pr.head.sha),
                    _ => json!(state),
                };
                out.insert(field.clone(), value);
            }
            Ok(format!("{}\n", Value::Object(out)))
        }
        Shape::Api if call.paginate => {
            let mut all = Vec::with_capacity(pages.len());
            for page in pages {
                all.push(
                    serde_json::from_str::<Value>(&page.body)
                        .map_err(|e| failed(format!("page was not JSON: {e}")))?,
                );
            }
            Ok(Value::Array(all).to_string())
        }
        Shape::Api => match &call.jq {
            Some(expr) => {
                let value: Value = serde_json::from_str(&first.body)
                    .map_err(|e| failed(format!("response was not JSON: {e}")))?;
                Ok(format!("{}\n", jq_get(&value, expr)))
            }
            None if call.include => Ok(with_head(first)),
            None => Ok(first.body.clone()),
        },
    }
}

/// `.a.b.c` over a parsed body, printed as `gh --jq` prints it: a string
/// raw, anything else as compact JSON, a missing key as `null`.
fn jq_get(value: &Value, expr: &str) -> String {
    let mut at = value;
    for key in expr.trim_start_matches('.').split('.') {
        match at.get(key) {
            Some(next) => at = next,
            None => return "null".to_string(),
        }
    }
    match at {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn simple_jq(expr: &str) -> bool {
    let Some(rest) = expr.strip_prefix('.') else {
        return false;
    };
    !rest.is_empty()
        && rest.split('.').all(|key| {
            !key.is_empty()
                && !key.starts_with(|c: char| c.is_ascii_digit())
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

fn next_link(response: &Response) -> Option<String> {
    let link = header(response, "link")?;
    let part = link.split(',').find(|p| p.contains("rel=\"next\""))?;
    let url = part.split_once('<')?.1.split_once('>')?.0;
    let rest = url.strip_prefix(&format!("https://{HOST}"))?;
    rest.starts_with('/').then(|| rest.to_string())
}

fn parse(args: &[String]) -> Option<Call> {
    let rest = args.get(2..).unwrap_or_default();
    match (args.first()?.as_str(), args.get(1).map(String::as_str)) {
        ("api", _) => parse_api(args.get(1..)?),
        ("pr", Some("view")) => parse_pr_view(rest),
        ("pr", Some("merge")) => parse_pr_merge(rest),
        _ => None,
    }
}

fn parse_api(args: &[String]) -> Option<Call> {
    let (mut method, mut path, mut jq) = (None, None, None);
    let (mut headers, mut fields) = (Vec::new(), Map::new());
    let (mut paginate, mut slurp, mut include) = (false, false, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-X" | "--method" => method = Some(it.next()?.to_uppercase()),
            "-f" | "--raw-field" => {
                let (key, value) = it.next()?.split_once('=')?;
                fields.insert(key.to_string(), json!(value));
            }
            "-H" | "--header" => {
                let (key, value) = it.next()?.split_once(':')?;
                headers.push((key.trim().to_string(), value.trim().to_string()));
            }
            "--jq" | "-q" => jq = Some(it.next()?.clone()),
            "--paginate" => paginate = true,
            "--slurp" => slurp = true,
            "-i" | "--include" => include = true,
            "--allow-escape-sequences" => {}
            flag if flag.starts_with('-') => return None,
            positional => {
                if path.is_some() {
                    return None;
                }
                path = Some(positional.trim_start_matches('/').to_string());
            }
        }
    }
    let path = path.filter(|p| p.starts_with("repos/"))?;
    let method = method.unwrap_or_else(|| "GET".to_string());
    if !matches!(method.as_str(), "GET" | "PUT" | "POST" | "PATCH" | "DELETE") {
        return None;
    }
    if method == "GET" && !fields.is_empty() {
        return None;
    }
    if paginate != slurp || (paginate && (method != "GET" || jq.is_some() || include)) {
        return None;
    }
    if jq.as_deref().is_some_and(|expr| !simple_jq(expr)) {
        return None;
    }
    let body = (!fields.is_empty()).then(|| Value::Object(fields).to_string());
    Some(Call {
        method,
        path,
        headers,
        body,
        jq,
        paginate,
        include,
        shape: Shape::Api,
    })
}

fn pr_number(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|n| *n > 0)
}

fn parse_pr_view(args: &[String]) -> Option<Call> {
    let (mut number, mut fields) = (None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            flag if flag == GH_JSON => {
                let named: Vec<String> = it.next()?.split(',').map(str::to_string).collect();
                if named.iter().any(|f| !PR_VIEW_FIELDS.contains(&f.as_str())) {
                    return None;
                }
                fields = Some(named);
            }
            flag if flag.starts_with('-') => return None,
            positional => number = Some(pr_number(positional)?),
        }
    }
    Some(Call {
        method: "GET".to_string(),
        path: format!("repos/{{owner}}/{{repo}}/pulls/{}", number?),
        headers: Vec::new(),
        body: None,
        jq: None,
        paginate: false,
        include: false,
        shape: Shape::PrView(fields?),
    })
}

fn parse_pr_merge(args: &[String]) -> Option<Call> {
    let (mut number, mut strategy, mut sha) = (None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--squash" => strategy = Some("squash"),
            "--merge" => strategy = Some("merge"),
            "--rebase" => strategy = Some("rebase"),
            "--match-head-commit" => sha = Some(it.next()?.clone()),
            flag if flag.starts_with('-') => return None,
            positional => number = Some(pr_number(positional)?),
        }
    }
    Some(Call {
        method: "PUT".to_string(),
        path: format!("repos/{{owner}}/{{repo}}/pulls/{}/merge", number?),
        headers: Vec::new(),
        body: Some(json!({"merge_method": strategy?, "sha": sha?}).to_string()),
        jq: None,
        paginate: false,
        include: false,
        shape: Shape::PrMerge,
    })
}

struct HttpsTransport;

impl Transport for HttpsTransport {
    fn token(&self) -> Option<String> {
        static TOKEN: OnceLock<Option<String>> = OnceLock::new();
        resolve_once(&TOKEN, read_user_token)
    }

    fn app_token(&self, args: &[String], cwd: &Path) -> Option<String> {
        crate::github_app::token_for_read_argv_in(args, cwd)
    }

    fn send(&self, request: &Request, secs: u64) -> Result<Response, Fault> {
        let bound = Duration::from_secs(secs.max(1));
        let tcp = connect()?;
        tcp.set_read_timeout(Some(bound))
            .and_then(|()| tcp.set_write_timeout(Some(bound)))
            .map_err(|e| Fault::Unavailable(e.to_string()))?;
        let config = crate::backlog::store_remote::system_tls().map_err(Fault::Unavailable)?;
        let name = rustls::pki_types::ServerName::try_from(HOST.to_string())
            .map_err(|e| Fault::Unavailable(format!("TLS: bad server name: {e}")))?;
        let session = rustls::ClientConnection::new(config, name)
            .map_err(|e| Fault::Unavailable(format!("TLS: {e}")))?;
        let mut stream = rustls::StreamOwned::new(session, tcp);
        // Finish the handshake before the request is written, so a TLS
        // fault still reads as "nothing was sent".
        while stream.conn.is_handshaking() {
            stream
                .conn
                .complete_io(&mut stream.sock)
                .map_err(|e| Fault::Unavailable(format!("TLS: {e}")))?;
        }
        stream
            .write_all(&wire(request))
            .and_then(|()| stream.flush())
            .map_err(|e| Fault::Failed(format!("write to {HOST}: {e}")))?;
        let mut raw = Vec::new();
        if let Err(e) = stream.read_to_end(&mut raw) {
            match e.kind() {
                std::io::ErrorKind::UnexpectedEof if !raw.is_empty() => {}
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                    return Err(Fault::Failed(format!("no answer from {HOST} in {secs}s")));
                }
                _ => return Err(Fault::Failed(format!("read from {HOST}: {e}"))),
            }
        }
        parse_response(&raw)
    }
}

fn wire(request: &Request) -> Vec<u8> {
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {HOST}\r\nUser-Agent: fno\r\nAuthorization: Bearer {}\r\n\
         X-GitHub-Api-Version: 2022-11-28\r\nConnection: close\r\n",
        request.method, request.target, request.token
    );
    if !request
        .headers
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("accept"))
    {
        head.push_str("Accept: application/vnd.github+json\r\n");
    }
    for (key, value) in &request.headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    match &request.body {
        Some(body) => head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )),
        // GitHub answers 411 to a bodiless write that names no length.
        None if request.method != "GET" => head.push_str("Content-Length: 0\r\n"),
        None => {}
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    if let Some(body) = &request.body {
        bytes.extend_from_slice(body.as_bytes());
    }
    bytes
}

fn connect() -> Result<TcpStream, Fault> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        send.send(
            (HOST, 443u16)
                .to_socket_addrs()
                .map(|addrs| addrs.collect::<Vec<_>>()),
        )
        .unwrap_or(());
    });
    let addrs = match receive.recv_timeout(CONNECT_WAIT) {
        Ok(Ok(addrs)) if !addrs.is_empty() => addrs,
        Ok(Ok(_)) => return Err(Fault::Unavailable(format!("resolve {HOST}: no address"))),
        Ok(Err(e)) => return Err(Fault::Unavailable(format!("resolve {HOST}: {e}"))),
        Err(_) => {
            return Err(Fault::Unavailable(format!(
                "resolve {HOST}: no answer in 10s"
            )))
        }
    };
    let mut failures = Vec::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_WAIT) {
            Ok(stream) => return Ok(stream),
            Err(e) => failures.push(format!("connect {addr}: {e}")),
        }
    }
    Err(Fault::Unavailable(failures.join("; ")))
}

fn parse_response(raw: &[u8]) -> Result<Response, Fault> {
    let failed = |why: String| Fault::Failed(why);
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| failed("the answer had no header block".to_string()))?;
    let head = String::from_utf8_lossy(raw.get(..split).unwrap_or_default()).into_owned();
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let mut words = status_line.splitn(3, ' ');
    let status = words
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| failed(format!("unreadable status line {status_line:?}")))?;
    let reason = words.next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let lookup = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    let rest = raw.get(split + 4..).unwrap_or_default();
    let body = if lookup("transfer-encoding").is_some_and(|v| v.to_lowercase().contains("chunked"))
    {
        dechunk(rest).ok_or_else(|| failed("the chunked body was cut short".to_string()))?
    } else if let Some(len) = lookup("content-length").and_then(|v| v.parse::<usize>().ok()) {
        rest.iter().take(len).copied().collect()
    } else {
        rest.to_vec()
    };
    Ok(Response {
        status,
        reason,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn dechunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let eol = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(rest.get(..eol)?).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        rest = rest.get(eol + 2..)?;
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// The value `read` produced, computed at most once per process.
fn resolve_once(
    cell: &OnceLock<Option<String>>,
    read: impl FnOnce() -> Option<String>,
) -> Option<String> {
    cell.get_or_init(read).clone()
}

/// A keychain-backed gh keeps no token in hosts.yml, so this is the one
/// launch such a machine pays, once per process, where the merge flow once
/// paid one per read.
fn gh_auth_token() -> Option<String> {
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "token"])
        .stdin(std::process::Stdio::null());
    let out = crate::bounded_cmd::output_with_timeout(cmd, AUTH_TOKEN_SECS)
        .filter(|out| out.status.success())?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!token.is_empty()).then_some(token)
}

/// GH_TOKEN, GITHUB_TOKEN, a token gh keeps in hosts.yml, then one bounded
/// `gh auth token`.
fn read_user_token() -> Option<String> {
    for key in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(token) = std::env::var(key).ok().filter(|t| !t.trim().is_empty()) {
            return Some(token.trim().to_string());
        }
    }
    hosts_yml_token().or_else(gh_auth_token)
}

fn hosts_yml_token() -> Option<String> {
    let dir = std::env::var_os("GH_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(|d| Path::new(&d).join("gh")))
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/gh")))?;
    let text = std::fs::read_to_string(dir.join("hosts.yml")).ok()?;
    let mut in_github = false;
    for line in text.lines() {
        if !line.starts_with(' ') {
            in_github = line.trim_end() == "github.com:";
        } else if in_github {
            if let Some(value) = line.trim().strip_prefix("oauth_token:") {
                let token = value.trim().trim_matches(|c| c == '"' || c == '\'');
                return (!token.is_empty()).then(|| token.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "gh_http_tests.rs"]
mod tests;
