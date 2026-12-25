//! Client interceptor for the `ask` command on an opencode target, plus
//! the headless one-shot dispatch (`dispatch_opencode_once`).
//!
//! opencode is hosted two ways: a serve thread (the `ask` resume path) and an
//! interactive PTY pane (which stays refused - no stateful client-side resume)
//! plus a headless
//! one-shot `opencode run --dangerously-skip-permissions "<prompt>"` (this module's `dispatch_opencode_once`,
//! substrate `headless`). A prose message is STATELESS like agy: plain-text
//! stdout, no session id minted here, no `--continue` resume from this path.
//! It reuses the shared `subprocess_ask` primitives (stdin `/dev/null`,
//! watchdog, process-group SIGINT) rather than duplicating agy's error
//! taxonomy. A footnote slash command on opencode 2.x cannot stay stateless:
//! `run` has no way left to expand one, so `dispatch_opencode_once` routes
//! it through `opencode_serve::dispatch_command_once` instead, which mints
//! a session over HTTP, sends the command to the one route that expands it,
//! and deletes the session once the reply is read. The caller still sees
//! one request in, one reply out.
//!
//! `ask` (resume-by-name) routes serve rows through the shared turn driver,
//! and `ask --answer allow_once|deny` replies to the row's pending permission ask;
//! other opencode rows still receive the explicit refusal instead of falling
//! through to `bin/client.rs`'s generic "provider is required" text.
//! Mirrors [`crate::agy_ask::maybe_run_agy_ask`]'s shape.

/// The refusal text. A pointer that stops at `--text <prompt>` is a remedy that
/// fails when followed literally: the bytes land in the composer and the command
/// still exits 0, so the sender reads "delivered" for a prompt that was never
/// submitted. Naming the submit key is the load-bearing half.
const ASK_REFUSAL: &str = "fno-agent: opencode has no stateful 'ask' resume \
    (pane-hosted, no client-side dispatch); drive the pane directly with \
    'fno mux pane send <pane> --raw --session <session> --text <prompt>'. \
    --raw is required: without it the payload is wrapped in an <fno_mail> envelope, \
    which makes a trailing submit key interior body text and refuses an empty one. \
    --text only fills the composer, it does not submit: append the TUI's submit key \
    (a trailing \\r, or a SECOND send of 'fno mux pane send <pane> --raw --text $'\\t'' \
    once the payload is large enough to render as a pasted block) or the prompt \
    sits there unsent.";

/// The `ask` params this interceptor reads, parsed once.
#[derive(Default, serde::Deserialize)]
struct AskParams {
    provider: Option<String>,
    answer: Option<String>,
    approval: Option<String>,
    message: Option<String>,
    from_name: Option<String>,
    model: Option<String>,
    timeout: Option<u64>,
}

/// Returns `None` for a non-opencode target, or a client exit code for an
/// opencode target. Serve rows receive a read-back reply; other shapes keep the
/// historical refusal.
pub fn maybe_run_opencode_ask(
    home: &crate::paths::AgentsHome,
    params: &serde_json::Value,
    name: &str,
) -> Option<i32> {
    let params: AskParams = match serde_json::from_value(params.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("fno-agent: ask params: {e}");
            return Some(2);
        }
    };
    let provider_param = params.provider.as_deref();
    let registry = match crate::state::load_registry(&home.registry_json()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "fno-agent: cannot read agents registry at {:?}: {}",
                home.registry_json(),
                e
            );
            return Some(12);
        }
    };
    let existing = registry.find_name_or_full_session_id(name);
    let existing_provider = existing.map(|e| e.harness_name());
    let resolved = existing_provider.or(provider_param);
    if resolved.map(Harness::parse) != Some(Harness::Opencode) {
        return None; // not an opencode target; fall through
    }
    if existing.is_some_and(|entry| {
        entry.harness_kind() == Harness::Opencode && entry.substrate.as_deref() == Some("thread")
    }) {
        if let Some(choice) = params.answer.as_deref() {
            let outcome = crate::opencode_serve::answer_registered_session(
                home,
                name,
                choice,
                params.approval.as_deref(),
            );
            if !outcome.stderr.is_empty() {
                eprintln!("{}", outcome.stderr.trim_end());
            }
            if !outcome.stdout.is_empty() {
                println!("{}", outcome.stdout.trim_end());
            }
            return Some(outcome.exit_code);
        }
        let message = params.message.as_deref().unwrap_or("");
        let from_name_stamped = crate::mail_cli::send::stamp_from(params.from_name.as_deref());
        let from_name = from_name_stamped.as_str();
        let model = params.model.as_deref();
        let timeout = params
            .timeout
            .map(std::time::Duration::from_secs)
            .unwrap_or(Duration::from_secs(600));
        let outcome = crate::opencode_serve::ask_registered_session(
            home, name, message, from_name, model, timeout,
        );
        if !outcome.stderr.is_empty() {
            eprint!("{}", outcome.stderr);
        }
        if !outcome.stdout.is_empty() {
            print!("{}", outcome.stdout);
        }
        return Some(outcome.exit_code);
    }
    eprintln!("{ASK_REFUSAL}");
    Some(2)
}

// ===========================================================================
// Headless one-shot dispatch (`opencode run`) - stateless, plain-text
// ===========================================================================

use crate::harness::Harness;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Default one-shot timeout; the outer watchdog bounds a headless `opencode run`
/// so a hang can't wedge the caller (a full /target run is long, so this is
/// generous). Caller may override via `timeout`.
pub(crate) const DEFAULT_ONE_SHOT_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) const OPENCODE_DEFAULT_MODEL: &str = "zai-coding-plan/glm-5.3";

/// v2's `--model` parses `provider/model`; a bare name reads as a provider
/// with an empty model and the turn dies mid-flight inside the server
/// (measured: `Model not found: glm-5.3-flash/.`). Refuse at the door and
/// name the qualified id the lane expects.
pub(crate) fn require_qualified_model(model: Option<&str>) -> Result<(), String> {
    match model {
        Some(m) if !m.is_empty() && !m.contains('/') => Err(format!(
            "opencode spells its model provider/model (e.g. zai-coding-plan/glm-5.3-flash); got bare {m:?}. Pass the qualified id."
        )),
        _ => Ok(()),
    }
}

/// Stdout/stderr/exit triple returned to the client (mirror of the sibling
/// provider `AskOutcome`s; each module owns its own nominal type).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOutcome {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl AskOutcome {
    pub(crate) fn ok_reply(reply: String) -> Self {
        Self {
            stdout: reply,
            stderr: String::new(),
            exit_code: 0,
        }
    }
    pub(crate) fn err(msg: impl Into<String>, code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("{}\n", msg.into()),
            exit_code: code,
        }
    }
}

pub(crate) fn apply_opencode_variant(model: &str, effort: &str) -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| "HOME is unavailable; cannot set OpenCode effort".to_string())?;
    apply_opencode_variant_at(
        &Path::new(&home).join(".local/state/opencode/model.json"),
        model,
        effort,
    )
}

pub(crate) fn apply_opencode_variant_at(
    path: &Path,
    model: &str,
    effort: &str,
) -> Result<(), String> {
    if model.is_empty() {
        return Err("OpenCode model is empty; cannot set effort".to_string());
    }
    if effort.is_empty() {
        return Err("--effort must be non-empty".to_string());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "OpenCode model path has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create OpenCode model state directory {}: {error}",
            parent.display()
        )
    })?;
    let locks = parent.join("locks");
    std::fs::create_dir_all(&locks).map_err(|error| {
        format!(
            "cannot create OpenCode model lock directory {}: {error}",
            locks.display()
        )
    })?;
    let lock_path = locks.join("model.json.lock");
    let _lock = crate::chokepoint::take(&crate::chokepoint::OPENCODE_ASK, &lock_path)
        .map_err(|error| format!("cannot lock OpenCode model state: {error}"))?;

    let mut data: serde_json::Value = if path.exists() {
        serde_json::from_str(
            &std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read OpenCode model state: {error}"))?,
        )
        .map_err(|error| format!("OpenCode model state is invalid JSON: {error}"))?
    } else {
        serde_json::json!({})
    };
    let object = data
        .as_object_mut()
        .ok_or_else(|| "OpenCode model state is not an object".to_string())?;
    let variants = object
        .entry("variant")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| "OpenCode model state variant is not an object".to_string())?;
    variants.insert(
        model.to_string(),
        serde_json::Value::String(effort.to_string()),
    );

    let temp_path = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("model.json"),
        std::process::id()
    ));
    let result = (|| -> Result<(), String> {
        let mut temp = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)
            .map_err(|error| format!("cannot create OpenCode model state temp file: {error}"))?;
        let encoded = serde_json::to_vec(&data)
            .map_err(|error| format!("cannot encode OpenCode model state: {error}"))?;
        temp.write_all(&encoded)
            .map_err(|error| format!("cannot write OpenCode model state: {error}"))?;
        temp.sync_all()
            .map_err(|error| format!("cannot sync OpenCode model state: {error}"))?;
        std::fs::rename(&temp_path, path)
            .map_err(|error| format!("cannot publish OpenCode model state: {error}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// The one opencode prompt envelope: a footnote command seed (`/fno:command
/// ...`, either sigil) is a command dispatch, not a conversational message, so
/// it rides WITHOUT the `[from:]` envelope (`opencode run --command`; an
/// envelope would demote it to prose no-op). A prose message keeps the
/// orgesy envelope.
pub fn opencode_envelope(effective_message: &str, from_name: &str) -> String {
    let first = effective_message.split_whitespace().next().unwrap_or("");
    if crate::provider::parse_command_token(first).is_some() {
        effective_message.to_string()
    } else {
        format!("[from: {from_name}]\n\n{effective_message}")
    }
}

/// The env that starts an opencode worker without the user's Claude Code
/// skills and prompt files and without skills from outside the project.
/// `OPENCODE_PURE` is not set: it would also drop the fno plugin.
pub(crate) const BLANK_SLATE_ENV: [(&str, &str); 2] = [
    ("OPENCODE_DISABLE_CLAUDE_CODE", "1"),
    ("OPENCODE_DISABLE_EXTERNAL_SKILLS", "1"),
];

/// `opencode run --dangerously-skip-permissions [--model <m>] <tail>` - the
/// headless one-shot argv for a PROSE message (matches
/// `OpencodeProvider::create_argv`). The bypass flag auto-approves
/// permissions so an unattended worker never wedges on an approval prompt;
/// still a hidden alias for `--auto` on 2.0.20 and 2.5.1. A footnote slash
/// command never reaches this builder: `dispatch_opencode_once` routes it
/// through the serve's `/command` HTTP route instead, the only one that
/// expands it - live-probed, neither a bare `run` positional nor the plain
/// `/prompt` route does, and 2.x `run` dropped `--command` outright. The
/// trailing argv here is built by `opencode_run_tail`, which still keeps a
/// slash-shaped message on its own one-positional form for the untaken
/// `OpencodeProvider` trait path.
fn build_opencode_argv(prompt: &str, model: Option<&str>, harness_args: &[String]) -> Vec<String> {
    let mut argv = vec![
        "opencode".to_string(),
        "run".to_string(),
        "--dangerously-skip-permissions".to_string(),
    ];
    if let Some(m) = model {
        argv.push("--model".to_string());
        argv.push(m.to_string());
    }
    // Fenced tokens ride before the prompt tail so opencode's own parser
    // reads them as flags.
    argv.extend(harness_args.iter().cloned());
    argv.extend(crate::provider::opencode_run_tail(prompt));
    argv
}

/// Last `n` characters of `s` (UTF-8 safe; forensic tail for a failed run).
/// Walks from the end for the start byte offset instead of collecting every
/// char into a Vec, so a large stderr blob costs O(n), not O(len).
fn tail_chars(s: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    match s.char_indices().rev().nth(n - 1) {
        Some((idx, _)) => &s[idx..],
        None => s, // fewer than n chars
    }
}

/// Stable per-agent log path (mirror of the sibling one-shots).
fn derive_log_path(home: &crate::paths::AgentsHome, name: &str) -> std::path::PathBuf {
    home.root()
        .join("agents")
        .join("logs")
        .join(format!("{}.jsonl", name))
}

/// Drive one one-shot subprocess (opencode here, pi through `pi_ask`): stdin
/// `/dev/null` (never block on a non-TTS input wait), stdout captured as plain text, stderr drained on a
/// thread (bounded pipe), the whole call bounded by the shared watchdog. Lean
/// mirror of `agy_ask::run_agy` - same shape, no elaborate stderr taxonomy: a
/// non-zero exit surfaces the stderr tail, a hang maps to the timeout code.
///
/// Returns the stdout text on a clean exit, or `(exit_code, message)`. `harness`
/// names the binary in every refusal and stamps the child's identity env.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_one_shot(
    harness: &str,
    argv: &[String],
    output_path: &Path,
    timeout: Option<Duration>,
    cwd: &Path,
    agent_self: &str,
    home: &crate::paths::AgentsHome,
    watch_row: bool,
    extra_env: &[(String, String)],
) -> Result<String, (i32, String)> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let tee = crate::subprocess_ask::open_tee(output_path).ok();
    // QoS: exec-wrap at background priority (identity when worker_qos=off).
    let argv = crate::spawn_gate::qos_wrap(cwd, argv.to_vec());
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.current_dir(cwd);
    // The harness resolves its project from $PWD, not the process cwd.
    cmd.env("PWD", cwd);
    if harness == "opencode" {
        cmd.envs(BLANK_SLATE_ENV);
    }
    cmd.envs(extra_env.iter().map(|(k, v)| (k, v)));
    crate::claims::stamp_command_env(&mut cmd, Some(agent_self), harness, None);
    crate::spawn::git_identity::stamp(&mut cmd);
    // The one-shot identity every consumer keys on.
    cmd.env("FNO_AGENT_SUBSTRATE", "headless");
    // A `[sandbox] provider = "devcontainer"` spawn runs this lane in the sandbox.
    let mut cmd = crate::sandbox_launch::sandboxed(cmd);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    // Own process group so SIGTERM/SIGKILL/SIGINT reach the child's subshells.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err((13, format!("{harness} binary not found on PATH")));
        }
        Err(e) => return Err((2, format!("OSError invoking {harness}: {e}"))),
    };
    let pid = child.id();
    // Stamp the row before the wait, so the fleet counts the run at once.
    crate::runtime::headless_row::stamp_spawn(
        home,
        agent_self,
        harness,
        &cwd.to_string_lossy(),
        pid,
        watch_row,
    );
    // Forward operator Ctrl-C to the child's process group for this call. RAII
    // guard held for the whole function - do NOT discard to `_`.
    let _sigint_guard = crate::subprocess_ask::SigintForwarder::install(pid);

    let mut stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take().expect("stderr piped");

    // Drain stderr on a thread so a chatty stream can't deadlock the pipe while
    // we block on stdout; captured (unbounded is fine - opencode is not agy-loopy,
    // and a real runaway is bounded by the watchdog killing the process).
    let stderr_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let cap = stderr_buf.clone();
    let stderr_handle = std::thread::spawn(move || {
        let mut r = stderr_pipe;
        let mut s = String::new();
        let _ = r.read_to_string(&mut s);
        if let Ok(mut g) = cap.lock() {
            *g = s;
        }
    });

    let mut watchdog = crate::subprocess_ask::AskWatchdog::spawn(pid, timeout);
    let mut stdout_bytes: Vec<u8> = Vec::new();
    let _ = stdout_pipe.read_to_end(&mut stdout_bytes);
    let stdout_text = String::from_utf8_lossy(&stdout_bytes).into_owned();
    if let Some(mut fh) = tee {
        let _ = fh.write_all(stdout_text.as_bytes());
    }

    watchdog.cancel();
    let (exit_code, sigkill_escalated) =
        crate::subprocess_ask::wait_with_grace(pid, &mut child, 5.0);
    watchdog.join();
    let _ = stderr_handle.join();
    let stderr_text = stderr_buf.lock().map(|s| s.clone()).unwrap_or_default();
    // The child is reaped, so the exit is observed: the row ends here.
    crate::runtime::headless_row::stamp_exit(home, agent_self, Some(exit_code));

    // Operator Ctrl-C wins over every other classification.
    if crate::subprocess_ask::ask_interrupted() {
        return Err((130, "interrupted".to_string()));
    }
    if watchdog.timed_out() || sigkill_escalated {
        return Err((
            12,
            format!(
                "{harness} run timed out after {:.0}s",
                timeout.unwrap_or(DEFAULT_ONE_SHOT_TIMEOUT).as_secs_f64()
            ),
        ));
    }
    if exit_code != 0 {
        return Err((
            exit_code,
            format!(
                "{harness} run exited {}: {}",
                exit_code,
                tail_chars(stderr_text.trim(), 400)
            ),
        ));
    }
    Ok(stdout_text)
}

/// Routes a footnote slash-command seed through the serve lane's HTTP
/// `/command` route: the only route on opencode 2.x that expands one (see
/// `dispatch_opencode_once`'s call site for why `opencode run` cannot).
#[allow(clippy::too_many_arguments)]
fn dispatch_command_seed_once(
    home: &crate::paths::AgentsHome,
    name: &str,
    cwd: &Path,
    model: Option<&str>,
    effort: Option<&str>,
    full_prompt: &str,
    timeout: Option<Duration>,
    events: &Path,
) -> AskOutcome {
    use crate::claude_ask::emit_event;

    let model_value = model
        .filter(|m| !m.is_empty())
        .unwrap_or(OPENCODE_DEFAULT_MODEL);
    let state_dirs = crate::claude_ask::state_dirs_from_env();
    let eff_timeout = timeout.unwrap_or(DEFAULT_ONE_SHOT_TIMEOUT);
    match crate::opencode_serve::dispatch_command_once(
        home,
        name,
        cwd,
        model_value,
        effort,
        full_prompt,
        &state_dirs,
        eff_timeout,
    ) {
        Ok(reply) => AskOutcome::ok_reply(reply),
        Err(error) => {
            let msg = error.to_string();
            emit_event(
                events,
                "agent_ask_failed",
                &[
                    ("stage", "opencode-once-command".into()),
                    ("name", name.into()),
                    ("provider", "opencode".into()),
                    ("error", msg.clone().into()),
                ],
            );
            AskOutcome::err(msg, 2)
        }
    }
}

/// Authoritative registry read, fail-closed (the caller's own collision check
/// is only advisory `unwrap_or_default`); re-checks the name collision under
/// this read. `Some(outcome)` means the caller should return it immediately.
fn registry_collision_check(
    home: &crate::paths::AgentsHome,
    name: &str,
    events: &Path,
) -> Option<AskOutcome> {
    use crate::claude_ask::emit_event;

    use super::name_collision::{self as spawn_collision, Resolution};

    let registry = match crate::state::load_registry(&home.registry_json()) {
        Ok(r) => r,
        Err(e) => {
            emit_event(
                events,
                "agent_ask_failed",
                &[
                    ("stage", "registry-read".into()),
                    ("name", name.into()),
                    ("provider", "opencode".into()),
                    ("error", e.to_string().into()),
                ],
            );
            return Some(AskOutcome::err(format!("registry read failed: {}", e), 12));
        }
    };
    match spawn_collision::resolve(home, &registry, name) {
        Resolution::Refuse(line) => Some(AskOutcome::err(line, 2)),
        Resolution::Registry(line) => Some(AskOutcome::err(line, 12)),
        _ => None,
    }
}

/// Orchestrate one opencode `spawn --substrate headless`: validate, fail-closed
/// registry + name-collision check, then run `opencode run` and return the
/// reply. STATELESS by design - opencode's own `--session`/`--continue` resume is
/// a pane/interactive concern, not this one-shot; `name` labels the log + events.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_opencode_once(
    home: &crate::paths::AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    cwd: &Path,
    _yolo: bool, // opencode owns its permission/confinement behavior
    timeout: Option<Duration>,
    model: Option<&str>,
    effort: Option<&str>,
    harness_args: &[String],
) -> AskOutcome {
    use crate::claude_ask::{emit_event, validate_spawn_inputs};

    if let Err(msg) = validate_spawn_inputs(name, from_name) {
        return AskOutcome::err(msg, 2);
    }
    if let Err(msg) = require_qualified_model(model) {
        return AskOutcome::err(msg, 2);
    }
    // A model on a declared local server rides a provider entry fno hands
    // opencode through its env; a provider that is neither a declared server
    // nor one opencode ships refuses here, before a run that would die on
    // "Model not found".
    let local_env = match model
        .map(|m| {
            super::opencode_local::resolve(
                cwd,
                m,
                super::opencode_local::native_provider_ids().as_ref(),
                &|k| std::env::var(k).ok(),
            )
        })
        .transpose()
    {
        Ok(local) => local.flatten().map(|l| l.env).unwrap_or_default(),
        Err(msg) => return AskOutcome::err(msg.to_string(), 2),
    };
    let events = home.events_jsonl();
    if let Some(outcome) = registry_collision_check(home, name, &events) {
        return outcome;
    }

    // spawn allows an empty initial message; default to "hello" (Python parity -
    // only the empty string, not whitespace).
    let effective_message = crate::provider::render_command_seed(
        if message.is_empty() { "hello" } else { message },
        "opencode",
    );
    let full_prompt = opencode_envelope(&effective_message, from_name);
    // A footnote slash command cannot ride `opencode run` on 2.x: neither the
    // bare positional nor the plain `/prompt` route expands it (live-probed
    // this session), and `run` dropped `--command`. The HTTP `/command`
    // route is the only one left that does, so a command seed takes the
    // serve lane's one-shot turn instead of the CLI below. Prose stays on
    // `run`, unchanged.
    let first_word = full_prompt.split_whitespace().next().unwrap_or("");
    if crate::provider::parse_command_token(first_word).is_some() {
        return dispatch_command_seed_once(
            home,
            name,
            cwd,
            model,
            effort,
            &full_prompt,
            timeout,
            &events,
        );
    }
    if let Some(effort) = effort {
        let selected_model = model
            .filter(|model| !model.is_empty())
            .unwrap_or(OPENCODE_DEFAULT_MODEL);
        if let Err(error) = apply_opencode_variant(selected_model, effort) {
            return AskOutcome::err(error, 2);
        }
    }
    let argv = build_opencode_argv(&full_prompt, model, harness_args);
    let log_path = derive_log_path(home, name);
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let eff_timeout = timeout.or(Some(DEFAULT_ONE_SHOT_TIMEOUT));
    // The run always keeps a row; `fno agent spawn --mux` only adds its
    // sideline place.
    let watch_row = std::env::var(crate::claude_ask::SHOW_ROW_ENV)
        .ok()
        .as_deref()
        == Some("1");

    match run_one_shot(
        "opencode",
        &argv,
        &log_path,
        eff_timeout,
        cwd,
        name,
        home,
        watch_row,
        &local_env,
    ) {
        Ok(reply) => AskOutcome::ok_reply(reply),
        Err((code, msg)) => {
            emit_event(
                &events,
                "agent_ask_failed",
                &[
                    ("stage", "opencode-once".into()),
                    ("name", name.into()),
                    ("provider", "opencode".into()),
                    ("error", msg.clone().into()),
                ],
            );
            AskOutcome::err(msg, code)
        }
    }
}

#[cfg(test)]
#[path = "opencode_ask_tests.rs"]
mod tests;
