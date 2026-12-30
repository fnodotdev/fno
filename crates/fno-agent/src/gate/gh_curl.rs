//! A plain `gh api` GET answered by curl instead of a gh process.
//!
//! On a loaded macOS host every exec of a non-Apple binary waits on
//! syspolicyd: `gh --version` alone measured 1.8s to 12s while curl, an
//! Apple-signed binary, fetched the same REST page in 0.3s. The merge gate
//! makes a dozen sequential reads per chain, so the gh startup tax alone
//! outran its 115s bound. This transport takes only the shapes it can
//! answer byte-for-byte the way gh does (`api [--allow-escape-sequences]
//! [-i] <literal path> [-H If-None-Match: <etag>]`) and only a 2xx or 304
//! answer. Every other shape, status or failure returns None and the caller
//! spawns gh as before, so gh stays the one source of error text.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// The parsed request: the literal path, whether gh would print the
/// response head (`-i`), and the conditional header value.
#[derive(Debug, PartialEq)]
struct Get<'a> {
    path: &'a str,
    head: bool,
    if_none_match: Option<&'a str>,
}

/// The argv shapes this transport answers. A `{` left in the path means gh
/// would resolve the repo itself, so it stays gh's read.
fn parse<'a>(args: &[&'a str]) -> Option<Get<'a>> {
    let mut rest = args.strip_prefix(&["api"])?;
    if let Some(tail) = rest.strip_prefix(&["--allow-escape-sequences"]) {
        rest = tail;
    }
    let mut head = false;
    if let Some(tail) = rest.strip_prefix(&["-i"]) {
        head = true;
        rest = tail;
    }
    let (path, rest) = rest.split_first()?;
    if path.starts_with('-') || path.contains('{') || path.contains("://") {
        return None;
    }
    let if_none_match = match rest {
        [] => None,
        ["-H", header] => Some((*header).strip_prefix("If-None-Match: ")?),
        _ => return None,
    };
    Some(Get {
        path: *path,
        head,
        if_none_match,
    })
}

/// Answer `args` as `gh api` would, or None to let gh answer.
pub(crate) fn get(cwd: &Path, args: &[&str], timeout: Duration) -> Option<(bool, String, String)> {
    let get = parse(args)?;
    if !gh_host_is_github() || !path_gh_is_binary() {
        return None;
    }
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    if crate::gh_budget::admit_spawn_app(std::ffi::OsStr::new("gh"), &owned, cwd).is_some() {
        return None;
    }
    let token = token(&owned, cwd)?;
    let raw = curl(&get, &token, timeout)?;
    let (status, head, body) = split_head(&raw)?;
    if status == 401 {
        *USER_TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if !(200..300).contains(&status) && status != 304 {
        return None;
    }
    let stdout = if get.head {
        format!("{head}\r\n\r\n{body}")
    } else {
        body
    };
    Some((status < 300, stdout, String::new()))
}

/// GH_HOST names the host gh sends a literal path to; only github.com's
/// REST root is spelled here.
fn gh_host_is_github() -> bool {
    match std::env::var("GH_HOST") {
        Ok(host) => host.is_empty() || host == "github.com",
        Err(_) => true,
    }
}

/// A `#!` script on PATH named gh is a wrapper or a test shim whose
/// behavior this transport cannot reproduce, so it keeps the read.
fn path_gh_is_binary() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let Some(gh) = std::env::split_paths(&path)
        .map(|dir| dir.join("gh"))
        .find(|candidate| candidate.is_file())
    else {
        return false;
    };
    let mut magic = [0u8; 2];
    std::fs::File::open(gh)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic))
        .is_ok_and(|()| &magic != b"#!")
}

/// The user's own login, read once and dropped on a 401. A daemon outlives a
/// `gh auth login`, and a dead token would send every read out twice.
static USER_TOKEN: Mutex<Option<Option<String>>> = Mutex::new(None);

/// The token gh would carry: an exported one, the App installation token
/// the gh spawn would get, else the user's own login.
fn token(args: &[String], cwd: &Path) -> Option<String> {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(token) = std::env::var(name).ok().filter(|t| !t.is_empty()) {
            return Some(token);
        }
    }
    if let Some(token) = crate::github_app::routed_read_token_in(args, cwd) {
        return Some(token);
    }
    let mut user = USER_TOKEN.lock().unwrap_or_else(|e| e.into_inner());
    user.get_or_insert_with(|| {
        let mut cmd = Command::new("gh");
        cmd.args(["auth", "token"])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let out = crate::gh_budget::output(cmd).ok()?;
        let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !token.is_empty()).then_some(token)
    })
    .clone()
}

/// One curl GET with the response head on stdout. The token and headers
/// ride the stdin config, never argv, so `ps` never shows the token.
fn curl(get: &Get, token: &str, timeout: Duration) -> Option<String> {
    let timeout = crate::bounded_cmd::push_deadline_limit(timeout, "api");
    let _step = crate::bounded_cmd::push_step(
        "gh".as_ref(),
        [std::ffi::OsStr::new("api"), std::ffi::OsStr::new(get.path)],
    );
    let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut config = format!(
        "silent\nshow-error\ninclude\nsuppress-connect-headers\nmax-time = {}\nurl = \"https://api.github.com/{}\"\nheader = \"Accept: application/vnd.github+json\"\nheader = \"X-GitHub-Api-Version: 2022-11-28\"\nheader = \"Authorization: Bearer {}\"\n",
        timeout.as_secs().max(1),
        quote(get.path.trim_start_matches('/')),
        quote(token),
    );
    if let Some(etag) = get.if_none_match {
        config.push_str(&format!("header = \"If-None-Match: {}\"\n", quote(etag)));
    }
    // curl ends itself at max-time; the bound behind it is the slack for a
    // curl that does not.
    let mut curl = Command::new("curl");
    curl.args(["-K", "-"]);
    let out =
        crate::bounded_cmd::output_with_timeout_stdin(curl, timeout.as_secs().max(1) + 5, &config)
            .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Status, head and body of an `include` response; the last head wins, so
/// an interim `100 Continue` block is skipped.
fn split_head(raw: &str) -> Option<(u16, String, String)> {
    let mut rest = raw;
    loop {
        let (head, body) = rest
            .split_once("\r\n\r\n")
            .or_else(|| rest.split_once("\n\n"))?;
        let status: u16 = head
            .lines()
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        if (100..200).contains(&status) && body.starts_with("HTTP/") {
            rest = body;
            continue;
        }
        return Some((status, head.to_string(), body.to_string()));
    }
}

#[cfg(test)]
#[path = "gh_curl_tests.rs"]
mod tests;
