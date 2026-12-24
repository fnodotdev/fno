//! Native authority for machine-wide update source eligibility.
//!
//! `fno update` installs whatever source its resolution picks, and that
//! resolution cached a bare path: a linked worktree whose HEAD diverged from
//! origin/main got installed machine-wide and every later update re-installed
//! it (measured 2026-09-09 and 2026-09-13). This module owns the decision
//! natively so Python keeps only transport. The gate covers any git checkout
//! picked implicitly: a proven non-ancestor of the remote-default ref refuses,
//! whatever the kind, because a divergent main checkout is the canonical
//! checkout after a pull merged a ref origin never merged. Ancestry that
//! cannot be proven refuses a linked worktree and allows a main checkout. An
//! explicit `--source` stays the escape hatch (accepted, but loud). Non-git
//! packaged candidates keep existing behavior. Ancestry is probed live; the
//! cached companion never supplies it.

use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Companion-record schema. Bump only for a breaking shape change; readers
/// treat an unknown or missing version as unknown provenance, never evidence.
const PIN_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeKind {
    MainCheckout,
    LinkedWorktree,
    NonGit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Refuse,
}
/// One `source-pin resolve` answer: full typed evidence for the winning
/// candidate plus the safety decision. `ancestor: null` means "could not be
/// proven", which refuses for implicit picks, never a pass.
#[derive(Debug, Serialize, PartialEq)]
pub struct ResolveAnswer {
    /// Dialect marker: the running helper's resolve vocabulary. A reply
    /// without it comes from a helper predating the marker, whose refusal
    /// remedies the front cannot trust; `fno update` fails closed on
    /// its absence.
    pub schema: u32,
    pub decision: Decision,
    /// Resolved CLI source directory; null when nothing validated.
    pub path: Option<String>,
    /// explicit | env | checkout | cache | candidate.
    pub origin: Option<String>,
    pub worktree_kind: Option<WorktreeKind>,
    /// Symbolic branch name; null when detached or unreadable.
    pub branch: Option<String>,
    /// true/false; null when the branch state is unreadable.
    pub detached: Option<bool>,
    pub source_head: Option<String>,
    /// Remote-default ref name used (origin/HEAD's target, else origin/main).
    pub remote_ref: Option<String>,
    pub remote_head: Option<String>,
    /// None = ancestry could not be proven (instrument named in `detail`).
    pub ancestor: Option<bool>,
    /// eligible | divergent | ancestry_unknown | invalid_override | no_source
    pub eligibility: String,
    /// Commits HEAD..remote-default, when the source is a proven-ancestor
    /// checkout that is strictly behind. None = current, divergent, or
    /// unreadable (the `sync` detail names which).
    pub behind: Option<u64>,
    /// Operator-facing text for the allow-with-warning outcome.
    pub warning: Option<String>,
    /// Operator-facing text for the refuse outcome.
    pub refusal: Option<String>,
    /// One-line verdict for update --check and the TUI: the refuse reason, or
    /// the behind distance. None when there is nothing to act on.
    pub guidance: Option<String>,
    /// The instrument that failed, for ancestry_unknown.
    pub detail: Option<String>,
}

/// One `source-pin sync` answer: byte-compatible with doctor's
/// `source_checkout_sync` contract: status, behind, both heads, detail.
#[derive(Debug, Serialize, PartialEq)]
pub struct SyncAnswer {
    pub status: String,
    pub behind: Option<u64>,
    pub source_head: Option<String>,
    pub remote_head: Option<String>,
    pub detail: String,
}

/// One bounded git probe. `None` = could not run at all (spawn failure or the
/// deadline fired and the child was killed); `Some` = the child ran and ended.
struct GitOut {
    ok: bool,
    code: i32,
    stdout: String,
    stderr: String,
}

fn git(dir: &str, args: &[&str]) -> Option<GitOut> {
    if !Path::new(dir).is_dir() {
        return None;
    }
    let mut command = Command::new("git");
    command
        .args(["-C", dir])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // Outputs are single-line revs/paths, far below the pipe buffer, so the
    // child can never have blocked on write; reading after exit is safe.
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let code = status.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    Some(GitOut {
        ok: code == 0,
        code,
        stdout,
        stderr,
    })
}

fn git_ok(dir: &str, args: &[&str]) -> Option<String> {
    let out = git(dir, args)?;
    if !out.ok {
        return None;
    }
    let s = out.stdout.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// True if `dir` is the `cli/` of an fno checkout: its parent holds a
/// `crates/fno/Cargo.toml` whose `[package] name` is `fno`. Every consumer
/// reaches the checkout root as `source.parent()`, so the source path stays
/// `<root>/cli` and pins cached before the Python tree was deleted still
/// resolve. Parsed, not substring-matched, so a stray `name = "fno"` in
/// another table cannot false-match. Any read/parse failure is "not a source".
fn is_fno_source(dir: &str) -> bool {
    let Some(root) = Path::new(dir).parent() else {
        return false;
    };
    let raw = match std::fs::read_to_string(root.join("crates/fno/Cargo.toml")) {
        Ok(raw) => raw,
        Err(_) => return false,
    };
    let value: toml::Value = match raw.parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    value
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .map(|n| n == "fno")
        .unwrap_or(false)
}

/// Main checkout vs linked worktree vs not-a-repo. Anything unprovable is
/// `NonGit` (today's packaged-candidate behavior); only a PROVEN linked
/// worktree enters the ancestry gate.
fn worktree_kind(dir: &str) -> WorktreeKind {
    let common = crate::git_paths::common_dir_with(Path::new(dir), |args| {
        git_ok(dir, &[&["rev-parse"][..], args].concat())
    });
    let own = git_ok(dir, &["rev-parse", "--absolute-git-dir"]);
    let (Some(common), Some(own)) = (common, own) else {
        return WorktreeKind::NonGit;
    };
    // Canonicalize both: the plain fallback joins a relative `.git` to `dir`,
    // so a symlinked `dir` must not read as a linked worktree.
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if real(&common) == real(Path::new(&own)) {
        WorktreeKind::MainCheckout
    } else {
        WorktreeKind::LinkedWorktree
    }
}

/// Discover the local remote-default ref: `refs/remotes/origin/HEAD`'s target
/// when set, else the `origin/main` compatibility fallback. Returns the NAME;
/// the caller verifies it actually resolves.
fn remote_ref(dir: &str) -> String {
    match git_ok(dir, &["symbolic-ref", "refs/remotes/origin/HEAD"]) {
        Some(full) => full
            .strip_prefix("refs/remotes/")
            .unwrap_or(&full)
            .to_string(),
        None => "origin/main".to_string(),
    }
}

struct HeadEvidence {
    branch: Option<String>,
    detached: Option<bool>,
    source_head: Option<String>,
}

fn head_evidence(dir: &str) -> HeadEvidence {
    match git_ok(dir, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Some(b) if b == "HEAD" => HeadEvidence {
            branch: None,
            detached: Some(true),
            source_head: git_ok(dir, &["rev-parse", "HEAD"]),
        },
        Some(b) => HeadEvidence {
            branch: Some(b),
            detached: Some(false),
            source_head: git_ok(dir, &["rev-parse", "HEAD"]),
        },
        None => HeadEvidence {
            branch: None,
            detached: None,
            source_head: None,
        },
    }
}

fn short(sha: &Option<String>) -> String {
    sha.as_ref()
        .map_or("?".to_string(), |s| s[..s.len().min(12)].to_string())
}

/// One in-progress git operation that makes the checkout unshippable, named
/// for the refusal. While MERGE_HEAD, CHERRY_PICK_HEAD or a rebase dir is
/// present, HEAD and the index hold a half-done operation: installing from
/// that tree ships a state the checkout never committed (a stray two-parent
/// merge sat in exactly this state on the canonical checkout while a deploy
/// installed it). Refused even under an explicit --source: the operation, not
/// the branch choice, is the hazard.
fn in_progress_operation(path: &str) -> Option<&'static str> {
    let git_path = |name: &str| -> Option<std::path::PathBuf> {
        let raw = git_ok(path, &["rev-parse", "--git-path", name])?;
        let p = std::path::PathBuf::from(raw.trim());
        Some(if p.is_absolute() {
            p
        } else {
            std::path::Path::new(path).join(p)
        })
    };
    for (probe, is_file, label) in [
        (
            "MERGE_HEAD",
            true,
            "a merge in progress (MERGE_HEAD present)",
        ),
        (
            "CHERRY_PICK_HEAD",
            true,
            "a cherry-pick in progress (CHERRY_PICK_HEAD present)",
        ),
        (
            "rebase-merge",
            false,
            "a rebase in progress (rebase-merge dir present)",
        ),
        (
            "rebase-apply",
            false,
            "a rebase in progress (rebase-apply dir present)",
        ),
    ] {
        let Some(p) = git_path(probe) else { continue };
        let present = if is_file { p.is_file() } else { p.is_dir() };
        if present {
            return Some(label);
        }
    }
    None
}

/// The safety classification for one validated candidate. Live probes only:
/// nothing here reads the cached companion record.
fn classify(path: &str, origin: &str) -> ResolveAnswer {
    let mid_operation = in_progress_operation(path);
    let kind = worktree_kind(path);
    let heads = head_evidence(path);
    let rref = remote_ref(path);
    let remote_head = git_ok(
        path,
        &["rev-parse", "--verify", &format!("{rref}^{{commit}}")],
    );

    // Ancestry is probed for every git checkout, not only a linked worktree:
    // a divergent main checkout is the same hazard on an implicit pick (the
    // canonical checkout after a pull merged a ref origin never merged). A
    // main checkout with no remote-default ref cannot prove divergence, so it
    // keeps today's eligible answer with the instrument detail cleared.
    let (ancestor, detail): (Option<bool>, Option<String>) = if kind == WorktreeKind::NonGit
        || (kind == WorktreeKind::MainCheckout && remote_head.is_none())
    {
        (None, None)
    } else if remote_head.is_none() {
        (
            None,
            Some(format!(
                "remote-default ref {rref} does not resolve (origin/HEAD and its origin/main fallback both unreadable)"
            )),
        )
    } else {
        match git(path, &["merge-base", "--is-ancestor", "HEAD", &rref]) {
            // rc 0: proven ancestor. rc 1: git's typed "not an ancestor"
            // answer, so divergence is a fact, not an error. Any other exit
            // is a broken instrument, named for the refusal text.
            Some(out) if out.ok => (Some(true), None),
            Some(out) if out.code == 1 => (Some(false), None),
            Some(out) => (
                None,
                Some(format!(
                    "git merge-base --is-ancestor exited {}: {}",
                    out.code,
                    out.stderr.trim()
                )),
            ),
            None => (
                None,
                Some(
                    "git merge-base --is-ancestor could not be run (timeout or spawn failure)"
                        .to_string(),
                ),
            ),
        }
    };

    let eligibility = match (kind, ancestor) {
        (WorktreeKind::LinkedWorktree, None) => "ancestry_unknown",
        (_, Some(false)) => "divergent",
        _ => "eligible",
    };
    let eligibility = if mid_operation.is_some() {
        "mid_operation"
    } else {
        eligibility
    };

    let explicit = origin == "explicit";
    let state = branch_label(heads.branch.as_deref(), heads.detached);
    let (decision, mut warning, refusal) = if let Some(op) = mid_operation {
        (
            Decision::Refuse,
            None,
            Some(format!(
                "refusing source {path}: {op}. A checkout mid-operation holds conflict resolutions \
                 HEAD never committed; installing ships a half-done tree. Finish or abort the \
                 operation, then re-run fno update."
            )),
        )
    } else {
        match eligibility {
        "eligible" => (Decision::Allow, None, None),
        "divergent" if explicit && kind == WorktreeKind::MainCheckout => (
            Decision::Allow,
            Some(format!(
                "warning: --source {path} is a divergent main checkout ({state} HEAD {sh} vs {rref} HEAD {rh}); installing by explicit request",
                sh = short(&heads.source_head),
                rh = short(&remote_head),
            )),
            None,
        ),
        "divergent" if explicit => (
            Decision::Allow,
            Some(format!(
                "warning: --source {path} is a divergent linked worktree ({state} HEAD {sh} vs {rref} HEAD {rh}); installing by explicit request",
                sh = short(&heads.source_head),
                rh = short(&remote_head),
            )),
            None,
        ),
        "divergent" if kind == WorktreeKind::MainCheckout => (
            Decision::Refuse,
            None,
            Some(format!(
                "refusing source {path}: main checkout {state} HEAD {sh} is not an ancestor of {rref} HEAD {rh}, so it holds commits {rref} never merged. A machine-wide install ships them to every fno process on the machine. Save those commits on a branch and reset the checkout to {rref}, or re-run with --source {path} to install it on purpose.",
                sh = short(&heads.source_head),
                rh = short(&remote_head),
            )),
        ),
        "divergent" => (
            Decision::Refuse,
            None,
            Some(format!(
                "refusing source {path}: linked worktree {state} HEAD {sh} is not an ancestor of {rref} HEAD {rh}. A machine-wide install from a feature worktree reverts every fno binary on the machine. Re-run with --source {path} to override, or run the update from the canonical checkout to repin the cache.",
                sh = short(&heads.source_head),
                rh = short(&remote_head),
            )),
        ),
        "ancestry_unknown" if explicit => (
            Decision::Allow,
            Some(format!(
                "warning: --source {path} is a linked worktree whose ancestry could not be proven ({}); installing by explicit request",
                detail.as_deref().unwrap_or("git evidence unreadable"),
            )),
            None,
        ),
        "ancestry_unknown" => (
            Decision::Refuse,
            None,
            Some(format!(
                "refusing source {path}: linked worktree ancestry could not be proven ({}). Refusing rather than installing from unproven state. Re-run with --source {path} to override.",
                detail.as_deref().unwrap_or("git evidence unreadable"),
            )),
        ),
        _ => (Decision::Allow, None, None),
        }
    };

    // Distance and guidance come from `sync`, the one staleness reader - no
    // second rev-list probe here. A non-ancestor HEAD reads unknown from
    // `sync`, so `behind` only ever pairs with an eligible allow.
    let (mut behind, mut guidance) = (None, None);
    if decision == Decision::Refuse {
        guidance = Some(format!(
            "update blocked: {}",
            refusal
                .as_deref()
                .unwrap_or("the resolved source failed the source-pin gate")
        ));
    } else if kind != WorktreeKind::NonGit {
        let s = sync(path);
        if s.status == "behind" {
            if let Some(n) = s.behind {
                behind = Some(n);
                let repo = Path::new(path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string());
                let sh = short(&s.source_head);
                let rh = short(&s.remote_head);
                guidance = Some(format!(
                    "source checkout {sh} is {n} commit(s) behind {rref} {rh}; merged changes there are not installed. Sync it (git -C {repo} pull --ff-only), then run fno update"
                ));
                if warning.is_none() {
                    warning = Some(format!(
                        "warning: source {path} is {n} commit(s) behind {rref}; this installs the older snapshot. Sync first: git -C {repo} pull --ff-only"
                    ));
                }
            }
        }
    }

    ResolveAnswer {
        schema: PIN_SCHEMA,
        decision,
        path: Some(path.to_string()),
        origin: Some(origin.to_string()),
        worktree_kind: Some(kind),
        branch: heads.branch,
        detached: heads.detached,
        source_head: heads.source_head,
        remote_ref: Some(rref),
        remote_head,
        ancestor,
        eligibility: eligibility.to_string(),
        behind,
        warning,
        refusal,
        guidance,
        detail,
    }
}

/// "branch feature/x" / "detached HEAD" / "unreadable branch state" for the
/// operator-facing refusal and warning lines.
fn branch_label(branch: Option<&str>, detached: Option<bool>) -> String {
    match (detached, branch) {
        (Some(true), _) => "detached HEAD".to_string(),
        (Some(false), Some(b)) => format!("branch {b}"),
        _ => "unreadable branch state".to_string(),
    }
}

struct ResolveArgs {
    override_path: Option<String>,
    env_source: Option<String>,
    /// `<main checkout>/cli` of the repo the process runs in, set by the command
    /// from its own cwd.
    checkout: Option<String>,
    cache: Option<String>,
    candidate_paths: Vec<String>,
}

/// Precedence lives HERE, natively: override > env > checkout > cache >
/// candidates, first directory that is the cli/ of an fno checkout wins. Paths
/// arrive already expanded and resolved from the transport layer; duplicate
/// paths keep the earliest origin bucket. `checkout` is the `cli/` of the main
/// checkout that owns the process cwd, from a linked worktree too, so a run
/// inside the repo installs that repo's main checkout and the cache answers
/// only a run from outside any fno checkout.
fn resolve(args: &ResolveArgs) -> ResolveAnswer {
    let mut candidates: Vec<(&str, String)> = Vec::new();
    if let Some(o) = &args.override_path {
        candidates.push(("explicit", o.clone()));
    }
    if let Some(e) = &args.env_source {
        candidates.push(("env", e.clone()));
    }
    if let Some(c) = &args.checkout {
        candidates.push(("checkout", c.clone()));
    }
    if let Some(cache) = &args.cache {
        if let Some(line) = std::fs::read_to_string(cache)
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|l| !l.is_empty())
        {
            candidates.push(("cache", line));
        }
    }
    for c in &args.candidate_paths {
        candidates.push(("candidate", c.clone()));
    }

    let mut seen: Vec<&str> = Vec::new();
    for (origin, path) in &candidates {
        if seen.contains(&path.as_str()) {
            continue;
        }
        seen.push(path.as_str());
        if !is_fno_source(path) {
            if *origin == "explicit" {
                return no_source_answer(Some(path));
            }
            continue;
        }
        return classify(path, origin);
    }
    no_source_answer(None)
}

/// The read-only ladder for health surfaces: checkout then cache, no
/// override, no candidates. Live probes still decide; nothing here records
/// or writes a pin.
pub(crate) fn resolve_for_health(checkout: Option<String>, cache: Option<String>) -> ResolveAnswer {
    resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout,
        cache,
        candidate_paths: Vec::new(),
    })
}

/// Terminal answer when nothing validated (or an explicit override is not a
/// source): the Python transport maps these to its existing error types.
fn no_source_answer(invalid_override: Option<&str>) -> ResolveAnswer {
    let (eligibility, refusal) = if let Some(path) = invalid_override {
        (
            "invalid_override",
            format!(
                "--source {path} is not the cli/ directory of an fno checkout (no crates/fno/Cargo.toml beside it). Pass the cli/ path of an fno checkout."
            ),
        )
    } else {
        (
            "no_source",
            // The plugins dir is named in prose, not as a path literal: the
            // placement-rule gate bars ~/.claude path construction here, and
            // the guidance does not need the exact prefix to be followable.
            "Could not locate the fno CLI source. Run it from inside an fno checkout, pass --source /path/to/fno/cli, set $FNO_SOURCE, or install the fno plugin (the Claude plugins directory).".to_string(),
        )
    };
    ResolveAnswer {
        schema: PIN_SCHEMA,
        decision: Decision::Refuse,
        path: None,
        origin: None,
        worktree_kind: None,
        branch: None,
        detached: None,
        source_head: None,
        remote_ref: None,
        remote_head: None,
        ancestor: None,
        eligibility: eligibility.to_string(),
        behind: None,
        warning: None,
        refusal: Some(refusal),
        guidance: None,
        detail: None,
    }
}

/// `source-pin sync`: the doctor staleness measurement, ported verbatim. A
/// missing or non-ancestor remote ref is unknown, never a fabricated distance.
fn sync(source: &str) -> SyncAnswer {
    let mut ans = SyncAnswer {
        status: "unknown".to_string(),
        behind: None,
        source_head: None,
        remote_head: None,
        detail: String::new(),
    };
    let source_head = match git_ok(source, &["rev-parse", "HEAD"]) {
        Some(h) => h,
        None => {
            ans.detail = "source checkout HEAD is unreadable".to_string();
            return ans;
        }
    };
    ans.source_head = Some(source_head.clone());
    let rref = remote_ref(source);
    let remote_head = match git_ok(
        source,
        &["rev-parse", "--verify", &format!("{rref}^{{commit}}")],
    ) {
        Some(h) => h,
        None => {
            ans.detail = format!("{rref} ref is unreadable");
            return ans;
        }
    };
    ans.remote_head = Some(remote_head.clone());
    if source_head == remote_head {
        ans.status = "current".to_string();
        ans.behind = Some(0);
        return ans;
    }
    let ancestor = match git(source, &["merge-base", "--is-ancestor", "HEAD", &rref]) {
        Some(out) => out,
        None => {
            ans.detail = "source-sync ancestry probe failed".to_string();
            return ans;
        }
    };
    if !ancestor.ok {
        ans.detail = format!("source HEAD is not an ancestor of {rref}");
        return ans;
    }
    let raw = match git_ok(source, &["rev-list", "--count", &format!("HEAD..{rref}")]) {
        Some(c) => c,
        None => {
            ans.detail = "source-sync distance probe failed".to_string();
            return ans;
        }
    };
    match raw.parse::<u64>() {
        Err(_) => {
            ans.detail = "origin/main distance is not an integer".to_string();
        }
        Ok(0) => {
            ans.detail = "origin/main distance is unavailable".to_string();
        }
        Ok(n) => {
            ans.status = "behind".to_string();
            ans.behind = Some(n);
        }
    }
    ans
}

/// Atomic write in the destination's own directory: temp file then rename, so
/// a concurrent `fno doctor` reader never sees a torn or empty pin. 0600 on
/// the companion (it names checkouts and revs); the legacy path file keeps
/// today's plain content and default permissions.
fn atomic_write(path: &Path, data: &str, mode_0600: bool) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("pin path has no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "pin".to_string());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, data)?;
    if mode_0600 {
        let _ = crate::paths::set_file_mode_0600(&tmp);
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// `source-pin record`: consume one resolve answer and maintain BOTH pins,
/// companion first (evidence lands before the pointer flips), legacy
/// `source-path` second. A companion that disagrees with the legacy file reads
/// as unknown provenance on the read side - never evidence; eligibility is
/// always decided by live probes at resolve time.
fn record_from_str(raw: &str, cache: &str, companion: &str) -> Result<serde_json::Value, String> {
    let mut answer: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("stdin is not valid JSON: {e}"))?;
    let path = answer
        .get("path")
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "stdin JSON carries no usable path".to_string())?
        .to_string();
    let obj = answer
        .as_object_mut()
        .ok_or("stdin JSON is not an object")?;
    obj.insert("schema".into(), serde_json::json!(PIN_SCHEMA));
    obj.insert(
        "recorded_at".into(),
        serde_json::json!(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
    );
    let body = serde_json::to_string_pretty(&answer)
        .map_err(|e| format!("companion serialization failed: {e}"))?;
    atomic_write(Path::new(companion), &format!("{body}\n"), true)
        .map_err(|e| format!("companion write failed: {e}"))?;
    atomic_write(Path::new(cache), &format!("{path}\n"), false)
        .map_err(|e| format!("legacy source-path write failed: {e}"))?;
    // A JSON receipt, not silence: `fno update` parses every
    // source-pin subcommand's stdout as an object (doctor_update.rs
    // source_pin_call), so an empty record reply reads as a failed step.
    Ok(serde_json::json!({
        "recorded": true,
        "cache": cache,
        "companion": companion,
    }))
}

/// `fno-agent source-pin`: hidden binary-direct command for update/doctor.
/// Exit 0 whenever an answer was computed (a refusal is data, not an error);
/// exit 2 on malformed args; exit 1 on a failed record write.
pub fn run_source_pin(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: fno-agent source-pin resolve [--override <cli>] [--env-source <cli>]\n\
             [--cache <file>] [--candidate <cli>]...\n\
             | sync --source <cli>\n\
             | hold   (the install hold on this machine)\n\
             | record --cache <file> --companion <file>   (resolve JSON on stdin)"
        );
        return 0;
    }
    let (sub, rest) = match args.split_first() {
        Some((s, r)) => (s.as_str(), r),
        None => {
            eprintln!("fno-agent source-pin: a subcommand is required (resolve|sync|record|hold)");
            return 2;
        }
    };
    match sub {
        "resolve" => match parse_resolve_args(rest) {
            Ok(mut a) => {
                // The command fills `checkout` from its own cwd: the cli/ of the
                // main checkout that owns this process, linked worktree
                // included, so a bare run inside the repo installs that repo.
                a.checkout = std::env::current_dir()
                    .ok()
                    .and_then(|d| crate::paths::canonical_repo_root(&d))
                    .map(|root| root.join("cli").to_string_lossy().into_owned());
                print_json(&resolve(&a))
            }
            Err(e) => {
                eprintln!("fno-agent source-pin: {e}");
                2
            }
        },
        "hold" => print_json(&crate::backlog::install_hold::answer()),
        "sync" => match value_of(rest, "--source") {
            Ok(Some(src)) => print_json(&sync(&src)),
            Ok(None) => {
                eprintln!("fno-agent source-pin: --source is required");
                2
            }
            Err(e) => {
                eprintln!("fno-agent source-pin: {e}");
                2
            }
        },
        "record" => match (value_of(rest, "--cache"), value_of(rest, "--companion")) {
            (Ok(Some(c)), Ok(Some(m))) if !c.is_empty() && !m.is_empty() => match record(&c, &m) {
                Ok(receipt) => print_json(&receipt),
                Err(e) => {
                    eprintln!("fno-agent source-pin: {e}");
                    1
                }
            },
            (Err(e), _) | (_, Err(e)) => {
                eprintln!("fno-agent source-pin: {e}");
                2
            }
            _ => {
                eprintln!("fno-agent source-pin: --cache and --companion are required");
                2
            }
        },
        other => {
            eprintln!("fno-agent source-pin: unknown subcommand: {other}");
            2
        }
    }
}

fn value_of(args: &[String], flag: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| a == flag) {
        Some(i) => args
            .get(i + 1)
            .cloned()
            .ok_or_else(|| format!("{flag} requires a value"))
            .map(Some),
        None => Ok(None),
    }
}

fn parse_resolve_args(args: &[String]) -> Result<ResolveArgs, String> {
    fn require(args: &[String], i: usize, flag: &str) -> Result<String, String> {
        args.get(i + 1)
            .cloned()
            .ok_or_else(|| format!("{flag} requires a value"))
    }
    let mut p = ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: None,
        candidate_paths: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        // A no-value flag advances by one; a value flag consumes two tokens.
        let advance = match args[i].as_str() {
            "--override" => {
                p.override_path = Some(require(args, i, "--override")?);
                2
            }
            "--env-source" => {
                p.env_source = Some(require(args, i, "--env-source")?);
                2
            }
            "--cache" => {
                p.cache = Some(require(args, i, "--cache")?);
                2
            }
            "--candidate" => {
                p.candidate_paths.push(require(args, i, "--candidate")?);
                2
            }
            // stdout is only the resolve JSON; the flag is accepted for parity.
            "--json" | "-J" => 1,
            other => return Err(format!("unknown flag: {other}")),
        };
        i += advance;
    }
    Ok(p)
}

fn print_json<T: serde::Serialize>(value: &T) -> i32 {
    match serde_json::to_string(value) {
        Ok(s) => {
            println!("{s}");
            0
        }
        Err(e) => {
            eprintln!("fno-agent source-pin: serialization error: {e}");
            1
        }
    }
}

/// `source-pin record`: stdin wrapper around `record_from_str`.
fn record(cache: &str, companion: &str) -> Result<serde_json::Value, String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("could not read stdin: {e}"))?;
    record_from_str(&raw, cache, companion)
}

#[cfg(test)]
#[path = "source_pin_tests.rs"]
mod tests;
