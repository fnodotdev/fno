use super::*;

/// Only a definite "no" clears a read. A failed one holds the tree, and so
/// does a transcript inside the window.
#[test]
fn only_a_definite_no_clears_a_read() {
    let session = "0b5e1c1e-0000-4000-8000-000000000001";
    let known = ClaudeAgentsSnapshot::known(Vec::new());
    let failed = ClaudeAgentsSnapshot::unknown("claude is not on PATH");
    for (read, clear) in [
        (claude_listing(session, &known), true),
        (claude_listing(session, &failed), false),
        (codex_thread(Ok(false)), true),
        (codex_thread(Ok(true)), false),
        (codex_thread(Err("io-error")), false),
        (process(session, "gemini"), false),
        (quiet(Some(QUIET_S)), true),
        (quiet(Some(QUIET_S - 1.0)), false),
        (quiet(None), false),
    ] {
        assert_eq!(read.is_none(), clear, "{read:?}");
    }
}
