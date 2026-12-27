//! `visual shot-save`: copy a worker's shots into the vault mux dir under the
//! head they show. A review board entry cites artifact assets, so the shots a
//! round posted lived only behind the artifact door and the next round
//! regenerated an old head's before pair with a second app launch that can
//! differ from what the user approved. The door makes the disk copy one
//! command, keyed by node and head, so a later round reads its before pair
//! from the vault and never regenerates an old head.
//!
//! The saved name is `{node}-{head12}-{view}-{role}-{theme}.png`. The pairing
//! in `visual_screen` strips the head token, so a base-head before shot pairs
//! a PR-head after shot and the after shot whose head matches the critique
//! wins. Same key and same bytes is idempotent; same key and different bytes
//! refuses, because a shot is the evidence of one head.
//!
//! Each saved shot also lands a staging copy at `<cwd>/.fno/visual-log/` under
//! the same name. The Visual Log artifact client refuses a source path under
//! job tmp or the vault root, so the staging copy is what a worker hands to
//! `publish_files`: inside its own checkout, no extra grant, no lead step. The
//! staging copy overwrites silently (a disposable publish input); only the
//! vault copy is the evidence of record. A contested save (same key,
//! different bytes) stages nothing.

use std::path::{Path, PathBuf};

/// The role tokens a shot name wears: `before`/`main` is the main side,
/// `after` is the PR side.
const ROLES: [&str; 3] = ["before", "main", "after"];

/// One parsed shot stem.
struct ParsedShot<'a> {
    view: String,
    role: &'a str,
    theme: &'a str,
}

/// What the node's primary PR says about the head its shots show.
enum PrHead {
    /// The graph holds no node by that exact id: a slug or display number
    /// would otherwise read as a node with no PR and fall back to the cwd.
    NoNode(String),
    /// The node records no PR: the cwd checkout is the only head there is.
    NoPr,
    /// The node names a PR whose head the gh read did not answer.
    Unread(u64),
    /// The PR number and its head oid.
    Head(u64, String),
}

/// The `--head=<sha>` flag. A bare `--head` refuses (exit 2): a positional
/// sha would eat a png path.
fn head_flag(rest: &[String]) -> Result<Option<String>, i32> {
    if let Some(h) = rest.iter().find_map(|a| a.strip_prefix("--head=")) {
        return Ok(Some(h.to_string()));
    }
    if rest.iter().any(|a| a == "--head") {
        return Err(2);
    }
    Ok(None)
}

/// Why no head names the shots.
#[derive(Debug, PartialEq)]
enum ShotHeadError {
    /// The cwd checkout is not on the PR head the shots would be filed under.
    OffPrHead {
        pr: u64,
        cwd: Option<String>,
        pr_head: String,
    },
    PrUnread(u64),
    NoCwdHead,
    NoNode(String),
}

impl std::fmt::Display for ShotHeadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pass = "pass --head=<sha> naming the head the shots show";
        match self {
            Self::OffPrHead { pr, cwd, pr_head } => write!(
                f,
                "the cwd HEAD {} is not PR #{pr}'s head {}; run from a checkout of the PR \
                 head, or {pass}",
                cwd.as_deref()
                    .map_or("(unreadable)", crate::visual_screen::head12),
                crate::visual_screen::head12(pr_head),
            ),
            Self::PrUnread(pr) => write!(f, "cannot read PR #{pr}'s head; {pass}"),
            Self::NoCwdHead => write!(f, "cannot read HEAD; {pass}"),
            Self::NoNode(id) => write!(
                f,
                "no backlog node has the exact id {id}; name the node by its id, or {pass}"
            ),
        }
    }
}

/// The head a shot is named by. The flag wins. Without it the node's PR head
/// answers, and only when the cwd checkout sits on that head: a shot taken
/// from another checkout shows another head, and naming it by the PR head
/// would file the wrong head's evidence under the PR.
fn pick_head(
    flag: Option<&str>,
    cwd_head: Option<&str>,
    pr: PrHead,
) -> Result<String, ShotHeadError> {
    if let Some(h) = flag {
        return Ok(h.to_string());
    }
    match (pr, cwd_head) {
        (PrHead::Head(_, pr_head), Some(cwd)) if cwd == pr_head => Ok(pr_head),
        (PrHead::Head(pr, pr_head), cwd) => Err(ShotHeadError::OffPrHead {
            pr,
            cwd: cwd.map(str::to_string),
            pr_head,
        }),
        (PrHead::Unread(pr), _) => Err(ShotHeadError::PrUnread(pr)),
        (PrHead::NoPr, Some(cwd)) => Ok(cwd.to_string()),
        (PrHead::NoPr, None) => Err(ShotHeadError::NoCwdHead),
        (PrHead::NoNode(id), _) => Err(ShotHeadError::NoNode(id)),
    }
}

/// The one field shot-save reads off a `pr view` payload.
#[derive(serde::Deserialize)]
struct PrHeadView {
    #[serde(rename = "headRefOid", default)]
    head_ref_oid: String,
}

fn cwd_head(cwd: &Path) -> Option<String> {
    let mut cmd = fno_proto::git::git_in(cwd);
    cmd.args(["rev-parse", "HEAD"]);
    let o = crate::bounded_cmd::output_with_timeout(cmd, 10)?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn read_node(cwd: &Path, node_id: &str) -> Option<crate::backlog::api::Node> {
    let store = crate::backlog::api::Store::new(&crate::graph_get::graph_path_for(cwd));
    crate::backlog::api::node(&store, node_id).ok().flatten()
}

/// The checkout whose project names the vault mux dir: the node's own `cwd`
/// when it still exists, else the process cwd. A worker that runs from job
/// tmp sits inside the harness's home dir, itself a git repo, so the process
/// cwd alone files the shots under that repo's remote slug.
fn vault_anchor(cwd: &Path, node_cwd: Option<&str>) -> PathBuf {
    match node_cwd.map(PathBuf::from).filter(|p| p.is_dir()) {
        Some(p) => p,
        None => cwd.to_path_buf(),
    }
}

/// This machine's vault root, from the anchor's config or the home config.
fn vault_root(anchor: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = vec![anchor.join(".fno/config.toml")];
    if let Some(h) = home {
        candidates.push(h.join(".fno/config.toml"));
    }
    let vault = crate::finalize::resolve_obsidian_vault(&candidates)?;
    crate::finalize::resolve_vault_root(&vault, home)
}

/// Where the shots go.
#[derive(Debug, PartialEq)]
enum MuxDir {
    /// The anchor is a harness folder and the node names its project: that
    /// project's vault folder. A node's `cwd` written on another machine
    /// names no folder here, so the anchor fell back to the job folder.
    Project(PathBuf),
    /// The anchor checkout names the folder.
    Anchor,
    /// A harness config folder is no checkout, it would name the vault
    /// folder after itself, and the node names no project.
    HarnessFolder,
}

/// `harness_dirs` are the harness config folders this machine knows, such as
/// a job folder's root.
fn pick_mux_dir(
    project: Option<&str>,
    vroot: Option<&Path>,
    root: &Path,
    harness_dirs: &[PathBuf],
) -> MuxDir {
    let in_harness = harness_dirs.iter().any(|d| {
        root.starts_with(d) || std::fs::canonicalize(d).is_ok_and(|c| root.starts_with(c))
    });
    if !in_harness {
        return MuxDir::Anchor;
    }
    let project = project.filter(|p| crate::finalize::valid_project_id(p));
    match (project, vroot) {
        (Some(p), Some(v)) => MuxDir::Project(v.join("internal").join(p).join("mux")),
        _ => MuxDir::HarnessFolder,
    }
}

/// The node's primary PR and its head oid, read in the repo its url names.
fn node_pr_head(cwd: &Path, node_id: &str, node: Option<&crate::backlog::api::Node>) -> PrHead {
    let Some(node) = node else {
        return PrHead::NoNode(node_id.to_string());
    };
    let Some(pr) = node.primary_pr.as_ref() else {
        return PrHead::NoPr;
    };
    let Some(number) = pr.number.filter(|n| *n > 0).map(i64::unsigned_abs) else {
        return PrHead::NoPr;
    };
    let repo = crate::backlog::pr_link::repo_slug_from_url(pr.url.as_deref());
    let head = crate::loopcheck::gh_read::read_pr_view_in(
        "gh",
        cwd,
        Some(&number.to_string()),
        repo.as_deref(),
        std::time::Duration::from_secs(10),
    )
    .ok()
    .flatten()
    .and_then(|v| serde_json::from_value::<PrHeadView>(v).ok())
    .map(|view| view.head_ref_oid)
    .filter(|h| !h.is_empty());
    match head {
        Some(h) => PrHead::Head(number, h),
        None => PrHead::Unread(number),
    }
}

/// Why a shot stem cannot be saved under the head-keyed name.
#[derive(Debug)]
enum NameError {
    NoTheme(String),
    NoRole(String),
    NoView(String),
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shape = "<node>-<view>-<role>-<theme>.png or <view>-<role>-<theme>.png";
        match self {
            Self::NoTheme(stem) => write!(
                f,
                "no dark/light theme token at the end of `{stem}`; expected {shape}"
            ),
            Self::NoRole(stem) => write!(
                f,
                "no before/main/after role token beside the theme in `{stem}`; expected {shape}"
            ),
            Self::NoView(stem) => write!(
                f,
                "no view token in `{stem}`; expected {shape} (a shot names the view it shows)"
            ),
        }
    }
}

/// Parse a stem of shape `<node>?-<view>-<role>-<theme>`: the role sits
/// directly before the theme, the theme is the last token, head tokens are
/// ignored, and a leading run of the node's own tokens (a legacy vault name)
/// drops off.
fn parse_shot_name<'a>(stem: &'a str, node_tokens: &[&str]) -> Result<ParsedShot<'a>, NameError> {
    let mut parts: Vec<&str> = stem
        .split('-')
        .filter(|p| !crate::visual_screen::is_head_token(p))
        .collect();
    let theme = match parts.last().copied() {
        Some(t) if t == "dark" || t == "light" => {
            parts.pop();
            t
        }
        _ => return Err(NameError::NoTheme(stem.to_string())),
    };
    let role = match parts.last() {
        Some(&r) if ROLES.contains(&r) => r,
        _ => return Err(NameError::NoRole(stem.to_string())),
    };
    parts.pop();
    let mut view = parts;
    // A legacy vault name starts with the node's own tokens; the save door
    // re-inserts them, so a leading node run drops off either way.
    if view.starts_with(node_tokens) {
        let cut = node_tokens.len();
        view.drain(..cut);
    }
    if view.is_empty() {
        return Err(NameError::NoView(stem.to_string()));
    }
    Ok(ParsedShot {
        view: view.join("-"),
        role,
        theme,
    })
}

/// The checkout-relative staging dir `publish_files` can read: inside the
/// session's own checkout, so the artifact client needs no extra grant.
/// One constant feeds both the on-disk path and the printed relative path,
/// so the two cannot drift apart.
const STAGING_REL: &str = ".fno/visual-log";

fn staging_dir(cwd: &Path) -> PathBuf {
    cwd.join(STAGING_REL)
}

/// Save each png into the vault mux dir under the head it shows, and copy the
/// saved shot into `staging` when it names one. `staging` is `None` when the
/// checkout staging dir could not be created; the vault saves still run.
fn save_shots(node: &str, head12: &str, pngs: &[&str], dir: &Path, staging: Option<&Path>) -> i32 {
    let node_tokens: Vec<&str> = node.split('-').collect();
    let mut exit = 0;
    for png in pngs {
        let src = Path::new(png);
        let bytes = match std::fs::read(src) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("shot-save: cannot read {png}: {e}");
                exit = 1;
                continue;
            }
        };
        let stem = match src.file_stem() {
            Some(s) => s.to_string_lossy().to_string(),
            None => {
                eprintln!("shot-save: cannot name {png}: the path carries no file stem");
                exit = 1;
                continue;
            }
        };
        let parsed = match parse_shot_name(&stem, &node_tokens) {
            Ok(p) => p,
            Err(why) => {
                eprintln!("shot-save: cannot name {png}: {why}");
                exit = 1;
                continue;
            }
        };
        let name = format!(
            "{node}-{head12}-{view}-{role}-{theme}.png",
            view = parsed.view,
            role = parsed.role,
            theme = parsed.theme,
        );
        let dest = dir.join(&name);
        if dest.exists() {
            let same = std::fs::read(&dest).is_ok_and(|old| old == bytes);
            if same {
                println!("already saved: {}", dest.display());
            } else {
                eprintln!(
                    "shot-save: refusing to overwrite {png} onto {}: bytes differ; a shot is \
                     the evidence of one head, so the same key with different bytes needs a \
                     human decision",
                    dest.display()
                );
                exit = 1;
                continue;
            }
        } else {
            if let Err(e) = std::fs::create_dir_all(dir) {
                eprintln!("shot-save: cannot create {}: {e}", dir.display());
                exit = 1;
                continue;
            }
            match std::fs::copy(src, &dest) {
                Ok(_) => println!("saved: {}", dest.display()),
                Err(e) => {
                    eprintln!("shot-save: cannot write {}: {e}", dest.display());
                    exit = 1;
                    continue;
                }
            }
        }
        if let Some(staging) = staging {
            let staged = staging.join(&name);
            match std::fs::copy(src, &staged) {
                Ok(_) => {
                    println!("staged: {STAGING_REL}/{name}");
                }
                Err(e) => {
                    eprintln!("shot-save: cannot stage {}: {e}", staged.display());
                    exit = 1;
                }
            }
        }
    }
    exit
}

/// `fno-agent visual shot-save <node> <png...> [--head=<sha>]`: save each png
/// into the vault mux dir under the head it shows, and stage a publishable
/// copy at `<cwd>/.fno/visual-log/`. Without `--head` the node's PR head
/// names the shots, and a cwd checkout on any other head refuses.
pub(crate) fn run_shot_save(args: &[String]) -> i32 {
    if args.first().map(String::as_str) != Some("shot-save") || args.len() < 3 {
        eprintln!("usage: fno-agent visual shot-save <node> <png...> [--head=<sha>]");
        return 2;
    }
    let Some(node) = args.get(1) else {
        return 2;
    };
    let rest = args.get(2..).unwrap_or(&[]);
    let flag = match head_flag(rest) {
        Ok(f) => f,
        Err(code) => {
            eprintln!("shot-save: pass the head as --head=<sha>, not a bare --head");
            return code;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let record = read_node(&cwd, node);
    let pr = match flag {
        Some(_) => PrHead::NoPr,
        None => node_pr_head(&cwd, node, record.as_ref()),
    };
    let head = match pick_head(flag.as_deref(), cwd_head(&cwd).as_deref(), pr) {
        Ok(h) => h,
        Err(why) => {
            eprintln!("shot-save: {why}");
            return 1;
        }
    };
    let anchor = vault_anchor(&cwd, record.as_ref().and_then(|n| n.cwd.as_deref()));
    let root = crate::paths::canonical_repo_root(&anchor).unwrap_or(anchor);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let project = record.as_ref().and_then(|n| n.project.as_deref());
    let vroot = vault_root(&root, home.as_deref());
    let harness_dirs = crate::claude_config_tmp::claude_config_dirs();
    let dir = match pick_mux_dir(project, vroot.as_deref(), &root, &harness_dirs) {
        MuxDir::Project(dir) => dir,
        MuxDir::Anchor => crate::escalation::vault_dir_with_home(&root, home.as_deref(), "mux"),
        MuxDir::HarnessFolder => {
            eprintln!(
                "shot-save: {} is a harness folder, not a checkout, and node {node} names no \
                 project; run from the project's checkout, or set the node's project",
                root.display()
            );
            return 1;
        }
    };
    let staging = match std::fs::create_dir_all(staging_dir(&cwd)) {
        Ok(()) => Some(staging_dir(&cwd)),
        Err(e) => {
            eprintln!("shot-save: no staging copy this run: {e}");
            None
        }
    };
    let pngs: Vec<&str> = rest
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    save_shots(
        node,
        &crate::visual_screen::head12(&head),
        &pngs,
        &dir,
        staging.as_deref(),
    )
}

#[cfg(test)]
#[path = "shot_save_tests.rs"]
mod tests;
