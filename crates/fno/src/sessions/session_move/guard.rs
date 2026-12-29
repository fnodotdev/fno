//! What a move must prove before it stops the source: which worktree the
//! session works in, that neither end of the worktree sync is a main checkout,
//! and that the target holds nothing the move would destroy.

use super::{code, login, sh_quote, ssh_argv, strings, Fault, MovePlan, Refusal, Row, Shell, Step};
use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How many paths or commits one refusal names.
const NAMED: usize = 20;

/// A refusal this module proves.
#[derive(Debug, PartialEq, Eq)]
pub enum Blocked {
    NoWorktree {
        name: String,
        main: PathBuf,
        node: Option<String>,
        session: String,
    },
    NoRowRecord {
        name: String,
        detail: String,
    },
    MissingRoute(PathBuf),
    NotAWorktree(PathBuf),
    TargetOldFno(String),
    TargetAccount {
        host: String,
        account: String,
        detail: String,
    },
    TargetNameTaken {
        host: String,
        name: String,
        session: String,
    },
    TargetUnread {
        host: String,
        path: PathBuf,
        detail: String,
    },
    TargetMain {
        host: String,
        path: PathBuf,
    },
    TargetForeign {
        host: String,
        path: PathBuf,
    },
    TargetDirty {
        host: String,
        path: PathBuf,
        files: Vec<String>,
    },
}

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Blocked::NoWorktree { name, main, node, session } => write!(
                f,
                "{name} records the main checkout {}; no worktree found: no target manifest names session {session}, no linked worktree matches node {}, and no transcript cwd is a linked worktree",
                main.display(),
                node.as_deref().unwrap_or("(none)")
            ),
            Blocked::NoRowRecord { name, detail } => {
                write!(f, "cannot read the registry row of {name} to carry it: {detail}")
            }
            Blocked::MissingRoute(p) => write!(
                f,
                "the row names route settings {}, which this host does not hold",
                p.display()
            ),
            Blocked::NotAWorktree(p) => write!(
                f,
                "{} is not a linked worktree here; the sync never runs on a main checkout",
                p.display()
            ),
            Blocked::TargetOldFno(host) => write!(
                f,
                "the fno on {host} cannot take a carried row; update it there, then retry"
            ),
            Blocked::TargetAccount { host, account, detail } => write!(
                f,
                "{host} cannot use the launch account {account} of this row: {detail}; add it there, then retry"
            ),
            Blocked::TargetNameTaken { host, name, session } => write!(
                f,
                "{host} already has a row named {name} for session {session}; remove or rename it there, then retry"
            ),
            Blocked::TargetUnread { host, path, detail } => write!(
                f,
                "cannot read {host}:{}: {detail}; fix or remove it there, then retry",
                path.display()
            ),
            Blocked::TargetMain { host, path } => write!(
                f,
                "{host}:{} is a main checkout; the move never syncs onto one",
                path.display()
            ),
            Blocked::TargetForeign { host, path } => write!(
                f,
                "{host}:{} is not a worktree of this repository; remove it there, then retry",
                path.display()
            ),
            Blocked::TargetDirty { host, path, files } => {
                let shown = files.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
                write!(
                    f,
                    "{host}:{} holds work the source does not have ({} paths): {shown}; save or remove it there, then retry",
                    path.display(),
                    files.len()
                )
            }
        }
    }
}

fn local_git(shell: &dyn Shell, dir: &str, args: &[&str]) -> Option<String> {
    let mut argv = strings(&["-C", dir]);
    argv.extend(strings(args));
    let out = shell.run("git", &argv).ok()?;
    (out.code == 0).then_some(out.stdout)
}

/// Git's own words for one directory.
pub(super) struct Checkout {
    pub top: PathBuf,
    git_dir: PathBuf,
    pub common_dir: PathBuf,
}

impl Checkout {
    /// A main checkout is the one whose git dir is the common dir.
    pub(super) fn is_main(&self) -> bool {
        real(&self.git_dir) == real(&self.common_dir)
    }
}

pub(super) fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn local_checkout(shell: &dyn Shell, dir: &str) -> Option<Checkout> {
    if dir.is_empty() {
        return None;
    }
    let top = local_git(shell, dir, &["rev-parse", "--show-toplevel"])?;
    let git_dir = local_git(shell, dir, &["rev-parse", "--absolute-git-dir"])?;
    let common_dir = crate::git_paths::common_dir_with(Path::new(dir), |args| {
        let mut all = vec!["rev-parse"];
        all.extend_from_slice(args);
        local_git(shell, dir, &all)
    })?;
    Some(Checkout {
        top: PathBuf::from(top.trim()),
        git_dir: PathBuf::from(git_dir.trim()),
        common_dir,
    })
}

/// What the source's `adopt --print-row` answered.
#[derive(Clone, Debug, Default)]
pub struct Record {
    /// The stored row, carried to the target as it is.
    pub row_json: String,
    pub manifest_cwd: Option<String>,
    pub route_settings: Option<PathBuf>,
    /// The row's launch account, when it is not the default one.
    pub account: Option<String>,
}

#[derive(Deserialize)]
struct Printed {
    row: serde_json::Value,
    #[serde(default)]
    manifest_cwd: Option<String>,
}

#[derive(Default, Deserialize)]
struct RowParts {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    route_settings_path: Option<String>,
    #[serde(default)]
    launch_account: Option<String>,
}

/// Read the row the target will be given, before anything stops.
pub(super) fn read_record(shell: &dyn Shell, name: &str, sid: &str) -> Result<Record, Blocked> {
    let fail = |detail: String| Blocked::NoRowRecord {
        name: name.to_string(),
        detail,
    };
    let args = strings(&["agent", "registry", "adopt", sid, "--print-row"]);
    let out = shell.run("fno", &args).map_err(|e| fail(e.0))?;
    if out.code != 0 {
        return Err(fail(format!(
            "adopt --print-row exited {}: {}",
            out.code,
            out.stderr.trim()
        )));
    }
    let printed: Printed =
        serde_json::from_str(out.stdout.trim()).map_err(|e| fail(e.to_string()))?;
    let parts: RowParts = serde_json::from_value(printed.row.clone()).unwrap_or_default();
    // Two rows can hold one session. Carrying the other one fails only at the
    // read-back, after the source has stopped.
    if parts.name.as_deref() != Some(name) {
        return Err(fail(format!(
            "session {sid} is also the row {}; remove that row, then retry",
            parts.name.as_deref().unwrap_or("(unnamed)")
        )));
    }
    Ok(Record {
        row_json: printed.row.to_string(),
        manifest_cwd: printed.manifest_cwd,
        account: parts
            .launch_account
            .filter(|a| !matches!(a.as_str(), "" | "default" | "unknown")),
        route_settings: parts
            .route_settings_path
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
    })
}

/// The linked worktrees whose directory or branch is named for `node`.
fn node_worktrees(listing: &str, node: &str) -> Vec<String> {
    let named = |word: &str| word == node || word.starts_with(&format!("{node}-"));
    listing
        .split("\n\n")
        .filter_map(|record| {
            let path = record.lines().next()?.strip_prefix("worktree ")?;
            let base = Path::new(path).file_name()?.to_str()?;
            let branch = record
                .lines()
                .find_map(|l| l.strip_prefix("branch "))
                .and_then(|b| b.rsplit('/').next())
                .unwrap_or("");
            (named(base) || named(branch)).then(|| path.to_string())
        })
        .collect()
}

#[derive(Deserialize)]
struct TranscriptLine {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default, rename = "isSidechain")]
    sidechain: bool,
}

/// The cwds of the session's own turns, the latest first.
fn transcript_cwds(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut seen: Vec<String> = Vec::new();
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(parsed) = serde_json::from_str::<TranscriptLine>(&line) else {
            continue;
        };
        let Some(cwd) = parsed.cwd.filter(|_| !parsed.sidechain) else {
            continue;
        };
        seen.retain(|c| *c != cwd);
        seen.push(cwd);
    }
    seen.reverse();
    seen
}

/// The tree the session works in. A row cwd that is a linked worktree is it.
/// A main checkout is never moved: the manifest, then the node, then the
/// transcript must name a linked worktree of the same repository.
pub(super) fn find_worktree(
    shell: &dyn Shell,
    row: &Row,
    session: &str,
    manifest_cwd: Option<&str>,
    transcript: Option<&Path>,
) -> Result<PathBuf, Blocked> {
    let cwd = row.cwd.clone().unwrap_or_default();
    let Some(home) = local_checkout(shell, &cwd) else {
        // Git cannot read it at all: the unread-tree refusal answers next.
        return Ok(PathBuf::from(cwd));
    };
    if !home.is_main() {
        return Ok(home.top);
    }
    let linked = |dir: &str| {
        local_checkout(shell, dir)
            .filter(|c| !c.is_main() && real(&c.common_dir) == real(&home.common_dir))
            .map(|c| c.top)
    };
    if let Some(found) = manifest_cwd.and_then(&linked) {
        return Ok(found);
    }
    if let Some(node) = row.node.as_deref().filter(|n| !n.is_empty()) {
        let listing = local_git(shell, &cwd, &["worktree", "list", "--porcelain"]);
        let mut matches: Vec<PathBuf> = listing
            .iter()
            .flat_map(|l| node_worktrees(l, node))
            .filter_map(|p| linked(&p))
            .collect();
        if matches.len() == 1 {
            return Ok(matches.remove(0));
        }
    }
    if let Some(found) = transcript
        .into_iter()
        .flat_map(transcript_cwds)
        .find_map(|c| linked(&c))
    {
        return Ok(found);
    }
    Err(Blocked::NoWorktree {
        name: row.name.clone(),
        main: home.top,
        node: row.node.clone(),
        session: session.to_string(),
    })
}

/// What the target holds at the worktree path. Every path is resolved there
/// with `pwd -P`, so a symlinked prefix on one machine compares equal.
pub(super) enum Held {
    Absent,
    Tree {
        want_top: String,
        want_common: String,
        top: String,
        git_dir: String,
        common_dir: String,
        branch: String,
        head: String,
    },
}

fn remote_run(shell: &dyn Shell, host: &str, remote: &str) -> Result<String, Fault> {
    let out = shell.run("ssh", &ssh_argv(host, &login(remote)))?;
    if out.code != 0 {
        let last = out.stderr.lines().rev().find(|l| !l.trim().is_empty());
        return Err(Fault(last.unwrap_or("ssh exited nonzero").to_string()));
    }
    Ok(out.stdout)
}

/// The script that reads the tree at `tree`, run on the target.
pub(super) fn held_script(tree: &str, common: &str) -> String {
    let resolved =
        |flag: &str| format!("(cd \"$(git rev-parse --path-format=absolute {flag})\" && pwd -P)");
    let (top, git_dir, shared) = (
        resolved("--show-toplevel"),
        resolved("--git-dir"),
        resolved("--git-common-dir"),
    );
    format!(
        "if [ -e {tree} ]; then cd {tree} && pwd -P && (cd {common} && pwd -P) && {top} && {git_dir} && {shared} && git rev-parse --abbrev-ref HEAD && git rev-parse HEAD; else echo absent; fi"
    )
}

/// The answer of [`held_script`], `None` when it is not one.
pub(super) fn parse_held(out: &str) -> Option<Held> {
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    match lines.as_slice() {
        ["absent"] => Some(Held::Absent),
        [want_top, want_common, top, git_dir, common_dir, branch, head] => Some(Held::Tree {
            want_top: (*want_top).to_string(),
            want_common: (*want_common).to_string(),
            top: (*top).to_string(),
            git_dir: (*git_dir).to_string(),
            common_dir: (*common_dir).to_string(),
            branch: (*branch).to_string(),
            head: (*head).to_string(),
        }),
        _ => None,
    }
}

/// Absent is only what the target says is absent; a failed read refuses.
pub(super) fn target_held(shell: &dyn Shell, plan: &MovePlan) -> Result<Held, Blocked> {
    let unread = |detail: String| Blocked::TargetUnread {
        host: plan.host.clone(),
        path: plan.worktree.clone(),
        detail,
    };
    let script = held_script(
        &plan.worktree.display().to_string(),
        &plan.common_dir.display().to_string(),
    );
    let out = remote_run(shell, &plan.host, &script).map_err(|f| unread(f.0))?;
    parse_held(&out).ok_or_else(|| unread("git gave no readable answer".to_string()))
}

/// The target commits this host cannot find, newest first.
fn commits_source_lacks(shell: &dyn Shell, plan: &MovePlan) -> Vec<String> {
    let p = plan.worktree.display();
    let log = format!("git -C {p} log -n {NAMED} --format=%H%x09%s HEAD");
    let Ok(out) = remote_run(shell, &plan.host, &log) else {
        return Vec::new();
    };
    let here = plan.worktree.display().to_string();
    out.lines()
        .filter_map(|l| l.split_once('\t'))
        .take_while(|(sha, _)| {
            let commit = format!("{sha}^{{commit}}");
            local_git(shell, &here, &["cat-file", "-e", &commit]).is_none()
        })
        .map(|(sha, subject)| format!("{} {subject}", sha.chars().take(9).collect::<String>()))
        .collect()
}

/// The paths of a `git status --porcelain -z` read; a rename names both.
fn status_paths(status: &str) -> Vec<&str> {
    let mut fields = status.split('\0').filter(|f| !f.is_empty());
    let mut paths = Vec::new();
    while let Some(entry) = fields.next() {
        let (code, path) = entry.split_at(entry.len().min(3));
        paths.push(path);
        if code.starts_with('R') || code.starts_with('C') {
            paths.extend(fields.next());
        }
    }
    paths
}

/// The paths an itemized rsync dry run would destroy. A deletion or rewrite
/// loses anything that is not a clean tracked file on the target. An addition
/// loses what `present` (the target's uncommitted and ignored paths) already
/// has there: openrsync marks a file replaced by a link as new. A name rsync
/// escaped matches nothing clean, so it refuses too.
pub(super) fn lost_by_sync(
    itemized: &str,
    clean: &HashSet<&str>,
    present: &HashSet<&str>,
) -> Vec<String> {
    let mut lost = Vec::new();
    for line in itemized.lines() {
        let (path, new) = if let Some(rest) = line.strip_prefix("*deleting") {
            (rest.trim_start(), false)
        } else {
            let Some((code, path)) = line.split_once(' ') else {
                continue;
            };
            match code.as_bytes() {
                [b'<' | b'>' | b'c', kind @ (b'f' | b'd' | b'L' | b'D' | b'S'), _, _, _, _, _, _, _, ..] =>
                {
                    let path = match kind {
                        b'L' => path.split(" -> ").next().unwrap_or(path),
                        _ => path,
                    };
                    (path, code.contains("+++"))
                }
                _ => continue,
            }
        };
        let name = path.trim_end_matches('/');
        let destroys = if new {
            present.contains(name)
        } else {
            !path.ends_with('/') && !clean.contains(name)
        };
        if destroys {
            lost.push(name.to_string());
        }
    }
    lost
}

/// The target links the source does not hold as they are. openrsync lists no
/// line for a changed link, so each one is compared here by what it points at.
/// `listed` is `path<TAB>destination` per line.
pub(super) fn lost_links(listed: &str, clean: &HashSet<&str>, source: &Path) -> Vec<String> {
    listed
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("./").unwrap_or(line);
            let (path, points) = line.split_once('\t').unwrap_or((line, ""));
            let same =
                std::fs::read_link(source.join(path)).is_ok_and(|here| here.as_os_str() == points);
            (!clean.contains(path) && !same).then(|| path.to_string())
        })
        .collect()
}

/// Refuse when the move would destroy, or run over, work on the target. Runs
/// before the source stops, and again right before the sync.
pub(super) fn check_target_work(shell: &dyn Shell, plan: &MovePlan) -> Result<(), Blocked> {
    let p = plan.worktree.display();
    let unread = |detail: String| Blocked::TargetUnread {
        host: plan.host.clone(),
        path: plan.worktree.clone(),
        detail,
    };
    let ask = |script: String| remote_run(shell, &plan.host, &script).map_err(|f| unread(f.0));
    // Ignored files matter only when a sync runs: `--delete` takes them too.
    let ignored = if plan.dirty { " --ignored" } else { "" };
    let status = ask(format!(
        "git -C {p} status --porcelain -z --untracked-files=all{ignored}"
    ))?;
    let listed = status_paths(&status);
    // git names a nested repository by its directory alone. List what is in
    // it, so a file the sync replaces there is seen.
    let dirs: Vec<String> = listed
        .iter()
        .filter(|d| plan.dirty && d.ends_with('/'))
        // `./` keeps a name such as `-delete` from reading as an action.
        .map(|d| sh_quote(&format!("./{}", d.trim_end_matches('/'))))
        .collect();
    let inside = if dirs.is_empty() {
        String::new()
    } else {
        let dirs = dirs.join(" ");
        ask(format!("cd {p} && find {dirs} -type f -print0"))?
    };
    let present: HashSet<&str> = listed
        .into_iter()
        .chain(inside.split('\0').filter_map(|f| f.strip_prefix("./")))
        .collect();
    let mut files: Vec<String> = if plan.dirty {
        // `-v` tags each file. Only `H` is plain: git status stays silent on
        // edits to a skip-worktree or assume-unchanged file.
        let tracked = ask(format!("git -C {p} ls-files -v -z"))?;
        let clean: HashSet<&str> = tracked
            .split('\0')
            .filter_map(|f| f.strip_prefix("H "))
            .filter(|f| !present.contains(f))
            .collect();
        let links = ask(format!(
            "cd {p} && find . -path ./.git -prune -o -path ./target -prune -o -type l -print | while IFS= read -r l; do printf '%s\\t%s\\n' \"$l\" \"$(readlink \"$l\")\"; done"
        ))?;
        let dry = code::sync_cmd(plan, shell)?;
        let mut args = strings(&["--dry-run", "--itemize-changes", "--checksum", "-8"]);
        args.extend(dry.args);
        let out = shell.run(dry.program, &args).map_err(|e| unread(e.0))?;
        if out.code != 0 {
            return Err(unread(format!("rsync dry run exited {}", out.code)));
        }
        let mut lost = lost_by_sync(&out.stdout, &clean, &present);
        lost.extend(lost_links(&links, &clean, &plan.worktree));
        lost
    } else {
        // No sync will run, so any uncommitted path there is one the clean
        // source does not have.
        present.iter().map(|f| (*f).to_string()).collect()
    };
    if files.is_empty() {
        return Ok(());
    }
    files.sort();
    files.dedup();
    Err(Blocked::TargetDirty {
        host: plan.host.clone(),
        path: plan.worktree.clone(),
        files,
    })
}

/// Every target check on the worktree, run before the source stops.
pub(super) fn check_target(shell: &dyn Shell, plan: &MovePlan) -> Result<(), Refusal> {
    let Held::Tree {
        want_top,
        want_common,
        top,
        git_dir,
        common_dir,
        branch,
        head,
    } = target_held(shell, plan)?
    else {
        return Ok(());
    };
    let (host, path) = (plan.host.clone(), plan.worktree.clone());
    if git_dir == common_dir {
        return Err(Blocked::TargetMain { host, path }.into());
    }
    if top != want_top || common_dir != want_common {
        return Err(Blocked::TargetForeign { host, path }.into());
    }
    // The same branch at another commit would run stale code, and a push
    // cannot move a checked-out branch, so the move refuses instead.
    if branch != plan.branch || head != plan.head {
        let branch = if branch != plan.branch {
            branch
        } else {
            let lacks = commits_source_lacks(shell, plan);
            if lacks.is_empty() {
                format!("{branch} at {head}")
            } else {
                format!(
                    "{branch} at {head}, with commits the source does not have: {}",
                    lacks.join("; ")
                )
            }
        };
        return Err(Refusal::TargetHoldsOther { host, path, branch });
    }
    Ok(check_target_work(shell, plan)?)
}

/// Refuse a target that cannot take the carried row, before anything stops.
pub(super) fn check_target_row(shell: &dyn Shell, plan: &MovePlan) -> Result<(), Blocked> {
    remote_run(shell, &plan.host, "fno agent registry adopt --row-check")
        .map_err(|_| Blocked::TargetOldFno(plan.host.clone()))?;
    // A resume under an account the target lacks fails after the stop.
    if let Some(account) = &plan.account {
        let ask = format!("fno agent registry adopt --row-check {}", sh_quote(account));
        remote_run(shell, &plan.host, &ask).map_err(|f| Blocked::TargetAccount {
            host: plan.host.clone(),
            account: account.clone(),
            detail: f.0,
        })?;
    }
    let rows = super::read_rows_on(shell, &plan.host).map_err(|e| Blocked::TargetUnread {
        host: plan.host.clone(),
        path: plan.worktree.clone(),
        detail: e.0,
    })?;
    let other = rows.iter().find(|r| {
        r.name == plan.name && r.harness_session_id.as_deref() != Some(plan.session_id.as_str())
    });
    match other {
        Some(r) => Err(Blocked::TargetNameTaken {
            host: plan.host.clone(),
            name: plan.name.clone(),
            session: r.harness_session_id.clone().unwrap_or_default(),
        }),
        None => Ok(()),
    }
}

/// What a failure at `step` can leave half written on the target.
pub(super) fn left_behind(plan: &MovePlan, step: Step) -> Option<String> {
    let tree = plan.worktree.display();
    match step {
        Step::PushCommits => Some(format!(
            "branch {} or worktree {tree} may be half made",
            plan.branch
        )),
        Step::WorktreeSync => Some(format!("worktree {tree} may be half synced")),
        Step::TranscriptSync | Step::CanonDocSync => Some(format!(
            "transcript {} may be half copied",
            plan.transcript.path.display()
        )),
        Step::TargetRow => Some(format!("registry row {} may be half written", plan.name)),
        Step::ClaimsHandover => Some(format!(
            "row {} is written; claims {} may be partly handed over",
            plan.name,
            plan.claims.join(", ")
        )),
        Step::Resume | Step::Verify => Some(format!(
            "row {} and worktree {tree} are written; check the session there",
            plan.name
        )),
        Step::Preflight | Step::StopSource | Step::Retire => None,
    }
}

/// The word `adopt --row` takes: the carried row, quoted for the remote shell.
pub(super) fn adopt_remote(plan: &MovePlan) -> String {
    format!(
        "fno agent registry adopt {} --row {}",
        sh_quote(&plan.session_id),
        sh_quote(&plan.row_json)
    )
}
