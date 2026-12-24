//! The front-door join: the first `fno` work command a session runs joins it
//! to fno. A call that only looks at fno or maintains the install never does.
//!
//! The joined path costs one stat of the marker that
//! `crates/fno-agent/src/backlog/join_marker.rs` writes at
//! `<agents home>/sessions/<harness>/<sid>/joined`; the layout is a wire
//! format between the two crates. An unjoined session shells
//! `fno-agent report --kind join` once, bounded and fail-open. Hook commands
//! carry `FNO_HOOK_CONTEXT=1`, so a hook's own fno call never joins.

use crate::identity_markers::HARNESS_SESSION_MARKERS;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const JOIN_BOUND: Duration = Duration::from_secs(2);

/// Set for a look-only command's whole process tree: `update` and `doctor`
/// shell further `fno` calls, and those must not join the session either.
pub const NO_JOIN_ENV: &str = "FNO_NO_JOIN";

/// Flags whose value is free text: a help spelling right after one is data.
const TEXT_FLAGS: &[&str] = &["--body", "--message", "--details", "--why", "--evidence"];

/// A help page, a version read, a bare group menu, or install upkeep. Words
/// after a `--` fence belong to another program and are not read.
pub fn only_looks(args: &[OsString]) -> bool {
    let words: Vec<&str> = args
        .iter()
        .map(|a| a.to_str().unwrap_or(""))
        .take_while(|a| *a != "--")
        .collect();
    let Some(first) = words.first() else {
        return true;
    };
    // Bare menus and help words the front door's group help does not claim.
    let menu = matches!(
        words.as_slice(),
        ["backlog" | "inbox" | "mux"]
            | ["mux", "pane" | "workspace" | "thread" | "tab" | "app"]
            | ["mux", "pane", "keeper"]
            | ["backlog", "triage" | "session" | "capture" | "task"]
            | ["do", "pr" | "think" | "ci" | "docs" | "runbook"]
            | ["agents", "mail", "help"]
            | [_, "help"]
            | [_, "help", _]
            | ["mux", _, "help"]
    );
    menu || matches!(
        *first,
        "help" | "version" | "update" | "uninstall" | "doctor" | "config" | "setup"
    ) || words.starts_with(&["do", "wizard"])
        || words.iter().enumerate().any(|(i, w)| {
            matches!(*w, "--help" | "-h" | "--version" | "-V")
                && !i
                    .checked_sub(1)
                    .and_then(|p| words.get(p))
                    .is_some_and(|prev| TEXT_FLAGS.contains(prev))
        })
        || crate::group_help::classify(args).is_some()
}

/// The session this call would join, or `None` when it must not join: a hook
/// call, a spawned worker, no ambient identity, two disagreeing codex ids, or
/// an id that is not one path segment.
pub fn join_candidate(env: &dyn Fn(&str) -> Option<String>) -> Option<(&'static str, String)> {
    let set = |k: &str| env(k).filter(|v| !v.is_empty());
    if set("FNO_HOOK_CONTEXT").is_some() || set("FNO_AGENT_SELF").is_some() {
        return None;
    }
    if let (Some(a), Some(b)) = (set("CODEX_THREAD_ID"), set("CODEX_SESSION_ID")) {
        if a != b {
            return None;
        }
    }
    let (harness, sid) = HARNESS_SESSION_MARKERS
        .iter()
        .find_map(|(key, harness)| set(key).map(|sid| (*harness, sid)))?;
    let segment = !sid.contains(['/', '\\', '\0']) && sid != "." && sid != ".." && sid.len() <= 128;
    segment.then_some((harness, sid))
}

pub fn marker_path(harness: &str, sid: &str) -> PathBuf {
    crate::agents_view::runtime_home()
        .join("sessions")
        .join(harness)
        .join(sid)
        .join("joined")
}

/// Join this session when it has not joined yet. Never fails the command.
pub fn join_if_needed(args: &[OsString]) {
    if only_looks(args) {
        std::env::set_var(NO_JOIN_ENV, "1");
        return;
    }
    if std::env::var_os(NO_JOIN_ENV).is_some() {
        return;
    }
    let Some((harness, sid)) = join_candidate(&|k| std::env::var(k).ok()) else {
        return;
    };
    if marker_path(harness, &sid).exists() {
        return;
    }
    let spawned = std::process::Command::new(crate::digest_overlay::fno_agent_bin())
        .args([
            "report",
            "--kind",
            "join",
            "--trigger",
            "command",
            "--harness",
            harness,
            "--session-id",
            &sid,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return;
    };
    let start = Instant::now();
    while start.elapsed() < JOIN_BOUND {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn front_door_join_candidate() {
        let claude = env_of(&[("CLAUDE_CODE_SESSION_ID", "abc")]);
        assert_eq!(join_candidate(&claude), Some(("claude", "abc".to_string())));
        // AC8: a hook's fno call never joins its session.
        let hook = env_of(&[("CLAUDE_CODE_SESSION_ID", "abc"), ("FNO_HOOK_CONTEXT", "1")]);
        assert_eq!(join_candidate(&hook), None);
        let worker = env_of(&[("CLAUDE_CODE_SESSION_ID", "abc"), ("FNO_AGENT_SELF", "w1")]);
        assert_eq!(join_candidate(&worker), None);
        let split = env_of(&[("CODEX_THREAD_ID", "a"), ("CODEX_SESSION_ID", "b")]);
        assert_eq!(join_candidate(&split), None);
        assert_eq!(join_candidate(&env_of(&[])), None);
        // The marker table is the copied HARNESS_SESSION_MARKERS, pi included.
        let pi = env_of(&[("PI_SESSION_ID", "pi-1")]);
        assert_eq!(join_candidate(&pi), Some(("pi", "pi-1".to_string())));
        let walk = env_of(&[("CLAUDE_CODE_SESSION_ID", "../x")]);
        assert_eq!(join_candidate(&walk), None);
    }

    #[test]
    fn looking_at_fno_never_joins() {
        let argv =
            |words: &[&str]| only_looks(&words.iter().map(OsString::from).collect::<Vec<_>>());
        let looks = |line: &str| argv(&line.split_whitespace().collect::<Vec<_>>());
        for line in [
            "",
            "--help",
            "-h",
            "--version",
            "-V",
            "help mail",
            "mail --help",
            "agent --help",
            "mail send --help",
            "mail send -h",
            "backlog --help",
            "mux --help",
            "whoami --help",
            "backlog -h",
            "backlog",
            "inbox",
            "mux",
            "mux help",
            "agents mail help",
            "do ci",
            "mux workspace",
            "do pr",
            "backlog triage",
            "update",
            "uninstall",
            "doctor lint style",
            "config get auto_merge",
            "setup",
            "do wizard",
        ] {
            assert!(looks(line), "{line:?} must not join");
        }
        for line in [
            "backlog find why",
            "backlog find help",
            "do pr status 41",
            "mail send a hi",
            "agent spawn x -- --help",
        ] {
            assert!(!looks(line), "{line:?} must join");
        }
        // Help-like text in a message body is data.
        assert!(!argv(&["mail", "send", "a", "run fno --help"]));
        assert!(!argv(&["mail", "reply", "--body", "--help"]));
    }
}
