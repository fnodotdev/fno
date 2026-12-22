//! The fleet's GitHub App identity, scoped per repository: an installation
//! token carries its own REST quota (15,000 per hour on an Enterprise Cloud
//! install), so the fleet's poll surfaces never drain the operator's user
//! token. The app is machine-global config in `~/.fno/config.toml`:
//! `github.app_id` and `github.app_key_path` (default
//! `~/.fno/secrets/github-app.pem`, mode 0600); `github.app_installation_id`
//! is an optional pin; `github.repo` names the target repo outright,
//! outranking the checkout remote (a repo cutover then follows a config
//! edit, never a code change; a remote left behind by a move also resolves
//! through `[repo_aliases]` renames). With no app configured nothing
//! changes: every caller keeps the user token.
//!
//! Injection is scoped before it happens. `inject` reads the gh command's
//! target repo (`-R`/`--repo`, an `api repos/OWNER/REPO` endpoint, config's
//! `github.repo`, or the cwd's git remote renamed through `[repo_aliases]`)
//! and resolves the installation that owns it: the pinned
//! installation id when config pins one, else the app's installations list
//! (`GET /app/installations`, JWT auth) matched on the repo owner. The
//! token is placed only when that installation's own repository list
//! (`GET /installation/repositories`) contains the repo; a repo whose owner
//! has no installation, or that sits outside the list, keeps the user
//! token. One app installed on several owners then covers every repo with
//! no new config, and each installation spends its own quota.
//!
//! The caches live with the tokens under the machine locks dir: one
//! installations list (owner -> installation id) and one token+repo-list
//! file per installation, so a cache answer and its scope agree by
//! construction. A 404-shaped failure from a child that carried an
//! installation token retries once with the caller's own auth
//! (`should_retry_without_app`), covering the window where a cached
//! installation went stale.
//!
//! The key and the tokens are never logged and never reach argv: the mint
//! POST rides curl's stdin config (`-K -`), and minted tokens live in 0600
//! cache files. `inject` matches the gh program by basename, not equality,
//! so the broker's resolved absolute gh path qualifies too, and only READ
//! argv carry the token: identity commands (pr create, review posts,
//! comments) and `git push` never see it, so authorship stays with the
//! user.

use serde_json::Value;
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Reuse a minted token until this close to GitHub's one-hour expiry.
const EXPIRY_SLOP_S: i64 = 300;
/// GitHub grants an installation token one hour.
const TOKEN_TTL_S: i64 = 3600;
/// A JWT lives at most ten minutes per GitHub's App auth docs.
const JWT_TTL_S: i64 = 540;
/// JWT `iat` sits a minute back, for clock drift toward GitHub.
const JWT_BACKDATE_S: i64 = 60;
/// The mint POST is one small call; hanging a poll tick on it is worse than
/// falling back to the user token for one tick.
const MINT_TIMEOUT_SECS: u64 = 15;
/// One read resolves the App token through up to three sequential calls
/// (installations list, mint, repo list), each its own 15s curl bound, so a
/// cold cache on a wedged network held a plain `gh` read for 45s and more
/// at 0% CPU before gh ran. This is the whole resolve's wall-clock bound.
const RESOLVE_BUDGET_SECS: u64 = 10;
/// The installations list and the repo lists change rarely; an hour of
/// staleness costs a user-token fallback, never a wrong answer.
const INSTALLS_TTL_S: i64 = 3600;
/// Page bound for GitHub's paged list endpoints: 1000 installations or
/// repos, past which a surprise pagination cannot loop a poll tick forever.
const LIST_PAGE_CAP: u32 = 10;
/// The cwd remote read rides the poll spawn path, so a wedged `git config`
/// costs this bound and falls back to the user token, never a hung fire.
const CWD_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(2);

pub(crate) struct AppConfig {
    app_id: String,
    key_path: PathBuf,
    /// An operator pin: use this installation for every repo it can see,
    /// skipping the per-owner resolution.
    installation_pin: Option<String>,
    /// An operator naming (`github.repo`): the target repo outright,
    /// outranking the checkout remote. A repo cutover then follows a
    /// config edit, never a code change.
    repo: Option<String>,
}

/// One row of the app's installations list: the installation id and the
/// account (user or org) it is installed on.
#[derive(Clone)]
struct InstallRef {
    id: String,
    login: String,
}

/// An installation's token and the repo list it was minted for, cached
/// together so a cache answer and its scope agree by construction.
struct InstallAuth {
    token: String,
    repos: Vec<String>,
}

impl InstallAuth {
    /// Repo slugs are normalized at every entry point, so the comparison
    /// is exact and lowercase on both sides.
    fn sees(&self, repo: &str) -> bool {
        self.repos.iter().any(|listed| listed == repo)
    }
}

/// Put an installation token on a gh child's env when the command's target
/// repo is visible to its owner's installation. Returns whether the token
/// was placed, so a caller can retry a 404-shaped failure once without it.
/// A caller that already set or removed GH_TOKEN decided; an
/// operator-exported GH_TOKEN or GITHUB_TOKEN outranks the app;
/// `FNO_GITHUB_APP=0` turns the whole thing off for one run. Every refusal
/// path keeps the child on whatever auth it would have had, so a mint
/// outage or an unknown repo degrades to today's behavior.
///
/// The program name matches by basename, not equality: the broker spawns
/// the real gh by its resolved absolute path, and that path is the same
/// binary the bare `gh` name is. Reads only - a write or identity command
/// keeps the caller's own token.
pub(crate) fn inject(cmd: &mut Command, program: &OsStr) -> bool {
    if Path::new(program).file_name() != Some(OsStr::new("gh")) {
        return false;
    }
    inject_with(cmd, injection_decision_routed(cmd, false).as_deref())
}

fn inject_with(cmd: &mut Command, token: Option<&str>) -> bool {
    let Some(token) = token else {
        return false;
    };
    if cmd.get_envs().any(|(key, _)| key == OsStr::new("GH_TOKEN")) {
        return false;
    }
    if std::env::var_os("GH_TOKEN").is_some() || std::env::var_os("GITHUB_TOKEN").is_some() {
        return false;
    }
    if std::env::var("FNO_GITHUB_APP").as_deref() == Ok("0") {
        return false;
    }
    cmd.env("GH_TOKEN", token);
    true
}

/// The injection decision for a built gh command: the installation token
/// when the target repo is visible to its owner's installation, None keeps
/// the child's own auth. Every cheap refusal runs before any subprocess:
/// the guard reads, then config, then the repo resolution (a bounded git
/// read), then the installation resolution (network). `forced` skips the
/// operator-token guard: only the rate-limit route retry sets it, where
/// the exported token's bucket is exactly the capacity that was refused.
fn injection_decision(cmd: &Command) -> Option<String> {
    injection_decision_mode(cmd, false)
}

/// The config-resolving decision the two entry forms share: raw (the raw
/// answer, no budget routing) and routed (the budget's App-channel hold
/// routes the read to the user token).
fn injection_decision_mode(cmd: &Command, forced: bool) -> Option<String> {
    let cfg = app_config()?;
    decision_with(&cfg, cmd, resolve_installation_auth, forced)
}

/// The raw decision plus the budget's routing word: when the live hold
/// names the App channel as the held one, the read goes out on the user
/// token instead - the mirror of the user-to-app route the rate-limit
/// retry already owns. A rate-limit hold on the App token falls back to
/// the user token for the same read, and the gate refuses only when every
/// channel is held. `inject`, `inject_forced` and the proxy's routed read
/// answer all take this form; the budget's own other-channel closures read
/// the raw decision, since a hold may be exactly what changes the answer.
fn injection_decision_routed(cmd: &Command, forced: bool) -> Option<String> {
    let token = injection_decision_mode(cmd, forced)?;
    route_around_app_hold(Some(token))
}

/// The budget's routing word as a filter over a token decision: a held App
/// channel routes the read to the user token, so the placement is skipped.
/// None passes through unchanged (there was nothing to route).
fn route_around_app_hold(token: Option<String>) -> Option<String> {
    if token.is_some() && crate::gh_budget::app_channel_held() {
        None
    } else {
        token
    }
}

fn decision_with(
    cfg: &AppConfig,
    cmd: &Command,
    resolve: impl Fn(&AppConfig, &str) -> Option<InstallAuth>,
    forced: bool,
) -> Option<String> {
    if cmd.get_envs().any(|(key, _)| key == OsStr::new("GH_TOKEN")) {
        return None;
    }
    if !forced
        && (std::env::var_os("GH_TOKEN").is_some() || std::env::var_os("GITHUB_TOKEN").is_some())
    {
        return None;
    }
    if std::env::var("FNO_GITHUB_APP").as_deref() == Ok("0") {
        return None;
    }
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if !read_argv(&args) {
        return None;
    }
    let repo = target_repo(cfg, cmd)?;
    let owner = repo.split('/').next()?;
    let auth = resolve(cfg, owner)?;
    auth.sees(&repo).then_some(auth.token)
}

/// The installation token for one read argv the proxy serves (everything
/// after the `gh` word). None keeps the caller's own auth: a non-read
/// argv, an operator-exported token, or a repo the installation does not
/// see. Identity commands never reach the token, by construction.
pub(crate) fn token_for_read_argv(args: &[String]) -> Option<String> {
    match std::env::current_dir() {
        Ok(dir) => token_for_read_argv_in(args, &dir),
        Err(_) => token_for_read_argv_in(args, Path::new(".")),
    }
}

/// The routed form the proxy's delegate takes: the raw injection decision
/// (which the budget's own other-channel closures also read, so it must
/// stay hold-independent) plus the budget's App-channel routing word. A
/// live App-channel hold routes the read to the user token instead of the
/// held installation bucket.
pub(crate) fn token_for_read_argv_routed(args: &[String]) -> Option<String> {
    route_around_app_hold(token_for_read_argv(args))
}

/// `token_for_read_argv` resolved from `cwd`, the directory the spawn runs
/// in, so the target repo matches the one the spawn's injector resolves.
pub(crate) fn token_for_read_argv_in(args: &[String], cwd: &Path) -> Option<String> {
    let mut cmd = Command::new("gh");
    cmd.args(args).current_dir(cwd);
    injection_decision(&cmd)
}

/// The token [`inject`] would place on a gh read spawned from `cwd`, for a
/// transport that answers the read without spawning gh.
pub(crate) fn routed_read_token_in(args: &[String], cwd: &Path) -> Option<String> {
    if std::env::var("FNO_GITHUB_APP").as_deref() == Ok("0") {
        return None;
    }
    route_around_app_hold(token_for_read_argv_in(args, cwd))
}

/// True when this argv is a gh READ the installation token may serve: an
/// `api` GET and the repo-scoped view/list families. Everything else -
/// writes, identity commands, auth, graphql (always a POST) - is false, and
/// the child keeps the caller's own token. The argv carries no leading
/// `gh` word; gh-wide options before the command word are legal.
pub(crate) fn read_argv(args: &[String]) -> bool {
    let command = crate::pr_status::quota::command_args(args);
    let (first, second) = match (command.first(), command.get(1)) {
        (Some(f), s) => (f.as_str(), s.map(String::as_str)),
        _ => return false,
    };
    match (first, second) {
        ("api", _) => api_get(&command),
        ("pr", Some("view" | "checks" | "status" | "list" | "diff")) => true,
        ("run", Some("view" | "list")) => true,
        ("issue", Some("view" | "list" | "status")) => true,
        ("repo", Some("view")) => true,
        ("release", Some("view" | "list")) => true,
        ("label", Some("list")) => true,
        _ => false,
    }
}

/// `gh api` is a GET unless a method flag names another HTTP method or a
/// field/input flag is present (each implies a form POST). `api graphql`
/// is always a POST.
fn api_get(command: &[String]) -> bool {
    if command.get(1).map(String::as_str) == Some("graphql") {
        return false;
    }
    let mut method: Option<&str> = None;
    let mut i = 0;
    while i < command.len() {
        let Some(tok) = command.get(i).map(String::as_str) else {
            break;
        };
        match tok {
            "-X" | "--method" => method = command.get(i + 1).map(String::as_str),
            "-f" | "-F" | "--field" | "--raw-field" | "--input" => return false,
            _ => {
                if let Some(v) = tok.strip_prefix("--method=") {
                    method = Some(v);
                }
                if ["--field=", "--raw-field=", "--input="]
                    .iter()
                    .any(|p| tok.starts_with(p))
                {
                    return false;
                }
            }
        }
        i += 1;
    }
    method
        .map(|m| m.eq_ignore_ascii_case("get"))
        .unwrap_or(true)
}

/// The production resolver: the pinned installation when config pins one,
/// else the repo owner's installation from the app's installations list.
fn resolve_installation_auth(cfg: &AppConfig, owner: &str) -> Option<InstallAuth> {
    let _budget = ResolveBudget::start(RESOLVE_BUDGET_SECS);
    let id = match &cfg.installation_pin {
        Some(id) => id.clone(),
        None => installation_id_for_owner(cfg, owner)?,
    };
    install_auth(cfg, &id)
}

/// The target repo of a gh command, in resolution order: an explicit
/// `-R`/`--repo` or `api repos/OWNER/REPO` endpoint in argv, then config's
/// `github.repo`, then the cwd's origin/upstream remote renamed through
/// `[repo_aliases]` - the same order gh itself resolves, with config
/// outranking the checkout so a repo cutover is a config edit. None keeps
/// the child's own auth.
fn target_repo(cfg: &AppConfig, cmd: &Command) -> Option<String> {
    if let Some(repo) = repo_from_args(cmd.get_args()) {
        return Some(repo);
    }
    // An `api` call whose endpoint carries no repos path (a user-scoped
    // endpoint like `/user`) would 403 under an installation token, so
    // only the argv itself may scope it. A `repos/{owner}/{repo}`
    // placeholder endpoint is repo-scoped once gh expands it and
    // resolves like every other command family.
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if crate::pr_status::quota::command_args(&args)
        .first()
        .map(String::as_str)
        == Some("api")
        && !args.iter().any(|a| a.contains("repos/"))
    {
        return None;
    }
    if let Some(repo) = cfg.repo.as_deref().and_then(normalize_repo) {
        return Some(repo);
    }
    cmd.get_current_dir().and_then(checkout_repo)
}

/// The checkout remote renamed through `[repo_aliases]`: a remote left
/// behind by a repo move still resolves to the moved repo's installation.
fn checkout_repo(cwd: &Path) -> Option<String> {
    let slug = repo_from_cwd(cwd)?;
    let aliases = crate::agents_config::repo_aliases(cwd);
    Some(aliases.get(&slug).cloned().unwrap_or(slug))
}

fn repo_from_args<'a>(args: impl Iterator<Item = &'a OsStr>) -> Option<String> {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-R" || arg == "--repo" {
            return args.get(i + 1).and_then(|v| normalize_repo(v));
        }
        if let Some(value) = arg.strip_prefix("--repo=") {
            return normalize_repo(value);
        }
        if arg.len() > 2 && arg.starts_with("-R") {
            return normalize_repo(&arg[2..]);
        }
        if arg == "api" {
            // The endpoint is the first positional after `api`; method and
            // header flags may sit between, so try every candidate until
            // one carries a repos path.
            return args[i + 1..]
                .iter()
                .filter(|v| !v.starts_with('-'))
                .find_map(|v| repo_from_api_path(v));
        }
        i += 1;
    }
    None
}

/// `repos/OWNER/REPO` out of a `gh api` endpoint: a bare path, a
/// leading-slash path, or a full URL all carry the segment. Template
/// placeholders (`:owner`, `{owner}`) never resolve: gh expands them
/// against the cwd itself, so a slug read out of one would resolve no
/// installation and burn the user token.
fn repo_from_api_path(endpoint: &str) -> Option<String> {
    // The query rides the last path segment; cut it before segmenting.
    let path = endpoint.split('?').next().unwrap_or(endpoint);
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let i = segs.iter().position(|s| *s == "repos")?;
    let owner = segs.get(i + 1)?;
    let repo = segs.get(i + 2)?;
    if owner.contains(':') || repo.contains(':') {
        return None;
    }
    normalize_repo(&format!("{owner}/{repo}"))
}

/// One canonical repo slug: lowercase `owner/repo` with `.git` gone. A
/// `-R` value may carry a host or full URL (`github.com/owner/repo`), a
/// remote URL may be scp-form (`git@github.com:owner/repo.git`); anything
/// without a github.com anchor or a bare two-segment slug is not a
/// github.com repo, and an anchor not followed by `/` or `:` is a
/// lookalike host, not GitHub.
fn normalize_repo(value: &str) -> Option<String> {
    let text = value.trim();
    let anchored = match text.split_once("github.com") {
        Some((_, rest)) if rest.starts_with(':') || rest.starts_with('/') => {
            Some(rest.trim_start_matches([':', '/']).to_string())
        }
        _ => None,
    };
    let body = match anchored {
        Some(rest) => rest,
        None => {
            let segs: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() != 2 {
                return None;
            }
            segs.join("/")
        }
    };
    let segs: Vec<&str> = body.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() != 2 {
        return None;
    }
    let (owner, repo) = (segs[0], segs[1]);
    // Braces are `gh api` template placeholders (`{owner}`), the colon
    // form the `:owner` spelling, and `%` a URL escape: none is slug text.
    let plain = |s: &str| !s.is_empty() && !s.contains([':', '%', '{', '}']);
    if !plain(owner) || !plain(repo) {
        return None;
    }
    Some(format!(
        "{}/{}",
        owner.to_lowercase(),
        repo.trim_end_matches(".git").to_lowercase()
    ))
}

/// The repo behind a working tree, from its origin or upstream remote -
/// upstream loses to origin so a fork checkout names its fork.
fn repo_from_cwd(cwd: &Path) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new("git")
        .args(["-C"])
        .arg(cwd)
        .args([
            "config",
            "--get-regexp",
            r"^remote\.(origin|upstream)\.url$",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + CWD_READ_BOUND;
    let done = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(_) => break None,
        }
    };
    let Some(_status) = done else {
        crate::bounded_spawn::killpg(child.id() as i32);
        let _ = child.wait();
        return None;
    };
    // The read's output is two config lines at most, far under one pipe
    // buffer, so reading after the exit cannot deadlock.
    let mut stdout = child.stdout.take();
    let _ = child.wait();
    let mut buf = Vec::new();
    if let Some(pipe) = stdout.as_mut() {
        let _ = std::io::Read::read_to_end(pipe, &mut buf);
    }
    let text = String::from_utf8_lossy(&buf);
    let mut origin = None;
    let mut upstream = None;
    for line in text.lines() {
        let Some((key, url)) = line.split_once(' ') else {
            continue;
        };
        let Some(slug) = normalize_repo(url) else {
            continue;
        };
        if key == "remote.origin.url" {
            origin = Some(slug);
        } else {
            upstream = Some(slug);
        }
    }
    origin.or(upstream)
}

fn app_config() -> Option<AppConfig> {
    let app_id = config_string(&["github", "app_id"])?;
    let key_path = config_string(&["github", "app_key_path"])
        .map(|p| expand_tilde(Path::new(&p)))
        .unwrap_or_else(default_key_path);
    let installation_pin = config_string(&["github", "app_installation_id"]);
    let repo = config_string(&["github", "repo"]);
    Some(AppConfig {
        app_id,
        key_path,
        installation_pin,
        repo,
    })
}

/// The installation id of the app on `owner`, from the cached installations
/// list; a stale or missing list refetches it. No installation on that
/// owner means None - the child keeps the user token.
fn installation_id_for_owner(cfg: &AppConfig, owner: &str) -> Option<String> {
    let path = installs_cache_path();
    let now = crate::gh_budget::now_ms();
    let refs = installations_from(&path, now, |now_ms| {
        fetch_installations(cfg, now_ms)
            .map_err(|e| notice_fallback_once(&e))
            .ok()
    });
    installation_for_owner(&refs, owner)
}

fn installation_for_owner(refs: &[InstallRef], owner: &str) -> Option<String> {
    refs.iter()
        .find(|inst| inst.login.eq_ignore_ascii_case(owner))
        .map(|inst| inst.id.clone())
}

/// The cached installations answer when fresh, else a fetch that lands in
/// the cache. A fetch failure serves the stale list when one exists (an
/// install changes rarely; a removed install fails its own mint later,
/// which degrades to the user token).
fn installations_from(
    path: &Path,
    now_ms: i64,
    fetch: impl Fn(i64) -> Option<Vec<InstallRef>>,
) -> Vec<InstallRef> {
    let cached = read_installs_cache(path);
    if let Some((refs, at_ms)) = &cached {
        if now_ms / 1000 < at_ms / 1000 + INSTALLS_TTL_S {
            return refs.clone();
        }
    }
    let Some(refs) = fetch(now_ms) else {
        return cached.map(|(refs, _)| refs).unwrap_or_default();
    };
    write_installs_cache(path, &refs, now_ms);
    refs
}

/// An installation's token and visible repo list. `mint_and_list` is a seam
/// so tests prove the whole path without a live POST.
fn install_auth(cfg: &AppConfig, installation_id: &str) -> Option<InstallAuth> {
    let notice = |reason: &str| notice_fallback_once(reason);
    auth_from(
        cfg,
        installation_id,
        &token_cache_path(installation_id),
        crate::gh_budget::now_ms(),
        |cfg, id, now| {
            mint_and_list(cfg, id, now)
                .map_err(|e| {
                    notice(&e);
                    e
                })
                .ok()
        },
    )
}

fn auth_from(
    cfg: &AppConfig,
    installation_id: &str,
    cache: &Path,
    now_ms: i64,
    mint_and_list: impl Fn(&AppConfig, &str, i64) -> Option<(String, Vec<String>)>,
) -> Option<InstallAuth> {
    let now_s = now_ms / 1000;
    if let Some(cached) = read_token_cache(cache) {
        if now_s < cached.expires_at_s - EXPIRY_SLOP_S {
            if let Some(repos) = cached.repos {
                return Some(InstallAuth {
                    token: cached.token,
                    repos,
                });
            }
            // A pre-scoping cache row carries no repo list: re-mint so the
            // token and its scope land together.
        }
    }
    let (minted_json, repos) = mint_and_list(cfg, installation_id, now_ms)?;
    let token = match serde_json::from_str::<Value>(&minted_json) {
        Ok(v) => v.get("token")?.as_str()?.to_string(),
        Err(_) => return None,
    };
    if token.is_empty() {
        return None;
    }
    write_token_cache(cache, &token, now_s, &repos);
    Some(InstallAuth { token, repos })
}

fn read_token_cache(path: &Path) -> Option<CachedToken> {
    let raw = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    Some(CachedToken {
        token: v.get("token")?.as_str()?.to_string(),
        expires_at_s: v.get("expires_at")?.as_i64()?,
        repos: v.get("repos").and_then(Value::as_array).map(|rows| {
            rows.iter()
                .filter_map(|r| r.as_str())
                .map(str::to_string)
                .collect()
        }),
    })
}

struct CachedToken {
    token: String,
    expires_at_s: i64,
    repos: Option<Vec<String>>,
}

fn write_token_cache(path: &Path, token: &str, now_s: i64, repos: &[String]) {
    let body = serde_json::json!({
        "token": token,
        "expires_at": now_s + TOKEN_TTL_S,
        "repos": repos,
    });
    write_private(path, &format!("{body}\n"));
}

fn read_installs_cache(path: &Path) -> Option<(Vec<InstallRef>, i64)> {
    let raw = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let at_ms = v.get("fetched_at")?.as_i64()?;
    let mut refs = Vec::new();
    for row in v.get("installs")?.as_array()? {
        let id = row.get("id")?.as_str()?.to_string();
        let login = row.get("login")?.as_str()?.to_string();
        refs.push(InstallRef { id, login });
    }
    Some((refs, at_ms))
}

fn write_installs_cache(path: &Path, refs: &[InstallRef], now_ms: i64) {
    let rows: Vec<Value> = refs
        .iter()
        .map(|r| serde_json::json!({"id": r.id, "login": r.login}))
        .collect();
    let body = serde_json::json!({"fetched_at": now_ms, "installs": rows});
    write_private(path, &format!("{body}\n"));
}

fn write_private(path: &Path, body: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
    {
        let _ = f.write_all(body.as_bytes());
    }
}

fn installs_cache_path() -> PathBuf {
    locks_dir().join("github-app-installations.json")
}

/// One cache file per installation. Punctuation is stripped from the id so
/// a stray config value cannot walk the path out of the locks dir; distinct
/// numeric ids stay distinct.
fn token_cache_path(installation_id: &str) -> PathBuf {
    let safe: String = installation_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    locks_dir().join(format!("github-app-token-{safe}.json"))
}

fn locks_dir() -> PathBuf {
    let fallback = std::env::temp_dir().join("fno-locks");
    crate::agents_config::machine_locks_dir().unwrap_or(fallback)
}

/// The production installations list: one JWT, paged GET
/// /app/installations, capped so a pagination surprise cannot loop a poll
/// tick forever.
fn fetch_installations(cfg: &AppConfig, now_ms: i64) -> Result<Vec<InstallRef>, String> {
    let der = read_key_der(&cfg.key_path)?;
    let jwt = sign_jwt(&der, &cfg.app_id, now_ms)?;
    let mut refs = Vec::new();
    for page in 1..=LIST_PAGE_CAP {
        let (code, body) = curl_json(
            "GET",
            &format!("https://api.github.com/app/installations?per_page=100&page={page}"),
            &jwt,
        )?;
        if code != 200 {
            return Err(format!("installations list answered http {code}"));
        }
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| format!("installations list unparsable: {e}"))?;
        let total = v.get("total_count").and_then(Value::as_u64).unwrap_or(0);
        let rows = v
            .get("installations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // The stop counts raw rows: a dropped row (no account login) must
        // not keep the loop fetching pages total_count never described.
        let mut seen = 0u64;
        for row in rows.iter() {
            seen += 1;
            let id = row.get("id").and_then(Value::as_u64).map(|n| n.to_string());
            let login = row
                .get("account")
                .and_then(|a| a.get("login"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let (Some(id), Some(login)) = (id, login) {
                refs.push(InstallRef { id, login });
            }
        }
        if seen >= total || rows.is_empty() {
            break;
        }
    }
    Ok(refs)
}

/// The production mint + scope fetch: read the PEM, sign a 10-minute JWT,
/// POST it to the installation access-tokens endpoint, then read the
/// installation's repository list with the new token. The JWT and the
/// token never reach argv.
fn mint_and_list(
    cfg: &AppConfig,
    installation_id: &str,
    now_ms: i64,
) -> Result<(String, Vec<String>), String> {
    let der = read_key_der(&cfg.key_path)?;
    let jwt = sign_jwt(&der, &cfg.app_id, now_ms)?;
    let (code, body) = curl_json(
        "POST",
        &format!("https://api.github.com/app/installations/{installation_id}/access_tokens"),
        &jwt,
    )?;
    if !(200..300).contains(&code) {
        return Err(format!("mint POST answered http {code}"));
    }
    let token = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_string))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "mint body carried no token".to_string())?;
    let repos = list_installation_repos(&token)?;
    Ok((body, repos))
}

/// The installation's visible repos, `full_name` slugs normalized
/// lowercase, paged and capped.
fn list_installation_repos(token: &str) -> Result<Vec<String>, String> {
    let mut repos = Vec::new();
    for page in 1..=LIST_PAGE_CAP {
        let (code, body) = curl_json(
            "GET",
            &format!("https://api.github.com/installation/repositories?per_page=100&page={page}"),
            token,
        )?;
        if code != 200 {
            return Err(format!("installation repo list answered http {code}"));
        }
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| format!("installation repo list unparsable: {e}"))?;
        let total = v.get("total_count").and_then(Value::as_u64).unwrap_or(0);
        let rows = v
            .get("repositories")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Raw-row stop, same reason as the installations loop.
        let mut seen = 0u64;
        for row in rows.iter() {
            seen += 1;
            if let Some(name) = row.get("full_name").and_then(Value::as_str) {
                if let Some(slug) = normalize_repo(name) {
                    repos.push(slug);
                }
            }
        }
        if seen >= total || rows.is_empty() {
            break;
        }
    }
    Ok(repos)
}

/// Rust path handling never expands `~`, so a configured `~/...` key path
/// resolves against HOME here.
pub(crate) fn expand_tilde(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    path.to_path_buf()
}

fn config_string(keys: &[&str]) -> Option<String> {
    let value = crate::agents_config::config_lookup_global(keys)?;
    match &value {
        toml::Value::String(s) => {
            let s = s.trim().to_string();
            (!s.is_empty()).then_some(s)
        }
        toml::Value::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn default_key_path() -> PathBuf {
    let fallback = std::env::temp_dir().join("github-app.pem");
    std::env::var_os("HOME")
        .map(|home| {
            PathBuf::from(home)
                .join(".fno")
                .join("secrets")
                .join("github-app.pem")
        })
        .unwrap_or(fallback)
}

fn read_key_der(path: &Path) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let pem = std::fs::read_to_string(path).map_err(|e| format!("key unreadable: {e}"))?;
    let body = pem_body(&pem)?;
    let der = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|e| format!("key pem does not decode: {e}"))?;
    if pem.contains("BEGIN RSA PRIVATE KEY") {
        // GitHub hands out PKCS#1; ring signs from PKCS#8 only.
        Ok(pkcs1_to_pkcs8(&der))
    } else if pem.contains("BEGIN PRIVATE KEY") {
        Ok(der)
    } else {
        Err("key pem is neither PKCS#1 nor PKCS#8".to_string())
    }
}

fn pem_body(pem: &str) -> Result<String, String> {
    // Only the armor delimiter lines go; a base64 body line can carry the
    // substring BEGIN or END and would corrupt the key if dropped by a
    // substring match.
    let inner = pem
        .lines()
        .filter(|line| !line.trim_start().starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    (!inner.is_empty())
        .then_some(inner)
        .ok_or_else(|| "key pem has no body".to_string())
}

/// Wrap PKCS#1 RSAPrivateKey DER into the PrivateKeyInfo (PKCS#8) frame:
/// `SEQUENCE { version 0, rsaEncryption AlgId, OCTET STRING { pkcs1 } }`.
/// The private key rides an OCTET STRING (RFC 5208); the BIT STRING form
/// belongs to SubjectPublicKeyInfo, and ring's unwrap refuses it.
fn pkcs1_to_pkcs8(pkcs1: &[u8]) -> Vec<u8> {
    const RSA_ENCRYPTION_ALG_ID: [u8; 15] = [
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let mut inner = vec![0x02, 0x01, 0x00];
    inner.extend_from_slice(&RSA_ENCRYPTION_ALG_ID);
    inner.extend_from_slice(&tlv(0x04, pkcs1));
    tlv(0x30, &inner)
}

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&der_len(body.len()));
    out.extend_from_slice(body);
    out
}

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len <= 0xFF {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, (len & 0xFF) as u8]
    }
}

fn sign_jwt(pkcs8_der: &[u8], app_id: &str, now_ms: i64) -> Result<String, String> {
    let key = ring::signature::RsaKeyPair::from_pkcs8(pkcs8_der)
        .map_err(|e| format!("key rejected: {e}"))?;
    let now_s = now_ms / 1000;
    let header = b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = b64url(
        serde_json::json!({
            "iss": app_id,
            "iat": now_s - JWT_BACKDATE_S,
            "exp": now_s - JWT_BACKDATE_S + JWT_TTL_S,
        })
        .to_string()
        .as_bytes(),
    );
    let signing_input = format!("{header}.{claims}");
    let mut sig = vec![0u8; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signing_input.as_bytes(),
        &mut sig,
    )
    .map_err(|e| format!("jwt sign failed: {e}"))?;
    Ok(format!("{signing_input}.{}", b64url(&sig)))
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// GET/POST with the bearer in curl's stdin config, so no secret is
/// visible in `ps` output or in the environment.
fn curl_json(method: &str, url: &str, bearer: &str) -> Result<(u16, String), String> {
    let step = format!(
        "{method} {}",
        url.split_once("://")
            .map_or(url, |(_, rest)| rest)
            .split('?')
            .next()
            .unwrap_or(url)
    );
    let Some(max_time) = ResolveBudget::max_time() else {
        return Err(format!(
            "{step} skipped: the {RESOLVE_BUDGET_SECS}s app token resolve budget was spent"
        ));
    };
    let auth = format!("Authorization: Bearer {bearer}");
    let config = format!(
        "silent\nshow-error\nmax-time = {max_time}\nheader = \"Accept: application/vnd.github+json\"\nheader = \"X-GitHub-Api-Version: 2022-11-28\"\nheader = \"{}\"\nwrite-out = \"\\n%{{http_code}}\"\n",
        auth.replace('"', "\\\"")
    );
    let mut child = Command::new("curl")
        .arg("-K")
        .arg("-")
        .args(["-X", method])
        .arg(url)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl spawn failed: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("curl stdin unavailable")?
        .write_all(config.as_bytes())
        .map_err(|e| format!("curl config write failed: {e}"))?;
    // unbounded wait is safe: the stdin config carries max-time
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, code) = match text.rsplit_once('\n') {
        Some((body, code)) => (body.to_string(), code.trim().parse::<u16>().unwrap_or(0)),
        None => (text.clone(), 0),
    };
    if code == 0 {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "{step} got no answer (bound {max_time}s; curl: {})",
            why.lines().next().unwrap_or("curl gave no reason").trim()
        ));
    }
    Ok((code, body))
}

thread_local! {
    static RESOLVE_DEADLINE: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

/// The wall-clock bound over one App token resolve. Each curl call takes the
/// smaller of its own bound and what is left, and a call that starts after
/// the deadline never spawns. Dropping the guard clears the deadline.
struct ResolveBudget;

impl ResolveBudget {
    fn start(secs: u64) -> Self {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        RESOLVE_DEADLINE.with(|d| d.set(Some(deadline)));
        ResolveBudget
    }

    /// The curl `max-time` for the next call, or None once the budget is spent.
    fn max_time() -> Option<u64> {
        let Some(deadline) = RESOLVE_DEADLINE.with(std::cell::Cell::get) else {
            return Some(MINT_TIMEOUT_SECS);
        };
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        Some(
            left.as_secs_f64()
                .ceil()
                .clamp(1.0, MINT_TIMEOUT_SECS as f64) as u64,
        )
    }
}

impl Drop for ResolveBudget {
    fn drop(&mut self) {
        RESOLVE_DEADLINE.with(|d| d.set(None));
    }
}

/// Does a failed gh read name the not-found shape an installation token
/// produces on a repo it cannot see? REST reads answer `HTTP 404`;
/// GraphQL reads answer `Could not resolve to a Repository/PullRequest`.
/// A genuinely missing object under the user token matches the same
/// markers, so the retry's only cost when the first answer was right is
/// one duplicate call.
pub(crate) fn names_missing_visibility(stderr: &str) -> bool {
    stderr.contains("HTTP 404")
        || stderr.contains("Resource not accessible by integration")
        || stderr.contains("Could not resolve to a Repository")
        || stderr.contains("Could not resolve to a PullRequest")
}

/// A 404-shaped failure from a child that carried an installation token:
/// retry once with the caller's own auth. This covers the window where the
/// cached installation state went stale (a repo moved out of an
/// installation, an installation removed); the scope check makes it a
/// narrow window, not a missing fix.
pub(crate) fn should_retry_without_app(injected: bool, failed: bool, stderr: &str) -> bool {
    injected && failed && names_missing_visibility(stderr)
}

/// Whether a failed read earns the rate-limit auth swap: GitHub refused the
/// read with a rate-limit reply, and the other auth's bucket (user token
/// when the read rode the app, the app's installation quota when it rode
/// the user token) is a separate capacity the retry can still reach. This
/// is the trigger only; the spawn layer owns the retry.
pub(crate) fn rate_limit_retry(injected: bool, failed: bool, stderr: &str) -> bool {
    let _ = injected;
    failed && stderr.to_lowercase().contains("rate limit")
}

/// Place the installation token on a gh child EVEN WHEN an operator token
/// is exported: the rate-limit route retry, where the exported token's
/// bucket is exactly the capacity that recorded the user-side refusal, so
/// overriding it for this one attempt is the point. A live App-channel
/// hold routes the attempt back to the user token (the placement would be
/// a doomed call into the held bucket). The kill switch and a caller-set
/// GH_TOKEN still win. Returns whether a token was placed.
pub(crate) fn inject_forced(cmd: &mut Command, program: &OsStr) -> bool {
    if program != OsStr::new("gh") {
        return false;
    }
    if std::env::var("FNO_GITHUB_APP").as_deref() == Ok("0") {
        return false;
    }
    if cmd.get_envs().any(|(key, _)| key == OsStr::new("GH_TOKEN")) {
        return false;
    }
    match injection_decision_routed(cmd, true) {
        Some(token) => {
            cmd.env("GH_TOKEN", token);
            true
        }
        None => false,
    }
}

fn notice_fallback_once(reason: &str) {
    static NOTICED: OnceLock<()> = OnceLock::new();
    if NOTICED.set(()).is_ok() {
        eprintln!("github-app: falling back to the user token ({reason})");
    }
}

#[cfg(test)]
#[path = "github_app_tests.rs"]
mod tests;
