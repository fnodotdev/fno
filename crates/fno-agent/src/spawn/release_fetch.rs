//! Fetching a release asset: the tag that ships a version, a curl with the
//! GitHub token on stdin, and the sha256-checked tarball unpack. `fno update`
//! and the plugin tree owner (`plugin_tree`) share it.

use std::io::Write;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::bounded_cmd::OutputBounded;

const DEFAULT_REPO: &str = "fnodotdev/fno";
/// One curl bound per file, so a slow network never hangs the caller.
const FETCH_SECS: &str = "45";
/// The process bound over curl's own `--max-time`.
const CURL_BOUND_SECS: u64 = 60;
const UNPACK_SECS: u64 = 120;

/// Why a fetch, a digest check or an unpack failed.
#[derive(Debug)]
pub struct FetchError(pub String);

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FetchError {}

impl From<FetchError> for String {
    fn from(e: FetchError) -> String {
        e.0
    }
}

/// The GitHub `owner/repo` releases publish to; the env override keeps a
/// fork's install testable.
pub fn release_repo() -> String {
    std::env::var("FNO_RELEASE_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_string())
}

/// The release tag that ships `version` (the semver the binaries report).
/// release.yml tags PEP 440: `0.4.6-rc.1` ships as `v0.4.6rc1`, and a
/// `-dev.N` build ships on the rolling `nightly` release.
pub fn release_tag(version: &str) -> Option<String> {
    version_key(version)?;
    Some(match version.split_once('-') {
        None => format!("v{version}"),
        Some((core, pre)) => match pre.strip_prefix("rc.") {
            Some(n) => format!("v{core}rc{n}"),
            None => "nightly".to_string(),
        },
    })
}

/// An order key for `X.Y.Z`, `X.Y.Z-rc.N` and `X.Y.Z-dev.N`: dev before rc
/// before stable. None for any other shape.
pub fn version_key(version: &str) -> Option<(u64, u64, u64, u8, u64)> {
    let (core, pre) = match version.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (version, None),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let (x, y, z) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    let (rank, n) = match pre {
        None => (2, 0),
        Some(p) => match (p.strip_prefix("rc."), p.strip_prefix("dev.")) {
            (Some(n), _) => (1, n.parse().ok()?),
            (_, Some(n)) => (0, n.parse().ok()?),
            _ => return None,
        },
    };
    Some((x, y, z, rank, n))
}

/// A GitHub token for release fetches: GH_TOKEN, GITHUB_TOKEN, then
/// `gh auth token`. None reads unauthenticated.
pub fn github_token() -> Option<String> {
    for var in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(t) = std::env::var(var) {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
    }
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "token"])
        .stdin(std::process::Stdio::null());
    let out = crate::gh_budget::output(cmd).ok()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !t.is_empty()).then_some(t)
}

/// The curl stdin config every release fetch sends: the API Accept header,
/// plus a bearer line when a token exists. The token goes through curl's
/// stdin config (`curl -K -`), never argv, so `ps` cannot read it.
pub fn curl_auth_config(token: Option<&str>) -> String {
    let mut config = String::from("header = \"Accept: application/vnd.github+json\"\n");
    let t = token.map(str::trim).filter(|t| !t.is_empty());
    if let Some(t) = t {
        config.push_str(&format!("header = \"Authorization: Bearer {t}\"\n"));
    }
    config
}

/// Fetch `url` into `dest`.
pub fn curl_to(url: &str, dest: &Path) -> Result<(), FetchError> {
    let pipe_err = |e: std::io::Error| FetchError(format!("curl config pipe: {e}"));
    let (reader, mut writer) = std::io::pipe().map_err(pipe_err)?;
    // The config is far below the pipe buffer, so it lands before the spawn.
    writer
        .write_all(curl_auth_config(github_token().as_deref()).as_bytes())
        .map_err(pipe_err)?;
    drop(writer);
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", FETCH_SECS, "-K", "-", "-o"])
        .arg(dest)
        .arg(url)
        .output_bounded_from(std::fs::File::from(OwnedFd::from(reader)), CURL_BOUND_SECS)
        .map_err(|e| FetchError(format!("curl: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    Err(FetchError(format!(
        "curl exited {} for {url}: {}",
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

/// The hex digest from a `sha256sum`-format line (`<hex>  <name>`).
pub fn parse_sha_line(text: &str) -> Option<String> {
    let hex = text.split_whitespace().next()?.to_ascii_lowercase();
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then_some(hex)
}

/// Fetch `<url>.sha256` and `<url>`, check the digest, and unpack the
/// tarball into `<staging>/bin`. The system `tar` refuses a member that
/// climbs out of the target with `..` and strips a leading `/`.
pub fn download_verified(url: &str, staging: &Path) -> Result<PathBuf, FetchError> {
    let tarball = staging.join("fno.tar.gz");
    let sha_file = staging.join("tarball.sha256");
    curl_to(&format!("{url}.sha256"), &sha_file)?;
    curl_to(url, &tarball)?;
    let want = std::fs::read_to_string(&sha_file)
        .ok()
        .as_deref()
        .and_then(parse_sha_line)
        .ok_or_else(|| FetchError("the .sha256 file holds no digest".into()))?;
    let bytes =
        std::fs::read(&tarball).map_err(|e| FetchError(format!("{}: {e}", tarball.display())))?;
    let got = format!("{:x}", Sha256::digest(&bytes));
    if got != want {
        return Err(FetchError(format!(
            "sha256 mismatch: want {want}, got {got}"
        )));
    }
    let unpacked = staging.join("bin");
    std::fs::create_dir_all(&unpacked)
        .map_err(|e| FetchError(format!("{}: {e}", unpacked.display())))?;
    let out = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&unpacked)
        .output_bounded(UNPACK_SECS)
        .map_err(|e| FetchError(format!("tar: {e}")))?;
    if !out.status.success() {
        return Err(FetchError(format!(
            "tar exited {}: {}",
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(unpacked)
}
