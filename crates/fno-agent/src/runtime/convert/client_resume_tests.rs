use super::*;

use crate::claude_roster::ClaudeAgentRow;

fn roster_row(short_id: &str, session_id: Option<&str>) -> ClaudeAgentRow {
    let mut row = ClaudeAgentRow::new(short_id, Some("running"));
    row.session_id = session_id.map(str::to_string);
    row
}

#[test]
fn the_resume_argv_asks_for_the_background_lane_and_carries_the_pins_last() {
    let carried = ["--model".to_string(), "glm-5.3-flash[1m]".to_string()];
    assert_eq!(
        resume_argv("sid-1", "w1", &carried),
        vec![
            "--bg",
            "--resume",
            "sid-1",
            "--name",
            "w1",
            "--model",
            "glm-5.3-flash[1m]"
        ]
    );
    assert_eq!(
        resume_argv("sid-1", "w1", &[]),
        vec!["--bg", "--resume", "sid-1", "--name", "w1"]
    );
}

#[test]
fn a_single_new_short_id_identifies_the_relaunch_by_difference() {
    let before = ["aaaa".to_string()];
    let after = [
        roster_row("aaaa", Some("other")),
        roster_row("cccc", Some("minted")),
    ];
    let found = relaunched_row(&before, &after, "sid-1").expect("one new row is identifiable");
    assert_eq!(found.session_id.as_deref(), Some("minted"));
}

#[test]
fn two_new_rows_identify_nothing_and_no_row_is_adopted() {
    let before = ["aaaa".to_string()];
    let after = [
        roster_row("aaaa", Some("other")),
        roster_row("cccc", Some("minted")),
        roster_row("dddd", Some("someone-elses")),
    ];
    assert!(relaunched_row(&before, &after, "sid-1").is_none());
    // And a roster that grew no row at all answers the same way.
    assert!(relaunched_row(&before, &after[..1], "sid-1").is_none());
}

#[test]
fn the_thread_flip_keeps_the_short_id_and_pid_the_attach_command_needs() {
    let mut entry = crate::state::RegistryEntry {
        name: "worker-one".to_string(),
        cwd: "/repo".to_string(),
        ..Default::default()
    };
    entry.harness = Some("claude".to_string());
    entry.substrate = Some("pane".to_string());
    entry.short_id = "oldshort".to_string();
    entry.mux = Some(crate::state::MuxRef {
        session: "fno".to_string(),
        pane_id: 7,
    });
    entry.pid = Some(4242);
    entry.pid_start_time = Some(99);
    entry.node = Some("x-node".to_string());
    entry.harness_session_id = Some("sid-0".to_string());

    to_claude_thread(&mut entry, "newshort", Some(5150), "sid-1");

    assert_eq!(entry.substrate.as_deref(), Some("thread"));
    // A claude thread IS a process, unlike a codex thread: the attach
    // command takes the short id and the liveness ladder takes the pid.
    assert_eq!(entry.short_id, "newshort");
    assert_eq!(entry.pid, Some(5150));
    assert!(entry.mux.is_none());
    assert_eq!(entry.harness_session_id.as_deref(), Some("sid-1"));
    assert_eq!(entry.claude_session_uuid.as_deref(), Some("sid-1"));
    // A wait recorded under the old id still finds the row, and a second flip
    // to the same id adds nothing.
    to_claude_thread(&mut entry, "newshort", Some(5150), "sid-1");
    assert_eq!(entry.predecessor_session_ids, ["sid-0"]);
    // Birth facts the conversion observed nothing about stay put.
    assert_eq!(entry.name, "worker-one");
    assert_eq!(entry.node.as_deref(), Some("x-node"));
}

#[test]
fn a_new_id_rolls_back_unless_it_was_authorized() {
    let verdict = id_verdict("old", Some("new"), false, false);
    let IdVerdict::RollBack(reason) = verdict else {
        panic!("an unauthorized new id must roll back");
    };
    // Both ids are named: the operator needs to know what it minted.
    assert!(reason.contains("old"), "{reason}");
    assert!(reason.contains("new"), "{reason}");
    assert!(reason.contains("--allow-new-id"), "{reason}");

    assert_eq!(
        id_verdict("old", Some("new"), true, false),
        IdVerdict::AcceptedNew {
            old: "old".to_string(),
            new: "new".to_string()
        }
    );
}

#[test]
fn a_teamed_row_refuses_a_new_id_even_when_it_is_authorized() {
    let IdVerdict::RollBack(reason) = id_verdict("old", Some("new"), true, true) else {
        panic!("a teamed row must roll back");
    };
    assert!(reason.contains("succession"), "{reason}");
}
