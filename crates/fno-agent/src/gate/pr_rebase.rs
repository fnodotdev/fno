//! `fno-agent pr-rebase` -- two-phase rebase with the conflict-delegation
//! protocol, ported from the Python `fno.pr._rebase` (which this replaces;
//! new code lands in crates, never cli/src/fno). The exit-code contract is
//! load-bearing for skill orchestration (a caller dispatches the
//! conflict-resolver agent on exit 42, then calls back `--continue`), so it
//! is preserved verbatim:
//!
//! PHASE A (default): fetch + rebase onto BASE.
//!     0  -> status "clean"          (no conflicts)
//!     1  -> status "failed"         (conflict_resolution=fail or non-conflict error)
//!           status "refused"        (guardrails blocked auto-resolve)
//!           status "fetch_failed"   (git fetch failed)
//!     2  -> status "dirty"          (working tree has uncommitted changes)
//!           status "status_read_failed" (git status could not be read)
//!     3  -> status "refused"        (called from main/master/develop/dev, or
//!           the branch read failed)
//!     42 -> status "needs_resolver" (guardrails passed; caller invokes the agent)
//!
//! PHASE B (`--continue`): assume the agent staged + committed resolutions.
//!     0  -> status "resolved"
//!     42 -> status "needs_resolver" (more conflicts)
//!     1  -> status "failed"
//!
//! Output: one JSON line on stdout; all git output + human messages go to
//! stderr so stdout stays clean for the caller to parse.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Protected branches the command refuses to rebase (exit 3).
const PROTECTED: [&str; 4] = ["main", "master", "develop", "dev"];

/// Environment for git calls with a NON-INTERACTIVE editor: `git rebase
/// --continue` finalises the current patch by committing the staged
/// resolution, and with the default editor it blocks waiting for the commit
/// message. Forcing both editors to a no-op makes git reuse the prefilled
/// message non-interactively.
fn git_env(cmd: &mut std::process::Command) {
    cmd.env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true");
}

/// Run git; when `echo`, pipe its stdout+stderr to the caller's stderr (the
/// bash `1>&2` idiom) so the JSON line on stdout stays clean. A spawn failure
/// means git itself is missing and reads as [`GIT_MISSING`].
fn run_git(
    git_bin: &str,
    args: &[&str],
    cwd: &Path,
    echo: bool,
) -> Result<(i32, String, String), String> {
    let mut cmd = fno_proto::git::tool_in(git_bin, args, cwd);
    git_env(&mut cmd);
    match cmd.output_bounded(LOCAL_SECS) {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            if echo {
                if !stdout.is_empty() {
                    eprint!("{stdout}");
                }
                if !stderr.is_empty() {
                    eprint!("{stderr}");
                }
            }
            Ok((out.status.code().unwrap_or(1), stdout, stderr))
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            Err(format!("git {}: {e}", args.join(" ")))
        }
        Err(e) => Err(format!("git spawn failed: {e}")),
    }
}

/// Currently-conflicting paths: `git diff --name-only --diff-filter=U`.
pub(crate) fn conflict_files(git_bin: &str, cwd: &Path) -> Vec<String> {
    let (_, out, _) = match run_git(
        git_bin,
        &["diff", "--name-only", "--diff-filter=U"],
        cwd,
        false,
    ) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    out.lines()
        .filter(|l| !l.trim().is_empty())
        .map(String::from)
        .collect()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Count `<<<<<<< ` lines in a file (bash `grep -c '^<<<<<<< '`).
fn count_conflict_markers(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|body| body.lines().filter(|l| l.starts_with("<<<<<<< ")).count())
        .unwrap_or(0)
}

/// Port of the bash `check_guardrails`. Returns `None` when every file is
/// safe to auto-resolve, else the refused `(reason, files)`. The LAST refused
/// reason wins, matching the bash, which overwrites `refuse_reason` per file.
pub(crate) fn check_guardrails(
    conflict_files: &[String],
    cwd: &Path,
) -> Option<(String, Vec<String>)> {
    let mut refused: Vec<String> = Vec::new();
    let mut reason = String::new();
    for f in conflict_files {
        // Migration files.
        if f.contains("/migrations/")
            || f.starts_with("migrations/")
            || f == "schema.prisma"
            || f.ends_with("/schema.prisma")
            || f.starts_with("supabase/migrations/")
            || f.contains("/supabase/migrations/")
            || (f.ends_with(".sql") && f.contains("migration"))
        {
            refused.push(f.clone());
            reason = "migration file in conflict".to_string();
            continue;
        }
        // Secret / env files.
        if f == ".env"
            || f.starts_with(".env.")
            || f.contains(".env.")
            || f.contains("/secrets/")
            || f.starts_with("secrets/")
            || f.contains("/config/secrets/")
        {
            refused.push(f.clone());
            reason = "secret or env file in conflict".to_string();
            continue;
        }
        // Lock files and git config files (by basename).
        let base = basename(f);
        if matches!(
            base,
            "package-lock.json"
                | "yarn.lock"
                | "Cargo.lock"
                | "Gemfile.lock"
                | "uv.lock"
                | "poetry.lock"
        ) {
            refused.push(f.clone());
            reason = "lock file in conflict - hand-resolution required".to_string();
            continue;
        }
        if matches!(base, ".gitattributes" | ".gitignore") {
            refused.push(f.clone());
            reason = "git config file in conflict".to_string();
            continue;
        }
        // Mass conflicts: more than 3 conflict markers in a single file.
        let marker_count = count_conflict_markers(&cwd.join(f));
        if marker_count > 3 {
            refused.push(f.clone());
            reason = format!(
                "mass conflicts ({marker_count} hunks) in {f} - design problem, not merge problem"
            );
        }
    }
    if refused.is_empty() {
        None
    } else {
        Some((reason, refused))
    }
}

fn needs_resolver_extra(git_bin: &str, conflict_files: &[String], cwd: &Path) -> Value {
    let diff = run_git(git_bin, &["diff", "--cc"], cwd, false)
        .map(|(_, out, _)| out)
        .unwrap_or_default();
    let preview: Vec<&str> = diff.lines().take(200).collect();
    json!({
        "files": conflict_files,
        "diff_preview": preview.join("\n"),
    })
}

/// Resolve `config.auto_merge.conflict_resolution` ("opus"|"fail"); unreadable
/// settings read as the bash default "opus" (auto-resolve attempted).
fn conflict_resolution(repo: &Path) -> String {
    crate::agents_config::config_lookup(repo, &["auto_merge", "conflict_resolution"])
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "opus".to_string())
}

/// PHASE B (`--continue`): resume from git's native in-progress rebase state.
///
/// Conflicts are checked BEFORE the exit code: in a multi-commit rebase
/// `git rebase --continue` exits non-zero (1) when it pauses on NEW conflicts
/// in a SUBSEQUENT commit, so gating the needs_resolver path on `rc == 0`
/// would misreport "more conflicts remain" as a hard failure and break the
/// caller's resolve-loop.
fn phase_b_continue(base: &str, cwd: &Path, git_bin: &str) -> (i32, Value) {
    eprintln!("Running git rebase --continue...");
    let rc = run_git(git_bin, &["rebase", "--continue"], cwd, true)
        .map(|(c, _, _)| c)
        .unwrap_or(1);
    let conflicts = conflict_files(git_bin, cwd);
    if !conflicts.is_empty() {
        if let Some((reason, files)) = check_guardrails(&conflicts, cwd) {
            eprintln!("Guardrails refused during --continue phase");
            let v = json!({"status": "refused", "base": base, "reason": reason, "files": files});
            let _ = run_git(git_bin, &["rebase", "--abort"], cwd, true);
            return (1, v);
        }
        let extra = needs_resolver_extra(git_bin, &conflicts, cwd);
        let mut v = json!({"status": "needs_resolver", "base": base});
        if let (Some(obj), Some(files), Some(prev)) = (
            v.as_object_mut(),
            extra.get("files"),
            extra.get("diff_preview"),
        ) {
            obj.insert("files".into(), files.clone());
            obj.insert("diff_preview".into(), prev.clone());
        }
        return (42, v);
    }
    if rc == 0 {
        let commits: Vec<String> =
            run_git(git_bin, &["log", "--oneline", "--not", base], cwd, false)
                .map(|(_, out, _)| {
                    out.lines()
                        .filter(|l| !l.trim().is_empty())
                        .take(20)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
        return (
            0,
            json!({"status": "resolved", "base": base, "resolution_commits": commits}),
        );
    }
    (
        1,
        json!({"status": "failed", "base": base, "reason": "git rebase --continue failed"}),
    )
}

/// Initial rebase onto `base`.
pub(crate) fn phase_a(base: &str, cwd: &Path, git_bin: &str) -> (i32, Value) {
    // (1) Refuse on protected branches. A branch read that fails leaves the
    // name unknown, so it refuses too: an unread name is never pushable.
    // The read is `branch --show-current`: a tag named like the branch
    // makes `--abbrev-ref` answer `heads/<name>`, and that name misses
    // the list.
    let curr = match run_git(git_bin, &["branch", "--show-current"], cwd, false) {
        Ok((0, out, _)) => out.trim().to_string(),
        Ok((_, _, stderr)) | Err(stderr) => {
            let stderr = stderr.trim();
            eprintln!("Error: git branch read failed ({stderr}); refusing");
            return (
                3,
                json!({"status": "refused", "base": base, "reason": format!("git branch read failed ({stderr})")}),
            );
        }
    };
    // A read that exits 0 and prints no name (a detached HEAD) is no name.
    if curr.is_empty() {
        eprintln!("Error: git branch read failed (empty branch name); refusing");
        return (
            3,
            json!({"status": "refused", "base": base, "reason": "git branch read failed (empty branch name)"}),
        );
    }
    if PROTECTED.contains(&curr.as_str()) {
        eprintln!("Error: refusing to rebase on protected branch '{curr}'");
        return (
            3,
            json!({"status": "refused", "base": base, "reason": format!("on protected branch '{curr}'")}),
        );
    }

    // (2) Tree guard. A status read that fails is named, never read as
    // uncommitted changes: the caller must know the tree could not be read.
    let status = match run_git(git_bin, &["status", "--porcelain"], cwd, false) {
        Ok((0, out, _)) => out.trim().to_string(),
        Ok((_, _, stderr)) | Err(stderr) => {
            let stderr = stderr.trim();
            eprintln!("Error: git status failed ({stderr})");
            return (
                2,
                json!({"status": "status_read_failed", "base": base, "reason": format!("git status failed ({stderr})")}),
            );
        }
    };
    if !status.is_empty() {
        eprintln!("Error: working tree has uncommitted changes");
        return (
            2,
            json!({"status": "dirty", "base": base, "reason": "working tree has uncommitted changes"}),
        );
    }

    // (3) Attempt the rebase. The fetch already happened (phase A's own, or
    // the caller's, as in pr-push); a rebase against a stale origin is the
    // caller's choice to have made, never this function's.
    let rc = run_git(git_bin, &["rebase", base], cwd, true)
        .map(|(c, _, _)| c)
        .unwrap_or(1);
    if rc == 0 {
        return (0, json!({"status": "clean", "base": base}));
    }

    // (4) Collect conflicts.
    let conflicts = conflict_files(git_bin, cwd);
    if conflicts.is_empty() {
        let _ = run_git(git_bin, &["rebase", "--abort"], cwd, true);
        return (
            1,
            json!({"status": "failed", "base": base, "reason": "rebase failed (non-conflict error)"}),
        );
    }

    // (5) conflict_resolution policy.
    if conflict_resolution(cwd) == "fail" {
        let _ = run_git(git_bin, &["rebase", "--abort"], cwd, true);
        eprintln!("conflict_resolution=fail; aborting rebase");
        return (
            1,
            json!({
                "status": "failed",
                "base": base,
                "reason": "conflicts detected, conflict_resolution=fail",
                "files": conflicts,
            }),
        );
    }

    // (6) Guardrails.
    if let Some((reason, files)) = check_guardrails(&conflicts, cwd) {
        eprintln!("Guardrails refused auto-resolution");
        let v = json!({"status": "refused", "base": base, "reason": reason, "files": files});
        let _ = run_git(git_bin, &["rebase", "--abort"], cwd, true);
        return (1, v);
    }

    // (7) Guardrails passed - leave the rebase in-progress for the agent.
    eprintln!("Conflicts detected; guardrails passed. Caller must invoke conflict-resolver agent.");
    let extra = needs_resolver_extra(git_bin, &conflicts, cwd);
    let mut v = json!({"status": "needs_resolver", "base": base});
    if let (Some(obj), Some(files), Some(prev)) = (
        v.as_object_mut(),
        extra.get("files"),
        extra.get("diff_preview"),
    ) {
        obj.insert("files".into(), files.clone());
        obj.insert("diff_preview".into(), prev.clone());
    }
    (42, v)
}

/// Fetch origin, fail loudly so nobody rebases against a stale origin.
/// Separate from [`phase_a`] so `pr-push` fetches ONCE and still measures
/// `behind` against the fresh `origin/main` before rebasing; bare `pr-rebase`
/// runs fetch + phase_a, exactly the old Python sequence.
pub(crate) fn fetch_origin(cwd: &Path, git_bin: &str) -> Result<(), String> {
    match run_git(git_bin, &["fetch", "origin", "--quiet"], cwd, false) {
        Ok((0, _, _)) => Ok(()),
        Ok((_, _, ferr)) => {
            let first = ferr.lines().next().unwrap_or("").to_string();
            Err(first)
        }
        Err(e) => Err(e),
    }
}

/// The full PHASE A: fetch, then rebase. Bare `pr-rebase` entry path.
fn phase_a_full(base: &str, cwd: &Path, git_bin: &str) -> (i32, Value) {
    if let Err(first) = fetch_origin(cwd, git_bin) {
        return (
            1,
            json!({"status": "fetch_failed", "base": base, "reason": first}),
        );
    }
    phase_a(base, cwd, git_bin)
}

/// Entry point. Parses `--base=` / `--continue` plus the test seams
/// `--cwd` / `--git-bin`, runs the phase, prints the one JSON line.
pub fn run_rebase(argv: &[String]) -> i32 {
    let mut base = "origin/main".to_string();
    let mut phase_continue = false;
    let mut cwd: PathBuf = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut git_bin = "git".to_string();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if let Some(rest) = arg.strip_prefix("--base=") {
            base = rest.to_string();
        } else if arg == "--continue" {
            phase_continue = true;
        } else if arg == "--cwd" {
            if let Some(v) = argv.get(i + 1) {
                cwd = PathBuf::from(v);
                i += 1;
            }
        } else if arg == "--git-bin" {
            if let Some(v) = argv.get(i + 1) {
                git_bin = v.clone();
                i += 1;
            }
        }
        i += 1;
    }
    let (rc, v) = if phase_continue {
        phase_b_continue(&base, &cwd, &git_bin)
    } else {
        phase_a_full(&base, &cwd, &git_bin)
    };
    println!("{v}");
    if rc == 0 {
        // Advisory-only nudge: a hand-rebase is a common stale-base escape
        // the loop should have caught. This never emits on its own.
        eprintln!(
            "note: if this rebase resolved a stale base the loop should have \
             caught, tag it: fno doctor event gate-escape stale-base --detail \"hand-rebase\""
        );
    }
    rc
}

#[cfg(test)]
#[path = "pr_rebase_tests.rs"]
pub(crate) mod tests;
