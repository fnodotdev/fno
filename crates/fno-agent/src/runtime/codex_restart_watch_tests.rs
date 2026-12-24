use super::*;
use std::cell::RefCell;

const NOTICE: &str = "• This conversation is unavailable. Its cached transcript and draft remain \
                      here;\ninput is paused.";

/// A codex screen at 40 columns, so a composer row holds 37.
fn screen(above: &str, composer: &str) -> String {
    let rule = "─".repeat(40);
    format!("{above}\n{rule}\n{composer}\n{rule}\n  2 warnings\n")
}

/// The same screen in a terminal whose colors codex knows.
fn shaded(above: &str, composer: &str) -> String {
    let full = "a".repeat(38);
    format!("• {full}\n{above}\n\n{composer}\n\n     2 warnings · f2 to view\n\n")
}

/// The rows are what codex 0.180.0 drew for each text.
#[test]
fn a_draft_comes_back_from_the_screen_as_it_was_typed() {
    let long = "x".repeat(37);
    let (long_rows, long_text) = (format!("› {long}\n  xx"), format!("{long}xx"));
    let wrapped =
        "› a draft that a person typed, longer\n  than one row over, and this is well-\n  known";
    let unwrapped = "a draft that a person typed, longer than one row over, and this is well-known";
    let lines = "first line\nsecond line\n\n    fourth";
    let scrolled = format!("› row 27{}↑\n  end", " ".repeat(29));
    let above = "[lost when Codex restarted: the rows above]\nrow 27\nend";
    for (rows, typed) in [
        ("› Ask Codex to do anything", Some("")),
        ("› first line\n  second line\n\n      fourth", Some(lines)),
        (wrapped, Some(unwrapped)),
        (long_rows.as_str(), Some(long_text.as_str())),
        (scrolled.as_str(), Some(above)),
        ("$ ls", None),
    ] {
        for drawn in [screen, shaded] {
            let drawn = drawn("› go\n\n• done", rows);
            assert_eq!(composer(&drawn).as_deref(), typed, "{drawn}");
        }
    }
    let kept = name_what_is_lost("see [Pasted Content 2000 chars] and [Image #1] [x]");
    let want = "see [lost when Codex restarted: Pasted Content 2000 chars] and \
                [lost when Codex restarted: Image #1] [x]";
    assert_eq!(kept, want);
}

/// Pane 7 holds the stopped client, and 9 is the new one. The screens of a pane
/// come in order, and the last one stays.
fn look(old: &[String], new: &[String], client: PaneClient) -> (Look, Vec<String>) {
    let mut row = crate::state::RegistryEntry::default();
    row.name = "w".into();
    row.cwd = "/repo".into();
    row.harness = Some("codex".into());
    row.harness_session_id = Some("thread-1".into());
    row.mux = Some(crate::state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    let calls = RefCell::new(Vec::new());
    let shown = RefCell::new((old.to_vec(), new.to_vec()));
    let fno =
        |args: &[&str], input: Option<&str>| -> Option<String> {
            let args = args.get(2..).unwrap_or_default().join(" ");
            let args = args.replacen("--server main ", "", 1);
            let next = |screens: &mut Vec<String>| match screens.as_slice() {
                [last] => Some(last.clone()),
                [] => None,
                _ => Some(screens.remove(0)),
            };
            match args.as_str() {
            "ls --json" => Some(
                r#"[{"pane_id": 7, "child_pid": 70, "cwd": "/"}, {"pane_id": 9, "child_pid": 90}]"#
                    .into(),
            ),
            "read 7" => next(&mut shown.borrow_mut().0),
            "read 9" => next(&mut shown.borrow_mut().1),
            _ => {
                let run = args.starts_with("run ");
                calls.borrow_mut().push(args);
                calls.borrow_mut().extend(input.map(|text| format!("stdin {text}")));
                Some(if run { "anchor=7\n9\n".into() } else { String::new() })
            }
        }
        };
    let rebind = |thread: &str, session: &str, pane: u64, child: u32| {
        let bound = format!("rebind {thread} {session} {pane} {child}");
        calls.borrow_mut().push(bound);
        true
    };
    let seen = look_at(&row, &fno, &|_, _| client, &rebind, &|_| {});
    (seen, calls.into_inner())
}

#[test]
fn a_stopped_pane_gets_a_new_client_and_loses_no_text() {
    let half = screen(NOTICE, "› half a thought");
    let stopped = [half.clone()];
    let ready = [screen("• done", "› Ask Codex to do anything")];
    let (seen, calls) = look(&stopped, &ready, PaneClient::Stopped);
    assert_eq!(seen, Look::Relaunched);
    let [run, swap, bound, send, paste] = calls.as_slice() else {
        panic!("{calls:?}");
    };
    assert!(run.starts_with("run --at 7 --tab new --cwd /repo --fno-id thread-1 -- env "));
    assert!(run.ends_with(" agent session resume w"), "{run}");
    assert_eq!(swap, "kill 7 --seat-to 9 --expect-child-pid 70");
    assert_eq!(bound, "rebind thread-1 main 9 90");
    assert_eq!(send, "send 9 --raw --source codex-restart --stdin");
    assert_eq!(paste, "stdin \x1b[200~half a thought\x1b[201~");

    // The resume ends, it never gets past its first screen, or it stops at a
    // menu: only the new pane goes.
    let menu = "  Where should the new conversation run?\n\n\n\
                › 1. Use current Git worktree  Keep using the current working directory\n  \
                2. Create new Git worktree   Create a separate checkout\n\n  \
                enter select · esc back\n";
    let resuming = [screen("Resuming session…", "› Ask Codex to do anything")];
    let asks = [menu.to_string()];
    let ended: [String; 0] = [];
    for failed in [&ended[..], &resuming[..], &asks[..]] {
        let (seen, calls) = look(&stopped, failed, PaneClient::Stopped);
        assert_eq!(seen, Look::Failed);
        assert_eq!(calls.get(1..), Some(&["kill 9".to_string()][..]));
    }

    // The person has a menu open in the stopped pane.
    let choosing = [format!("{NOTICE}\n\n{menu}")];
    assert_eq!(
        look(&choosing, &ready, PaneClient::Stopped),
        (Look::Typing, vec![])
    );

    // The person goes on typing, before the resume or during it.
    let typed = screen(NOTICE, "› half a thought more");
    let early = [half.clone(), typed.clone()];
    assert_eq!(
        look(&early, &ready, PaneClient::Stopped),
        (Look::Typing, vec![])
    );
    let late = [half.clone(), half, typed];
    let (seen, calls) = look(&late, &ready, PaneClient::Stopped);
    assert_eq!(seen, Look::Typing);
    assert_eq!(calls.get(1..), Some(&["kill 9".to_string()][..]));

    // Another conversation is open in this pane, or the server says that the
    // client works.
    let other = [screen("• hello", "› half a thought")];
    assert_eq!(
        look(&other, &ready, PaneClient::Stopped),
        (Look::Unclear, vec![])
    );
    assert_eq!(
        look(&stopped, &ready, PaneClient::Takes),
        (Look::Works, vec![])
    );
}

#[test]
fn one_server_start_is_worked_on_until_each_pane_is_settled() {
    let looks = |look| vec![("w".to_string(), look)];
    let mut watch = Watch::default();
    assert!(watch.due((1, 10)), "the first start that the arm sees");
    assert_eq!(watch.take(looks(Look::Unclear)), 0);
    assert!(watch.due((1, 10)), "codex can still print its notice");
    watch.since = Instant::now().checked_sub(SETTLE);
    watch.take(looks(Look::Typing));
    assert!(watch.due((1, 10)), "a person types");
    for _ in 0..TRIES {
        assert!(watch.due((1, 10)) && !watch.gave_up("w"));
        watch.take(looks(Look::Failed));
    }
    assert!(!watch.due((1, 10)) && watch.gave_up("w"));
    assert!(watch.due((2, 20)) && !watch.gave_up("w"), "a new start");
    watch.since = Instant::now().checked_sub(SETTLE);
    assert_eq!(watch.take(looks(Look::Relaunched)), 1);
    assert!(!watch.due((2, 20)));
}
