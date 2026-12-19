use super::*;

const PARENT: &str = "3feca5b6-585e-479f-a88c-cb83bce0444e";
const CHILD: &str = "8789fe29-0e28-4d8e-aa00-8171920ce205";

/// A claude bg worker resumed while still held comes back as a fork: the
/// argv claude 2.1.309 writes names the parent, the fork takes the
/// parent's row, and the parent never mints a second one.
#[test]
fn a_forked_native_row_keeps_one_row() {
    let argv = |line: String| {
        line.split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let forked = argv(format!(
        "/u/claude/versions/2.1.309 --session-id {CHILD} --fork-session --resume {PARENT}"
    ));
    assert_eq!(fork_parent_in_argv(&forked, CHILD).as_deref(), Some(PARENT));
    let plain = argv(format!("claude --resume {PARENT}"));
    assert_eq!(fork_parent_in_argv(&plain, PARENT), None);

    let mut worker =
        RegistryEntry::new(Some(PARENT.to_string()), Lineage::unproven("test fixture"));
    worker.name = "fno-books-eval5".into();
    worker.harness = Some("claude".into());
    worker.node = Some("fb-e47c".into());
    worker.role_scope = Some("fnh".into());
    worker.short_id = "3feca5b6".into();
    worker.claude_session_uuid = Some(PARENT.into());
    let mut entries = vec![worker];

    assert_eq!(
        bind_fork_child(&mut entries, PARENT, CHILD, Some(1600)),
        Some(0)
    );
    assert_eq!(entries.len(), 1);
    let row = &entries[0];
    assert_eq!(row.name, "fno-books-eval5");
    assert_eq!(row.node.as_deref(), Some("fb-e47c"));
    assert_eq!(row.harness_session_id.as_deref(), Some(CHILD));
    assert_eq!(row.claude_session_uuid.as_deref(), Some(CHILD));
    assert_eq!(row.short_id, "8789fe29");
    assert_eq!(row.pid, Some(1600));
    assert_eq!(row.predecessor_session_ids, vec![PARENT.to_string()]);
    assert_eq!(row.role_scope.as_deref(), Some("fnh"));
    assert!(crate::session_report::find_row(&entries, "claude", CHILD, None).is_some());
    assert!(crate::session_report::find_row(&entries, "claude", PARENT, None).is_none());
    assert!(superseded(&entries, PARENT));
    assert!(!superseded(&entries, CHILD));

    // A fork of a session no row holds binds nothing: the caller mints.
    // A launch record's resume link binds the same way with no pid, and
    // a row in the same cwd that does not hold the named id stays put.
    assert_eq!(
        bind_fork_child(&mut entries, "unheld-parent", "c-2", None),
        None
    );
    assert_eq!(bind_fork_child(&mut entries, CHILD, "c-3", None), Some(0));
    let moved = entries.first().expect("one row");
    assert_eq!(moved.role_scope.as_deref(), Some("fnh"));
    assert_eq!(moved.harness_session_id.as_deref(), Some("c-3"));
}

/// A report no launch record names carries its own substrate word, and
/// keeps only the one-shot word: a print run typed by hand reports
/// headless, and any other word would relabel an interactive session.
#[test]
fn a_record_less_report_keeps_only_the_headless_word() {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path());
    crate::state::update_registry(&home.registry_json(), |_| {}).unwrap();
    crate::join_marker::write_marker(home.root(), "claude", CHILD, "skill:review").unwrap();
    let minted = |word: Option<&str>| {
        prepare_mint(
            &home,
            "claude",
            CHILD,
            None,
            None,
            None,
            None,
            None,
            Some("/w"),
            word,
        )
        .map(|mint| (mint.native, mint.entry.substrate, mint.entry.origin))
    };

    let operator = Some("operator".to_string());
    assert_eq!(
        minted(Some("headless")),
        Some((false, Some("headless".to_string()), operator.clone()))
    );
    for other in [None, Some("thread")] {
        assert_eq!(
            minted(other),
            Some((false, None, operator.clone())),
            "{other:?}"
        );
    }
}

/// A report mint for a hand session needs a law trigger (user law D2402):
/// no marker and a bare `command` marker both refuse; a skill marker
/// mints with origin operator.
#[test]
fn a_report_mint_adopts_only_on_a_law_trigger() {
    let _root = crate::paths::DeclaredRoot::declare("native-adopt-law");
    let home = crate::paths::AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    crate::state::update_registry(&home.registry_json(), |registry| {
        registry.entries.clear();
    })
    .unwrap();
    let sid = "d4e5f6a7-1111-2222-3333-444455556666";
    let mint_call = |sid: &str| {
        prepare_mint(
            &home, "claude", sid, None, None, None, None, None, None, None,
        )
    };

    // Refuse arms: no marker, then a bare `command` marker.
    assert!(mint_call(sid).is_none(), "no marker refuses");
    crate::join_marker::write_marker(home.root(), "claude", sid, "command").unwrap();
    assert!(mint_call(sid).is_none(), "a command marker refuses");

    // Admit arm: a skill trigger mints with origin operator.
    crate::join_marker::write_marker(home.root(), "claude", sid, "skill:review").unwrap();
    let mint = mint_call(sid).expect("a law trigger mints");
    assert!(!mint.native);
    assert_eq!(mint.entry.origin.as_deref(), Some("operator"));
}
