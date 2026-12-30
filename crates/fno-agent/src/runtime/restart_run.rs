//! The command-level daemon swap (`fno-agent restart`): run the swap and
//! render its receipts. Lives in the library so the bin stays under the
//! file budget; the pure renderer's unit tests ride the bin's test module.

use serde_json::json;

use crate::client::{
    check_daemon_drift, daemon_lane, restart_daemon, RestartError, RestartOutcome,
};
use crate::drift::DriftState;
use crate::paths::AgentsHome;
use crate::AgentStatus;

/// How long an installer waits for one `restart` child: two minutes for the
/// other legs, plus the Codex swap. The gated forms reach the swap too, and a
/// shorter wait kills it halfway.
pub const RESTART_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(120 + crate::codex_daemon_upgrade::SWAP_LIMIT_SECS);

/// One live thread row, read from the registry before and after the daemon
/// swap: the preserved/lost comparison keys on the FULL harness session id,
/// never the name (a row that comes back under the same name with a
/// different session id is lost, and the receipt says so).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ThreadRow {
    pub(crate) name: String,
    pub(crate) harness: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) keeper_child_pid: Option<u32>,
}

/// Read the registry's live thread rows from disk (the same shared-lock
/// read every other reader takes). Best-effort: an unreadable registry is
/// an empty snapshot, and the preserved/lost receipt names that.
pub(crate) fn read_thread_rows(home: &AgentsHome) -> Vec<ThreadRow> {
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return Vec::new();
    };
    registry
        .entries
        .iter()
        .filter(|row| {
            matches!(
                row.status,
                AgentStatus::Ready | AgentStatus::Idle | AgentStatus::Spawning | AgentStatus::Live
            )
        })
        .filter(|row| row.harness_session_id.is_some() || row.keeper_child_pid.is_some())
        .map(|row| ThreadRow {
            name: row.name.clone(),
            harness: row.harness.clone(),
            session_id: row.harness_session_id.clone(),
            keeper_child_pid: row.keeper_child_pid,
        })
        .collect()
}

/// The `--if-drifted` gate: only a measured `Drifted` daemon earns a swap. A
/// down daemon runs no old build, and `Unknown` never swaps on a guess; the
/// plain restart stays the remedy when a caller really wants one.
fn restart_gate(state: &DriftState) -> bool {
    matches!(state, DriftState::Drifted { .. })
}

/// The `--if-down` gate: only a measured `DaemonDown` earns a swap. A serving
/// daemon is never bounced (this is the ensure contract the install tail and
/// `fno-agent restart --if-down` lean on), and `Unknown` never swaps on a
/// guess; the plain restart stays the remedy for a wedged daemon.
fn down_gate(state: &DriftState) -> bool {
    matches!(state, DriftState::DaemonDown)
}

/// True when a gated restart declines to swap: the drift read answered a
/// state neither gate admits. A plain restart (neither flag) never reads
/// drift at all and never declines on it.
async fn gated_restart_declines(home: &AgentsHome, if_drifted: bool, if_down: bool) -> bool {
    if !if_drifted && !if_down {
        return false;
    }
    let drift = check_daemon_drift(home).await;
    (if_drifted && !restart_gate(&drift)) || (if_down && !down_gate(&drift))
}

/// Bring only the daemon onto the installed build before `rm`. The public
/// restart command also cycles mux servers, store keepers, the Codex app-server,
/// and pr-watch; those fleet-wide legs do not belong on a row-removal path.
pub async fn restart_daemon_for_rm() -> Result<(), RestartError> {
    let home = AgentsHome::from_env();
    if !restart_gate(&check_daemon_drift(&home).await) {
        return Ok(());
    }
    restart_daemon(
        &home,
        &daemon_lane().ok_or(RestartError::LaneMissing)?,
        false,
    )
    .await
    .map(|_| ())
}

/// Order the daemon-only drift repair before the `rm` RPC.
pub async fn rm_after_drift_repair<T>(
    state: &DriftState,
    restart: impl std::future::Future<Output = Result<(), RestartError>>,
    call: impl std::future::Future<Output = T>,
) -> Result<T, ()> {
    if matches!(state, DriftState::Drifted { .. }) {
        restart.await.map_err(|error| {
            eprintln!("rm refused: daemon-only restart failed: {error}");
        })?;
    }
    Ok(call.await)
}

/// Render the codex upgrade outcome into (stdout lines, stderr lines,
/// failed). Pure and unit-tested: `failed` ONLY on [`UpgradeOutcome::Failed`]
/// - a held or refused upgrade is reported and NOT failed, because the
/// transaction refused BEFORE mutating and the fleet is otherwise healed.
pub(crate) fn render_upgrade(
    outcome: &crate::codex_daemon_upgrade::UpgradeOutcome,
) -> (Vec<String>, Vec<String>, bool) {
    use crate::codex_daemon_upgrade::UpgradeOutcome;
    match outcome {
        UpgradeOutcome::Absent => (
            Vec::new(),
            vec!["fno restart: no codex CLI on this machine; the shared-daemon upgrade leg is skipped.".to_string()],
            false,
        ),
        UpgradeOutcome::ReusedCurrent { installed, live } => {
            let say = format!(
                "fno restart: codex app-server reused (installed {}, live {}).",
                installed.as_deref().unwrap_or("unreadable"),
                live.as_deref().unwrap_or("unreadable"),
            );
            (vec![say], Vec::new(), false)
        }
        UpgradeOutcome::Held {
            kind: _,
            reason,
            installed,
            live,
            pid,
        } => {
            let say = format!(
                "fno restart: codex app-server held ({reason}; installed {}, live {}, pid {}).",
                installed.as_deref().unwrap_or("unreadable"),
                live.as_deref().unwrap_or("unreadable"),
                pid.map(|p| p.to_string()).unwrap_or_else(|| "?".to_string()),
            );
            (Vec::new(), vec![say], false)
        }
        UpgradeOutcome::Refused { reason, threads } => {
            let say = format!(
                "fno restart: codex upgrade refused before mutation ({reason}); {} thread(s) hold the daemon as-is.",
                threads.len()
            );
            (Vec::new(), vec![say], false)
        }
        UpgradeOutcome::Failed {
            reason,
            threads,
            missing_ids,
        } => {
            let say = format!(
                "fno restart: codex upgrade FAILED ({reason}); snapshot {} thread(s), missing after restart: [{}]. NO success is claimed.",
                threads.len(),
                missing_ids.join(", "),
            );
            (Vec::new(), vec![say], true)
        }
        UpgradeOutcome::Upgraded {
            before,
            after,
            threads,
            config_unchanged,
            model_context_window_before,
            model_context_window_after,
        } => {
            let say = format!(
                "fno restart: codex app-server upgraded ({} -> {}, {} thread(s) re-read; config {}; model_context_window {:?} -> {:?}).",
                before.get("live").and_then(|v| v.as_str()).unwrap_or("?"),
                after.get("live").and_then(|v| v.as_str()).unwrap_or("?"),
                threads.len(),
                if *config_unchanged { "unchanged" } else { "CHANGED" },
                model_context_window_before,
                model_context_window_after,
            );
            (vec![say], Vec::new(), false)
        }
    }
}

/// The verdict fold: a failed daemon leg, a failed mux leg, a failed codex
/// upgrade leg, or a spared store keeper each mean the fleet is NOT healed.
/// Pure so the contract "every unhealed leg fails the command" is unit-testable.
fn verdict(
    code: i32,
    mux_failed: bool,
    spared_keeper: bool,
    upgrade_failed: bool,
) -> (bool, &'static str) {
    let ok = code == 0 && !mux_failed && !spared_keeper && !upgrade_failed;
    (ok, if ok { "ok" } else { "FAILED" })
}

/// Render a restart outcome into (stdout line, optional stderr line, exit code).
/// Pure so the observable states (swapped / forced / was-down / failed) are unit
/// testable without spawning a daemon. A failure always carries a stderr line
/// and a nonzero code (Locked Decision: a failed restart is loud, never a silent
/// "restarted"); the forced arm records that a process was KILLED, not drained,
/// and a note (e.g. --force declining a recycled pid) rides on stderr at exit 0.
pub fn render_restart(
    outcome: &Result<RestartOutcome, RestartError>,
) -> (Option<String>, Option<String>, i32) {
    match outcome {
        Ok(RestartOutcome {
            old_pid: Some(old),
            new_pid,
            forced: false,
            note,
        }) => (
            Some(format!("restarted: pid {old} -> {new_pid}")),
            note.clone(),
            0,
        ),
        Ok(RestartOutcome {
            old_pid: Some(old),
            new_pid,
            forced: true,
            note: Some(note),
        }) => (
            // Escalated graceful restart: `forced: true` + a note only arises
            // here, so the note is the discriminator.
            Some(format!("restarted (escalated): pid {old} -> {new_pid}")),
            Some(note.clone()),
            0,
        ),
        Ok(RestartOutcome {
            old_pid: Some(old),
            new_pid,
            forced: true,
            note: None,
        }) => (
            Some(format!("forced: killed pid {old} -> {new_pid}")),
            None,
            0,
        ),
        Ok(RestartOutcome {
            old_pid: None,
            new_pid,
            forced: _,
            note,
        }) => (
            Some(format!(
                "daemon was not running; started fresh (pid {new_pid})"
            )),
            note.clone(),
            0,
        ),
        Err(e) => (None, Some(format!("fno-agent: {e}")), 1),
    }
}

/// `restart --hold <reason>`: place the hold marker FIRST, so no client or
/// launchd relaunch can rebind while the daemon drains, then stop the daemon.
/// A stop that fails leaves the hold in place and says so.
pub async fn run_hold(reason: &str, json: bool) -> i32 {
    let home = AgentsHome::from_env();
    if reason.trim().is_empty() {
        eprintln!("fno restart: --hold needs a reason, so the refused caller can read why");
        return 2;
    }
    if let Err(e) = crate::hold_marker::place_hold(&home, reason) {
        eprintln!("fno restart: cannot write the hold marker: {e}");
        return 1;
    }
    use crate::client::DaemonStop;
    let (stopped, code) = match crate::client::stop_daemon(&home).await {
        Ok(DaemonStop::Exited { pid } | DaemonStop::Escalated { pid }) => (Some(pid), 0),
        Ok(DaemonStop::WasDown) => (None, 0),
        Err(e) => {
            eprintln!("fno restart: hold placed, but the stop failed: {e}");
            (None, 1)
        }
    };
    let line = match stopped {
        Some(pid) => format!("held: daemon pid {pid} stopped; no start until --release"),
        None if code == 0 => "held: no daemon was serving; no start until --release".to_string(),
        None => "held: the daemon may still run; the marker blocks every restart of it".to_string(),
    };
    if json {
        println!(
            "{}",
            json!({"held": true, "stopped_pid": stopped, "reason": reason})
        );
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
    code
}

/// `restart --release`: lift the hold, then start a daemon.
pub async fn run_release(json: bool) -> i32 {
    let home = AgentsHome::from_env();
    let lifted = match crate::hold_marker::release_hold(&home) {
        Ok(prior) => prior,
        Err(e) => {
            eprintln!("fno restart: cannot remove the hold marker: {e}");
            return 1;
        }
    };
    let started = match daemon_lane() {
        Some(lane) => crate::client::ensure_daemon(&home, &lane).await,
        None => {
            eprintln!("fno restart: {}", RestartError::LaneMissing);
            return 1;
        }
    };
    let line = match (&lifted, &started) {
        (Some(hold), Ok(())) => format!("released: hold ({}) lifted; daemon serving", hold.reason),
        (None, Ok(())) => "no hold was set; daemon serving".to_string(),
        (_, Err(e)) => format!("hold lifted, but the daemon did not start: {e}"),
    };
    if json {
        println!(
            "{}",
            json!({"released": lifted.is_some(), "serving": started.is_ok()})
        );
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
    i32::from(started.is_err())
}

/// Dispatch `fno-agent restart`: swap a (possibly stale) daemon for one built
/// from the current binary. SIGTERM the running daemon (graceful drain; PTY
/// workers survive), wait for the socket to clear, lazy-start fresh. With
/// `force`, SIGKILL the lockfile holder first and lazy-start fresh. The mux
/// leg (default `--stale-idle`; every live session with `mux`) rides the
/// shared kill-selector in the fno crate, so the refusal and the preserved
/// list reach the operator instead of being captured and dropped.
/// With `json`, stdout carries ONE machine line (the summary object the
/// Python adapter parses); every human receipt moves to stderr.
pub async fn run_restart(
    force: bool,
    json: bool,
    if_drifted: bool,
    if_down: bool,
    mux: bool,
    no_codex_swap: bool,
) -> i32 {
    let home = AgentsHome::from_env();
    // The chain-only gates run from hooks: a held daemon is the operator's
    // choice, so they stay quiet instead of failing every session start.
    if (if_drifted || if_down) && crate::hold_marker::read_hold(&home).is_some() {
        return 0;
    }
    // Taken before the drift read: a read made while another restart runs can
    // say down about a daemon that restart is about to start.
    let running = lock_restart(&home);
    if if_down && matches!(running, Ok(None)) {
        return 0;
    }
    if gated_restart_declines(&home, if_drifted, if_down).await {
        return 0;
    }
    // Hooks and the reboot backstop run `--if-down` with nobody reading its
    // output. The note goes down first, so a killed run leaves it too.
    let began = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    if if_down {
        write_note(
            &home,
            &format!("the daemon restart that began at {began} has not finished"),
        );
    }
    let (code, failure) = restart_legs(&home, force, json, mux, no_codex_swap).await;
    match failure {
        None => {
            std::fs::remove_file(home.restart_note()).ok();
        }
        Some(cause) if if_down => write_note(
            &home,
            &format!("the daemon restart that began at {began} failed: {cause}"),
        ),
        Some(_) => {}
    }
    drop(running);
    code
}

/// The one-restart-at-a-time lock. `Ok(None)` means another restart holds it.
fn lock_restart(home: &AgentsHome) -> std::io::Result<Option<crate::chokepoint::Held>> {
    crate::chokepoint::try_take(
        &crate::chokepoint::HARNESS_DAEMON,
        &home.restart_lock(),
        "daemon-restart",
    )
}

fn write_note(home: &AgentsHome, line: &str) {
    if let Err(error) = std::fs::write(home.restart_note(), line) {
        eprintln!("fno restart: cannot write its note: {error}");
    }
}

/// What `fno agent session status` and `fno doctor` print while the newest unattended
/// restart has not succeeded. It names no repair while a restart runs: a plain
/// one does not wait, so the advice would start a second beside it.
pub fn unfinished_restart(home: &AgentsHome) -> Option<String> {
    let line = std::fs::read_to_string(home.restart_note()).ok()?;
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if matches!(lock_restart(home), Ok(None)) {
        return Some(line.to_string());
    }
    Some(format!("{line}; run `fno restart`"))
}

/// Every leg of one restart: the exit code, and the cause when it failed.
async fn restart_legs(
    home: &AgentsHome,
    force: bool,
    json: bool,
    mux: bool,
    no_codex_swap: bool,
) -> (i32, Option<String>) {
    let lane = daemon_lane();
    // The thread snapshot: taken BEFORE the swap, compared after by FULL
    // session id - a row that comes back under the same name with a
    // different id is lost, and the receipt says so.
    let before = read_thread_rows(home);
    let outcome = match &lane {
        Some(lane) => restart_daemon(home, lane, force).await,
        None => Err(RestartError::LaneMissing),
    };
    let old_pid = outcome.as_ref().ok().and_then(|o| o.old_pid);
    let new_pid = outcome.as_ref().ok().map(|o| o.new_pid);
    let (out, err, code) = render_restart(&outcome);
    // In --json mode stdout stays parseable: the keepers line is the machine
    // surface, so human receipts land on stderr beside the errors.
    let say = |line: &str| {
        if json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    };
    if let Some(line) = out {
        say(&line);
    }
    if let Some(line) = &err {
        eprintln!("{line}");
    }
    if code != 0 {
        let cause = err
            .as_deref()
            .and_then(|e| e.lines().rev().find(|l| !l.trim().is_empty()))
            .unwrap_or("no cause captured");
        eprintln!("{}", failed_summary_line(&build_rev(), cause.trim()));
        eprintln!("{}", skipped_legs_line(mux));
        return (code, Some(cause.trim().to_string()));
    }
    // The preserved/lost read: after the fresh daemon answers, re-read the
    // registry and compare by full session id. Every before-row that is
    // still present with the same id prints as preserved; one that is gone
    // or changed prints as lost with what the row now carries.
    let after = read_thread_rows(home);
    for row in &before {
        let kept = after.iter().find(|candidate| {
            candidate.session_id.is_some() && candidate.session_id == row.session_id
        });
        match kept {
            Some(_) => say(&format!(
                "fno restart: thread {} ({}) preserved with session {}.",
                row.name,
                row.harness.as_deref().unwrap_or("unknown"),
                row.session_id.clone().unwrap_or_default(),
            )),
            None => say(&format!(
                "fno restart: thread {} ({}) LOST across the restart (session {:?}).",
                row.name,
                row.harness.as_deref().unwrap_or("unknown"),
                row.session_id,
            )),
        }
    }
    // change 6: cycle the stale store keepers. A store cycle ends
    // nothing a person can see (the graph on disk survives; the next read
    // respawns the keeper on this binary), so this leg is not behind
    // --force/--mux gating. Spared keepers fail the command: a spared keeper
    // was NOT healed.
    let (cycled, stale_panes) = crate::census::cycle_stale_store_keepers().await;
    say_keeper_cycle(&cycled, stale_panes, &say);
    // The codex shared-daemon leg: the session-preserving upgrade
    // transaction, riding the SAME restart receipt as every other
    // component. Reused-current, held, refused, upgraded, or failed - and
    // ONLY a post-restart verification failure fails the command.
    // A swap killed partway is worse than a late one, so a short-limit caller
    // skips it and the next plain restart runs it.
    let upgrade_outcome = if no_codex_swap {
        None
    } else {
        Some(crate::codex_daemon_upgrade::codex_daemon_upgrade_transaction().await)
    };
    let (up_out, up_err, upgrade_failed) = upgrade_outcome
        .as_ref()
        .map(render_upgrade)
        .unwrap_or_default();
    for line in &up_out {
        say(line);
    }
    for line in &up_err {
        eprintln!("{line}");
    }
    // The pr-watch LaunchAgent embeds an absolute binary path that a daemon
    // swap never re-renders (`fno restart` reaches no launchd job);
    // re-render and bounce it, the same tail `fno update` appends.
    // The command self-gates on pr_watch.enabled and prints its own skip line
    // then, so this is not behind --force, matching the keeper cycle above.
    // Receipt lands BEFORE the summary, which stays the last stdout line.
    let (said, rc) = crate::pr_watch::refresh::leaf_output(&[]);
    let said = said.trim();
    if rc == 0 {
        if said.is_empty() {
            say("fno restart: pr-watch refreshed.");
        } else {
            say(&format!("fno restart: {said}"));
        }
    } else {
        eprintln!(
            "fno restart: pr-watch refresh failed (rc={rc}); run `fno do pr watch refresh` by hand."
        );
    }
    // The mux leg: pane-less stale-wire servers heal automatically; --mux
    // adds stale-with-panes and every current-wire session. The shared
    // kill-selector owns the session policy and its refusal - this command
    // holds none of its own. Its JSON object folds into the summary below,
    // so the operator sees the preserved list the kill measured.
    let selector = if mux { "--all" } else { "--stale-idle" };
    // Bounded: a wedged server must fail the mux leg, not park the restart.
    let mut kill = std::process::Command::new(crate::scrape::fno_bin());
    kill.args(["mux", "kill-server", selector, "--json"]);
    let mux_out = crate::bounded_cmd::output_with_timeout_result(kill, 600);
    // The selector's stderr carries the human narratives (the spared line,
    // the unkept refusal): relay them - capturing and dropping them is the
    // exact gap that deleted this leg from the operator's view.
    if let Ok(out) = &mux_out {
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in stderr.lines().filter(|l| !l.trim().is_empty()) {
            eprintln!("{line}");
        }
    }
    let mux_summary: Option<serde_json::Value> = match &mux_out {
        Ok(out) => serde_json::from_slice(&out.stdout).ok().or(None),
        Err(_) => None,
    };
    let mux_kill: Option<MuxKill> = mux_summary
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let mux_failed = match &mux_out {
        Ok(out) => !out.status.success(),
        Err(_) => true,
    };
    if let Some(kill) = &mux_kill {
        for line in mux_server_lines(kill) {
            say(&line);
        }
    }
    if mux_failed {
        eprintln!("{}", mux_failed_line(mux_kill.as_ref()));
    }

    // The post-mux keeper refresh. The pre-kill cycle above cannot
    // see a keeper the OLD server spawned during the kill window (measured:
    // one survived under launchd and needed a separate watchdog reap). After
    // a PROVEN kill, run the stale-keeper cycle again on this binary; a
    // keeper still busy is reported spared and fails the command, never a
    // force-kill.
    let post_mux = post_mux_kill(&mux_kill);
    let (post_mux_keepers, post_mux_unproven) = if post_mux {
        let (cycled2, _stale2) = crate::census::cycle_stale_store_keepers().await;
        // The stale-pane-keeper note belongs to the pre-kill pass only (pane
        // keepers are never cycled); the post-kill pass is about store
        // keepers, so the note would just repeat the pre-kill line.
        say_keeper_cycle(&cycled2, 0, &say);
        let unproven = cycled2.iter().any(|c| c.result != "cycled");
        let keepers = cycled2
            .iter()
            .map(|c| {
                serde_json::json!({
                    "graph": c.graph, "old_pid": c.old_pid, "result": c.result,
                })
            })
            .collect::<Vec<_>>();
        (keepers, unproven)
    } else {
        (Vec::new(), false)
    };

    // Machine-readable summary; the last machine line (only the closing
    // verdict follows it, on stderr in --json mode), so an orchestrator
    // parses it without guessing. `components` names one row per component
    // (old pid -> new pid, or unchanged); `preserved` folds every session's
    // kept panes and threads into one list.
    let mut components = vec![json!({
        "kind": "daemon",
        "name": "agents-daemon",
        "old_pid": old_pid,
        "new_pid": new_pid,
    })];
    components.push(json!({
        "kind": "codex-app-server",
        "outcome": serde_json::to_value(&upgrade_outcome).unwrap_or(serde_json::Value::Null),
    }));
    let mut preserved: Vec<serde_json::Value> = Vec::new();
    for row in &after {
        if let Some(sid) = &row.session_id {
            preserved.push(json!({
                "kind": "thread",
                "name": row.name,
                "session_id": sid,
            }));
        }
    }
    for session in mux_kill.iter().flat_map(|m| &m.sessions) {
        if session.killed {
            components.push(json!({
                "kind": "mux-server",
                "name": session.session,
                "old_pid": serde_json::Value::Null,
                "new_pid": "unchanged",
            }));
        } else {
            components.push(json!({
                "kind": "mux-server",
                "name": session.session,
                "result": if session.failed { "failed" } else { "skipped" },
                "unkept": session.unkept,
            }));
        }
        preserved.extend(session.preserved.iter().cloned());
    }
    let summary = json!({
        "daemon": if code == 0 { "restarted" } else { "failed" },
        "components": components,
        "preserved": preserved,
        "store_keepers": cycled.iter().map(|c| serde_json::json!({
            "graph": c.graph, "old_pid": c.old_pid, "result": c.result,
        })).collect::<Vec<_>>(),
        "pane_keepers_stale": stale_panes,
        "mux": mux_summary,
        "post_mux_store_keepers": post_mux_keepers,
        "post_mux_keeper_refresh": if !post_mux {
            "skipped"
        } else if post_mux_unproven {
            "unproven"
        } else {
            "proved"
        },
        "ok": verdict(code, mux_failed, cycled.iter().any(|c| c.result != "cycled") || post_mux_unproven, upgrade_failed).0,
        "verdict": verdict(code, mux_failed, cycled.iter().any(|c| c.result != "cycled") || post_mux_unproven, upgrade_failed).1,
    });
    println!("fno restart: keepers {summary}");
    let legs_failed = cycled.iter().any(|c| c.result != "cycled")
        || post_mux_unproven
        || mux_failed
        || upgrade_failed;
    // The closing line names whether the daemon now runs the build on disk;
    // a restart that leaves it on an older build fails the command.
    let daemon = match check_daemon_drift(home).await {
        DriftState::Fresh => Ok(format!(
            "daemon pid {} runs the new build {}",
            new_pid.map_or("?".to_string(), |p| p.to_string()),
            build_rev()
        )),
        DriftState::Drifted { .. } => Err("the daemon still runs an older build".to_string()),
        DriftState::DaemonDown => Err("no daemon is running after the restart".to_string()),
        DriftState::Unknown => Err("could not confirm which build the daemon runs".to_string()),
    };
    match (&daemon, legs_failed) {
        (Ok(line), false) => say(&format!("fno restart: done; {line}.")),
        (Ok(line), true) => {
            eprintln!("fno restart: FAILED: a fleet leg did not heal (see above); {line}.")
        }
        (Err(line), _) => eprintln!(
            "fno restart: FAILED: {line}; build on disk {}.",
            build_rev()
        ),
    }
    let failure = match daemon {
        Err(line) => Some(line),
        Ok(_) if legs_failed => Some("the daemon runs, but another leg did not heal".to_string()),
        Ok(_) => None,
    };
    (i32::from(failure.is_some()), failure)
}

/// The first 12 characters of the build this binary carries.
fn build_rev() -> String {
    env!("FNO_AGENT_GIT_REV").chars().take(12).collect()
}

/// The failure receipt. The daemon swap can fail while a daemon serves
/// THIS build fine (its status read answered an error), so the line reports
/// the incompleteness and the cause; it never verdicts which build runs.
fn failed_summary_line(build: &str, cause: &str) -> String {
    format!("fno restart: FAILED: restart did not complete (build on disk {build}): {cause}")
}

/// The legs a failed daemon swap never reached, named so the operator does
/// not read silence as health. Every heal leg rides a serving daemon whose
/// state the swap did not reach.
fn skipped_legs_line(mux: bool) -> String {
    let legs = vec![
        "the thread preserved/lost read",
        "the store-keeper cycle",
        "the codex app-server upgrade",
        "the pr-watch refresh",
        if mux {
            "the mux kill"
        } else {
            "the stale-idle mux heal"
        },
        "the post-mux keeper refresh",
    ];
    format!(
        "fno restart: the daemon leg failed first, so {} did not run.",
        legs.join(", ")
    )
}

/// The post-mux keeper-refresh gate: a second stale-keeper pass
/// earns its run only on a PROVEN kill - the kill selector's summary naming a
/// killed session. Report-only rows, a failed mux leg, and a lost summary all
/// read as "not proven", so the pass never launches without a kill that could
/// have orphaned a keeper.
fn post_mux_kill(mux_kill: &Option<MuxKill>) -> bool {
    mux_kill
        .as_ref()
        .is_some_and(|m| m.sessions.iter().any(|s| s.killed))
}

/// The `fno mux kill-server --json` object, read once. Only the per-session
/// rows matter here; the raw object still rides the summary whole.
#[derive(Debug, serde::Deserialize)]
struct MuxKill {
    #[serde(default)]
    sessions: Vec<MuxKillSession>,
}

#[derive(Debug, serde::Deserialize)]
struct MuxKillSession {
    session: String,
    killed: bool,
    #[serde(default)]
    preserved: Vec<serde_json::Value>,
    /// Set on a refused row; an older `fno` omits it.
    #[serde(default)]
    unkept: Option<usize>,
    /// The kill itself failed and the server still runs.
    #[serde(default)]
    failed: bool,
}

/// One line per mux server the kill reached: restarted with its kept panes,
/// or skipped with its unkept count, so a refusal on one server never reads
/// as the whole leg failing.
fn mux_server_lines(kill: &MuxKill) -> Vec<String> {
    kill.sessions
        .iter()
        .map(|s| {
            if s.killed {
                format!(
                    "fno restart: mux server {}: restarted ({} kept pane(s) preserved).",
                    s.session,
                    s.preserved.len()
                )
            } else if s.failed {
                format!(
                    "fno restart: mux server {}: the kill failed; it still runs the old build.",
                    s.session
                )
            } else {
                match s.unkept {
                    Some(n) => format!(
                        "fno restart: mux server {}: skipped, {n} unkept pane(s).",
                        s.session
                    ),
                    None => format!(
                        "fno restart: mux server {}: skipped, unkept pane(s).",
                        s.session
                    ),
                }
            }
        })
        .collect()
}

/// The mux-leg failure line: the servers left on the old build by name,
/// else the generic line (a lost summary, a wedged server).
fn mux_failed_line(kill: Option<&MuxKill>) -> String {
    let left: Vec<&str> = kill
        .iter()
        .flat_map(|m| &m.sessions)
        .filter(|s| !s.killed)
        .map(|s| s.session.as_str())
        .collect();
    if left.is_empty() {
        "fno restart: the mux leg failed; its refusal is above.".to_string()
    } else {
        format!(
            "fno restart: mux server(s) {} were not restarted (see above); the others were.",
            left.join(", ")
        )
    }
}

/// The keeper-cycle receipts (shared by the full restart and the
/// `--keepers-only` leg): one line per cycled keeper, one per spared keeper,
/// plus the stale-pane-keeper note. `say` routes the human lines (stdout
/// human mode, stderr in `--json` mode so stdout stays the one machine
/// line); a spared keeper is loud on stderr either way.
fn say_keeper_cycle(
    cycled: &[crate::census::CycledKeeper],
    stale_panes: usize,
    say: &dyn Fn(&str),
) {
    for c in cycled {
        if c.result == "cycled" {
            say(&format!(
                "fno restart: store keeper {} pid {:?} shut down (stale build; respawns on next read).",
                c.graph.as_deref().unwrap_or("unknown graph"),
                c.old_pid
            ));
        } else {
            eprintln!(
                "fno restart: store keeper {} {}; it was NOT refreshed.",
                c.graph.as_deref().unwrap_or("unknown graph"),
                c.result
            );
        }
    }
    if stale_panes > 0 {
        say(&format!(
            "fno restart: {stale_panes} pane keeper(s) run an older build; kept with their panes, current when each pane ends."
        ));
    }
}

/// The `--keepers-only` leg: run ONLY the stale-store-keeper cycle
/// and print the same `keepers` machine line the full restart prints. Never
/// restarts the daemon, touches mux servers, upgrades codex, or refreshes
/// pr-watch. Exit 0 only when every keeper found is proven cycled; a busy or
/// unresponsive keeper is reported spared and fails the command (never an
/// unproven kill). `fno restart --mux` drives this after each mux
/// kill, closing the gap where a keeper spawned by the OLD server outlived
/// the restart.
pub async fn run_keepers_only(json: bool) -> i32 {
    let (cycled, stale_panes) = crate::census::cycle_stale_store_keepers().await;
    say_keeper_cycle(&cycled, stale_panes, &|line| {
        if json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    });
    let spared = cycled.iter().any(|c| c.result != "cycled");
    let (ok, label) = verdict(0, false, spared, false);
    let summary = json!({
        "store_keepers": cycled.iter().map(|c| serde_json::json!({
            "graph": c.graph, "old_pid": c.old_pid, "result": c.result,
        })).collect::<Vec<_>>(),
        "pane_keepers_stale": stale_panes,
        "ok": ok,
        "verdict": label,
    });
    println!("fno restart: keepers {summary}");
    i32::from(spared)
}

#[cfg(test)]
#[path = "restart_run_tests.rs"]
mod tests;
