//! The mux keystroke's launch machinery (change 3): board selection
//! inputs, the door argv, the bounded shell-out, and the notice mapping.
//! Lifted out of `server.rs` as its own module named by the question it
//! answers - "how does a mux dispatch launch a node?" - so the shrink-only
//! ratchet on `server.rs` is not fed by new code. The sideline launcher
//! extends the same boundaries: a free-form argv builder over the ONE door,
//! a stdin-capturing shell-out, and one typed outcome decoder shared by
//! node dispatch and the composer.

use std::time::Duration;

use crate::proto::agent_launch::AgentLaunchRequest;

/// Bounded + fail-open (the digest_overlay idiom): read the board, launch the
/// door, turn the outcome into the client notice. An empty return says nothing
/// (the launched pane speaks for itself); every error path yields a visible
/// notice rather than a silent no-op.
pub(crate) fn dispatch_timeout() -> Duration {
    // Two bind windows: a codex pane may wait one out behind another pane.
    Duration::from_secs(135)
}

/// The launch argv for a dispatch (change 3, step 3): pure so a unit
/// test can pin it. The door is the ONE launcher and now the mux's
/// direct target too - no `--harness`, `--model`, `--route`, no message and
/// no `--mux-session` ride (the flag is pane-only at the door, and a
/// dispatch takes the thread lane), so the grid picks the lane while the
/// axes are free and the door renders the seed; the door takes the
/// family-2 guard, the spawn gate, and the placement lease.
pub(crate) fn dispatch_spawn_argv(
    fno: &str,
    node_id: &str,
    account: Option<&str>,
    _parent: Option<&str>,
) -> Vec<String> {
    let mut argv: Vec<String> = [
        fno.to_string(),
        "agent".to_string(),
        "spawn".to_string(),
        "--node".to_string(),
        node_id.to_string(),
        // No --substrate pin: the door's thread default decides, so every
        // new spawn from the mux takes the thread lane where the harness
        // seats one. A dispatch child therefore shows as its own roster row
        // rather than opening under its epic's tab.
        "--no-wait".to_string(),
    ]
    .to_vec();
    // The client's session-local active account rides the same flag
    // the old porcelain pinned; the mux only forwards the id.
    if let Some(a) = account {
        argv.push("--account".to_string());
        argv.push(a.to_string());
    }
    // The epic-tab parent is retired: a thread has no tab to group under.
    // (`_parent` stays in the signature so the four call sites do not move.)
    argv
}

/// Which command a node dispatch runs: the node's lifecycle answer (mux
/// prefix+g and card dispatch), or the one a board press named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchKind {
    Lifecycle,
    #[cfg_attr(not(feature = "web"), allow(dead_code))]
    Target,
    Plan,
}

/// The launch argv for a PLAN spawn (the card menu's Plan entry): pure so a
/// unit test can pin it, the same rule [`dispatch_spawn_argv`] follows. The
/// door is the ONE launcher; the spawn is pinned to the architect sub-agent
/// and carries the blueprint message, and every dispatch flag (substrate,
/// account, parent tab, `--no-wait`) rides exactly as a dispatch - so the
/// door's family-2 guard, spawn gate, and placement lease all answer
/// unchanged.
pub(crate) fn plan_spawn_argv(
    fno: &str,
    node_id: &str,
    account: Option<&str>,
    parent: Option<&str>,
) -> Vec<String> {
    let mut argv = dispatch_spawn_argv(fno, node_id, account, parent);
    argv.push("--agent".to_string());
    argv.push("fno:architect".to_string());
    argv.push(format!("/fno:blueprint {node_id}"));
    argv
}

/// (id, slug, parent) from a node JSON read (`fno backlog get` / `fno backlog
/// next`): the LAST parseable JSON object on stdout carrying an id (a hook or
/// a note may print first). `None` on `null`, empty output, or a record
/// without an id - for the board leg, every `None` reads as an empty bench.
pub(crate) fn node_identity(stdout: &str) -> Option<(String, Option<String>, Option<String>)> {
    let mut found = None;
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        if let Ok(row) = serde_json::from_str::<crate::node_row::NodeRow>(line) {
            if let Some(id) = row.id {
                found = Some((id, row.slug, row.parent));
            }
        }
    }
    found
}

/// A spawn this launcher runs answers a person's click or key, which peak
/// hours never refuse. The spawn seam clears the mark, so no child inherits it.
fn mark_person_spawn(argv: &[&str], command: &mut tokio::process::Command) {
    if argv.get(1) == Some(&"agent") && argv.get(2) == Some(&"spawn") {
        command.env("FNO_SPAWN_PERSON", "1");
    }
}

/// One bounded `fno` shell-out capturing both streams (change 3): the
/// board reads need stdout; the spawn leg needs the door's stderr for the
/// refusal-reason mapping. `None` on a timeout or a failed spawn - the caller
/// renders its own notice for that.
pub(crate) async fn run_fno_captured(
    argv: &[&str],
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> Option<(bool, String, String)> {
    run_fno_captured_full(argv, timeout, deadline)
        .await
        .ok()
        .map(|(ok, out, err, _)| (ok, out, err))
}

/// The spawn-failure notice for a shell-out whose executable is `argv[0]`.
fn spawn_failure_text(argv: &[&str], e: &std::io::Error) -> String {
    let bin = argv.first().copied().unwrap_or_default();
    crate::process_admission::spawn_failure("spawn", std::path::Path::new(bin), e)
}

/// Why a captured shell-out produced no answer. A timeout leaves the child's
/// fate ambiguous. A spawn failure is decided: the child never ran, and the
/// text keeps the executable, the error, its kind and the errno.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CaptureFailure {
    TimedOut,
    Spawn(String),
}

/// The same capture carrying the child's real exit code, for the spawn
/// legs that record a refusal row. `-1` is the killed-by-signal sentinel,
/// never a real code.
pub(crate) async fn run_fno_captured_full(
    argv: &[&str],
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<(bool, String, String, i32), CaptureFailure> {
    let command = fno_proto::git::argv_in(argv, ".");
    let mut command = tokio::process::Command::from(command);
    command
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    mark_person_spawn(argv, &mut command);
    let fut = crate::process_admission::tokio_output(&mut command);
    // Two bounds: the per-subprocess budget AND the whole dispatch's
    // deadline, so two sequential legs can never exceed the one budget the
    // retired porcelain spent on the entire dispatch.
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    match tokio::time::timeout(timeout.min(remaining), fut).await {
        Err(_) => Err(CaptureFailure::TimedOut),
        Ok(Err(e)) => Err(CaptureFailure::Spawn(spawn_failure_text(argv, &e))),
        Ok(Ok(o)) => Ok((
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
            o.status.code().unwrap_or(-1),
        )),
    }
}

/// The launcher's spawn argv: pure and unit-pinned like
/// [`dispatch_spawn_argv`]. The ONE launch executable stays the configured
/// `fno` front door with `agents spawn`; cwd, harness and advanced values
/// ride as separate argv elements, and the message NEVER rides argv - it
/// arrives through `--prompt-file -` stdin at the shell-out below. No
/// `--yolo`: normal gates decide, and a refusal is the product. `--force`
/// rides only when the user pressed it (the per-request composer override,
/// journaled server-side).
pub(crate) fn launch_spawn_argv(fno: &str, req: &AgentLaunchRequest, session: &str) -> Vec<String> {
    let mut argv: Vec<String> = vec![fno.to_string(), "agent".to_string(), "spawn".to_string()];
    argv.extend(["--cwd".to_string(), req.cwd.clone()]);
    if let Some(host) = &req.host {
        argv.extend(["--name".to_string(), format!("@{host}")]);
    }
    // A board prefill binds the launch to its node: the roster row joins
    // it, the card reads live, and the door's dispatch guard judges it.
    // No prefill, no flag: the argv stays byte-identical to the plain
    // launcher launch.
    if let Some(id) = &req.node {
        argv.extend(["--node".to_string(), id.clone()]);
    }
    if !req.model_names_harness {
        argv.extend(["--harness".to_string(), req.harness.clone()]);
    }
    // A pane only comes from an explicit --as pane; the mux session anchors
    // its placement. A thread launch (the default) sends neither.
    if req.substrate == "pane" {
        argv.extend(["--as".to_string(), "pane".to_string()]);
        if req.host.is_none() {
            argv.extend(["--mux-session".to_string(), session.to_string()]);
        }
    }
    argv.extend([
        // Fail immediately on a full spawn gate rather than queueing: a
        // popup launch that silently waits reads as a hung button.
        "--no-wait".to_string(),
    ]);
    if req.force {
        argv.push("--force".to_string());
    }
    // A routing-row pick rides the row's route alone: a route owns the
    // model, so the model+vendor pair (a route AND a model) never forms.
    let route = req.route.clone().or_else(|| {
        req.provider
            .as_ref()
            .zip(req.model.as_ref())
            .map(|(provider, model)| format!("{provider}/{model}"))
    });
    if let Some(route) = route {
        argv.extend(["--route".to_string(), route]);
    } else if let Some(model) = &req.model {
        argv.extend(["--model".to_string(), model.clone()]);
    }
    for (flag, value) in [
        ("--effort", &req.effort),
        ("--permission-mode", &req.permission_mode),
    ] {
        if let Some(value) = value {
            argv.extend([flag.to_string(), value.clone()]);
        }
    }
    // A thread's placement belongs to this mux: the server opens the one
    // portal on the receipt, so the child carries no geometry, here or on
    // another machine. A pane keeps its target-host placement.
    if req.substrate == "pane" {
        if let Some(t) = &req.placement {
            argv.extend(["--tab".to_string(), t.clone()]);
        }
        if let Some(p) = &req.portal {
            argv.extend(["--portal".to_string(), p.to_string()]);
        }
        if let Some(s) = &req.split {
            argv.extend(["--split".to_string(), s.clone()]);
        }
    }
    argv.extend(req.extra_flags.iter().cloned());
    // The seed rides stdin even when empty: an empty stdin is the honest
    // "no seed requested", never a fabricated task.
    argv.push("--prompt-file".to_string());
    argv.push("-".to_string());
    argv
}

/// The spawn flags the composer's chips own. An extra flag may not name one,
/// and the will-run line's edit-back routes each to its chip.
pub(crate) const COMPOSER_FLAGS: &[&str] = &[
    "--as",
    "--cwd",
    "--route",
    "--harness",
    "-H",
    "--model",
    "-m",
    "--provider",
    "-P",
    "--effort",
    "--permission-mode",
    "--tab",
    "--portal",
    "--split",
    "-x",
    "--from",
    "--at",
    "--workspace",
    "--squad",
    "-s",
    "--node",
    "--mux-session",
    "--no-wait",
    "--prompt-file",
];

/// The launcher's extra argv cannot replace values already owned by its
/// chips, and every token remains one argv element at the spawn boundary.
pub(crate) fn validate_extra_flags(flags: &[String]) -> Result<(), String> {
    if flags.len() > 64 {
        return Err("extra launch flags exceed 64 argv values".to_string());
    }
    for arg in flags {
        if arg.contains('\0') || arg.chars().count() > 1024 {
            return Err("an extra launch flag is invalid or too long".to_string());
        }
        if arg.starts_with('-') {
            let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
            if COMPOSER_FLAGS.contains(&name) {
                return Err(format!("{name} is controlled by a composer chip"));
            }
        }
    }
    Ok(())
}

/// One bounded `fno` shell-out that also feeds `stdin_bytes` to the child:
/// the launcher's message reaches `--prompt-file -` exactly,
/// bytes-for-bytes, with no shell interpolation. `kill_on_drop` + the two
/// bounds (per-subprocess budget AND the whole attempt's deadline) carry
/// over from [`run_fno_captured`].
pub(crate) async fn run_fno_captured_with_stdin_full(
    argv: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<(bool, String, String, i32), CaptureFailure> {
    let mut command = crate::process_admission::tokio_command(argv[0]);
    mark_person_spawn(argv, &mut command);
    command
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let fut = async move {
        let mut child = match crate::process_admission::tokio_spawn(&mut command) {
            Ok(child) => child,
            Err(e) => return Err(CaptureFailure::Spawn(spawn_failure_text(argv, &e))),
        };
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            // The seed write can lose a race with a door that refuses
            // without reading stdin: the closed-pipe error is the door's
            // own answer arriving early, so drain the exit status + stderr
            // and let the decoder name the refusal. Swallowing the attempt
            // here would call a decided refusal an ambiguous timeout.
            let _ = stdin.write_all(stdin_bytes).await;
            // Drop the handle so the child sees EOF and `--prompt-file -`
            // terminates; without this the door blocks on its own read.
            drop(stdin);
        }
        match child.wait_with_output().await {
            Ok(o) => Ok((
                o.status.success(),
                String::from_utf8_lossy(&o.stdout).to_string(),
                String::from_utf8_lossy(&o.stderr).to_string(),
                o.status.code().unwrap_or(-1),
            )),
            Err(e) => Err(CaptureFailure::Spawn(spawn_failure_text(argv, &e))),
        }
    };
    match tokio::time::timeout(timeout.min(remaining), fut).await {
        Err(_) => Err(CaptureFailure::TimedOut),
        Ok(result) => result,
    }
}

/// What one spawn attempt actually produced . The variants state
/// BIRTH facts, not acknowledgments: `Launched` requires a decoded receipt,
/// `Refused` requires the door's own no-birth answer, and everything
/// uncertain - timeout, malformed success, recovery-required receipt, lost
/// reply - is `Unknown`, never flattened into either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchOutcome {
    Launched {
        name: String,
        pane: Option<u64>,
        /// Seed fact off the receipt, kept SEPARATE from birth: a worker can
        /// be born while its task was held and never sent ("unattempted").
        seed_delivered: Option<bool>,
    },
    /// The door refused before any effect. Deliberate retry is safe.
    Refused(String),
    /// Whether a worker was born is unresolved.
    Unknown(String),
}

/// The LAST parseable JSON object on stdout (a notice line may print first).
/// Both receipt shapes live here: a pane receipt carries `pane_id`, a bg
/// thread receipt carries `name` + `short_id`.
fn spawn_receipt(stdout: &str) -> Option<serde_json::Value> {
    let mut found = None;
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            let pane = v.get("pane_id").is_some();
            let thread = v.get("name").is_some() && v.get("short_id").is_some();
            if pane || thread {
                found = Some(v);
            }
        }
    }
    found
}

/// The verdict line's wire marker. Emitted by the spawn gate
/// (`spawn_gate.rs run_gate`) as the LAST stderr line of a refusal; the
/// reading contract is docs/architecture/spawn-gate.md#reading-a-refusal.
const VERDICT_MARKER: &str = "spawn-gate: refused on ";

/// The pass-path note prefix from the same contract: never a refusal.
const GATE_NOTE_PREFIX: &str = "spawn-gate note:";

/// A launch the door watched FAIL leaves the feed row the operator watched
/// for. A born worker (exit 0) rows nothing: its acceptance is the spawn
/// row the child itself writes. The spawn gate writes its own refusal rows
/// (its verdict marker rides the stderr, so a gate refusal never doubles
/// here); a python-leg refusal, a crashed child or an unreachable binary
/// never reach that emitter, and this is theirs. Best-effort like every
/// events write: the shared `append_agents_event` floor, the FILE is the
/// contract with fno-agent.
pub(crate) fn note_spawn_refused(argv: &[&str], exit_code: i32, stdout: &str, stderr: &str) {
    if exit_code == 0 || stderr.contains(VERDICT_MARKER) {
        return;
    }
    let row = serde_json::json!({
        "ts": crate::review_invocation::review_invocation_timestamp(),
        "type": "agent_spawn_refused",
        "source": "daemon",
        "data": {
            "argv": argv.iter().skip(1).map(|s| (*s).to_string()).collect::<Vec<String>>(),
            "exit_code": exit_code,
            "reason": refusal_detail(stderr, stdout),
        },
    });
    let path = crate::pane_send_audit::pane_send_audit_events_path();
    if let Err(e) = crate::pane_send_audit::append_agents_event(&path, &row) {
        eprintln!(
            "fno mux: agent_spawn_refused emit failed at {}: {e}",
            path.display()
        );
    }
}

/// The door's own error line: the gate's verdict line when one is present,
/// else the LAST non-empty stderr line that is not a passing note, else the
/// first stdout line, cut at 160 chars. The door prints preamble notes
/// (route skips, applied slots) first and its fatal answer last, so the
/// last line is the verdict the operator meant to read; the first line was
/// often an informational note that read as the refusal. Shared by the
/// notice mapping and the launcher decoder.
pub(crate) fn refusal_detail(stderr: &str, stdout: &str) -> String {
    if let Some(verdict) = stderr
        .lines()
        .filter(|l| l.starts_with(VERDICT_MARKER))
        .last()
    {
        return cut_160(verdict);
    }
    let detail = stderr
        .lines()
        .filter(|l| !l.trim_start().starts_with(GATE_NOTE_PREFIX))
        .map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>())
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .last()
        .unwrap_or_else(|| crate::server::first_line_or(stdout, ""));
    cut_160(&detail)
}

/// The stderr lines a refusal keeps, and the width of each.
const REFUSAL_LINES: usize = 200;
const REFUSAL_LINE_CHARS: usize = 1000;

/// A refused launch in full: `exit <code>`, then each captured line of the
/// door's answer, bounded from the top because the verdict prints last.
pub(crate) fn refusal_report(code: i32, stdout: &str, stderr: &str) -> String {
    let said = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let lines: Vec<String> = said
        .lines()
        .map(|line| {
            line.chars()
                .filter(|c| !c.is_control())
                .take(REFUSAL_LINE_CHARS)
                .collect::<String>()
        })
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut report = vec![format!("exit {code}")];
    let cut = lines.len().saturating_sub(REFUSAL_LINES);
    if cut > 0 {
        report.push(format!("({cut} earlier lines not kept)"));
    }
    report.extend(lines.into_iter().skip(cut));
    report.join("\n")
}

fn cut_160(s: &str) -> String {
    if s.chars().count() > 160 {
        s.chars().take(160).collect()
    } else {
        s.to_string()
    }
}

/// Decode one launcher attempt . A recovery-required receipt is the
/// load-bearing ambiguity: the transaction's own contract says the child MAY
/// exist when persistence failed, so it decodes `Unknown`, never `Refused`.
pub(crate) fn decode_launch_outcome(exit_ok: bool, stdout: &str, stderr: &str) -> LaunchOutcome {
    if !exit_ok {
        return match refusal_detail(stderr, stdout) {
            d if d.is_empty() => LaunchOutcome::Refused("spawn failed".to_string()),
            d => LaunchOutcome::Refused(d),
        };
    }
    match spawn_receipt(stdout) {
        Some(v) => {
            let recovery = v
                .get("status")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s == "recovery_required")
                || v.get("recovered").and_then(|r| r.as_bool()) == Some(true);
            if recovery {
                return LaunchOutcome::Unknown(
                    "spawn reported recovery_required: the child may exist".to_string(),
                );
            }
            let name = v
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let pane = v.get("pane_id").and_then(|p| p.as_u64());
            // seed: "submitted" proves delivery; "unattempted" means the task
            // was held and never sent. Absent or other -> unproven.
            let seed_delivered = v
                .get("seed")
                .and_then(|s| s.as_str())
                .map(|s| s == "submitted");
            LaunchOutcome::Launched {
                name,
                pane,
                seed_delivered,
            }
        }
        None => LaunchOutcome::Unknown("spawn exited 0 with no readable receipt".to_string()),
    }
}

/// One node dispatch, read once: the typed outcome the web board answers
/// with and the one-line notice the mux shows.
#[derive(Debug)]
pub(crate) struct DispatchReport {
    /// Read by the web board; an app-only build reads the notice alone.
    #[cfg_attr(not(feature = "web"), allow(dead_code))]
    pub(crate) outcome: LaunchOutcome,
    pub(crate) notice: String,
}

/// Decode a node dispatch with the launcher's decoder, so a thread receipt
/// reads as launched exactly as a pane receipt does. The door's family-2
/// refusal with an already-being-worked reason reads `already dispatching`,
/// a benign no-op; every other refusal names the door's own line.
pub(crate) fn dispatch_report(
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
    node_id: &str,
    slug: &str,
) -> DispatchReport {
    let label = if slug.is_empty() { node_id } else { slug };
    let who = if label.is_empty() {
        String::new()
    } else {
        format!(" {label}")
    };
    let outcome = decode_launch_outcome(exit_ok, stdout, stderr);
    let notice = match &outcome {
        // An unreadable pane after a submitted seed earns its own phrase:
        // the seed rode in the argv, so "unverified" would send the reader
        // to re-seed a pane that may already be running it.
        LaunchOutcome::Launched { seed_delivered, .. } => {
            let unreadable = spawn_receipt(stdout)
                .and_then(|v| v.get("pane_observation").cloned())
                .is_some_and(|p| p == "unreadable");
            match (seed_delivered, unreadable) {
                (Some(true), true) => format!("dispatched{who}, seed delivered, pane unreadable"),
                (Some(true), false) => format!("dispatched{who}"),
                _ => format!("dispatched{who}, seed unverified"),
            }
        }
        LaunchOutcome::Unknown(why) => {
            format!("launch unknown{who}: {why}; check sessions before retrying")
        }
        LaunchOutcome::Refused(_) if already_worked(stderr) => {
            format!("already dispatching{who}")
        }
        LaunchOutcome::Refused(detail) => format!("grab work failed: {detail}"),
    };
    DispatchReport { outcome, notice }
}

/// True when the door's family-2 guard refused because the node is already
/// being worked: a same-node race loser or an in-flight node.
fn already_worked(stderr: &str) -> bool {
    stderr
        .lines()
        .filter_map(|l| l.split("node dispatch refused:").nth(1))
        .filter_map(|l| l.rsplit("reason=").next())
        .filter_map(|r| r.split(|c: char| c == ';' || c.is_whitespace()).next())
        .any(|r| {
            matches!(
                r,
                "already-claimed"
                    | "reservation-held"
                    | "live-claim"
                    | "unproven-claim"
                    | "worker-row"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One decoder reads every node dispatch: a pane and a thread receipt
    /// both launch, a recovery or receipt-less exit 0 is unknown, and a
    /// refusal keeps the door's own line.
    #[test]
    fn board_launch_outcomes() {
        let long = format!("e{}", "x".repeat(200));
        let busy = "node dispatch refused: node=x-1 verdict=refused reason=";
        let cases: Vec<(bool, &str, String, &str, &str)> = vec![
            (true, r#"{"pane_id":7,"seed":"submitted"}"#, String::new(), "launched", "dispatched feat"),
            (true, r#"{"pane_id":7,"seed":"unattempted"}"#, String::new(), "launched", "dispatched feat, seed unverified"),
            (true, r#"{"pane_id":7}"#, String::new(), "launched", "dispatched feat, seed unverified"),
            (true, r#"{"pane_id":7,"seed":"submitted","pane_observation":"unreadable"}"#, String::new(), "launched", "dispatched feat, seed delivered, pane unreadable"),
            (true, r#"{"pane_id":7,"seed":"unattempted","pane_observation":"blank"}"#, String::new(), "launched", "dispatched feat, seed unverified"),
            (true, "note\n{\"name\": \"w-1\", \"short_id\": \"ab12cd34\", \"status\": \"live\", \"seed\": \"submitted\"}", String::new(), "launched", "dispatched feat"),
            (true, r#"{"name":"w-1","short_id":"ab12cd34","status":"recovery_required"}"#, String::new(), "unknown", "launch unknown feat: spawn reported recovery_required: the child may exist; check sessions before retrying"),
            (true, "", String::new(), "unknown", "launch unknown feat: spawn exited 0 with no readable receipt; check sessions before retrying"),
            (false, "", format!("{busy}live-claim"), "refused", "already dispatching feat"),
            (false, "", format!("{busy}worker-row"), "refused", "already dispatching feat"),
            (false, "", "node dispatch refused: node=x-1 verdict=error reason=corrupted".into(), "refused", "grab work failed: node dispatch refused: node=x-1 verdict=error reason=corrupted"),
            (false, "", "boom".into(), "refused", "grab work failed: boom"),
            (false, "", String::new(), "refused", "grab work failed: spawn failed"),
        ];
        for (exit_ok, out, err, state, notice) in cases {
            let report = dispatch_report(exit_ok, out, &err, "x-1", "feat");
            let got = match report.outcome {
                LaunchOutcome::Launched { .. } => "launched",
                LaunchOutcome::Refused(_) => "refused",
                LaunchOutcome::Unknown(_) => "unknown",
            };
            assert_eq!(
                (got, report.notice.as_str()),
                (state, notice),
                "{out} {err}"
            );
        }
        // No slug falls back to the id; with neither, the notice is the bare word.
        assert_eq!(
            dispatch_report(true, r#"{"pane_id":7,"seed":"submitted"}"#, "", "x-1", "").notice,
            "dispatched x-1"
        );
        assert_eq!(
            dispatch_report(true, r#"{"pane_id":7,"seed":"submitted"}"#, "", "", "").notice,
            "dispatched"
        );
        // A long refusal is cut at 160 chars after the prefix.
        assert_eq!(
            dispatch_report(false, "", &long, "x-1", "")
                .notice
                .chars()
                .count(),
            18 + 160
        );
    }

    /// The reader picks the verdict line, never a passing note: a
    /// gate refusal whose stderr carries note lines before the verdict still
    /// renders the verdict, and an admitted spawn that failed after the gate
    /// renders the real error, never a note.
    #[test]
    fn refusal_detail_takes_the_verdict_line_and_skips_notes() {
        assert_eq!(
            refusal_report(78, "", "note: one\n\nrefused: two\n"),
            "exit 78\nnote: one\nrefused: two",
            "the card keeps the code and every line"
        );
        // Verdict line wins over every note and every refusal sentence.
        let gate_stderr = "spawn-gate note: ram readings: available 35.9GB (floor 2.0GB), \
             swap 85.5% (cap 90%), swap-in not sampled (under cap)\n\
             spawn-gate: provider zai, cap 10, current count 10; refusing\n\
             spawn-gate: refused on provider_cap (provider_cap, exit 78): provider=zai, cap=10, count=10";
        assert_eq!(
            refusal_detail(gate_stderr, ""),
            "spawn-gate: refused on provider_cap (provider_cap, exit 78): provider=zai, cap=10, count=10"
        );
        assert_eq!(
            dispatch_report(false, "", gate_stderr, "x-1", "feat").notice,
            "grab work failed: spawn-gate: refused on provider_cap (provider_cap, exit 78): provider=zai, cap=10, count=10"
        );
        // The gate admitted; the real error line follows the note.
        assert_eq!(
            dispatch_report(
                false,
                "",
                "spawn-gate note: ram readings: available 35.9GB (floor 2.0GB), \
                 swap 85.5% (cap 90%), swap-in not sampled (under cap)\nError: pane launch failed",
                "x-1",
                "feat"
            )
            .notice,
            "grab work failed: Error: pane launch failed"
        );
        // No verdict marker: the door's LAST line is the verdict (the door
        // prints preamble notes first and its fatal answer last), so an
        // informational preamble line never reads as the refusal.
        assert_eq!(
            dispatch_report(
                false,
                "",
                "fno agent spawn: applied slot=operator-pin-override (a typed \
                 model/vendor/route outranks the lanes) (routing)\n\
                 fno agent spawn: --mux-session is pane-only; substrate 'bg' \
                 has no mux session to spawn into",
                "x-1",
                "feat"
            )
            .notice,
            "grab work failed: fno agent spawn: --mux-session is pane-only; \
             substrate 'bg' has no mux session to spawn into"
        );
        // The same door-watched refusal leaves the feed row the operator
        // watched for: argv (binary dropped), the real exit code, and the
        // fatal line as the reason.
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-door-refusal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("FNO_AGENT_HOME", &dir);
        let argv = ["fno", "agent", "spawn", "--name", "w"];
        note_spawn_refused(
            &argv,
            2,
            "",
            "fno agent spawn: applied slot=operator-pin-override (routing)\n\
             fno agent spawn: refusing; no worker launched",
        );
        // The door row commits to the store beside the anchored journal, so
        // the reads go through the store reader, never the raw file.
        let journal = dir.join("events.jsonl");
        let rows = crate::event_store::query_events(
            &journal,
            &crate::event_store::EventQuery::of_types(&["agent_spawn_refused"]),
        )
        .expect("the store beside the journal opened");
        let row: serde_json::Value = serde_json::from_str(
            rows.iter()
                .map(|r| r.line.as_str())
                .next()
                .expect("one refusal row"),
        )
        .unwrap();
        assert_eq!(row["type"], "agent_spawn_refused");
        assert_eq!(row["source"], "daemon");
        assert_eq!(row["data"]["argv"][0], "agent");
        assert_eq!(row["data"]["exit_code"], 2);
        assert!(row["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("refusing; no worker launched"));
        // A gate refusal: the verdict marker is on the stderr and the gate
        // already wrote the row; a door row would double the feed.
        for suffix in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(dir.join(format!("events.{suffix}")));
        }
        note_spawn_refused(
            &argv,
            79,
            "",
            "spawn-gate: refused on permissions (mappability)",
        );
        let rows = crate::event_store::query_events(
            &journal,
            &crate::event_store::EventQuery::of_types(&["agent_spawn_refused"]),
        )
        .unwrap_or_default();
        assert!(
            rows.is_empty(),
            "a gate refusal writes no door row: {rows:?}"
        );
        // A born worker (exit 0) rows nothing: its acceptance is the spawn
        // row the child itself writes.
        note_spawn_refused(&argv, 0, r#"{"pane_id":7}"#, "");
        let rows = crate::event_store::query_events(
            &journal,
            &crate::event_store::EventQuery::of_types(&["agent_spawn_refused"]),
        )
        .unwrap_or_default();
        assert!(
            rows.is_empty(),
            "a successful launch writes no door row: {rows:?}"
        );
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn node_identity_reads_the_last_json_object() {
        // `fno backlog next` on an empty board prints null: no node.
        assert!(node_identity("null\n").is_none());
        assert!(spawn_receipt("").is_none());
        // The board read carries id/slug/parent.
        assert_eq!(
            node_identity(r#"{"id":"x-1","slug":"feat","parent":null}"#),
            Some(("x-1".to_string(), Some("feat".to_string()), None))
        );
        // A hook note printed before the node must not win.
        assert_eq!(
            node_identity("note\n{\"id\":\"x-2\",\"slug\":\"s2\",\"parent\":\"e1\"}")
                .map(|(id, _slug, parent)| (id, parent)),
            Some(("x-2".to_string(), Some("e1".to_string())))
        );
    }

    #[test]
    fn launch_spawn_argv_is_pinned() {
        // Full-featured request: every optional pin rides as its own argv
        // element; the message NEVER does (it rides stdin at the shell-out).
        let req = AgentLaunchRequest {
            request_id: 1,
            revision: 1,
            cwd: "/tmp/proj".into(),
            harness: "codex".into(),
            host: None,
            substrate: "pane".into(),
            model: Some("gpt-5.6-luna".into()),
            provider: None,
            route: None,
            model_names_harness: false,
            effort: Some("high".into()),
            permission_mode: Some("workspace-write:on-request".into()),
            placement: Some("name:work".into()),
            portal: None,
            split: None,
            open_as: None,
            node: None,
            message: "line one\nline \"two\" $ ` \u{1f600}".into(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &req, "work"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/proj",
                "--harness",
                "codex",
                "--as",
                "pane",
                "--mux-session",
                "work",
                "--no-wait",
                "--model",
                "gpt-5.6-luna",
                "--effort",
                "high",
                "--permission-mode",
                "workspace-write:on-request",
                "--tab",
                "name:work",
                "--prompt-file",
                "-",
            ]
        );
        // Force rides only when the user pressed it, and always as its own
        // argv element (the door's own flag).
        let mut forced = req.clone();
        forced.force = true;
        let argv = launch_spawn_argv("fno", &forced, "work");
        assert!(
            argv.iter().any(|a| a == "--force"),
            "a forced request carries --force: {argv:?}"
        );
        let without: Vec<String> = argv
            .iter()
            .filter(|a| a.as_str() != "--force")
            .cloned()
            .collect();
        assert_eq!(
            launch_spawn_argv("fno", &req, "work"),
            without,
            "force adds nothing else"
        );
        let configured_route = AgentLaunchRequest {
            request_id: 6,
            revision: 1,
            cwd: "/tmp/open-models".into(),
            harness: "opencode".into(),
            host: None,
            substrate: String::new(),
            model: Some("openrouter/qwen/qwen3-coder".into()),
            provider: None,
            route: None,
            model_names_harness: false,
            effort: None,
            permission_mode: None,
            placement: None,
            portal: None,
            split: None,
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: vec!["--agent".into(), "abc".into(), "--name".into(), "x".into()],
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &configured_route, "work"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/open-models",
                "--harness",
                "opencode",
                "--no-wait",
                "--model",
                "openrouter/qwen/qwen3-coder",
                "--agent",
                "abc",
                "--name",
                "x",
                "--prompt-file",
                "-",
            ]
        );
        // Empty substrate omits the flag so the door's default decides. A
        // thread's placement stays off the child: the server opens the one
        // portal after the receipt.
        let thread = AgentLaunchRequest {
            request_id: 2,
            revision: 1,
            cwd: "/tmp/p2".into(),
            harness: "claude".into(),
            host: None,
            substrate: String::new(),
            model: None,
            provider: None,
            route: None,
            model_names_harness: false,
            effort: None,
            permission_mode: None,
            placement: None,
            portal: Some(1),
            split: Some("right".into()),
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &thread, "s"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/p2",
                "--harness",
                "claude",
                "--no-wait",
                "--prompt-file",
                "-",
            ]
        );
        // A PANE launch keeps the tab/split spellings: that lane honors
        // them, and --portal is not a pane flag.
        let pane = AgentLaunchRequest {
            request_id: 6,
            revision: 1,
            cwd: "/tmp/p6".into(),
            harness: "claude".into(),
            host: None,
            substrate: "pane".into(),
            model: None,
            provider: None,
            route: None,
            model_names_harness: false,
            effort: None,
            permission_mode: None,
            placement: Some("3".into()),
            portal: None,
            split: Some("down".into()),
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &pane, "s"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/p6",
                "--harness",
                "claude",
                "--as",
                "pane",
                "--mux-session",
                "s",
                "--no-wait",
                "--tab",
                "3",
                "--split",
                "down",
                "--prompt-file",
                "-",
            ]
        );
        // AC5-HP: a routing-row pick omits --harness, so the door resolves
        // the row's harness, route, account and effort from the model alone.
        let row_pinned = AgentLaunchRequest {
            request_id: 3,
            revision: 1,
            cwd: "/tmp/p3".into(),
            harness: "claude".into(),
            host: None,
            substrate: String::new(),
            model: Some("glm-5.3-flash[1m]".into()),
            provider: None,
            route: None,
            model_names_harness: true,
            effort: None,
            permission_mode: None,
            placement: None,
            portal: None,
            split: None,
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        let argv = launch_spawn_argv("fno", &row_pinned, "s");
        assert!(
            argv.windows(2)
                .any(|args| args == ["--model", "glm-5.3-flash[1m]"]),
            "the model pin reaches spawn: {argv:?}"
        );
        // The composer's routing-row pick rides the ROW'S ROUTE alone: a
        // route owns the model, so --model and --provider never join it,
        // and a thread launch carries no --mux-session.
        let route_pinned = AgentLaunchRequest {
            request_id: 7,
            revision: 1,
            cwd: "/tmp/p7".into(),
            harness: "claude".into(),
            host: None,
            substrate: String::new(),
            model: None,
            provider: None,
            route: Some("zai/glm-5.3-flash[1m]".into()),
            model_names_harness: false,
            effort: Some("high".into()),
            permission_mode: None,
            placement: None,
            portal: None,
            split: None,
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        let argv = launch_spawn_argv("fno", &route_pinned, "s");
        assert!(
            argv.contains(&"--route".to_string())
                && argv.contains(&"zai/glm-5.3-flash[1m]".to_string()),
            "the route rides: {argv:?}"
        );
        assert!(
            !argv.contains(&"--model".to_string())
                && !argv.contains(&"--provider".to_string())
                && !argv.contains(&"--mux-session".to_string()),
            "a route never joins model or provider, and a thread carries no mux session: {argv:?}"
        );
        let mut remote = thread.clone();
        remote.host = Some("remote-box".into());
        let argv = launch_spawn_argv("fno", &remote, "s");
        assert!(argv
            .windows(2)
            .any(|args| args == ["--name", "@remote-box"]));
        for flag in ["--portal", "--split", "--tab", "--mux-session"] {
            assert!(
                !argv.iter().any(|arg| arg == flag),
                "local placement stays on this mux: {argv:?}"
            );
        }
        // Thread new tab: the same, so one launch has one opener.
        let new_tab = AgentLaunchRequest {
            request_id: 4,
            revision: 1,
            cwd: "/tmp/p4".into(),
            harness: "claude".into(),
            host: None,
            substrate: "thread".into(),
            model: None,
            provider: None,
            route: None,
            model_names_harness: false,
            effort: None,
            permission_mode: None,
            placement: Some("new".into()),
            portal: Some(2),
            split: None,
            open_as: None,
            node: None,
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &new_tab, "s"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/p4",
                "--harness",
                "claude",
                "--no-wait",
                "--prompt-file",
                "-",
            ]
        );
    }

    #[test]
    fn launch_spawn_argv_carries_the_node_after_the_cwd() {
        // AC1-HP: a board prefill binds the launch to its node; --node
        // rides right after the --cwd pair and the message never rides
        // argv (it reaches the door on stdin).
        let req = AgentLaunchRequest {
            request_id: 5,
            revision: 1,
            cwd: "/tmp/proj".into(),
            harness: "claude".into(),
            host: None,
            substrate: String::new(),
            model: None,
            provider: None,
            route: None,
            model_names_harness: false,
            effort: None,
            permission_mode: None,
            placement: None,
            portal: None,
            split: None,
            open_as: None,
            node: Some("x-1".into()),
            message: String::new(),
            extra_flags: Vec::new(),
            worktree: false,
            branch: None,
            force: false,
        };
        assert_eq!(
            launch_spawn_argv("fno", &req, "s"),
            vec![
                "fno",
                "agent",
                "spawn",
                "--cwd",
                "/tmp/proj",
                "--node",
                "x-1",
                "--harness",
                "claude",
                "--no-wait",
                "--prompt-file",
                "-",
            ]
        );
    }

    #[test]
    fn decode_launch_outcome_separates_birth_from_acknowledgment() {
        // Pane receipt with a delivered seed: a verified birth.
        assert_eq!(
            decode_launch_outcome(
                true,
                r#"{"outcome":"launched","name":"w","pane_id":7,"seed":"submitted","pane_observation":"painted"}"#,
                ""
            ),
            LaunchOutcome::Launched {
                name: "w".into(),
                pane: Some(7),
                seed_delivered: Some(true)
            }
        );
        // A bg thread receipt (name + short_id) is a birth with no pane.
        assert_eq!(
            decode_launch_outcome(
                true,
                r#"{"name":"w2","short_id":"a1b2","harness":"claude","status":"spawning"}"#,
                ""
            ),
            LaunchOutcome::Launched {
                name: "w2".into(),
                pane: None,
                seed_delivered: None
            }
        );
        // A task held and never sent is still a birth; its seed fact reads
        // false.
        assert_eq!(
            decode_launch_outcome(
                true,
                r#"{"name":"w3","pane_id":9,"seed":"unattempted"}"#,
                ""
            ),
            LaunchOutcome::Launched {
                name: "w3".into(),
                pane: Some(9),
                seed_delivered: Some(false)
            }
        );
        // The door's pre-birth refusal: deliberate retry is safe.
        assert_eq!(
            decode_launch_outcome(false, "", "fno agent spawn: capacity refused: no free slot"),
            LaunchOutcome::Refused("fno agent spawn: capacity refused: no free slot".into())
        );
        // Exit 0 with no readable receipt: never a birth, never a refusal.
        assert_eq!(
            decode_launch_outcome(true, "", ""),
            LaunchOutcome::Unknown("spawn exited 0 with no readable receipt".into())
        );
        // A recovery-required receipt leaves birth unresolved: the child may
        // exist, so this is Unknown, never Refused.
        assert!(matches!(
            decode_launch_outcome(true, r#"{"name":"w4","pane_id":3,"recovered":true}"#, ""),
            LaunchOutcome::Unknown(_)
        ));
    }

    #[test]
    fn dispatch_timeout_exceeds_required_harness_binding_window() {
        let contract: toml::Value = toml::from_str(include_str!(
            "../../../fno-agent/src/harness_capabilities.toml"
        ))
        .unwrap();
        let max_binding_ms = contract["harness"]
            .as_table()
            .unwrap()
            .values()
            .filter_map(|caps| caps.get("session_binding"))
            .filter(|binding| binding["required"].as_bool() == Some(true))
            .filter_map(|binding| binding["timeout_ms"].as_integer())
            .max()
            .unwrap() as u64;
        assert!(dispatch_timeout() >= Duration::from_millis(2 * max_binding_ms + 15_000));
    }

    /// A spawn that never ran is a decided failure carrying the executable
    /// and the OS error, never the ambiguous timeout.
    #[tokio::test]
    async fn captured_spawn_failure_keeps_the_underlying_error() {
        let missing = std::env::temp_dir()
            .join(format!("fno-spawn-notice-{}", std::process::id()))
            .join("no-such-fno");
        let missing = missing.display().to_string();
        let argv = [missing.as_str(), "agent", "spawn"];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

        let plain = run_fno_captured_full(&argv, Duration::from_secs(5), deadline).await;
        let seeded =
            run_fno_captured_with_stdin_full(&argv, b"hi", Duration::from_secs(5), deadline).await;

        for result in [plain, seeded] {
            match result {
                Err(CaptureFailure::Spawn(why)) => {
                    assert!(why.contains(&missing), "{why}");
                    assert!(why.contains("NotFound"), "{why}");
                }
                other => panic!("expected a spawn failure, got {other:?}"),
            }
        }
    }
}
