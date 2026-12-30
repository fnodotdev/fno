//! `fno-agent hook` - the per-turn hooks as native entries.
//!
//! The two shell hooks (Stop, PreToolUse) become 20-line exec wrappers of
//! these entries: the policy they carried in shell + Python + jq moves here,
//! so a fire costs one process instead of five CLI startups plus interpreter
//! spins (measured 9.3s of a 9.9s org trace at `hooks/lead-delegation-guard.sh`
//! before the port). Transport, not client commands: dispatched in `main()`
//! before the tokio runtime builds, never in `run`, so the command-surface
//! ratchet never sees them (shrink law d-fe66560a).

pub mod adapter;
pub mod backlog_impostor;
pub mod bg_process_guard;
pub mod bin_install_guard;
pub mod broad_kill_guard;
pub mod buddy_statusline;
pub mod correction_gate;
pub mod diff_budget;
pub mod edit_integrity;
pub mod front;
pub mod gate;
pub mod git_identity_guard;
pub mod git_protection;
pub mod guard_scope;
pub mod join_partition_guard;
pub mod lead_guard;
pub mod lead_guard_wire;
pub mod permission_denied;
pub mod permission_relay;
pub mod pr_attribution;
pub mod pretool_host;
pub mod pretooluse_bash;
pub mod prompt;
pub mod recursive_grep_guard;
pub mod refusal;
pub mod refusal_streak;
pub mod rules;
pub mod save_session;
pub mod send_message_guard;
pub mod session_state;
pub mod stop;
pub mod subagent_worktree_guard;
pub mod task_boundary;
pub mod test_run_guard;
pub mod worktree_owner_guard;
pub mod worktree_relocation_allow;
pub mod write_gate;

use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Dispatch one hook entry by name. Transport, not a client command: `main()`
/// calls this before the runtime builds, so a fire costs one process.
pub fn dispatch(args: &[String]) -> i32 {
    crate::runtime::terminal_stamp::stamp_from_env();
    match args.first().map(String::as_str) {
        Some("bg-process-guard") => bg_process_guard::run(&args[1..]),
        Some("backlog-impostor") => backlog_impostor::run(&args[1..]),
        Some("bin-install-guard") => bin_install_guard::run(&args[1..]),
        Some("broad-kill-guard") => broad_kill_guard::run(&args[1..]),
        Some("buddy-statusline") => buddy_statusline::run(&args[1..]),
        Some("diff-budget") => diff_budget::run(&args[1..]),
        Some("edit-integrity") => edit_integrity::run(&args[1..]),
        Some("effect-guard") => crate::effect_gate::run_hook(&args[1..]),
        Some("front") => front::run(args.get(1..).unwrap_or(&[])),
        Some("gate") => gate::run(args.get(1..).unwrap_or(&[])),
        Some("git-protection") => git_protection::run(&args[1..]),
        Some("guard-scope") => guard_scope::run(args.get(1..).unwrap_or(&[])),
        Some("join-partition-guard") => join_partition_guard::run(&args[1..]),
        Some("lead-guard") => lead_guard::run(&args[1..]),
        Some("permission-denied") => permission_denied::run(args.get(1..).unwrap_or(&[])),
        Some("permission-relay") => permission_relay::run(args.get(1..).unwrap_or(&[])),
        Some("pr-attribution") => pr_attribution::run(&args[1..]),
        Some("pretooluse-bash") => pretooluse_bash::run(&args[1..]),
        Some("prompt") => prompt::run(&args[1..]),
        Some("recursive-grep-guard") => recursive_grep_guard::run(&args[1..]),
        Some("posttooluse-bash") => refusal_streak::run(&args[1..]),
        Some("pretool") => pretool_host::run_entry(args),
        Some("rules") => crate::event_rules::run_hook(&args[1..]),
        Some("sandbox-guest") => crate::sandbox::guest::run(args.get(1..).unwrap_or(&[])),
        Some("sandbox-run") => crate::sandbox::relay::run(args.get(1..).unwrap_or(&[])),
        Some("save-session") => save_session::run(&args[1..]),
        Some("send-message-guard") => send_message_guard::run(&args[1..]),
        Some("session-state") => session_state::run(&args[1..]),
        Some("test-run-guard") => test_run_guard::run(&args[1..]),
        Some("stop") => stop::run(&args[1..]),
        Some("task-boundary") => task_boundary::run(&args[1..]),
        Some("subagent-worktree-guard") => subagent_worktree_guard::run(&args[1..]),
        Some("worktree-relocation-allow") => worktree_relocation_allow::run(&args[1..]),
        Some("write-gate") => write_gate::run(&args[1..]),
        other => {
            eprintln!(
                "fno-agent hook: unknown entry {other:?}; expected backlog-impostor, bg-process-guard, bin-install-guard, broad-kill-guard, diff-budget, edit-integrity, effect-guard, front, gate, git-protection, guard-scope, join-partition-guard, lead-guard, permission-denied, permission-relay, posttooluse-bash, pretool, pretooluse-bash, prompt, recursive-grep-guard, rules, sandbox-guest, sandbox-run, save-session, send-message-guard, session-state, subagent-worktree-guard, task-boundary, test-run-guard, worktree-relocation-allow, write-gate or stop"
            );
            2
        }
    }
}

/// The resolved events path's parent: the space the hooks key their counters,
/// lead manifests and journals off. `FNO_EVENTS_PATH` wins exactly as it does
/// for `fno-agent state path events`, so a pinned test sees a pinned space.
pub(crate) fn events_space(cwd: &std::path::Path) -> PathBuf {
    if let Some(v) = std::env::var_os("FNO_EVENTS_PATH").filter(|v| !v.is_empty()) {
        return PathBuf::from(v)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| crate::paths::space_dir(cwd));
    }
    crate::paths::space_dir(cwd)
}

/// Slurp stdin. A read failure answers the empty string; both hooks treat
/// empty as allow (an unreadable payload is not a refusal).
pub(crate) fn read_stdin() -> String {
    if let Some(injected) = GATE_IO.with(|io| io.borrow().as_ref().map(|io| io.stdin.clone())) {
        return injected;
    }
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    input
}

/// One guard's view of the process streams while `hook gate` runs it in
/// process: the payload it reads and the answer it would have printed.
struct GateIo {
    stdin: String,
    stdout: String,
}

thread_local! {
    static GATE_IO: std::cell::RefCell<Option<GateIo>> = const { std::cell::RefCell::new(None) };
}

/// Run one guard entry with `stdin` as its payload and capture what it
/// prints through [`emit_line`]. Answers the entry's exit code and stdout.
pub(crate) fn captured(stdin: &str, entry: impl FnOnce() -> i32) -> (i32, String) {
    GATE_IO.with(|io| {
        *io.borrow_mut() = Some(GateIo {
            stdin: stdin.to_string(),
            stdout: String::new(),
        })
    });
    let code = entry();
    let out = GATE_IO
        .with(|io| io.borrow_mut().take())
        .map(|io| io.stdout)
        .unwrap_or_default();
    (code, out)
}

/// Whether a gate or front is capturing this thread's answer: the caller is
/// claude's in-process front, so a block rides stdout JSON.
pub(crate) fn capturing() -> bool {
    GATE_IO.with(|io| io.borrow().is_some())
}

/// Print one hook answer line, or hand it to the gate capturing this guard.
pub(crate) fn emit_line(line: &str) {
    let held = GATE_IO.with(|io| {
        let mut io = io.borrow_mut();
        match io.as_mut() {
            Some(io) => {
                io.stdout.push_str(line);
                io.stdout.push('\n');
                true
            }
            None => false,
        }
    });
    if !held {
        println!("{line}");
    }
}

/// PreToolUse allow: hook result via stdout JSON at exit 0.
pub(crate) fn emit_allow() -> i32 {
    emit_line("{}");
    0
}

/// One `guard_decision` row into the space events file, the bounded appender
/// `emit_to_both` uses, shared by every native guard so the rows stay
/// byte-identical (as `hooks/lib/guard-mark.sh` did). The ts carries
/// nanoseconds: the row's event id is the sha256 of the line, and two
/// decisions from one gate (three guards per call) can land inside one
/// millisecond - a line-level collision would dedup into one row and break
/// the exactly-one-row liveness contract.
pub(crate) fn emit_guard_decision(cwd: &Path, guard: &str, tool: &str, denied: bool) {
    emit_guard_row(cwd, guard, tool, if denied { "block" } else { "allow" });
}

/// The same row with a named decision: `nudge` (allowed with a note), `ask`
/// (the harness prompted the person) or `override` (the person approved an
/// ask and the call ran).
pub(crate) fn emit_guard_row(cwd: &Path, guard: &str, tool: &str, decision: &str) {
    emit_guard_row_reason(cwd, guard, tool, decision, "");
}

/// The row with a decision and the reason a later reader classifies the
/// call by. An empty reason keeps the old three-key shape, so existing
/// guards' rows stay byte-identical.
pub(crate) fn emit_guard_row_reason(
    cwd: &Path,
    guard: &str,
    tool: &str,
    decision: &str,
    reason: &str,
) {
    let path =
        crate::state_path::resolve("events", cwd).unwrap_or_else(|| crate::paths::events_path(cwd));
    let data = if reason.is_empty() {
        json!({"guard": guard, "decision": decision, "tool": tool})
    } else {
        json!({"guard": guard, "decision": decision, "tool": tool, "reason": reason})
    };
    let event = json!({
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        "type": "guard_decision",
        "data": data,
        "source": "hook"
    });
    let deferred = GUARD_ROWS.with(|rows| match rows.borrow_mut().as_mut() {
        Some(rows) => {
            rows.push((path.clone(), event.to_string()));
            true
        }
        None => false,
    });
    if !deferred {
        let _ = crate::claims::append_event_line(&path, &event, std::time::Duration::from_secs(2));
    }
}

thread_local! {
    /// Guard rows held while one gate call runs its chain.
    static GUARD_ROWS: std::cell::RefCell<Option<Vec<(PathBuf, String)>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `chain`, hold every guard row it emits, and commit them together
/// afterwards: one store open and one fsync per gate call, where each row
/// used to pay its own (about ten on an allowed Bash call, the cost that
/// pushed the allow path to its latency budget on a contended runner).
pub(crate) fn batched_guard_rows<R>(chain: impl FnOnce() -> R) -> R {
    if GUARD_ROWS.with(|rows| rows.borrow().is_some()) {
        return chain();
    }
    GUARD_ROWS.with(|rows| *rows.borrow_mut() = Some(Vec::new()));
    let out = chain();
    let held = GUARD_ROWS
        .with(|rows| rows.borrow_mut().take())
        .unwrap_or_default();
    let mut by_store: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for (path, line) in held {
        match by_store.iter_mut().find(|(p, _)| *p == path) {
            Some((_, lines)) => lines.push(line),
            None => by_store.push((path, vec![line])),
        }
    }
    for (path, lines) in by_store {
        if let Err(e) = crate::event_store::append_envelopes(&path, &lines) {
            eprintln!("hook gate: guard rows not written: {e}");
        }
    }
    out
}

/// PreToolUse warn: the call proceeds; the reason rides `additionalContext`
/// (the agent reads it before the next step) and `systemMessage` (the person
/// sees one line). The pacing notices use this shape.
pub(crate) fn emit_warn(reason: &str) -> i32 {
    let out = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "permissionDecisionReason": reason,
            "additionalContext": reason
        },
        "systemMessage": reason
    });
    emit_line(&out.to_string());
    0
}

/// PreToolUse allow with a rewritten tool input: the call runs as
/// `updated_input`, and the reason rides the same two channels a warn uses.
pub(crate) fn emit_rewrite(updated_input: &serde_json::Value, reason: &str) -> i32 {
    let out = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "permissionDecisionReason": reason,
            "updatedInput": updated_input,
            "additionalContext": reason
        },
        "systemMessage": reason
    });
    emit_line(&out.to_string());
    0
}

/// PreToolUse deny: the exact shape the shell's `_block` printed through jq.
pub(crate) fn emit_block(reason: &str) -> i32 {
    let out = json!({
        "decision": "block",
        "reason": reason,
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }
    });
    emit_line(&out.to_string());
    0
}

/// One control-plane arm row for this fire. The row carries the fire's
/// session id: `emit_tick` writes one row per SPACE with no session key of
/// its own, so a reader of `fno agent session status` sees only the space's newest
/// fire and cannot tell a lead's own row from a neighbor's - the misread
/// that once sent a drain-reserve fix chasing a driver=target
/// misclassification for days.
pub(crate) fn global_events_path(fallback: &Path) -> PathBuf {
    std::env::var_os("GLOBAL_EVENTS_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            crate::paths::AgentsHome::from_env_opt()
                .map(|home| crate::daemon::global_events_path(&home))
        })
        .unwrap_or_else(|| fallback.to_path_buf())
}

pub(crate) fn emit_tick(cwd: &Path, decision: &str, reason: &str, driver: &str, session: &str) {
    let project_events = crate::paths::events_path(cwd);
    let global_events = global_events_path(&project_events);
    // A missing space root must drop nothing: this row is the one record
    // that a fire ran, and the append below is best-effort, so the target
    // dirs are created here rather than trusted to exist.
    for events in [&project_events, &global_events] {
        if let Some(parent) = events.parent() {
            std::fs::create_dir_all(parent).ok();
        }
    }
    let mut detail = format!(
        "driver={driver} decision={decision} reason={}",
        if reason.is_empty() { "live" } else { reason }
    );
    if !session.is_empty() {
        let short: String = session.chars().take(8).collect();
        detail.push_str(&format!(" session={short}"));
    }
    let data = serde_json::json!({
        "arm": "stop_hook",
        "scheduler": "hook:target-stop-hook",
        "acted": 1,
        "skip_reason": serde_json::Value::Null,
        "detail": detail,
        "interval_s": 0,
    });
    crate::loopcheck::emit_to_both(&project_events, &global_events, "control_plane_tick", data);
}
