use super::*;

#[test]
fn a_worker_that_ends_without_a_return_names_the_reason() {
    // A node-bound worker that stopped in cold start: clean exit, no RESULT.
    let quiet = notice(
        "t-cold",
        Some("x-1"),
        HeadlessExit::Code(0),
        "reading init-state.md",
        "",
    );
    let quiet = quiet.expect("a bound worker with no RESULT owes a notice");
    assert!(
        quiet.contains("t-cold on x-1 ended with no RESULT: exit 0."),
        "{quiet}"
    );
    assert!(quiet.contains("fno agent claim status node:x-1"), "{quiet}");

    // A SIGKILL carries the signal and the stderr tail, bound or not.
    let stderr = (1..=12)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let killed = notice("t-kill", None, HeadlessExit::Signal(9), "", &stderr)
        .expect("an abnormal end always owes a notice");
    assert!(killed.contains("killed by signal 9 (SIGKILL)"), "{killed}");
    assert!(
        killed.contains("line 12") && !killed.contains("line 4\n"),
        "{killed}"
    );

    let timed = notice("t-slow", None, HeadlessExit::TimedOut, "", "").unwrap();
    assert!(
        timed.contains("--timeout bound") && timed.contains("abandoned"),
        "{timed}"
    );

    // Withhold arms: a delivered return in either spelling, or a promise,
    // owes nothing; an unbound clean one-shot owes nothing.
    for reply in [
        "done\nRESULT: SUCCESS\nTASK: 1",
        "```json\n{\"result\": \"FAILED\", \"task\": \"1\"}\n```",
        "<promise>MISSION COMPLETE: shipped</promise>",
    ] {
        assert_eq!(
            notice("t-ok", Some("x-1"), HeadlessExit::Code(3), reply, "err"),
            None
        );
    }
    assert_eq!(
        notice(
            "muse",
            None,
            HeadlessExit::Code(0),
            "Three PRs are open.",
            ""
        ),
        None
    );
}

#[test]
fn the_stderr_tail_stays_inside_its_byte_bound_on_a_char_boundary() {
    let long = "é".repeat(STDERR_TAIL_BYTES);
    let tail = stderr_tail(&long).unwrap();
    assert!(
        tail.starts_with("...") && tail.len() <= STDERR_TAIL_BYTES + 4,
        "{}",
        tail.len()
    );
    assert_eq!(stderr_tail(" \n\n"), None);
}
