//! Resume's preserved-record fallback (task 4): where a resume
//! finds a retired session. The typed resume receipt (write/validate/show)
//! lives in the submodules beside it: this file is the family's named Rust
//! landing, and the argv door is [`door::run`].

use std::path::Path;

use crate::paths::AgentsHome;

pub mod door;
pub mod model;
pub mod revalidate;

/// The argv entry: `fno-agent resume-receipt <command> [options]`.
pub fn run(args: &[String]) -> i32 {
    door::run(args)
}

/// The preserved-record fallback (task 4): a session-shaped resume
/// miss consults the reap-receipts store before refusing. A retirement that
/// already removed the registry row keeps the resume tokens and the store
/// context on disk; this prints [`resume_hint`]'s text (never launching), so
/// the same native session stays reachable without any active fno row.
/// True when a receipt matched and was printed. Kept tiny at the call site:
/// this file is over the shrink-only budget, and its caller needs one bool.
pub(crate) fn maybe_hint_preserved_session(home: &AgentsHome, name: &str) -> bool {
    match resume_hint(home, name) {
        Some(text) => {
            eprint!("{text}");
            true
        }
        None => false,
    }
}

/// Build the preserved-record hint text without printing it: a test can
/// read what a wrapper-failure recovery actually says, rather than only
/// the bool `maybe_hint_preserved_session` prints from.
/// `None` when no receipt matches `name` - nothing to print.
pub fn resume_hint(home: &AgentsHome, name: &str) -> Option<String> {
    let dir = home.root().join("reap-receipts");
    let entries = std::fs::read_dir(&dir).ok()?;
    let needle = name.trim().to_ascii_lowercase();
    // A worker name or short id can be REUSED across retired sessions, so a
    // name match is ambiguous by construction: collect every match, prefer a
    // full-session-id match (unique by construction), and never pick an
    // arbitrary one out of an unspecified directory order.
    let mut matches: Vec<crate::receipt::ReapReceipt> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(receipt) = crate::receipt::read_reap_receipt(&path) else {
            continue;
        };
        let matches_needle = receipt.harness_session_id.to_ascii_lowercase() == needle
            || receipt.short_id.to_ascii_lowercase() == needle
            || receipt.row_name.to_ascii_lowercase() == needle;
        if matches_needle {
            matches.push(receipt);
        }
    }
    if matches.is_empty() {
        return None;
    }
    // Exact session-id matches outrank name matches; there can be at most
    // one, since ids are unique per receipt.
    let exact: Vec<&crate::receipt::ReapReceipt> = matches
        .iter()
        .filter(|r| r.harness_session_id.to_ascii_lowercase() == needle)
        .collect();
    let chosen: Vec<&crate::receipt::ReapReceipt> = if exact.len() == 1 {
        exact
    } else if matches.len() > 1 {
        let mut out = format!(
            "fno agent session resume: {name} has no registry row, and {} retirement receipts match it:\n",
            matches.len()
        );
        for receipt in &matches {
            if let Some(reason) = receipt.resume_unavailable_reason() {
                let identity = if receipt.harness_session_id.trim().is_empty() {
                    "(no session identity)"
                } else {
                    &receipt.harness_session_id
                };
                out.push_str(&format!(
                    "  {identity} ({}, {}): not resumable: {reason}\n",
                    receipt.row_name, receipt.created_at
                ));
            } else {
                out.push_str(&format!(
                    "  {} ({})\n",
                    receipt.harness_session_id, receipt.row_name
                ));
            }
        }
        if matches
            .iter()
            .any(|receipt| receipt.resume_unavailable_reason().is_none())
        {
            out.push_str("  resume by the exact session id to disambiguate.\n");
        } else {
            out.push_str("  these records have no supported resume command.\n");
        }
        return Some(out);
    } else {
        matches.iter().collect()
    };
    let receipt = chosen[0];
    let mut out = format!(
        "fno agent session resume: {name} has no registry row, but a retirement receipt preserves it.\n"
    );
    out.push_str(&format!("  harness: {}\n", receipt.harness));
    out.push_str(&format!("  session: {}\n", receipt.harness_session_id));
    out.push_str(&format!("  original cwd: {}\n", receipt.cwd));
    if let Some(reason) = receipt.resume_unavailable_reason() {
        out.push_str(&format!("  not resumable: {reason}\n"));
        return Some(out);
    }
    if !receipt.cwd.is_empty() && !Path::new(&receipt.cwd).exists() {
        out.push_str(
            "  note: the original cwd is gone; resume from a replacement checkout with the command below.\n",
        );
    }
    // The receipt's own rendered line is the one form a human copies; the
    // deleted branch printed an unquoted argv join that a `[1m]` glob breaks.
    out.push_str(&format!("  resume: {}\n", receipt.resume));
    if receipt.resume_argv.first().map(String::as_str) == Some("fno") {
        out.push_str(
            "  note: this seeds a new session from the transcript on its recorded route; the session id changes.\n",
        );
    }
    Some(out)
}

#[cfg(test)]
#[path = "resume_receipt_tests.rs"]
mod tests;
