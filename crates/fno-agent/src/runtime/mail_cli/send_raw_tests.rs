use super::*;

/// Payloads go through the full command+args shape the leaf receives: command,
/// one whitespace, then args. `main` as the default base keeps the
/// explicit-target arm distinguishable from the fallback.
fn target(payload: &str) -> Option<String> {
    resolve_codex_review_target(payload, Some("main"))
}

#[test]
fn malformed_explicit_target_refuses_rather_than_falling_through() {
    let payload = "/fno:review HEAD 0xzz of PR 42 against origin/main";
    assert_eq!(target(payload), None);
    // No `pr` capture survives a malformed receipt. Feeding args_raw
    // makes the refusal come from the malformed head hash itself, not
    // from the command breaking the anchored match.
    let args_raw = "HEAD 0xzz of PR 42 against origin/main";
    assert_eq!(explicit_review_pr_number(args_raw), None);
}
