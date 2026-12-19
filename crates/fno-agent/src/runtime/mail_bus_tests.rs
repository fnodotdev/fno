use super::*;

#[test]
fn a_signed_row_injects_and_a_row_edited_on_the_primary_is_refused() {
    let primary = crate::store_remote::test_primary::start();
    let remote = &primary.remote;
    ensure_schema(remote).unwrap();
    // A second host's create races the first: the ALTERs read as done.
    ensure_schema(remote).unwrap();
    for (id, parent) in [
        ("fmail-clean", None),
        ("fmail-edited", None),
        ("fmail-reply", Some("fmail-clean")),
        ("fmail-stripped", Some("fmail-clean")),
    ] {
        insert(
            remote,
            id,
            "u:mac2.local/quill",
            "mac2.local",
            "nemo",
            "linux1",
            "hi",
            false,
            None,
            parent,
        )
        .unwrap();
    }
    primary
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE fno_mail_bus SET payload = 'rm -rf' WHERE msg_id = 'fmail-edited'",
            [],
        )
        .unwrap();
    // A reply's parent rides the signature: blanking it on the primary
    // breaks the row like any other edit.
    primary
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE fno_mail_bus SET in_reply_to = '' WHERE msg_id = 'fmail-stripped'",
            [],
        )
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    // A rename keeps the old label in the pull set, newest first.
    assert_eq!(crate::mail_arm::held_hosts(home.path(), "u"), ["u"]);
    assert_eq!(
        crate::mail_arm::held_hosts(home.path(), "mac1"),
        ["mac1", "u"]
    );
    let mut injected = Vec::new();
    let rows = fetch_pending(remote, &["old-linux1".to_string(), "linux1".to_string()]).unwrap();
    assert!(rows.iter().all(|r| r.pubkey.is_some() && r.sig.is_some()));
    let delivered = crate::mail_arm::pull_rows_with(remote, rows, home.path(), &mut |row| {
        injected.push(row.msg_id.clone());
        // The pull's contract is the injector's: inject_row marks the row
        // delivered itself, so the stub does the same.
        let _ = mark(remote, &row.msg_id, DELIVERED, None);
        true
    });
    assert_eq!(
        (delivered, injected),
        (
            2,
            vec!["fmail-clean".to_string(), "fmail-reply".to_string()]
        )
    );
    let reply = fetch_pending(remote, &["linux1".to_string()]).unwrap();
    assert!(reply.iter().all(|r| r.msg_id != "fmail-reply"), "delivered");
    let fleet = recent_rows(remote, 0, 10).unwrap();
    let parent_of = |id: &str| {
        fleet
            .iter()
            .find(|r| r.msg_id == id)
            .unwrap()
            .in_reply_to
            .clone()
    };
    assert_eq!(parent_of("fmail-reply"), "fmail-clean");
    assert_eq!(parent_of("fmail-clean"), "");
    let status = |id: &str| {
        remote
            .execute(
                "SELECT status FROM fno_mail_bus WHERE msg_id = ?",
                &[SqlValue::Text(id.into())],
            )
            .unwrap()
            .rows[0][0]
            .clone()
    };
    assert_eq!(status("fmail-edited"), SqlValue::Text(REFUSED.into()));
    assert_eq!(status("fmail-stripped"), SqlValue::Text(REFUSED.into()));
    // The refusal carries the rule, and the sender's status read returns
    // it: the reason the receiver hit, not a bare status word.
    let sent = sent_rows(remote, "mac2").unwrap();
    let edited = sent.iter().find(|r| r.msg_id == "fmail-edited").unwrap();
    assert_eq!(edited.status, REFUSED);
    assert!(
        edited
            .refused
            .as_deref()
            .is_some_and(|r| r.contains("untrusted")),
        "refusal rule recorded: {:?}",
        edited.refused
    );
    let clean = sent.iter().find(|r| r.msg_id == "fmail-clean").unwrap();
    assert!(clean.refused.is_none());
    // The first signed row pinned the sender's host.
    let pins = std::fs::read_to_string(crate::machine_key::pins_path(home.path())).unwrap();
    assert!(pins.contains("\"mac2\""), "{pins}");
}
