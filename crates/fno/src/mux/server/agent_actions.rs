//! Off-loop shell-outs for sideline row gestures: the core loop hands each
//! gesture to `fno-agent` as a bounded, fail-open subprocess and reports the
//! outcome as a notice.

use crate::harness::{AsHarness, Harness};
use std::time::Duration;

use super::{first_line_or, fno_bin, ResumeOutcome};
use crate::spawn_journal::{HeldWorker, ReentrySpawnRequest, ReentryVerdict};
use crate::tree::{Rect, TabId};

/// The reentry refused exit, mirrored (crates/fno never links fno-agent);
/// twin of `reentry::REENTRY_REFUSED_EXIT`.
const REENTRY_REFUSED_EXIT: i32 = 3;

/// Stamp the child command only; the server's environment also reaches pane
/// shells, so it must not inherit the mux caller marker.
pub(super) fn mux_command(bin: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    let mut command = crate::process_admission::tokio_command(bin);
    command.env(crate::serve::mail_door::CALLER_KIND_ENV, "mux");
    command
}

use crate::process_admission::spawn_failure;

/// The one line a start at a provider's peak hours posts; the start runs.
pub(super) fn peak_notice(until: &str) -> String {
    format!("provider is at peak hours until {until}; resuming anyway")
}

/// The stderr lines of `fno-agent resume-argv` that are for the person: its
/// refusals and its hook check. Others, such as the debug log path, are not.
fn person_lines(stderr: &str) -> impl Iterator<Item = String> + '_ {
    stderr
        .lines()
        .filter(|line| line.starts_with("resume-argv: ") || line.starts_with("hook check: "))
        .map(|line| line.chars().filter(|c| !c.is_control()).collect())
}

/// What a resume that goes on tells the person: the peak hours, and what the
/// resume door said, such as hooks it could not check.
pub(super) fn resume_notice(peak_until: Option<&str>, stderr: &str) -> Option<String> {
    peak_until
        .map(peak_notice)
        .into_iter()
        .chain(person_lines(stderr))
        .reduce(|all, line| format!("{all}; {line}"))
}

/// Why the resume door did not answer with an argv.
pub(super) fn resume_failure(stderr: &str, fallback: &str) -> String {
    person_lines(stderr)
        .next()
        .unwrap_or_else(|| first_line_or(stderr, fallback))
}

/// Why `run_resume_argv` failed. The split is load-bearing: the mux
/// gesture fail-opens to the declared-form render ONLY on `Unavailable`; a
/// `Refused` line names the door that restores the route and spawns nothing.
pub(super) enum ResumeArgvError {
    /// The door refuses by name - a routed codex row whose route cannot ride
    /// an argv-only pane spawn. Never fail-open.
    Refused(String),
    /// The command is missing, timed out, or answered malformed. Fail-open to
    /// the declared form, flagged degraded, as before.
    Unavailable(String),
}

/// Shell `fno-agent resume-argv <harness> <sid> --cwd <dir> [--cd]
/// --json` OFF the core loop, bounded like `run_reentry_plan`. The one
/// implementation of the codex resume argv the gestures consume - this
/// server never rebuilds it. Every failure shape (timeout, missing binary,
/// unparseable JSON) is a typed `Unavailable` the caller fail-opens to the
/// declared-form render; exit 3 from the command is a `Refused`: the
/// reason names the restoring door, and nothing spawns. The answer is the argv
/// and what the person must read about it.
pub(super) async fn run_resume_argv(
    harness: &str,
    session_id: &str,
    grant_cwd: &str,
    pin_cd: bool,
) -> Result<(Vec<String>, Option<String>), ResumeArgvError> {
    const ARGV_TIMEOUT: Duration = Duration::from_secs(20);
    let refused = |o: &std::process::Output| {
        ResumeArgvError::Refused(resume_failure(
            &String::from_utf8_lossy(&o.stderr),
            "resume argv: the codex route cannot ride this door; \
             resume it with `fno agent session resume <row>`",
        ))
    };
    let mut command = mux_command(crate::digest_overlay::fno_agent_bin());
    command.args([
        "resume-argv",
        harness,
        session_id,
        "--cwd",
        grant_cwd,
        "--json",
    ]);
    if pin_cd {
        command.arg("--cd");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(ARGV_TIMEOUT, fut).await {
        Err(_) => Err(ResumeArgvError::Unavailable(format!(
            "resume argv for {harness}: timed out"
        ))),
        Ok(Err(_)) => Err(ResumeArgvError::Unavailable(format!(
            "resume argv for {harness}: fno-agent unavailable"
        ))),
        Ok(Ok(o)) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|e| {
                ResumeArgvError::Unavailable(format!("resume argv for {harness}: {e}"))
            })?;
            let argv: Vec<String> = v
                .get("argv")
                .and_then(|a| a.as_array())
                .ok_or_else(|| {
                    ResumeArgvError::Unavailable(format!(
                        "resume argv for {harness}: no argv in reply"
                    ))
                })?
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            if argv.is_empty() {
                return Err(ResumeArgvError::Unavailable(format!(
                    "resume argv for {harness}: empty argv"
                )));
            }
            let peak = crate::spawn_journal::peak_until(&v);
            let stderr = String::from_utf8_lossy(&o.stderr);
            Ok((argv, resume_notice(peak.as_deref(), &stderr)))
        }
        Ok(Ok(o)) if o.status.code() == Some(REENTRY_REFUSED_EXIT) => Err(refused(&o)),
        Ok(Ok(o)) => Err(ResumeArgvError::Unavailable(resume_failure(
            &String::from_utf8_lossy(&o.stderr),
            &format!("resume argv for {harness}: refused"),
        ))),
    }
}

/// Shell `fno-agent <command> <name>` for a sideline lifecycle gesture,
/// bounded + fail-open (the `run_dispatch_one` idiom): a short outcome notice,
/// never a wedge. The registry poll owns the row's truth, so a lost/failed
/// notice degrades to "the row updates a beat later or stays put", not a silent
/// mutation. `command` is always a fixed literal; the argv is never a shell string.
/// The raw outcome of one `fno-agent <command> <name>` lifecycle shell. The
/// captured output rides along so a caller composing several commands into one
/// notice can quote what the daemon actually said.
struct AgentCommandResult {
    ok: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
    /// The spawn itself failed (binary missing, denied, admission refused);
    /// the stderr field holds the `spawn_failure` text the renderer quotes.
    unavailable: bool,
}

async fn run_agent_command(
    command_name: &str,
    name: &str,
    timeout: Duration,
) -> AgentCommandResult {
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command
        .args([command_name, name])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(timeout, fut).await {
        Err(_) => AgentCommandResult {
            ok: false,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
            unavailable: false,
        },
        Ok(Err(e)) => AgentCommandResult {
            ok: false,
            stdout: String::new(),
            stderr: spawn_failure(command_name, &bin, &e),
            timed_out: false,
            unavailable: true,
        },
        Ok(Ok(out)) => AgentCommandResult {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            timed_out: false,
            unavailable: false,
        },
    }
}

/// The one-command notice text. Failure now quotes the daemon's reason instead
/// of a bare "failed": a refusal that names itself is the difference between
/// a row the operator can act on and one they press `x` at again blindly.
fn render_agent_command(command: &str, name: &str, r: &AgentCommandResult) -> String {
    let past = if command == "stop" {
        "stopped"
    } else {
        "removed"
    };
    if r.timed_out {
        return format!("{command} {name}: timed out");
    }
    if r.unavailable {
        return format!("{command} {name}: {}", r.stderr.trim());
    }
    if r.ok {
        return format!("{past} {name}");
    }
    match r.stderr.trim() {
        "" => format!("{command} {name}: failed"),
        reason => format!("{command} {name}: failed: {reason}"),
    }
}

#[cfg(feature = "web")]
pub(crate) async fn stop_remote(name: &str) -> crate::proto::session_link::ActReply {
    use crate::proto::session_link::{ActReceipt, ActReply};
    let result = run_agent_command("stop", name, Duration::from_secs(20)).await;
    if result.ok {
        ActReply::Done {
            receipt: ActReceipt::Stopped(name.to_owned()),
        }
    } else if result.timed_out || result.unavailable {
        ActReply::Unknown
    } else {
        ActReply::Refused {
            reason: render_agent_command("stop", name, &result),
        }
    }
}

pub(super) async fn run_agent_action(command: &str, name: &str) -> String {
    render_agent_command(
        command,
        name,
        &run_agent_command(command, name, Duration::from_secs(20)).await,
    )
}

/// Shell `fno agent session peek <name> -n 20` for the sideline peek overlay,
/// bounded + fail-open: the captured lines (stdout, else stderr, else a
/// synthesized one-liner) become the overlay body verbatim. `fno agent session peek`
/// reads the peer's on-disk transcript, so it works on a suspended/watch-only
/// worker without spawning anything; it is read-only (never writes what the peer
/// reads). Every failure path yields a visible body line, never an empty result:
/// the overlay renders whatever comes back and never closes on a fetch error
/// (AC1-ERR, AC2-FR). `name` was resolved from the client's own `Layout`; the
/// argv is never a shell string, so the value can only be `peek`'s positional.
pub(super) async fn run_agent_peek(name: &str) -> Vec<String> {
    // A transcript read crosses a subprocess (disk tail); a hung read (locked
    // file, dead NFS) is killed at the timeout and surfaces a timeout line
    // rather than wedging the overlay on "loading…" forever.
    const PEEK_TIMEOUT: Duration = Duration::from_secs(5);
    const PEEK_LINES: &str = "20";
    let bin = fno_bin();
    let mut command = crate::process_admission::tokio_command(&bin);
    command
        .args(["agent", "session", "peek", name, "-n", PEEK_LINES])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    let body = match tokio::time::timeout(PEEK_TIMEOUT, fut).await {
        Err(_) => format!("peek timed out ({}s)", PEEK_TIMEOUT.as_secs()),
        Ok(Err(e)) => spawn_failure("peek", &bin, &e),
        Ok(Ok(o)) => {
            // Exit 13 (unknown peer) / exit 1 (no reader) print their reason to
            // stderr; a clean read prints the transcript (or "no activity yet")
            // to stdout. Prefer stdout when non-empty, else stderr, so an error
            // reason is never dropped for a blank body.
            let out = String::from_utf8_lossy(&o.stdout);
            if out.trim().is_empty() {
                let err = String::from_utf8_lossy(&o.stderr);
                if err.trim().is_empty() {
                    "no activity yet".to_string()
                } else {
                    err.into_owned()
                }
            } else {
                out.into_owned()
            }
        }
    };
    body.lines().map(str::to_string).collect()
}

/// Shell `claude <command> <attach_id>` for an external lifecycle action:
/// `stop` preserves the conversation, `rm` deletes the session + worktree
/// (Domain Pitfall 2 - they are not interchangeable). Bounded + argv-safe (the
/// id is 8-hex validated at load, never a shell string). Returns `(ok, reason)`:
/// the caller's `complete_external` maps `ok` to stopped/removed vs failed.
pub(super) async fn run_claude_lifecycle(
    command: &'static str,
    attach_id: &str,
    config_dir: Option<std::path::PathBuf>,
) -> (bool, Option<String>) {
    run_claude_lifecycle_with(
        std::path::Path::new("claude"),
        command,
        attach_id,
        config_dir,
    )
    .await
}

async fn run_claude_lifecycle_with(
    bin: &std::path::Path,
    command: &'static str,
    attach_id: &str,
    config_dir: Option<std::path::PathBuf>,
) -> (bool, Option<String>) {
    const CLAUDE_TIMEOUT: Duration = Duration::from_secs(20);
    let mut cmd = crate::process_admission::tokio_command(bin);
    cmd.args([command, attach_id]);
    // Route the lifecycle action at the row's own daemon: an isolated
    // account lives in its own CLAUDE_CONFIG_DIR, so a bare `claude stop|rm`
    // under the default dir would miss it or hit a colliding id (codex P1).
    if let Some(dir) = config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_status(&mut cmd);
    match tokio::time::timeout(CLAUDE_TIMEOUT, fut).await {
        Err(_) => (false, Some(format!("{command} timed out"))),
        Ok(Err(e)) => (
            false,
            Some(spawn_failure(&format!("{command} {attach_id}"), bin, &e)),
        ),
        Ok(Ok(status)) if status.success() => (true, None),
        Ok(Ok(_)) => (false, Some(format!("{command} failed"))),
    }
}

/// Shell the per-harness resume door, which owns the route and any race-time
/// refusal. Its receipt is the useful notice; keep the longer bound for the
/// claude background-resume confirmation poll.
pub(super) async fn run_resume(name: &str) -> String {
    let result = run_agent_command("resume", name, Duration::from_secs(60)).await;
    render_resume_notice(name, &result)
}

fn resume_output_line(output: &str, last: bool) -> Option<String> {
    let mut lines = output.lines().filter_map(|line| {
        let clean: String = line.chars().filter(|c| !c.is_control()).collect();
        (!clean.trim().is_empty()).then_some(clean)
    });
    if last {
        lines.last()
    } else {
        lines.next()
    }
}

fn render_resume_notice(name: &str, result: &AgentCommandResult) -> String {
    if result.timed_out {
        return format!("resume {name}: timed out");
    }
    if result.unavailable {
        return format!("resume {name}: {}", result.stderr.trim());
    }
    if result.ok {
        return resume_output_line(&result.stdout, true)
            .or_else(|| resume_output_line(&result.stderr, true))
            .unwrap_or_else(|| format!("resumed {name}"));
    }
    resume_output_line(&result.stderr, false)
        .or_else(|| resume_output_line(&result.stdout, false))
        .unwrap_or_else(|| format!("resume {name}: failed"))
}

/// The daemon's own last non-empty stdout line, for notices that quote the
/// verdict verbatim - "claude row already absent" is the fact that unstuck
/// the operator when the CLI did this by hand. One extraction shared by
/// every rm-quoting notice builder, so they cannot drift.
fn daemon_verdict(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The remove leg: rm alone. Since law d-81c6da7e the daemon's rm
/// ends a live row's process itself, so the gesture never composes a stop.
pub(super) async fn run_remove(name: &str) -> String {
    let rm = run_agent_command("rm", name, Duration::from_secs(20)).await;
    measure_remove_notice(name, &rm)
}

/// Pure; the testable half of [`run_remove`]. Both notice shapes
/// name the row, so the client's row stamp resolves against the notice.
fn measure_remove_notice(name: &str, rm: &AgentCommandResult) -> String {
    if !rm.ok {
        return render_agent_command("rm", name, rm);
    }
    match daemon_verdict(&rm.stdout) {
        Some(v) => format!("removed {name} ({v})"),
        None => render_agent_command("rm", name, rm),
    }
}

/// Map `fno-agent reap --json` stdout to the `reaped N` notice. The command
/// exited zero, so the reap ran; unparseable output still reports a success
/// with an unknown count rather than a false failure (the row-vanish is the
/// authoritative truth, this notice is advisory).
fn reap_notice(stdout: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        Ok(v) => match v.get("reaped").and_then(|r| r.as_array()) {
            Some(arr) => format!("reaped {}", arr.len()),
            None => "reaped 0".to_string(),
        },
        Err(_) => "reap: done".to_string(),
    }
}

/// Shell `fno-agent reap --json` once for the bulk-reap gesture,
/// bounded + fail-open like [`run_agent_action`]: on success parse the `reaped`
/// array length into a visible `reaped N` count (zero is a successful `reaped
/// 0`), else a bounded failure notice. The argv is a fixed literal.
pub(super) async fn run_reap() -> String {
    const REAP_TIMEOUT: Duration = Duration::from_secs(20);
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command
        // --no-mux keeps this gesture on its registry-row contract:
        // the 20s bound kills only the direct child, so a mux tab sweep that
        // outlives it would keep closing visible tabs detached. That half
        // needs the operator command, which has no fixed bound.
        .args(["reap", "--json", "--no-mux"])
        // The bounded caller reads partial stderr on a timeout; the
        // env asks the sweep for its per-row progress lines. A sweep run
        // without a reader (the daemon's idle tick) stays silent.
        .env("FNO_REAP_PROGRESS", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match crate::process_admission::tokio_spawn(&mut command) {
        Ok(c) => c,
        Err(e) => return spawn_failure("reap", &bin, &e),
    };
    // Drain both pipes concurrently so a timeout can still read how
    // far the sweep got: the child's partial stderr progress names rows
    // scanned / removed / the row in flight (gc_sweep's stderr lines).
    let stdout_task = child.stdout.take().map(|mut pipe| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut pipe, &mut buf).await;
            buf
        })
    });
    let stderr_task = child.stderr.take().map(|mut pipe| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut pipe, &mut buf).await;
            buf
        })
    });
    let stdout_str = |t: Option<tokio::task::JoinHandle<Vec<u8>>>| async move {
        match t {
            Some(task) => String::from_utf8_lossy(&task.await.unwrap_or_default()).to_string(),
            None => String::new(),
        }
    };
    match tokio::time::timeout(REAP_TIMEOUT, child.wait()).await {
        Err(_) => {
            let _ = child.kill().await;
            let stderr = stdout_str(stderr_task).await;
            format!(
                "reap: timed out at 20s; {}. Retrying is safe: the sweep is per-row and a removed row stays gone.",
                reap_progress_note(&stderr)
            )
        }
        Ok(Err(_)) => "reap: unavailable".to_string(),
        Ok(Ok(status)) if status.success() => {
            let out = stdout_str(stdout_task).await;
            reap_notice(&out)
        }
        Ok(Ok(_)) => "reap: failed".to_string(),
    }
}

/// Notice formatters keep the facts they are handed: `reap_notice` maps the
/// `reaped` array to a visible count, and `spawn_failure` keeps ENOENT,
/// EACCES and an admission refusal distinguishable (kind, errno, resolved
/// executable, admission reason).
#[test]
fn notice_formatters_keep_their_facts() {
    // AC1-HP: the reaped array length is the visible count.
    assert_eq!(
        reap_notice(r#"{"reaped":["a","b","c"],"kept_dirty":[]}"#),
        "reaped 3"
    );
    // AC1-EDGE: zero candidates is a successful visible `reaped 0`, not an
    // error and not silence.
    assert_eq!(reap_notice(r#"{"reaped":[],"kept_dirty":[]}"#), "reaped 0");
    // A missing `reaped` key (schema drift) reads as zero reaped.
    assert_eq!(reap_notice(r#"{"kept_dirty":[]}"#), "reaped 0");
    // The command exited zero, so unparseable stdout still reports success (the
    // row-vanish is authoritative), never a false failure.
    assert_eq!(reap_notice("not json"), "reap: done");

    // A spawn failure must not collapse to one fixed word: the three live
    // classes stay readable in the notice.
    let bin = std::path::Path::new("/opt/fno/bin/fno-agent");
    let missing = spawn_failure(
        "re-entry plan for row",
        bin,
        &std::io::Error::from_raw_os_error(2),
    );
    let denied = spawn_failure(
        "re-entry plan for row",
        bin,
        &std::io::Error::from_raw_os_error(13),
    );
    let refused = spawn_failure(
        "re-entry plan for row",
        bin,
        &std::io::Error::other(
            "process admission refused: count=24 ceiling=23 scope=fleet reason=over-limit",
        ),
    );
    assert!(
        missing.contains("/opt/fno/bin/fno-agent")
            && missing.contains("kind NotFound")
            && missing.contains("errno Some(2)"),
        "{missing}"
    );
    assert!(
        denied.contains("kind PermissionDenied") && denied.contains("errno Some(13)"),
        "{denied}"
    );
    assert!(
        refused.contains("process admission refused: count=24 ceiling=23")
            && refused.contains("kind Other")
            && refused.contains("errno None"),
        "{refused}"
    );
    assert_ne!(missing, denied);
    assert_ne!(denied, refused);
}

/// Compress the sweep's partial stderr progress into one clause:
/// rows scanned, rows removed before the deadline, and the row in flight.
/// One line prefix (`reap: `) with a word per phase; anything unparseable
/// degrades to "no rows scanned" in the notice rather than a guessed count.
fn reap_progress_note(stderr: &str) -> String {
    let mut scanned = 0usize;
    let mut removed = 0usize;
    let mut removed_seen = false;
    let mut in_flight: Option<&str> = None;
    for line in stderr.lines() {
        if let Some(name) = line.strip_prefix("reap: scan ") {
            scanned += 1;
            in_flight = Some(name);
        } else if let Some(rest) = line.strip_prefix("reap: removed ") {
            if let Ok(n) = rest.trim().parse::<usize>() {
                removed = n;
                removed_seen = true;
            }
        } else if let Some(name) = line.strip_prefix("reap: cascade ") {
            in_flight = Some(name);
        }
    }
    if scanned == 0 && !removed_seen {
        return "no rows scanned before the deadline".to_string();
    }
    format!(
        "scanned {scanned} row(s), removed {removed} before the deadline, in flight: {}",
        in_flight.unwrap_or("none")
    )
}

/// Shell `fno-agent rename <token> --name <new>` off-loop with the same 20s
/// bound as [`run_agent_action`]. The SUCCESS notice is the command's OWN printed
/// line ("renamed <old> -> <new>", resolved under the registry lock), never a
/// caller-side reconstruction: a rename racing between resolve and shell must
/// not be reported with a label the row no longer carried. A refusal surfaces
/// stderr's first line.
pub(super) async fn run_agent_rename(token: &str, new_name: &str) -> Result<String, String> {
    const RENAME_TIMEOUT: Duration = Duration::from_secs(20);
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command
        .args(["rename", token, "--name", new_name])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(RENAME_TIMEOUT, fut).await {
        Err(_) => Err(format!("rename {token}: timed out")),
        Ok(Err(e)) => Err(spawn_failure(&format!("rename {token}"), &bin, &e)),
        Ok(Ok(out)) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let line = first_line_or(&stdout.trim(), &format!("renamed {token} -> {new_name}"));
            Ok(line.to_string())
        }
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            Err(first_line_or(&stderr, &format!("rename {token}: refused")).to_string())
        }
    }
}

/// Resolve one row's re-entry plan through the canonical resolver
/// (`fno-agent reentry-plan <name> --transition <t>`), OFF the core loop and
/// bounded. The account/route verdict is the one implementation every gesture
/// consumes - this server never rebuilds it. Every failure shape (timeout,
/// missing binary, non-zero refusal, malformed JSON, `resolved != true`) is a
/// typed `Err` the caller surfaces as a notice; no pane starts on it.
pub(super) async fn run_reentry_plan(
    name: &str,
    transition: &str,
) -> Result<ReentryVerdict, String> {
    const PLAN_TIMEOUT: Duration = Duration::from_secs(20);
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command
        .args(["reentry-plan", name, "--transition", transition])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    let started = std::time::Instant::now();
    match tokio::time::timeout(PLAN_TIMEOUT, fut).await {
        Err(_) => Err(format!("re-entry plan for {name}: timed out")),
        Ok(Err(e)) => Err(spawn_failure(
            &format!("re-entry plan for {name}"),
            &bin,
            &e,
        )),
        Ok(Ok(o)) if o.status.success() => ReentryVerdict::from_plan_json(&o.stdout)
            .map(|verdict| ReentryVerdict {
                plan_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                ..verdict
            })
            .map_err(|e| format!("{name}: {e}")),
        Ok(Ok(o)) => Err(first_line_or(
            &String::from_utf8_lossy(&o.stderr),
            &format!("re-entry plan for {name}: refused"),
        )),
    }
}

/// Sanitize peek-overlay free-text mail: strip control chars, trim,
/// refuse blank-after-sanitize and over-`MAX_MAIL_TEXT` (never truncate - a
/// silently cut instruction to a worker is worse than a visible refusal, Locked
/// Decision 7). The count is chars, matching the client's printable-ASCII cap.
pub(crate) fn sanitize_mail_text(text: &str) -> Result<String, String> {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return Err("message is empty".to_string());
    }
    if clean.chars().count() > crate::proto::MAX_MAIL_TEXT {
        return Err("message too long".to_string());
    }
    Ok(clean.to_string())
}

impl super::Core {
    /// A resume gesture's re-entry plan. A replayed gesture holds
    /// the staged verdict; otherwise the caller (a claude row only) fires the
    /// off-loop resolution and `None` tells it to stop - the verdict re-enters
    /// the gesture through `ReentryPlanReady`. The caller gates the claude
    /// check: this never runs for another harness.
    pub(super) fn resume_gesture_plan(
        &mut self,
        client_id: u64,
        row_name: &str,
        request: ReentrySpawnRequest,
    ) -> Option<ReentryVerdict> {
        if let Some(verdict) = self.reentry_verdict.take() {
            if let Some(until) = &verdict.peak_until {
                self.notice(client_id, peak_notice(until));
            }
            return Some(verdict);
        }
        self.resolve_reentry(client_id, row_name, "revive", request);
        None
    }

    /// The muse arm of the gate walk ([`super::Core::resume_one`]): an
    /// exited muse thread row has no terminal form, so the pane arms would
    /// mint a second `muse serve` on the row's own socket (sessionInUse).
    /// The revival is the resume door's MuseHostResume route - the same
    /// door the restore muse pass shells - and its verdict is the
    /// gesture's notice, delivered off-loop like every sibling arm's.
    pub(super) fn resume_muse_arm(
        &mut self,
        client_id: u64,
        row_name: Option<&str>,
        facts: &HeldWorker,
    ) -> ResumeOutcome {
        self.resume_agent(client_id, row_name.unwrap_or(&facts.name).to_string());
        ResumeOutcome::PlanPending
    }

    /// Resume a paneless row through its own harness - the
    /// `Command::ResumeAgent` arm, moved beside the gesture actions it
    /// shares the notice channel with. Catalog gate first, the same
    /// posture as AttachAgent: the name must match a surfaced row, and the
    /// SERVER re-derives resumability (the client's Layout can be stale) -
    /// a row that gained a live pane between publish and click is refused
    /// here, never double-spawned. The gate walk lives in
    /// [`super::Core::resume_one`], shared with the bulk restore driver so
    /// the two surfaces cannot drift. On a spawn, the same pane-rebind the
    /// restore walk fires moves the row's registry entry onto the fresh
    /// pane.
    pub(super) fn resume_agent_gesture(
        &mut self,
        client_id: u64,
        view: (u64, TabId),
        vp: Rect,
        name: String,
    ) {
        let (rows, cols) = self
            .clients
            .iter()
            .find(|c| c.id == client_id)
            .map(|c| c.dims)
            .unwrap_or((vp.rows, vp.cols));
        match self.resume_one(&name, None, client_id, view, (rows, cols), false) {
            ResumeOutcome::Focused { pane, squad, tab } => {
                self.set_view(client_id, squad, tab);
                if let Some(tab) = self.viewed_tab_mut((squad, tab)) {
                    tab.focus = pane;
                }
                self.notice(client_id, "already resumed; focused existing pane");
                self.push_layout(true);
            }
            ResumeOutcome::Refused { reason } => {
                self.notice(client_id, reason);
            }
            // The claude re-entry plan or the muse host revive fired
            // off-loop; the replay (or the revive's own DispatchResult
            // notice) carries the outcome. Nothing to report yet.
            ResumeOutcome::PlanPending => {}
            ResumeOutcome::Resumed {
                pane,
                squad,
                tab,
                notice,
                rebind_identity,
            } => {
                if let Some(notice) = notice {
                    self.notice(client_id, notice);
                }
                self.set_view(client_id, squad, tab);
                if let Some(tab) = self.viewed_tab_mut((squad, tab)) {
                    tab.focus = pane;
                }
                self.push_layout(true);
                self.notice(client_id, format!("resumed {name}"));
                if let Some((harness, session)) = &rebind_identity {
                    self.resume_gesture_rebind(client_id, harness, session, pane);
                }
            }
            // The gesture never dry-runs.
            ResumeOutcome::Planned => {}
        }
    }

    /// The single-row gesture's post-resume rebind: the resume just spawned
    /// the row's pane, and the registry row still names the dead one, so
    /// mail, pane send and `fno agent session resume` refuse the row until the next
    /// full restore. Fires the same bounded [`run_pane_rebind`] the restore
    /// walk fires, off-loop, the receipt riding the gesture's own notice
    /// channel (`DispatchResult`). Best effort: every skip or failure
    /// degrades to its notice, never the resume outcome. `harness` and
    /// `session` are the resumed row's identity, resolved by the caller's
    /// resume walk - never re-derived here.
    pub(super) fn resume_gesture_rebind(&self, id: u64, harness: &str, session: &str, pane: u64) {
        let Some(pid) = self.panes.get(&pane).and_then(|p| p.pty.child_pid()) else {
            return;
        };
        if !super::workspace_restore::rebind_runtime_ready() {
            return;
        }
        let mux_session = self.session_name.clone();
        let codex = harness.as_harness() == Harness::Codex;
        let harness = harness.to_string();
        let session = session.to_string();
        let core_tx = self.self_tx.clone();
        tokio::spawn(async move {
            let mut notice =
                match run_pane_rebind(&harness, &session, &mux_session, pane, pid).await {
                    Ok(line) => line,
                    Err(reason) => format!("registry row rebind failed: {reason}"),
                };
            if codex {
                notice.push_str("; codex may show its resume prompt in the pane - answer it there");
            }
            let _ = core_tx
                .send(super::CoreMsg::DispatchResult { id, notice })
                .await;
        });
    }

    /// Shell `fno-agent <command> <name>` OFF the core loop, mirroring
    /// `dispatch_next`: the one-line outcome routes back as a `DispatchResult`
    /// notice, but the AUTHORITATIVE row change is the registry poll's exited
    /// flip / row vanish, not this notice. `command` is a fixed literal
    /// (`"stop"`/`"rm"`), never operator text; `name` was catalog-validated by
    /// the caller.
    pub(super) fn agent_action(&self, id: u64, command: &'static str, name: String) {
        let core_tx = self.self_tx.clone();
        tokio::spawn(async move {
            let notice = run_agent_action(command, &name).await;
            let _ = core_tx
                .send(super::CoreMsg::DispatchResult { id, notice })
                .await;
        });
    }

    /// Rename a row's label off-loop: the `agent_action` mirror with the new
    /// label as a second argv token. The notice is the command's own report.
    pub(super) fn agent_rename_action(&self, id: u64, token: String, new_name: String) {
        let core_tx = self.self_tx.clone();
        tokio::spawn(async move {
            let notice = run_agent_rename(&token, &new_name)
                .await
                .unwrap_or_else(|e| e);
            let _ = core_tx
                .send(super::CoreMsg::DispatchResult { id, notice })
                .await;
        });
    }

    /// The remove gesture: rm alone, off-loop like the sibling
    /// actions. The daemon's rm ends a live row's process itself.
    pub(super) fn remove_agent_action(&self, id: u64, name: String) {
        let core_tx = self.self_tx.clone();
        tokio::spawn(async move {
            let notice = run_remove(&name).await;
            let _ = core_tx
                .send(super::CoreMsg::DispatchResult { id, notice })
                .await;
        });
    }
}

/// Shell `fno-agent pane-rebind --harness <h> --session <sid> --mux-session
/// <s> --pane <id> --pid <pid> --json` OFF the core loop, the same bounded,
/// fail-closed-per-job shape as [`run_reentry_plan`]: the restore walk just
/// spawned the row's pane, and this is what moves its registry row onto it
/// (mux ref, pid, Live) instead of leaving it orphaned on the dead pane. The
/// receipt line the command prints is the notice the restore row carries. The
/// bound sits under the client's 10s control timeout because the restore
/// reply waits for every receipt.
pub(super) async fn run_pane_rebind(
    harness: &str,
    session_id: &str,
    mux_session: &str,
    pane: u64,
    pid: u32,
) -> Result<String, String> {
    const REBIND_TIMEOUT: Duration = Duration::from_secs(8);
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command.args([
        "pane-rebind",
        "--harness",
        harness,
        "--session",
        session_id,
        "--mux-session",
        mux_session,
        "--pane",
        &pane.to_string(),
        "--pid",
        &pid.to_string(),
        "--json",
    ]);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(REBIND_TIMEOUT, fut).await {
        Err(_) => Err("registry row rebind: timed out".to_string()),
        Ok(Err(e)) => Err(spawn_failure("registry row rebind", &bin, &e)),
        Ok(Ok(o)) if o.status.success() => {
            // The command's receipt is authoritative (it ran under the registry
            // lock); the notice names the pane and pid it joined.
            let stdout = String::from_utf8_lossy(&o.stdout);
            let receipt: RebindReceipt = serde_json::from_str(stdout.trim())
                .map_err(|e| format!("registry row rebind: unparseable receipt: {e}"))?;
            let name = receipt.rebound;
            if receipt.attach_view {
                return Ok(format!(
                    "registry row {name} stays on its background job; pane {pane} attaches to it"
                ));
            }
            let pane_id = receipt.mux.and_then(|m| m.pane_id).unwrap_or(pane);
            Ok(format!(
                "registry row {name} rebound to pane {pane_id} (pid {pid}) live"
            ))
        }
        Ok(Ok(o)) => Err(first_line_or(
            &String::from_utf8_lossy(&o.stderr),
            "registry row rebind refused",
        )),
    }
}

/// What `fno-agent pane-rebind` prints on success.
#[derive(serde::Deserialize)]
struct RebindReceipt {
    #[serde(default)]
    rebound: String,
    #[serde(default)]
    attach_view: bool,
    mux: Option<RebindMux>,
}

#[derive(serde::Deserialize)]
struct RebindMux {
    pane_id: Option<u64>,
}

/// Shell `fno-agent resume <name>` OFF the core loop, the same bounded,
/// fail-closed-per-job shape as [`run_pane_rebind`]: a muse member's revive
/// waits for its host to open the session, so the bound sits above the
/// host's own ready wait. The return names which of the three revivals
/// happened, so the restore row reads the truth.
pub(super) async fn run_muse_revive(
    name: &str,
) -> Result<super::workspace_restore::MuseRevival, String> {
    const REVIVE_TIMEOUT: Duration = Duration::from_secs(50);
    let bin = crate::digest_overlay::fno_agent_bin();
    let mut command = mux_command(&bin);
    command.args(["resume", name]);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(REVIVE_TIMEOUT, fut).await {
        Err(_) => Err("muse revive: timed out".to_string()),
        Ok(Err(e)) => Err(spawn_failure("muse revive", &bin, &e)),
        Ok(Ok(o)) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            if stdout.contains("already live") {
                Ok(super::workspace_restore::MuseRevival::AlreadyLive)
            } else {
                Ok(super::workspace_restore::MuseRevival::Revived)
            }
        }
        Ok(Ok(o)) => Err(first_line_or(
            &String::from_utf8_lossy(&o.stderr),
            "muse revive refused",
        )),
    }
}

/// Resolve the restore command's claude re-entry plans OFF the core/// loop: squad members resolve their `resume` transition, held portals their
/// `attach` transition (keyed `portal:<name>` so one row that is both a
/// member and a held portal resolves each transition it actually needs).
/// Every failure shape is that row's visible refusal, the same typed `Err`
/// a single plan carries.
pub(super) async fn resolve_restore_plans(
    claude_names: Vec<String>,
    portal_names: Vec<String>,
) -> std::collections::HashMap<String, Result<ReentryVerdict, String>> {
    let mut set = tokio::task::JoinSet::new();
    for name in claude_names {
        set.spawn(async move {
            let verdict = run_reentry_plan(&name, "revive").await;
            (name, verdict)
        });
    }
    for name in portal_names {
        set.spawn(async move {
            let verdict = run_reentry_plan(&name, "revive").await;
            (format!("portal:{name}"), verdict)
        });
    }
    let mut plans = std::collections::HashMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((name, verdict)) = joined {
            plans.insert(name, verdict);
        }
    }
    plans
}

/// Serialized process env for the tests that pin FNO_AGENT_BIN /
/// FNO_AGENT_HOME; every other test in this binary reads the same env.
/// Shared with the staging test family (crate::server::tests), which
/// imports these two by path; the env-pinning type itself stays private
/// to this module's tests.
#[cfg(test)]
pub(in crate::mux::server) fn fno_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Write a runnable fake `fno-agent` binary for the fake-door tests.
#[cfg(test)]
pub(in crate::mux::server) fn write_fake_bin(path: &std::path::Path, body: &str) {
    let name = path.file_name().expect("a fake bin names a file");
    crate::write_exec_stub(
        path.parent().expect("a fake bin has a parent dir"),
        &name.to_string_lossy(),
        body,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // The old `remove_agent_live_row_refused_stop_first` and the

    // stop-then-rm composition tests are gone with the contracts they
    // pinned: RemoveAgent shells rm alone, covered end to end by the
    // fake-binary test below.

    // -- corpse-safe stop + honest reap timeout -----------------------

    #[test]

    fn reap_progress_note_names_scanned_removed_and_in_flight() {
        // the timeout notice must say how far the sweep got.

        let stderr = "reap: scan alpha\nreap: scan beta\nreap: removed 1\nreap: cascade beta\n";

        assert_eq!(
            reap_progress_note(stderr),
            "scanned 2 row(s), removed 1 before the deadline, in flight: beta"
        );

        // A deadline hit before the first row classifies says so, not "0".

        assert_eq!(
            reap_progress_note(""),
            "no rows scanned before the deadline"
        );
    }

    /// Serialized process env for the tests that pin FNO_AGENT_BIN /

    /// FNO_AGENT_HOME; every other test in this binary reads the same env.

    struct PinnedAgentEnv {
        prev_bin: Option<std::ffi::OsString>,

        prev_home: Option<std::ffi::OsString>,
    }

    impl PinnedAgentEnv {
        fn set(bin: &std::path::Path, home: &std::path::Path) -> Self {
            let prev_bin = std::env::var_os("FNO_AGENT_BIN");

            let prev_home = std::env::var_os("FNO_AGENT_HOME");

            std::env::set_var("FNO_AGENT_BIN", bin);

            std::env::set_var("FNO_AGENT_HOME", home);

            Self {
                prev_bin,

                prev_home,
            }
        }
    }

    impl Drop for PinnedAgentEnv {
        fn drop(&mut self) {
            match self.prev_bin.take() {
                Some(v) => std::env::set_var("FNO_AGENT_BIN", v),

                None => std::env::remove_var("FNO_AGENT_BIN"),
            }

            match self.prev_home.take() {
                Some(v) => std::env::set_var("FNO_AGENT_HOME", v),

                None => std::env::remove_var("FNO_AGENT_HOME"),
            }
        }
    }

    fn corpse_fixture(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();

        std::fs::write(
            dir.join("registry.json"),
            r#"{"entries":[{"name":"corpse","cwd":"/w","status":"live","harness":"claude"}]}"#,
        )
        .unwrap();
    }

    fn resume_fixture(label: &str, body: &str) -> (std::path::PathBuf, PinnedAgentEnv) {
        let tmp =
            std::env::temp_dir().join(format!("fno-resume-probe-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let bin = tmp.join("fake-agents.sh");
        write_fake_bin(&bin, body);
        let env = PinnedAgentEnv::set(&bin, &tmp);
        (tmp, env)
    }

    #[tokio::test]

    async fn remove_press_shells_rm_alone() {
        // AC5-HP: one remove press shells `fno-agent rm` exactly
        // once and never `fno-agent stop` - the daemon's rm ends a live
        // row's process itself, so no caller composes a stop leg.

        let _serial = fno_env_lock();

        let tmp = std::env::temp_dir().join(format!("fno-x-aaaa-rm-{}", std::process::id()));

        corpse_fixture(&tmp);

        write_fake_bin(
            &tmp.join("fake-agents.sh"),
            "#!/bin/bash\n\
         printf '%s\\n' \"$*\" >> \"$FNO_AGENT_HOME/argv.log\"\n\
         echo \"removed: corpse\"\n\
         exit 0\n",
        );

        let _env = PinnedAgentEnv::set(&tmp.join("fake-agents.sh"), &tmp);

        let notice = run_remove("corpse").await;

        assert_eq!(notice, "removed corpse (removed: corpse)");

        let log = std::fs::read_to_string(tmp.join("argv.log")).unwrap_or_default();

        let rm_calls = log.lines().filter(|l| l.trim() == "rm corpse").count();

        let stop_calls = log.lines().filter(|l| l.trim() == "stop corpse").count();

        assert_eq!(rm_calls, 1, "exactly one rm call: {log}");

        assert_eq!(stop_calls, 0, "no stop call: {log}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn resume_success_shells_resume_and_shows_the_cli_receipt() {
        // AC1-HP and AC2-HP: the mux resume gesture delegates once to the
        // resume door and surfaces its codex receipt from stderr.
        let _serial = fno_env_lock();
        let (tmp, _env) = resume_fixture(
            "receipt",
            "#!/bin/bash\n\
             printf '%s\\n' \"$*\" >> \"$FNO_AGENT_HOME/argv.log\"\n\
             echo 'delivered to resume-probe-codex over the codex daemon' >&2\n\
             exit 0\n",
        );

        let notice = run_resume("resume-probe-codex").await;

        assert_eq!(
            notice,
            "delivered to resume-probe-codex over the codex daemon"
        );
        let log = std::fs::read_to_string(tmp.join("argv.log")).unwrap();
        assert_eq!(
            log.lines().collect::<Vec<_>>(),
            ["resume resume-probe-codex"]
        );
        assert!(
            !log.contains("spawn"),
            "resume never forks a new session: {log}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
    struct PinnedFnoBin {
        previous: Option<std::ffi::OsString>,
    }

    impl PinnedFnoBin {
        fn set(path: &std::path::Path) -> Self {
            let previous = std::env::var_os("FNO_BIN");
            std::env::set_var("FNO_BIN", path);
            Self { previous }
        }
    }

    impl Drop for PinnedFnoBin {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("FNO_BIN", value),
                None => std::env::remove_var("FNO_BIN"),
            }
        }
    }

    struct PinnedCallerKind {
        previous: Option<std::ffi::OsString>,
    }

    impl PinnedCallerKind {
        fn unset() -> Self {
            let previous = std::env::var_os("FNO_CALLER_KIND");
            std::env::remove_var("FNO_CALLER_KIND");
            Self { previous }
        }
    }

    impl Drop for PinnedCallerKind {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("FNO_CALLER_KIND", value),
                None => std::env::remove_var("FNO_CALLER_KIND"),
            }
        }
    }

    #[derive(Clone, Copy)]
    enum RowGesture {
        Resume,
        Stop,
        Remove,
        Mail,
        Reap,
    }

    async fn run_row_gesture(gesture: RowGesture) {
        match gesture {
            RowGesture::Resume => {
                run_resume("agent").await;
            }
            RowGesture::Stop => {
                run_agent_action("stop", "agent").await;
            }
            RowGesture::Remove => {
                run_remove("agent").await;
            }
            RowGesture::Mail => {
                crate::serve::mail_door::send_mux("agent", "mux-peek", "hello").await;
            }
            RowGesture::Reap => {
                run_reap().await;
            }
        }
    }

    #[tokio::test]
    async fn mux_row_gestures_stamp_child_and_map_to_one_cli_command() {
        let _serial = fno_env_lock();
        let _home_guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _bin_guard = crate::pane_send_audit::FNO_BIN_GUARD
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _caller_kind = PinnedCallerKind::unset();
        let (tmp, _agents_env) = resume_fixture(
            "gesture-table",
            "#!/bin/bash\n\
             printf 'agents|%s|%s\\n' \"${FNO_CALLER_KIND-unset}\" \"$*\" >> \"$FNO_AGENT_HOME/argv.log\"\n\
             case \"$1\" in\n\
               resume) echo 'resumed agent' ;;\n\
               stop) echo 'stopped agent' ;;\n\
               rm) echo 'removed: agent' ;;\n\
               reap) printf '{\\\"reaped\\\":[]}\\n' ;;\n\
             esac\n\
             exit 0\n",
        );
        let fno_bin = tmp.join("fake-fno.sh");
        write_fake_bin(
            &fno_bin,
            "#!/bin/bash\n\
             printf 'fno|%s|%s\\n' \"${FNO_CALLER_KIND-unset}\" \"$*\" >> \"$FNO_AGENT_HOME/argv.log\"\n\
             echo 'msg-1 queued'\n\
             exit 0\n",
        );
        let _fno_bin = PinnedFnoBin::set(&fno_bin);

        let gesture_table = [
            (RowGesture::Resume, "agents|mux|resume agent"),
            (RowGesture::Stop, "agents|mux|stop agent"),
            (RowGesture::Remove, "agents|mux|rm agent"),
            (
                RowGesture::Mail,
                "fno|mux|mail send --from-name mux-peek -- agent hello",
            ),
            (RowGesture::Reap, "agents|mux|reap --json --no-mux"),
        ];
        for (gesture, _) in gesture_table {
            run_row_gesture(gesture).await;
        }

        let log = std::fs::read_to_string(tmp.join("argv.log")).unwrap();
        let actual: Vec<_> = log.lines().collect();
        let expected: Vec<_> = gesture_table.iter().map(|(_, argv)| *argv).collect();
        assert_eq!(actual, expected);
        assert!(
            std::env::var_os("FNO_CALLER_KIND").is_none(),
            "caller kind belongs to each child command, not the server"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn gesture_notice_quotes_the_spawn_error_when_the_door_is_missing() {
        let _serial = fno_env_lock();
        let _bin_guard = crate::pane_send_audit::FNO_BIN_GUARD
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let tmp =
            std::env::temp_dir().join(format!("fno-spawn-notice-missing-{}", std::process::id()));
        let missing = tmp.join("no-such-fno-agent");
        let _env = PinnedAgentEnv::set(&missing, &tmp);

        let stop = run_agent_action("stop", "w1").await;
        let resume = run_resume("w1").await;

        for notice in [stop, resume] {
            assert!(notice.contains("spawning"), "{notice}");
            assert!(notice.contains(&missing.display().to_string()), "{notice}");
            assert!(notice.contains("NotFound"), "{notice}");
            assert!(!notice.ends_with("unavailable"), "{notice}");
        }

        let missing_fno = tmp.join("no-such-fno");
        let _fno = PinnedFnoBin::set(&missing_fno);
        let mail = crate::serve::mail_door::send_mux("agent", "mux-peek", "hello").await;
        match mail {
            crate::serve::mail_door::MailVerdict::Refused(line) => {
                assert!(line.contains("spawning"), "{line}");
                assert!(line.contains(&missing_fno.display().to_string()), "{line}");
                assert!(line.contains("NotFound"), "{line}");
            }
            other => panic!("a missing porcelain refuses, never {other:?}"),
        }
    }

    #[tokio::test]
    async fn peek_and_claude_lifecycle_quote_the_spawn_error() {
        let _serial = fno_env_lock();
        let _bin_guard = crate::pane_send_audit::FNO_BIN_GUARD
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let tmp =
            std::env::temp_dir().join(format!("fno-spawn-notice-peek-{}", std::process::id()));
        let missing_fno = tmp.join("no-such-fno");
        let _fno = PinnedFnoBin::set(&missing_fno);

        let peek = run_agent_peek("w1").await.join("\n");
        assert!(peek.contains(&missing_fno.display().to_string()), "{peek}");
        assert!(peek.contains("NotFound"), "{peek}");
        assert!(!peek.contains("fno not on server PATH"), "{peek}");

        let missing_claude = tmp.join("no-such-claude");
        let (ok, reason) =
            run_claude_lifecycle_with(&missing_claude, "stop", "ab12cd34", None).await;
        let reason = reason.expect("a failed spawn carries its reason");
        assert!(!ok);
        assert!(
            reason.contains(&missing_claude.display().to_string()),
            "{reason}"
        );
        assert!(reason.contains("NotFound"), "{reason}");
        assert!(reason.contains("stop ab12cd34"), "{reason}");
    }
}
