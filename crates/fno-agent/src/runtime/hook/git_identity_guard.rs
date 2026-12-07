//! Refuse a Bash call that invents a git identity for one commit.
//!
//! On 2026-10-13 a worker ran `git -c user.name=... -c user.email=<guess>
//! commit`. It built the email from the machine user name. That address
//! belongs to a real GitHub account, so GitHub credits the commit to a
//! stranger, and main is never rewritten. The configured identity is the
//! only one an agent may commit with.
//!
//! Refused in command position, per pipeline stage, with `bash -c` payload
//! recursion: a `git -c`/`--config-env` that sets `user.*`, `author.*` or
//! `committer.*`, a `--author` flag, and a `GIT_AUTHOR_*`/`GIT_COMMITTER_*`
//! assignment (inline, `export`, or `env`). `git config user.email` stays
//! legal: it is how a scratch repo gets its own identity.
//!
//! Parse-only, and fails open on unbalanced quotes.

use serde_json::Value;

use super::bg_process_guard::{shell_payload, shlex_tokens, strip_heredocs};
use super::test_run_guard::{head_of, segments, stages};

const ENV_NAMES: [&str; 4] = [
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
];

/// Words that may sit before an assignment without ending the prefix.
const ASSIGN_LEADS: [&str; 5] = ["env", "export", "sudo", "command", "nohup"];

/// The verdict for one payload: a refusal reason, or None to allow.
pub(super) fn judge(payload: &Value) -> Option<String> {
    if payload.pointer("/tool_name").and_then(Value::as_str) != Some("Bash") {
        return None;
    }
    let command = payload
        .pointer("/tool_input/command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())?;
    let tokens = shlex_tokens(&strip_heredocs(command))?;
    let found = find(&tokens, 0)?;
    Some(reason(&found))
}

fn find(tokens: &[String], depth: usize) -> Option<String> {
    if depth > 2 {
        return None;
    }
    for segment in segments(tokens) {
        for stage in stages(&segment) {
            if let Some(hit) = env_assignment(&stage) {
                return Some(hit);
            }
            for greedy in [false, true] {
                let Some((head, argv, _)) = head_of(&stage, greedy) else {
                    continue;
                };
                if head == "git" {
                    if let Some(hit) = git_override(&argv) {
                        return Some(hit);
                    }
                }
                if let Some(text) = shell_payload(&head, &argv).filter(|p| !p.is_empty()) {
                    let Some(inner) = shlex_tokens(&strip_heredocs(&text)) else {
                        continue;
                    };
                    if let Some(hit) = find(&inner, depth + 1) {
                        return Some(hit);
                    }
                }
            }
        }
    }
    None
}

/// An identity variable set in the prefix of this stage: `GIT_AUTHOR_EMAIL=x
/// git commit`, `export GIT_COMMITTER_NAME=x`, `env GIT_AUTHOR_NAME=x git ...`.
/// The walk stops at the first token that is neither an assignment nor a
/// lead word, so `echo GIT_AUTHOR_EMAIL=x` allows.
fn env_assignment(stage: &[String]) -> Option<String> {
    for tok in stage {
        if let Some((name, _)) = tok.split_once('=') {
            // GIT_CONFIG_KEY_<n>=user.email is `git -c` through the environment.
            let config_key = name.starts_with("GIT_CONFIG_KEY_")
                && tok.split_once('=').is_some_and(|(_, v)| identity_key(v));
            if ENV_NAMES.contains(&name) || config_key {
                return Some(tok.clone());
            }
            continue;
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if !ASSIGN_LEADS.contains(&base) && !tok.starts_with('-') {
            return None;
        }
    }
    None
}

/// An identity override among git's global options or its `--author` flag.
/// Global options end at the first bare word (the subcommand); `--author`
/// is read anywhere after it.
fn git_override(argv: &[String]) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if let Some(key) = tok.strip_prefix("--config-env=") {
            if identity_key(key) {
                return Some(format!("git {tok}"));
            }
        } else if tok == "-c" || tok == "--config-env" {
            let value = argv.get(i + 1).map(String::as_str).unwrap_or("");
            if identity_key(value) {
                return Some(format!("git {tok} {value}"));
            }
            i += 1;
        } else if let Some(value) = tok.strip_prefix("-c").filter(|v| !v.is_empty()) {
            if identity_key(value) {
                return Some(format!("git {tok}"));
            }
        } else if matches!(tok, "-C" | "--git-dir" | "--work-tree" | "--namespace") {
            i += 1;
        } else if !tok.starts_with('-') {
            break;
        }
        i += 1;
    }
    if argv.get(i).map(String::as_str) != Some("commit") {
        return None;
    }
    argv.iter()
        .skip(i)
        .find(|t| t.as_str() == "--author" || t.starts_with("--author="))
        .map(|t| format!("git ... {t}"))
}

/// True for a `user.*`, `author.*` or `committer.*` key, with or without
/// its `=value` tail. Git config keys are case-insensitive in section and
/// name.
fn identity_key(raw: &str) -> bool {
    let key = raw.split('=').next().unwrap_or("").to_ascii_lowercase();
    ["user.", "author.", "committer."]
        .iter()
        .any(|p| key.starts_with(p))
}

fn reason(found: &str) -> String {
    format!(
        "`{found}` sets a git identity for one call. On 2026-10-13 a worker invented bb16@users.noreply.github.com this way, and GitHub credited commit 72586c70e9 on main to the stranger account that owns it. Main is never rewritten. Commit with the configured identity."
    )
}

#[cfg(test)]
#[path = "git_identity_guard_tests.rs"]
mod tests;
