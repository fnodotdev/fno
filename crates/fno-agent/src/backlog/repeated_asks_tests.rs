use super::*;
use crate::lead_checkin::Reading;
use std::io::Write;
use tempfile::NamedTempFile;

#[test]
fn asks_rows() {
    let named = NamedTempFile::new().unwrap();
    let transcript = named.path().to_path_buf();
    let mut file = named.reopen().unwrap();
    let f = "Next: reply \"f90d build\" or \"f90d drop\". I recommend drop.";
    let y = "Next: reply \"yes to all four\" on the model-catalog questions, or name the ones you'd change.";
    let y2 = "Next: reply \"yes to all four\" on the model-catalog questions. Questions 2 and 4 change what t-x-aaaa is building right now.";
    let status = "The next check-in runs at 06:36.\n\nNothing needs you right now.\n\n| 2377 | x-aaaa (won't-do, your answer c) |";
    let mut rows = Vec::new();
    rows.extend((0..3).map(|_| {
        (
            "Next: reply \"sol or wait\".".to_string(),
            "end_turn",
            false,
        )
    }));
    rows.extend((0..5).map(|_| (format!("{status}\n\n{f}"), "end_turn", false)));
    rows.push((
        format!("Reply \"f90d build\" or \"f90d drop\".\n\n{f}"),
        "end_turn",
        false,
    ));
    rows.extend((0..3).map(|_| (format!("{status}\n\n{y}"), "end_turn", false)));
    rows.push((y2.to_string(), "end_turn", false));
    rows.extend((0..2).map(|_| ("Still waiting on you.".to_string(), "end_turn", false)));
    rows.extend((0..5).map(|_| (status.to_string(), "end_turn", false)));
    rows.extend((0..3).map(|_| ("🤔🤔?".to_string(), "end_turn", false)));
    rows.extend((0..4).map(|_| ("Should I merge PR 2558?".to_string(), "tool_use", false)));
    rows.extend((0..4).map(|_| ("Should I merge PR 2558?".to_string(), "end_turn", true)));
    for (text, stop, sidechain) in rows {
        let row = json!({"type":"assistant", "isSidechain":sidechain, "message":{"role":"assistant", "stop_reason":stop, "content":[{"type":"text", "text":text}]}});
        writeln!(file, "{row}").unwrap();
    }
    drop(file);
    let raw = std::fs::read_to_string(&transcript).unwrap();
    let folded = fold(&claude_last_replies(&raw).unwrap());
    assert_eq!(folded["replies"], 20);
    assert_eq!(
        folded["asks"],
        json!([
            {"text":"reply f90d build or f90d drop", "count":6},
            {"text":"reply yes to all four on the model-catalog questions", "count":4},
        ])
    );

    let repeated = Reading::took(
        "repeated_asks",
        json!({"replies":20,"asks":[{"text":"reply f90d build or drop", "count":3}]}),
    );
    let rendered = lines(&[repeated]);
    assert_eq!(rendered.len(), 3);
    assert_eq!(rendered[0], "repeated ask: reply f90d build or drop x3");
    assert!(rendered[1].contains("question page"));
    assert!(rendered[2].contains("d-1726ee1c"));
    assert_eq!(
        lines(&[Reading::took(
            "repeated_asks",
            json!({"replies":20,"asks":[]})
        )]),
        ["repeated asks: none in the last 20 replies"]
    );
    assert_eq!(
        lines(&[Reading::failed(
            "repeated_asks",
            "transcript unreadable".into()
        )]),
        ["READER FAILED repeated_asks: transcript unreadable"]
    );
    assert!(lines(&[]).is_empty());

    // The codex rollout: one reply per turn, the last assistant message
    // before the next user row, and the unmeasured render names why.
    let codex_row = |role: &str, text: &str| {
        json!({
            "payload": {"type": "message", "role": role, "content": text},
        })
        .to_string()
    };
    let mut codex = Vec::new();
    for _ in 0..3 {
        codex.push(codex_row("user", "next"));
        codex.push(codex_row("assistant", "step one done"));
        codex.push(codex_row("assistant", "Should I merge PR 2558?"));
    }
    let codex_folded = fold(&codex_last_replies(&codex.join("\n")));
    assert_eq!(codex_folded["replies"], 3);
    assert_eq!(
        codex_folded["asks"],
        json!([{"text":"should i merge pr 2558?", "count":3}])
    );
    let unmeasured_row = Reading::took(
        "repeated_asks",
        unmeasured("the opencode transcript carries no end-of-turn assistant rows"),
    );
    assert_eq!(
            lines(&[unmeasured_row]),
            ["repeated asks: unmeasured (the opencode transcript carries no end-of-turn assistant rows)"]
        );
}

#[test]
fn only_a_sentence_that_waits_on_the_user_is_a_waiting_ask() {
    // Reports taken from lead replies. Each one used to read as an ask.
    for report in [
        "The daemon's CPU use is well down, but still over your goals.",
        "Your goals are 0.40 and 0.20, so it's close.",
        "It's much lower than this morning, but not reliably under your goals.",
        "A sandboxed worker can fake a merge approval, one of your decisions and a finished review.",
        "If another Mac needs your approval, fno will name the Mac you approved on.",
        "Nothing here needs you.",
        "Nothing is overdue and nothing new waits on you.",
        "None of this waits on you.",
    ] {
        assert!(waiting_asks_in(report).is_empty(), "{report}");
    }
    for ask in [
        "I need your yes to merge PR 1612.",
        "The release is ready for your go.",
        "PR 1612 needs your go-ahead.",
        "If you want it tonight, PR 1612 needs your approval.",
        "Once I have your go, I merge it.",
        "Nothing merges without your approval.",
        "Nothing else is open — PR 1612 needs you.",
        "Nothing moves since PR 1612 waits on you.",
        "Nothing has changed, and I'm still waiting on your choice.",
        "Both PRs are finished and parked on your decisions.",
        "All five of your decisions are still open.",
        "**Your decisions**",
    ] {
        assert_eq!(waiting_asks_in(ask).len(), 1, "{ask}");
    }
    assert!(asks_in("Your goals are 0.40 and 0.20, so it's close.").is_empty());
}
