use super::*;

#[test]
fn session_orders_print_on_first_beat_and_on_change() {
    let base = std::env::temp_dir().join(format!("fno-x9a65-{}", std::process::id()));
    // A crashed earlier run must not leave a sidecar that silences beat 1.
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("handoffs");
    std::fs::create_dir_all(&dir).unwrap();
    // The doc name carries the reader's `role-` key: team_handoff_doc
    // matches files ending "-role-x-test.md" for scope "x test".
    let doc = dir.join("canon-role-x-test.md");
    let placeholder = "_Merge order and the reason for it. Nothing external knows this. The session fills it at full context._";
    std::fs::write(
            &doc,
            format!(
                "## Merge order and why (r1)\n<!-- fno:session -->\nship A then B\n<!-- /fno:session -->\n## Workarounds in force (r1)\n<!-- fno:session -->\n{placeholder}\n<!-- /fno:session -->\n"
            ),
        )
        .unwrap();
    // Beat 1, fresh holder: the merge order prints; the placeholder block
    // does not.
    let first = r_session_orders(&dir, "x test", Some("lead-a")).unwrap();
    assert_eq!(
        first,
        Value::String("## Merge order and why (r1)\nship A then B\n".to_string())
    );
    // Beat 2, same holder, unchanged blocks: silent.
    assert_eq!(
        r_session_orders(&dir, "x test", Some("lead-a")).unwrap(),
        Value::Null
    );
    // Beat 3, the blocks changed: prints again.
    std::fs::write(
        &doc,
        "## Merge order and why (r2)\n<!-- fno:session -->\nship C only\n<!-- /fno:session -->\n",
    )
    .unwrap();
    assert_eq!(
        r_session_orders(&dir, "x test", Some("lead-a")).unwrap(),
        Value::String("## Merge order and why (r2)\nship C only\n".to_string())
    );
    // Beat 4, a successor holder on the same unchanged doc: prints on its
    // first beat.
    assert_eq!(
        r_session_orders(&dir, "x test", Some("lead-b")).unwrap(),
        Value::String("## Merge order and why (r2)\nship C only\n".to_string())
    );
    // An unreadable identity prints: fail toward printing, never silent.
    assert!(r_session_orders(&dir, "x test", None).unwrap().is_string());
    // No doc for the scope: nothing, and no failure.
    assert_eq!(
        r_session_orders(&dir, "no-such-scope-zz", Some("lead-a")).unwrap(),
        Value::Null
    );
    // Every block back to the writer's placeholder: nothing.
    std::fs::write(
            &doc,
            format!("## Merge order and why (r1)\n<!-- fno:session -->\n{placeholder}\n<!-- /fno:session -->\n"),
        )
        .unwrap();
    assert_eq!(
        r_session_orders(&dir, "x test", Some("lead-a")).unwrap(),
        Value::Null
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// The read check: an unread word warns (naming the doc), never
/// refuses, and writes no ack; a wrong word warns too; the right word is
/// recorded and silences the warning until the next refresh.
#[test]
fn recall_unread_warns_and_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("20261027-role-fnh-fno.md");
    let ack = dir.path().join(".20261027-role-fnh-fno.md.recalled");
    std::fs::write(&doc, "# Canon doc\n\nRecall word: 1a2b3c4d\n").unwrap();
    assert!(recall_gate(dir.path(), "fnh,fno", None).is_ok());
    let note = recall_note(dir.path(), "fnh,fno", None)
        .unwrap()
        .expect("warns");
    assert!(note.contains(&doc.display().to_string()), "{note}");
    assert!(!ack.exists(), "an unread doc writes no ack");
    assert!(recall_note(dir.path(), "fnh,fno", Some("wrong"))
        .unwrap()
        .is_some());
    assert!(recall_note(dir.path(), "fnh,fno", Some("1a2b3c4d"))
        .unwrap()
        .is_none());
    assert!(recall_note(dir.path(), "fnh,fno", None).unwrap().is_none());
    std::fs::write(&doc, "# Canon doc\n\nRecall word: 99887766\n").unwrap();
    assert!(recall_note(dir.path(), "fnh,fno", None).unwrap().is_some());
}

/// The successor's first check-in prints the outgoing lead's dated session
/// entry: the entry lines live inside the canon doc's session block, so they
/// ride the block the first-beat print already emits. No separate print path.
#[test]
fn first_beat_prints_dated_entry() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("canon-role-alpha.md");
    let entry = "- 2026-12-14 19:5xZ: moved the fleet to m5max and lifted D3863";
    std::fs::write(
        &doc,
        format!("## Session\n<!-- fno:session -->\n{entry}\n<!-- /fno:session -->\n"),
    )
    .unwrap();
    let printed = r_session_orders(dir.path(), "alpha", Some("successor-1")).unwrap();
    let printed = printed.as_str().expect("the first beat prints a string");
    assert!(printed.contains("## Session"), "{printed}");
    assert!(printed.contains(entry), "{printed}");
}
