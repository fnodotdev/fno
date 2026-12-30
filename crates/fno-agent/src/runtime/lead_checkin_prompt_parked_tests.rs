use super::*;

fn bundled(agent: &str) -> Manifest {
    Manifest::parse(crate::manifest::bundled_manifest(agent).expect("bundled")).expect("parses")
}

#[test]
fn a_blocked_manifest_verdict_classifies_parked_and_anything_else_does_not() {
    let claude = bundled("claude");
    // Permission prompt: parked, with the pinned answer key and remedy line.
    let screen =
        "Do you want to proceed?\n  ❯ 1. Yes\n  2. No, and tell Claude what to do differently";
    let row = classify_pane("wake-a9770da3", "claude", 42, &claude, screen).expect("parked");
    assert_eq!(row.holder, "wake-a9770da3");
    assert_eq!(row.pane_id, 42);
    assert_eq!(row.rule_id, "permission_prompt");
    assert_eq!(row.answer_key.as_deref(), Some("1"));
    let line = row.line();
    assert!(
        line.starts_with("WAITING ON APPROVAL: wake-a9770da3 (claude) pane 42"),
        "{line}"
    );
    assert!(!line.contains("mux pane send"), "{line}");
    assert!(line.contains("a person answers in the pane"), "{line}");
    // Codex approval: parked the same way (different rule, same state).
    let codex = bundled("codex");
    let screen = "Would you like to run the following command?\n\
            $ touch /tmp/x\n\
            \u{203a} 1. Yes, proceed (y)\n\
              2. No, and tell Codex what to do differently (esc)\n\
            Press enter to confirm or esc to cancel";
    let row = classify_pane("t-xd55-cx", "codex", 7, &codex, screen).expect("parked");
    assert_eq!(row.rule_id, "approval_prompt");
    assert_eq!(row.answer_key.as_deref(), Some("1"));
    // Codex 1.x reworded the trust modal ("Folder access / Trust this
    // folder?" over "› 1. Trust and continue"); the pane still parks
    // under trust_prompt with the pinned digit.
    let screen = "Folder access\n\
            /tmp\n\
            Trust this folder?\n\
            \n\
            \u{203a} 1. Trust and continue\n\
              2. Back to Agent Command Center";
    let row = classify_pane("t-trust-cx", "codex", 9, &codex, screen).expect("parked");
    assert_eq!(row.rule_id, "trust_prompt");
    assert_eq!(row.answer_key.as_deref(), Some("1"));
    assert!(
        row.line().contains("the daemon answers this itself"),
        "{}",
        row.line()
    );
    // The old wording still classifies: the question arm keeps both
    // spellings.
    let screen = "Do you trust the files in this folder?\n\
            \u{203a} 1. Yes, continue\n\
              2. No, quit";
    let row = classify_pane("t-trust-old", "codex", 11, &codex, screen).expect("parked");
    assert_eq!(row.rule_id, "trust_prompt");
    assert_eq!(row.answer_key.as_deref(), Some("1"));
    // Working and idle panes never classify.
    assert!(classify_pane(
        "w",
        "claude",
        1,
        &claude,
        "✳ Working… (esc to interrupt)\n❯ "
    )
    .is_none());
    assert!(classify_pane("w", "codex", 1, &codex, "reply\n❯ ").is_none());
    // An arrow-only menu is parked but focus-only: no numbered menu, no key.
    let screen = "Select an option\n  enter to select  ·  esc to cancel\n  ❯ option one";
    let row = classify_pane("w", "claude", 3, &claude, screen).expect("parked (blocked form)");
    assert!(row.answer_key.is_none());
    assert!(
        row.line().contains("focus or attach to answer"),
        "{}",
        row.line()
    );
}

#[test]
fn a_codex_thread_row_comes_from_its_approval_record_and_never_from_its_viewer_pane() {
    let row = |name: &str, mux: Option<crate::state::MuxRef>| crate::state::RegistryEntry {
        name: name.into(),
        harness: Some("codex".into()),
        harness_session_id: Some(format!("sid-{name}")),
        host_mode: Some(crate::state::HOST_MODE_INTERACTIVE.into()),
        fno_id: Some(format!("id-{name}")),
        mux,
        status: crate::AgentStatus::Live,
        ..Default::default()
    };
    let reg = crate::state::Registry {
        entries: vec![
            row("thread", None),
            row(
                "pane",
                Some(crate::state::MuxRef {
                    session: "main".into(),
                    pane_id: 3,
                }),
            ),
        ],
        ..Default::default()
    };
    let workers = pane_workers(&reg);
    assert_eq!(workers.get("id-pane"), Some(&("pane", "codex")));
    assert!(!workers.contains_key("id-thread"));

    let record = |sid: &str| -> crate::codex_approval::Record {
        serde_json::from_value(json!({
            "worker": "thread", "thread_id": sid, "pending": [{
                "request_id": 4, "kind": "command", "thread_id": sid, "turn_id": "u",
                "item_id": "i", "command": "touch /tmp/x", "since_ms": 1,
                "scope": "\"touch /tmp/x\"", "token": "ab12",
                "available_decisions": ["accept", "cancel"]
            }]
        }))
        .unwrap()
    };
    let mut value = json!({"rows": []});
    add_codex_rows(
        &mut value,
        &reg,
        &crate::paths::AgentsHome::at("/h/agents"),
        vec![record("sid-thread"), record("sid-gone")],
    );
    let rows = value.pointer("/rows").and_then(|r| r.as_array()).unwrap();
    assert_eq!(rows.len(), 1, "a record with no live row is left out");
    assert_eq!(
        value.pointer("/rows/0/line").unwrap(),
        "WAITING ON APPROVAL: thread (codex thread sid-thread) asks \"touch /tmp/x\" in turn u item i, \
         offers accept, cancel - answer in the owning session"
    );
    assert_eq!(
        value.pointer("/rows/0/approval/available_decisions"),
        Some(&json!(["accept", "cancel"]))
    );
}

#[test]
fn entered_and_exited_workers_are_symmetric_set_differences() {
    let previous = json!({"server_reachable": true, "rows": [{"holder": "a"}, {"holder": "b"}]});
    let current = json!({"server_reachable": true, "rows": [{"holder": "b"}, {"holder": "c"}]});
    // b stayed parked both beats: present on neither side.
    assert_eq!(
        entered_workers(Some(&current), Some(&previous)),
        vec!["c".to_string()]
    );
    assert_eq!(
        exited_workers(Some(&current), Some(&previous)),
        vec!["a".to_string()]
    );
    // No previous beat: everything parked now reads as entered, nothing as
    // exited (there is no prior row to have left).
    assert_eq!(
        entered_workers(Some(&current), None),
        vec!["b".to_string(), "c".to_string()]
    );
    assert!(exited_workers(Some(&current), None).is_empty());
    // The prompt answered with nothing new parked, a reachable reading that
    // saw an empty board: everyone from the previous beat exits.
    let empty_reachable = json!({"server_reachable": true, "rows": []});
    assert!(entered_workers(Some(&empty_reachable), Some(&previous)).is_empty());
    assert_eq!(
        exited_workers(Some(&empty_reachable), Some(&previous)),
        vec!["a".to_string(), "b".to_string()]
    );

    // scarlett, x-97ab round 2: a failed reading (current absent) or an
    // unreachable mux (server_reachable: false) both give empty rows too.
    // Read either as "everyone answered" and a true outage withdraws every
    // standing notice. Both must instead exit nobody.
    //
    // The beat's own reading errored outright: data carries no
    // "prompt_parked" key at all this beat.
    assert!(exited_workers(None, Some(&previous)).is_empty());
    // The reading ran but the mux was unreachable.
    let unreachable = json!({"server_reachable": false, "rows": []});
    assert!(exited_workers(Some(&unreachable), Some(&previous)).is_empty());
    // A reachable reading with an explicitly-absent server_reachable key
    // (a malformed or stale row) reads the same safe way: not reachable.
    let malformed = json!({"rows": []});
    assert!(exited_workers(Some(&malformed), Some(&previous)).is_empty());

    // The mux answered (server_reachable: true) but one holder's own pane
    // could not be classified this beat (manifest unusable, or the grid
    // text itself unreadable). Its absence from `rows` is a blank, not a
    // clear, so it must not withdraw - while a genuinely-absent sibling
    // still does.
    let one_unread = json!({"server_reachable": true, "rows": [], "unread": ["a"]});
    assert_eq!(
        exited_workers(Some(&one_unread), Some(&previous)),
        vec!["b".to_string()],
        "a stays held open (unread), only b exits"
    );

    // scarlett, x-97ab round 3: a thread wait and a codex wait each own
    // their own reachability flag, independent of the pane mux's and of
    // each other. Withdraw a wait only when its own source was read.
    let mixed_previous = json!({
        "server_reachable": true,
        "rows": [
            {"holder": "pane-worker", "source": "pane"},
            {"holder": "thread-worker", "source": "thread"},
            {"holder": "codex-worker", "source": "codex"},
        ],
    });
    // The pane mux is dead this beat, but the thread and codex listings
    // both came back known: the dead mux must not keep a thread or codex
    // notice open, and must not clear one either - each reads its own flag.
    let pane_dead_others_fine = json!({
        "server_reachable": false,
        "rows": [],
        "thread_reachable": true,
        "codex_reachable": true,
    });
    assert_eq!(
        exited_workers(Some(&pane_dead_others_fine), Some(&mixed_previous)),
        vec!["codex-worker".to_string(), "thread-worker".to_string()],
        "pane-worker stays held open on a dead mux; thread and codex both read their own flag and exit"
    );
    // The mux answered (so a plain pane worker would exit fine), but the
    // claude listing came back unknown and the codex directory read failed:
    // neither the thread nor the codex wait may exit on that alone.
    let thread_and_codex_dark = json!({
        "server_reachable": true,
        "rows": [],
        "thread_reachable": false,
        "codex_reachable": false,
    });
    assert_eq!(
        exited_workers(Some(&thread_and_codex_dark), Some(&mixed_previous)),
        vec!["pane-worker".to_string()],
        "a dark thread or codex read must not read as answered, even while the pane mux is fine"
    );
}
