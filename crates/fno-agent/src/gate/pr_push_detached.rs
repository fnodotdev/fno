//! The `git push` leg of the guarded push, run as a detached child.
//!
//! A worker that ends its turn kills every process the turn started. A push
//! that dies there leaves a commit local while the worker and its lead both
//! believe it reached the PR. The checks before the push stay in the caller.
//! This module only moves the final `git push` out of the caller's process
//! tree: the child leads its own session, runs the push under the same bound,
//! writes one result file the caller reads, emits one `pr_push_result` row,
//! and mails the session when the caller died before it could read the result.

use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The door name `fno-agent` routes to [`run_child`].
pub const DOOR: &str = "pr-push-detached";

/// Slack past the push bound for the child to start and write its result.
const RESULT_GRACE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);

/// What the caller learns from a detached push.
pub(crate) enum Detach {
    /// Git ran and exited; `ok` is whether it exited 0.
    Ran { ok: bool, stderr: String },
    /// No verdict came back; the remote tip decides whether it landed.
    Lost(String),
}

/// The result file the child writes and the caller reads.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct ChildResult {
    ok: bool,
    stderr: String,
    error: Option<String>,
}

/// What the detached child needs to run, report and notify.
pub(crate) struct Detached<'a> {
    pub git_bin: &'a str,
    pub fno_bin: &'a str,
    pub cwd: &'a Path,
    pub stamps_dir: &'a Path,
    pub branch: &'a str,
    /// The sha the push sends; empty means the child reads `HEAD`.
    pub sha: &'a str,
}

/// Run `git <args>` in a detached child under `timeout`. `None` means no
/// child could start (a test binary, a spawn failure), so the caller runs the
/// push inline.
pub(crate) fn run(d: &Detached<'_>, args: &[&str], timeout: Duration) -> Option<Detach> {
    if !can_detach() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let result = d
        .stamps_dir
        .join(format!("push-result-{}.json", std::process::id()));
    if std::fs::create_dir_all(d.stamps_dir).is_err() {
        return None;
    }
    // A leftover file from a dead run of this pid would read as a verdict.
    std::fs::remove_file(&result).ok();
    let mut argv: Vec<String> = vec![
        DOOR.into(),
        result.display().to_string(),
        std::process::id().to_string(),
        d.git_bin.into(),
        d.fno_bin.into(),
        d.cwd.display().to_string(),
        timeout.as_secs().max(1).to_string(),
        d.branch.into(),
        d.sha.into(),
        "--".into(),
    ];
    argv.extend(args.iter().map(|a| a.to_string()));
    if !spawn(&exe, &argv) {
        return None;
    }
    Some(wait_for(&result, timeout + RESULT_GRACE))
}

/// Only the installed `fno-agent` answers the door. A test binary has no such
/// command, so it pushes inline.
fn can_detach() -> bool {
    !cfg!(test)
        && std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s == "fno-agent"))
            .unwrap_or(false)
}

fn spawn(exe: &Path, argv: &[String]) -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid() is async-signal-safe and takes no arguments; it runs in
    // the child after fork, before exec. The child then survives the death of
    // the caller's session or process group.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    cmd.spawn().is_ok()
}

fn wait_for(result: &Path, bound: Duration) -> Detach {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(result) {
            if let Ok(row) = serde_json::from_str::<ChildResult>(&text) {
                std::fs::remove_file(result).ok();
                return match row.error {
                    Some(e) => Detach::Lost(e),
                    None => Detach::Ran {
                        ok: row.ok,
                        stderr: row.stderr,
                    },
                };
            }
        }
        if start.elapsed() >= bound {
            return Detach::Lost("the detached push gave no result in time".into());
        }
        std::thread::sleep(POLL);
    }
}

/// The detached child. `argv` is `<result> <parent pid> <git> <fno> <cwd>
/// <timeout secs> <branch> <sha> -- <git args...>`.
pub fn run_child(argv: &[String]) -> i32 {
    let Some(sep) = argv.iter().position(|a| a == "--") else {
        return 4;
    };
    let (head, tail) = argv.split_at(sep);
    let [result, parent, git, fno, cwd, secs, branch, sha] = head else {
        return 4;
    };
    let cwd = PathBuf::from(cwd);
    let parent: i32 = parent.parse().unwrap_or(0);
    let timeout = Duration::from_secs(secs.parse().unwrap_or(300));
    let git_args: Vec<&str> = tail.iter().skip(1).map(String::as_str).collect();
    let outcome = crate::pr_push::run_labeled("pr-push", git, &git_args, &cwd, timeout);
    // Read the parent before the result file lands: a live parent reads it
    // and exits, which would make this child look orphaned.
    // SAFETY: getppid() takes no arguments and cannot fail.
    let orphaned = unsafe { libc::getppid() } != parent;
    let (ok, err) = match &outcome {
        Ok((ok, _, err)) => (*ok, err.trim().to_string()),
        Err(e) => (false, e.clone()),
    };
    let row = match &outcome {
        Ok((ok, _, err)) => ChildResult {
            ok: *ok,
            stderr: err.clone(),
            error: None,
        },
        Err(e) => ChildResult {
            error: Some(e.clone()),
            ..ChildResult::default()
        },
    };
    if let Err(e) = std::fs::write(result, serde_json::to_string(&row).unwrap_or_default()) {
        eprintln!("pr-push: the result file did not land ({e})");
    }
    let sha = if sha.is_empty() {
        crate::pr_push::run_labeled(
            "pr-push",
            git,
            &["rev-parse", "HEAD"],
            &cwd,
            Duration::from_secs(10),
        )
        .ok()
        .filter(|(ok, _, _)| *ok)
        .map(|(_, out, _)| out.trim().to_string())
        .unwrap_or_default()
    } else {
        sha.clone()
    };
    let (session, _) = crate::claims::resolve_identity();
    emit_result(&cwd, branch, &sha, ok, &err, session.as_deref());
    if orphaned {
        if let Some(session) = session {
            mail(fno, &cwd, &session, branch, &sha, ok, &err);
        }
    }
    0
}

fn emit_result(cwd: &Path, branch: &str, sha: &str, ok: bool, err: &str, session: Option<&str>) {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return;
    };
    let row = json!({
        "branch": branch,
        "sha": sha,
        "cwd": cwd.to_string_lossy(),
        "ok": ok,
        "error": err,
        "session_id": session,
    });
    if let Err(e) =
        crate::events::EventEmitter::new(crate::daemon::global_events_path(&home), "rust")
            .emit("pr_push_result", &row)
    {
        eprintln!("pr-push: the pr_push_result row did not land ({e})");
    }
}

fn mail(fno: &str, cwd: &Path, session: &str, branch: &str, sha: &str, ok: bool, err: &str) {
    let short: String = sha.chars().take(12).collect();
    let text = if ok {
        format!(
            "pr-push: commit {short} landed on {branch}. Your turn ended before the push reported."
        )
    } else {
        format!(
            "pr-push: commit {short} did NOT reach {branch}: {}. Run `fno do pr push` again.",
            if err.is_empty() {
                "the push failed"
            } else {
                err
            }
        )
    };
    let sent = crate::loopcheck::bounded_read(
        fno.as_ref(),
        &[
            "agents",
            "mail",
            "send",
            "--from-name",
            "pr-push",
            "--origin",
            "scheduler",
            session,
            &text,
        ],
        cwd,
        "pr-push-mail",
        Duration::from_secs(30),
    );
    if sent.is_err() {
        eprintln!("pr-push: the mail to {session} did not send");
    }
}
