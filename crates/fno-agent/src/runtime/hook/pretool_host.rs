//! `fno-agent hook pretool` - the PreToolUse guard host for the agy and pi
//! wires.
//!
//! One entry runs every claude PreToolUse BLOCK guard for one tool call: it
//! translates the wire payload to the claude shape
//! ([`super::adapter::agy::to_claude_pretool`] /
//! [`super::adapter::pi::to_claude_pretool`]), walks
//! `<plugin-root>/hooks/hooks.json` PreToolUse groups in file order, runs
//! each command whose script carries a `claude PreToolUse <script> block`
//! row in `hooks/hook-classes.tsv` (the wait-class carriers and the
//! claude-only report scripts never run here), and relays the FIRST deny in
//! the wire's decision shape. hooks.json stays the only guard list: a guard
//! added there reaches agy and pi with no second list in code.
//!
//! Each command runs through `bash -c` with `CLAUDE_PLUGIN_ROOT=<root>`,
//! `FNO_HOOK_CONTEXT=1`, `FNO_HOOK_HARNESS=<wire>`, the payload's cwd when it
//! names a directory, and the claude payload on stdin, under the group's
//! `timeout` (seconds, default 10). A deny is stdout JSON with
//! `hookSpecificOutput.permissionDecision == "deny"` or `decision ==
//! "block"`, or exit 2 with stderr as the reason. The first deny wins. A
//! command that cannot answer denies when its tsv fail column is `closed`
//! (write-gate's contract) and is skipped with a stderr line when `open`.
//! The host itself always exits 0 after printing: the wire shims keep their
//! own fail-open tails, so a stale binary that lacks this entry fails the
//! shim's binary loop and the tool proceeds.

use crate::harness::{AsHarness, Harness};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitStatus;

/// Entry: the dispatch hands the full argv (`pretool --wire ...`); strip the
/// entry word without slicing, then run.
pub fn run_entry(args: &[String]) -> i32 {
    run(args.get(1..).unwrap_or(&[]))
}

/// Parse the flags, run the host, print the decision, always exit 0
/// (2 only on a usage fault, so a stale binary falls out of the shim's
/// binary loop to the fail-open tail).
pub fn run(args: &[String]) -> i32 {
    let mut wire = String::new();
    let mut root = PathBuf::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--wire" => wire = it.next().cloned().unwrap_or_default(),
            "--plugin-root" => root = PathBuf::from(it.next().cloned().unwrap_or_default()),
            other => {
                eprintln!(
                    "fno-agent hook pretool: unknown flag {other:?}; usage: hook pretool --wire agy|pi|omp --plugin-root <dir>"
                );
                return 2;
            }
        }
    }
    if !matches!(wire.as_str(), "agy" | "pi" | "omp") {
        eprintln!("fno-agent hook pretool: --wire must be agy, pi or omp");
        return 2;
    }
    let stdin = super::read_stdin();
    let (code, out) = host_main(&wire, &root, &stdin);
    println!("{out}");
    code
}

/// The host body, split from `run` so tests read the decision text without
/// capturing stdout. Any stderr line is printed as it happens.
fn host_main(wire: &str, root: &PathBuf, stdin: &str) -> (i32, String) {
    if !root.join("hooks/hooks.json").is_file() {
        // No hooks.json to host: nothing can run, the tool proceeds. The
        // same shape the pi extension returns (nothing) on a missing root.
        eprintln!(
            "pretool host: no hooks.json under {}; allowing",
            root.display()
        );
        return (0, allow_shape(wire));
    }
    let raw: Value = serde_json::from_str(stdin.trim()).unwrap_or(Value::Null);
    let payload = match wire.as_harness() {
        Harness::Agy => super::adapter::agy::to_claude_pretool(raw),
        _ => super::adapter::pi::to_claude_pretool(raw),
    };
    let tool = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    if payload.is_null() || tool.is_empty() {
        // An unreadable payload is not a refusal (the hooks' allow-on-empty
        // contract, mod.rs read_stdin).
        return (0, allow_shape(wire));
    }
    let classes = BlockClasses::load(&root.join("hooks/hook-classes.tsv"));
    let groups = serde_json::from_str::<Value>(
        &std::fs::read_to_string(root.join("hooks/hooks.json")).unwrap_or_default(),
    )
    .ok()
    .and_then(|doc| doc.pointer("/hooks/PreToolUse").cloned())
    .and_then(|v| v.as_array().cloned())
    .unwrap_or_default();
    let claude_json = payload.to_string();
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    for group in &groups {
        if !matcher_matches(group.get("matcher"), tool) {
            continue;
        }
        for hook in group
            .get("hooks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let command = hook.get("command").and_then(Value::as_str).unwrap_or("");
            if command.is_empty() {
                continue;
            }
            let Some(script) = script_name(command) else {
                continue;
            };
            // The class authority gates here, not inside the guard: a
            // wait-class carrier or a claude-only report script never runs
            // on another harness.
            let Some(fail_closed) = classes.block_fail(script) else {
                continue;
            };
            let secs = hook
                .get("timeout")
                .and_then(Value::as_u64)
                .filter(|s| *s > 0)
                .unwrap_or(10);
            let mut cmd = std::process::Command::new("bash");
            cmd.arg("-c").arg(command);
            cmd.env("CLAUDE_PLUGIN_ROOT", &root.as_os_str());
            cmd.env("FNO_HOOK_CONTEXT", "1");
            cmd.env("PYTHONDONTWRITEBYTECODE", "1");
            cmd.env("FNO_HOOK_HARNESS", wire);
            if cwd.as_ref().is_some_and(|c| c.is_dir()) {
                cmd.current_dir(cwd.as_ref().unwrap());
            }
            match crate::bounded_cmd::output_with_timeout_stdin(cmd, secs, &claude_json) {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if let Some(reason) = denied_reason(&stdout, &out.status, &stderr) {
                        return (0, deny_shape(wire, &reason));
                    }
                    if !out.status.success() {
                        // Errored or killed past its bound. A `closed` guard
                        // that cannot answer denies (its claude shim fails
                        // closed the same way); an `open` one is skipped,
                        // named on stderr.
                        if fail_closed {
                            return (
                                0,
                                deny_shape(
                                    wire,
                                    &format!("{script} could not answer; refusing (fail closed)"),
                                ),
                            );
                        }
                        eprintln!("pretool host: block guard {script} failed; skipped (fail open)");
                    }
                }
                Err(e) => {
                    if fail_closed {
                        return (
                            0,
                            deny_shape(
                                wire,
                                &format!("{script} could not run: {e}; refusing (fail closed)"),
                            ),
                        );
                    }
                    eprintln!(
                        "pretool host: block guard {script} failed ({e}); skipped (fail open)"
                    );
                }
            }
        }
    }
    (0, allow_shape(wire))
}

/// The wire's allow shape: agy reads `{"decision":"allow"}`, pi `{}`.
fn allow_shape(wire: &str) -> String {
    if wire.as_harness() == Harness::Agy {
        "{\"decision\":\"allow\"}".to_string()
    } else {
        "{}".to_string()
    }
}

/// The wire's deny shape with the guard's own reason.
fn deny_shape(wire: &str, reason: &str) -> String {
    if wire.as_harness() == Harness::Agy {
        json!({"decision": "deny", "reason": reason}).to_string()
    } else {
        json!({"block": true, "reason": reason}).to_string()
    }
}

/// One claude PreToolUse block row: script -> fail-closed?
struct BlockClasses {
    block: BTreeMap<String, bool>,
}

impl BlockClasses {
    fn load(path: &std::path::Path) -> Self {
        let mut block = BTreeMap::new();
        for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() >= 5
                && cols.first() == Some(&"claude")
                && cols.get(1) == Some(&"PreToolUse")
                && cols.get(3) == Some(&"block")
            {
                block.insert(
                    cols.get(2).copied().map(str::to_string).unwrap_or_default(),
                    cols.get(4).is_some_and(|c| *c == "closed"),
                );
            }
        }
        Self { block }
    }

    /// The script's fail-closed flag, `None` when it has no claude
    /// PreToolUse `block` row (not a guard this host runs).
    fn block_fail(&self, script: &str) -> Option<bool> {
        self.block.get(script).copied()
    }
}

/// Claude matcher semantics for this list: an anchored regex on the claude
/// tool name; a missing or empty matcher matches everything. An invalid
/// pattern selects nothing (opencode's host skips it the same way).
fn matcher_matches(matcher: Option<&Value>, tool: &str) -> bool {
    let Some(pat) = matcher.and_then(Value::as_str) else {
        return true;
    };
    if pat.is_empty() {
        return true;
    }
    regex::Regex::new(&format!("^(?:{pat})$"))
        .map(|re| re.is_match(tool))
        .unwrap_or(false)
}

/// The `.sh` basename a hooks.json command runs: the span after `/hooks/` up
/// to the first quote or whitespace. The shipped command shape is
/// `ENV=1 bash "${CLAUDE_PLUGIN_ROOT}/hooks/<script>.sh" [args]`.
fn script_name(command: &str) -> Option<&str> {
    let idx = command.find("/hooks/")?;
    let rest = &command[idx + "/hooks/".len()..];
    let end = rest
        .find(|c: char| c == '"' || c.is_whitespace())
        .unwrap_or(rest.len());
    let name = &rest[..end];
    (!name.is_empty()).then_some(name)
}

/// The deny a guard's answer carries: stdout JSON with
/// `hookSpecificOutput.permissionDecision == "deny"` (reason from
/// `permissionDecisionReason` or `reason`), or `decision == "block"`, or
/// exit 2 with stderr as the reason. Non-JSON stdout at exit 0 allows, the
/// same read claude and the opencode host make.
fn denied_reason(stdout: &str, status: &ExitStatus, stderr: &str) -> Option<String> {
    if let Some(reason) = stdout_deny(stdout) {
        return Some(reason);
    }
    if status.code() == Some(2) {
        let reason = stderr.trim();
        return Some(if reason.is_empty() {
            "denied by fno hook".to_string()
        } else {
            reason.to_string()
        });
    }
    None
}

fn stdout_deny(stdout: &str) -> Option<String> {
    let t = stdout.trim();
    if t.is_empty() || t == "{}" {
        return None;
    }
    let v: Value = serde_json::from_str(t).ok()?;
    let permission = v
        .get("hookSpecificOutput")
        .and_then(|h| h.get("permissionDecision"))
        .and_then(Value::as_str);
    // These wires have no prompt to show an `ask` on, so it relays as a deny.
    if matches!(permission, Some("deny") | Some("ask")) {
        return Some(
            v.get("hookSpecificOutput")
                .and_then(|h| h.get("permissionDecisionReason"))
                .and_then(Value::as_str)
                .or_else(|| v.get("reason").and_then(Value::as_str))
                .unwrap_or("denied by fno hook")
                .to_string(),
        );
    }
    if v.get("decision").and_then(Value::as_str) == Some("block") {
        return Some(
            v.get("reason")
                .and_then(Value::as_str)
                .unwrap_or("denied by fno hook")
                .to_string(),
        );
    }
    None
}

#[cfg(test)]
#[path = "pretool_host_tests.rs"]
mod tests;
