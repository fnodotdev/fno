//! zcode's headless lane: a one-shot `-p` create whose minted `sess_<uuid>`
//! becomes a persistent registry identity, and `ask` resumes by name with
//! `--resume`. Measured 2026-09-29 (ZCode.app 3.14.3): create and resume both
//! run one turn per process; the stream-json event stream tees to the
//! worker's log, so a run is watchable live and steerable between turns via
//! ask. The interactive TUI is unbuildable on that install (no `@zcode/tui`
//! beside zcode.cjs), so there is no keeper child and no pane lane; the row
//! is an identity row, not a liveness claim.

use std::io::{BufRead, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::claude_ask::AskOutcome;
use crate::paths::AgentsHome;
use crate::state::{load_registry, update_registry, Registry, RegistryEntry};

use super::name_collision::{self as spawn_collision, Resolution};

/// The ask/create turn's ceiling when the caller passes none. A seed turn of
/// a real task outlives this only when the caller names a longer --timeout.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

impl AskOutcome {
    fn error(msg: impl Into<String>, code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("{}\n", msg.into()),
            exit_code: code,
        }
    }
    fn reply(text: String) -> Self {
        Self {
            stdout: format!("{text}\n"),
            stderr: String::new(),
            exit_code: 0,
        }
    }
}

/// The headless turn's argv. `--mode yolo` is zcode's own headless default
/// and the bypass carrier (run.ts DEFAULT_HEADLESS_PROMPT_MODE); an explicit
/// --permission-mode replaces it (the gate admits row-mapped modes, and the
/// lane honors them rather than silently downgrading). `--output-format
/// stream-json` makes every event land in the log as it happens - the live
/// view the lane exists to provide. Passthrough args ride last, after every
/// fno-owned flag; the identity and posture flags are REFUSED so passthrough
/// can never swap the session id or demote the posture (grok's fence, same
/// reason).
/// The turn's `--mode` value: an explicit row-mapped mode wins unless yolo
/// was asked for; yolo is zcode's own headless default and bypass carrier.
fn resolve_mode(permission_mode: Option<&str>, yolo: bool) -> String {
    match permission_mode.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) if !yolo => m.to_string(),
        _ => "yolo".to_string(),
    }
}

fn build_argv(
    session: Option<&str>,
    prompt: &str,
    permission_mode: Option<&str>,
    yolo: bool,
    harness_args: &[String],
) -> Result<Vec<String>, String> {
    const FORBIDDEN: [&str; 7] = [
        "-p",
        "--prompt",
        "--resume",
        "--mode",
        "--output-format",
        "-m",
        "--model",
    ];
    for flag in harness_args {
        // Match the bare token too, so --mode=plan trips the same refusal as
        // a bare --mode: the owner check is on the axis, not the spelling.
        let bare = flag.split('=').next().unwrap_or(flag);
        if FORBIDDEN.contains(&bare) {
            return Err(format!(
                "zcode headless owns {bare}; passthrough may not set it"
            ));
        }
    }
    let mode = resolve_mode(permission_mode, yolo);
    // Equal-form seed, probed 2026-09-30: zcode's parser rejects a
    // dash-leading value after `-p` ("Option '-p' argument is ambiguous")
    // and its own error names `--prompt=-XYZ` as the escape; the equal-form
    // round-trips a dash-leading prompt (PONG). The seed binds to the flag,
    // so it can never be read as a launcher flag.
    let mut argv = vec![
        "zcode".to_string(),
        format!("--prompt={prompt}"),
        "--mode".to_string(),
        mode,
        "--output-format".to_string(),
        "stream-json".to_string(),
    ];
    if let Some(session_id) = session {
        argv.push("--resume".to_string());
        argv.push(session_id.to_string());
    }
    argv.extend(harness_args.iter().cloned());
    Ok(argv)
}

/// Drive one `zcode -p` turn: stdout streams line by line into the worker's
/// log (the live view) while the full text is captured for the parser;
/// stderr is captured for classification. Mirrors run_agy's tee and grok's
/// reap/grace ordering.
fn run_turn(
    argv: &[String],
    log_path: &Path,
    cwd: &Path,
    timeout: Option<Duration>,
    name: &str,
    session: Option<&str>,
    watch_stamp: Option<(&AgentsHome, &str, bool)>,
) -> Result<(crate::zcode::ZcodeTurn, u32), (String, i32)> {
    use std::process::Stdio;

    let tee_fh = crate::subprocess_ask::open_tee(log_path)
        .map_err(|e| (format!("cannot open zcode output tee: {e}"), 2))?;
    let tee = std::sync::Arc::new(std::sync::Mutex::new(tee_fh));

    let argv = crate::spawn_gate::qos_wrap(cwd, argv.to_vec());
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    // Detached stdin: a headless turn never reads input.
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.current_dir(cwd);
    crate::claims::stamp_command_env(&mut cmd, Some(name), "zcode", session);
    crate::spawn::git_identity::stamp(&mut cmd);
    // The one-shot identity every consumer keys on.
    cmd.env("FNO_AGENT_SUBSTRATE", "headless");
    // The watch opt-in is this spawn's alone, so the child never passes it
    // on to a spawn of its own.
    cmd.env_remove(crate::claude_ask::SHOW_ROW_ENV);
    // Own process group so SIGTERM/SIGKILL/SIGINT reach zcode's children.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    let mut child =
        match cmd.spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err((
                "zcode binary not found on PATH; the one-time setup puts a zcode launcher on PATH"
                    .to_string(),
                13,
            )),
            Err(e) => return Err((format!("OSError invoking zcode: {e}"), 2)),
        };

    let pid = child.id();
    // The row exists from the first moment and carries the pid and the
    // watch opt-in, so the child's session report joins it instead of
    // minting a twin the end write would have to refuse.
    if let Some((stamp_home, from_name, watch_row)) = watch_stamp {
        crate::runtime::headless_row::stamp_spawn(
            stamp_home,
            name,
            "zcode",
            &cwd.to_string_lossy(),
            pid,
            watch_row,
            None,
        );
        // If this lane dies before the wait returns, the daemon speaks for it.
        crate::runtime::headless_exit_watch::arm(stamp_home, name, from_name, pid);
    }
    let _sigint_guard = crate::subprocess_ask::SigintForwarder::install(pid);
    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take().expect("stderr piped");

    // stdout: tee every line as it arrives (live view); capture only a
    // bounded tail for the parser. Identity rides every event line and the
    // reply rides the final result line, so the tail carries both and a
    // long turn's stream never grows the resident set.
    const CAPTURED_TAIL_CAP: usize = 2 * 1024 * 1024;
    let tee_stdout = tee.clone();
    let stdout_handle = std::thread::spawn(move || {
        let mut captured = String::new();
        let mut reader = std::io::BufReader::new(stdout_pipe);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    captured.push_str(&line);
                    if captured.len() > CAPTURED_TAIL_CAP {
                        let mut split = captured.len() - CAPTURED_TAIL_CAP;
                        while !captured.is_char_boundary(split) {
                            split += 1;
                        }
                        captured.drain(..split);
                    }
                    if let Ok(mut guard) = tee_stdout.lock() {
                        if guard.write_all(line.as_bytes()).is_ok() {
                            let _ = guard.flush();
                        }
                    }
                }
            }
        }
        captured
    });
    // stderr: captured for classification (bounded), never mixed into stdout.
    let stderr_handle = std::thread::spawn(move || {
        let mut text = String::new();
        let mut bounded = std::io::BufReader::new(stderr_pipe)
            .take((crate::zcode::TURN_STDERR_TAIL_CAP as u64) + 1);
        let _ = bounded.read_to_string(&mut text);
        text
    });

    let mut watchdog =
        crate::subprocess_ask::AskWatchdog::spawn(pid, Some(timeout.unwrap_or(DEFAULT_TIMEOUT)));
    let stdout_text = stdout_handle.join().unwrap_or_default();
    watchdog.cancel();
    let (exit_code, sigkill_escalated) =
        crate::subprocess_ask::wait_with_grace(pid, &mut child, 5.0);
    watchdog.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let was_timed_out = watchdog.timed_out() || sigkill_escalated;

    // Past the wait the exit is observed, so an error return settles the
    // stamp row and drops the watch record here; the end write settles the
    // success path. Left alone, an error row would sit Spawning over a dead
    // pid, and a node-bound watch record would page the lead for an exit
    // the lane saw.
    let settle = |code: i32| {
        if let Some((stamp_home, _, _)) = watch_stamp {
            crate::runtime::headless_row::stamp_exit(stamp_home, name, Some(code));
            crate::runtime::headless_exit_watch::disarm(stamp_home, name, pid);
        }
    };
    if crate::subprocess_ask::ask_interrupted() {
        settle(130);
        return Err(("interrupted".to_string(), 130));
    }
    if was_timed_out {
        settle(exit_code);
        return Err(("zcode turn timed out".to_string(), 12));
    }
    let turn = match crate::zcode::parse_turn_output(
        exit_code == 0,
        Some(exit_code),
        &stdout_text,
        &stderr_text,
    ) {
        Ok(turn) => turn,
        Err(e) => {
            settle(exit_code);
            return Err((e, 2));
        }
    };
    // The lane survived the wait, so the daemon must not keep speaking for
    // the pid.
    if let Some((stamp_home, _, _)) = watch_stamp {
        crate::runtime::headless_exit_watch::disarm(stamp_home, name, pid);
    }
    Ok((turn, pid))
}

fn derive_log_path(home: &AgentsHome, name: &str) -> PathBuf {
    home.root()
        .join("agents")
        .join("logs")
        .join(format!("{name}.jsonl"))
}

/// Orchestrate one zcode `spawn --substrate headless`: validate, collision
/// check, run the create turn, and bind the minted session id into a registry
/// row. The row is an IDENTITY row: the turn's process exits when the turn
/// ends, so the row reads Exited (retained until rm) - `ask` resumes the
/// zcode session by name, the log keeps the live record, and the reaper
/// retires a done worker like any other.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_zcode_once(
    home: &AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    cwd: &Path,
    yolo: bool,
    permission_mode: Option<&str>,
    timeout: Option<Duration>,
    harness_args: &[String],
    node: Option<&str>,
) -> AskOutcome {
    if let Err(msg) = crate::claude_ask::validate_spawn_inputs(name, from_name) {
        return AskOutcome::error(msg, 2);
    }
    let events = home.events_jsonl();
    let registry = match load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(error) => return AskOutcome::error(format!("registry read failed: {error}"), 12),
    };
    match spawn_collision::resolve(home, &registry, name) {
        Resolution::Refuse(line) => return AskOutcome::error(line, 2),
        Resolution::Registry(line) => return AskOutcome::error(line, 12),
        _ => {}
    }

    let prompt = if message.is_empty() { "hello" } else { message };
    let mode = resolve_mode(permission_mode, yolo);
    let log_path = derive_log_path(home, name);
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let argv = match build_argv(None, prompt, permission_mode, yolo, harness_args) {
        Ok(argv) => argv,
        Err(error) => return AskOutcome::error(error, 2),
    };
    // The watch opt-in is this spawn's alone; run_turn strips the child's
    // copy before exec.
    let watch_row = std::env::var(crate::claude_ask::SHOW_ROW_ENV)
        .ok()
        .as_deref()
        == Some("1");
    let turn_pid;
    let turn = match run_turn(
        &argv,
        &log_path,
        cwd,
        timeout,
        name,
        None,
        Some((home, from_name, watch_row)),
    ) {
        Ok((turn, pid)) => {
            turn_pid = pid;
            turn
        }
        Err((error, code)) => {
            emit_event(
                &events,
                "agent_ask_failed",
                &[
                    ("stage", "zcode-once".into()),
                    ("name", name.into()),
                    ("provider", "zcode".into()),
                    ("error", error.clone().into()),
                ],
            );
            return AskOutcome::error(error, code);
        }
    };
    let session_id = turn
        .session_id
        .expect("run_turn refuses a turn without a usable session id");

    // Row facts only the turn's end knows: the id read back from the turn's
    // own stream (callee-minted), the log, the lineage. The row itself is
    // already on disk (run_turn's pre-wait stamp); the end write adopts it
    // and fills these in, or inserts this literal when no row exists.
    let spawned_by = crate::spawn_lineage::ambient_lineage();
    let new_entry = RegistryEntry {
        route_provider_id: None,
        model_name: None,
        account_record_id: Some("default".to_string()),
        node: node.filter(|v| !v.is_empty()).map(str::to_string),
        substrate: Some("headless".into()),
        name: name.to_string(),
        short_id: session_id.clone(),
        legacy_provider: String::new(),
        launch_account: None,
        related_session_id: None,
        provider: Some("zcode".to_string()),
        model: None,
        model_basis: None,
        effort: None,
        requested_model: None,
        requested_provider: None,
        requested_effort: None,
        harness: Some("zcode".to_string()),
        predecessor_session_ids: Vec::new(),
        forked_from_session_id: None,
        cwd: cwd.to_string_lossy().to_string(),
        project_root: String::new(),
        session_id: Some(session_id.clone()),
        origin: Some("spawn".to_string()),
        spawn_trigger: None,
        legacy_claude_short_id: None,
        claude_session_uuid: None,
        messaging_socket_path: None,
        codex_session_id: None,
        gemini_session_id: None,
        mcp_channel_id: None,
        host_mode: None,
        cc_session_id: None,
        status: crate::AgentStatus::Exited,
        last_message_at: None,
        created_at: crate::daemon::now_rfc3339_like(),
        watch: watch_row,
        pid: None,
        pid_start_time: None,
        keeper_child_pid: None,
        log_path: Some(log_path.to_string_lossy().to_string()),
        last_reconciled_at: None,
        inside_leg: None,
        exited_at: None,
        mux: None,
        screen_state: None,
        role_level: None,
        role_scope: None,
        role_grantor: None,
        route_settings_path: None,
        delivery_policy: None,
        sandbox_posture: None,
        git_grant: None,
        ..RegistryEntry::new(Some(session_id.clone()), spawned_by)
    };
    let registry_path = home.registry_json();
    match update_registry(&registry_path, |reg| {
        finalize_turn_row(reg, name, &new_entry, &session_id, turn_pid, watch_row)
    }) {
        Ok(true) => {}
        Ok(false) => {
            // A concurrent spawn took the name mid-turn; the row wins, this
            // turn's output already landed in its own log.
            return AskOutcome::error(
                format!("agent {name} already exists (registered while the turn ran)"),
                2,
            );
        }
        Err(error) => {
            return AskOutcome::error(format!("registry write failed: {error}"), 12);
        }
    }

    emit_event(
        &events,
        "agent_ask_done",
        &[
            ("stage", "dispatch".into()),
            ("name", name.into()),
            ("provider", "zcode".into()),
            ("session_id", session_id.clone().into()),
            ("posture", mode.clone().into()),
        ],
    );
    let reply = turn.reply.unwrap_or_else(|| {
        format!(
            "session_id={session_id} posture={mode} log={}",
            log_path.display()
        )
    });
    AskOutcome::reply(reply)
}

/// The end write for a stamped one-shot turn: adopt the row this turn
/// produced (the pre-wait stamp, or the row the child's report minted or
/// joined with the turn's sid), finalize it with the turn's facts, refuse a
/// same-name row that holds neither our sid nor our pid, and fall back to a
/// plain insert when no row exists. `true` means the registry took the row.
fn finalize_turn_row(
    reg: &mut Registry,
    name: &str,
    new_entry: &RegistryEntry,
    turn_sid: &str,
    turn_pid: u32,
    watch_row: bool,
) -> bool {
    // The pid names the stamp row, and only a row of this run's own name
    // may adopt by it: pids recycle onto older runs' rows.
    if let Some(entry) = reg
        .entries
        .iter_mut()
        .find(|e| e.holds_session_id(turn_sid) || (e.name == name && e.pid == Some(turn_pid)))
    {
        entry.status = crate::AgentStatus::Exited;
        entry.watch = watch_row;
        entry.log_path = new_entry.log_path.clone();
        if entry.session_id.is_none() {
            entry.session_id = new_entry.session_id.clone();
        }
        if entry.harness_session_id.as_deref().unwrap_or("").is_empty() {
            entry.harness_session_id = new_entry.harness_session_id.clone();
        }
        if entry.short_id.is_empty() {
            entry.short_id = new_entry.short_id.clone();
        }
        if entry.origin.is_none() {
            entry.origin = new_entry.origin.clone();
        }
        if entry.provider.is_none() {
            entry.provider = new_entry.provider.clone();
        }
        if entry.spawned_by_session.is_none() {
            entry.spawned_by_session = new_entry.spawned_by_session.clone();
        }
        if entry.spawned_by_harness.is_none() {
            entry.spawned_by_harness = new_entry.spawned_by_harness.clone();
        }
        if entry.spawned_by_cwd.is_none() {
            entry.spawned_by_cwd = new_entry.spawned_by_cwd.clone();
        }
        true
    } else if reg.find(name).is_some() {
        false
    } else {
        reg.entries.push(new_entry.clone());
        true
    }
}

/// Client interceptor for the `ask` command on a zcode row: resume by name. The
/// turn runs fresh (`--prompt=<seed> --resume <sess>`), tees into the same
/// log, and the reply prints. Returns `None` for non-zcode targets (fall
/// through).
pub fn maybe_run_zcode_ask(
    home: &AgentsHome,
    params: &serde_json::Value,
    name: &str,
) -> Option<i32> {
    let provider_param = params.get("provider").and_then(|v| v.as_str());
    let registry = match load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(e) => {
            eprintln!(
                "fno-agent: cannot read agents registry at {:?}: {}",
                home.registry_json(),
                e
            );
            return Some(12);
        }
    };
    let existing_provider = registry
        .find_name_or_full_session_id(name)
        .map(|e| e.harness_name().to_string());
    let resolved = existing_provider.as_deref().or(provider_param);
    if resolved != Some("zcode") {
        return None; // not a zcode target; fall through
    }

    let entry = match registry.find_name_or_full_session_id(name) {
        Some(entry) => entry,
        None => {
            eprintln!("fno-agent: no zcode agent {name:?} in the registry; spawn one first");
            return Some(2);
        }
    };
    let Some(session_id) = entry
        .harness_session_id
        .as_deref()
        .filter(|id| crate::zcode::is_session_id(id))
        .map(str::to_string)
    else {
        eprintln!(
            "fno-agent: zcode agent {name:?} carries no usable session id; rm and spawn it again"
        );
        return Some(2);
    };

    let message = params.get("message").and_then(|v| v.as_str()).unwrap_or("");
    let cwd = crate::subprocess_ask::resolve_ask_cwd(params.get("cwd").and_then(|v| v.as_str()));
    let timeout = params
        .get("timeout")
        .and_then(|v| v.as_u64())
        .map(std::time::Duration::from_secs);
    let permission_mode = params.get("permission_mode").and_then(|v| v.as_str());
    let yolo = params
        .get("yolo")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let log_path = match entry.log_path.as_deref().map(PathBuf::from) {
        Some(path) => path,
        None => derive_log_path(home, name),
    };
    let argv = match build_argv(Some(&session_id), message, permission_mode, yolo, &[]) {
        Ok(argv) => argv,
        Err(error) => {
            eprintln!("fno-agent: {error}");
            return Some(2);
        }
    };
    match run_turn(
        &argv,
        &log_path,
        &cwd,
        timeout,
        name,
        Some(&session_id),
        None,
    ) {
        Ok((turn, _)) => {
            print!("{}", turn.reply.unwrap_or_default());
            let _ = crate::state::update_registry(&home.registry_json(), |reg| {
                if let Some(e) = reg.find_mut(name) {
                    e.last_message_at = Some(crate::daemon::now_rfc3339_like());
                    true
                } else {
                    false
                }
            });
            Some(0)
        }
        Err((error, code)) => {
            eprintln!("fno-agent: {error}");
            Some(code)
        }
    }
}

fn emit_event(events_path: &Path, kind: &str, fields: &[(&str, serde_json::Value)]) {
    crate::claude_ask::emit_event(events_path, kind, fields);
}

#[cfg(test)]
#[path = "zcode_ask_tests.rs"]
mod tests;
