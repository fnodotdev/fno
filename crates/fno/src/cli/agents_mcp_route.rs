//! `fno mail admin mcp send`: the MCP channel family's send command, answered
//! natively.
//!
//! The family ported whole to crates/fno-agent/src/runtime/mcp (the worker's
//! `--mcp-exec` lanes), so the command keeps its spelling through the front
//! door: `fno mail admin mcp send` (and the menu spelling `fno mail
//! admin mcp send`, which the menu already rewrites here) claims and execs
//! the worker lane (`fno agent internal runtime worker --mcp-exec send`)
//! with the tail byte-verbatim; nothing routes through the deleted Python
//! fold. One command per PR (d-450caaeb).

use std::ffi::OsString;
use std::process::Command;

/// Classify the command: `fno mail admin mcp send ...`. Only `send` claims, one
/// command per PR (d-450caaeb); an unknown sub-word forwards, which refuses as
/// unknown like any other dead leaf.
pub fn classify(args: &[OsString]) -> Option<Vec<OsString>> {
    let words: Vec<&str> = args.iter().map(|a| a.to_str()).collect::<Option<_>>()?;
    match words.as_slice() {
        ["agents", "mcp", "send", ..] => Some(args.get(3..)?.to_vec()),
        _ => None,
    }
}

/// Exec the worker's `--mcp-exec send` lane; stdout, stderr and the exit
/// code pass through. A missing worker is a refusal (exit 3), never an empty
/// answer, matching the paths door's posture.
pub fn run(args: &[OsString]) -> i32 {
    let Some(launch) = crate::store_client::worker_lane() else {
        eprintln!(
            "fno mail admin mcp: refused: {}.",
            crate::store_client::WORKER_LANE_REFUSAL
        );
        return 3;
    };
    match Command::new(&launch.image)
        .args(launch.lane_argv)
        .arg("--mcp-exec")
        .arg("send")
        .args(args)
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno mail admin mcp: refused: cannot spawn the mcp worker: {e}");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oss(pieces: &[&str]) -> Vec<OsString> {
        pieces.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_front_claims_mcp_send_and_no_other_word() {
        assert_eq!(
            classify(&oss(&["agents", "mcp", "send", "--session-id", "s"])),
            Some(oss(&["--session-id", "s"]))
        );
        assert!(classify(&oss(&["agents", "mcp", "status"])).is_none());
        assert!(classify(&oss(&["agents", "mcp"])).is_none());
    }
}
