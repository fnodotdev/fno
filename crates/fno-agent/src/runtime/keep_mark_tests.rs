#[test]
fn a_handle_with_another_machines_host_relays_and_this_machines_runs_here() {
    let remote = locate("133a419b@u", "mac2");
    assert_eq!(
        remote,
        Where::Remote {
            host: "u".into(),
            name: "133a419b".into()
        }
    );
    assert_eq!(
        locate("133a419b@mac2.local", "mac2"),
        Where::Here("133a419b".into()),
        "the same machine spelled another way"
    );
    assert_eq!(locate("w2", "mac2"), Where::Here("w2".into()));
    assert_eq!(
        locate("a@b@c", "mac2"),
        Where::Here("a@b@c".into()),
        "a handle the split refuses falls to the local arms, which refuse it"
    );
}

use super::*;
use crate::state::RegistryEntry;

fn temp_home(tag: &str) -> (std::path::PathBuf, AgentsHome) {
    let dir = std::env::temp_dir().join(format!("fno-keep-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    (dir.clone(), AgentsHome::at(dir.join("home")))
}

fn row_with(sid: &str, preds: Vec<String>, fork: Option<String>) -> RegistryEntry {
    let mut e = RegistryEntry::new(
        Some(sid.to_string()),
        crate::state::Lineage::unproven("test"),
    );
    e.harness_session_id = Some(sid.to_string());
    e.predecessor_session_ids = preds;
    e.forked_from_session_id = fork;
    e
}

#[test]
fn set_read_clear_inheritance_unreadable_and_refusals() {
    let (dir, home) = temp_home("store");
    set(&home, "aaaa1111-2222-3333", "w1").unwrap();
    let why = for_session(&home, "aaaa1111-2222-3333").unwrap();
    assert!(why.starts_with("keep mark: set "), "{why}");
    assert!(why.contains(" by "), "{why}");

    // Both inheritance edges read kept and name the source id.
    let mut child = row_with(
        "cccc4444-5555-6666",
        vec!["aaaa1111-2222-3333".into()],
        None,
    );
    let inherited = for_row(&home, &child).unwrap();
    assert_eq!(
        inherited, "keep mark: inherited from aaaa1111",
        "{inherited}"
    );
    child.predecessor_session_ids = Vec::new();
    child.forked_from_session_id = Some("aaaa1111-2222-3333".into());
    let forked = for_row(&home, &child).unwrap();
    assert_eq!(forked, "keep mark: inherited from aaaa1111", "{forked}");

    // The own-id edge names the set time and the setter; clear removes it.
    let own = row_with("aaaa1111-2222-3333", Vec::new(), None);
    assert!(for_row(&home, &own).unwrap().starts_with("keep mark: set "));
    assert!(clear(&home, "aaaa1111-2222-3333").unwrap());
    assert!(for_row(&home, &own).is_none());
    assert!(!clear(&home, "aaaa1111-2222-3333").unwrap());

    // A second live marker stands beside the unreadable one for the
    // list-order assertions below: parsed first, unreadable last.
    set(&home, "eeee8888-9999-0000", "eeee8888-9999-0000").unwrap();

    // An unreadable marker still keeps and still lists, by file name.
    std::fs::write(
        home.keep_dir().join("bbbb2222-3333-4444.json"),
        b"{not json",
    )
    .unwrap();
    let unreadable = for_session(&home, "bbbb2222-3333-4444").unwrap();
    assert!(
        unreadable.starts_with("keep mark: unreadable marker "),
        "{unreadable}"
    );
    let listed = list(&home);
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(listed[1].mark.is_none(), "{listed:?}");
    assert_eq!(listed[1].file, "bbbb2222-3333-4444.json");

    // An unusable id refuses and writes nothing: no marker can name it.
    for bad in ["", "a/b", "a\\b", "..", "a..b", "x\0y"] {
        assert!(set(&home, bad, "w1").is_err(), "{bad:?}");
    }
    let json_count = std::fs::read_dir(home.keep_dir())
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    assert_eq!(json_count, 2, "only the two real markers stand");
    assert!(
        for_session(&home, "a/b").is_none(),
        "an unmarkable id carries no mark"
    );

    // The command arms (change 5) over the same home: from_args builds
    // its own AgentsHome, so the env var carries the temp path under the
    // process-global env lock.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_AGENT_HOME", &home.root());
    let reg = home.registry_json();
    crate::state::update_registry(&reg, |r| {
        let mut e = RegistryEntry::new(
            Some("dddd5555-6666-7777".to_string()),
            crate::state::Lineage::unproven("test"),
        );
        e.name = "w1".into();
        e.short_id = "dd112233".into();
        e.harness = Some("claude".into());
        e.harness_session_id = Some("dddd5555-6666-7777".into());
        r.entries.push(e);
    })
    .unwrap();

    // Set by name; the receipt names the row, the mark and the clear.
    assert_eq!(
        from_args(&["--keep".to_string(), "w1".to_string()]),
        Some(0)
    );
    assert!(home.keep_dir().join("dddd5555-6666-7777.json").exists());

    // --kept lists the mark under its row.
    assert_eq!(from_args(&["--kept".to_string()]), Some(0));

    // Clear by name, then by session id with no row: every listed mark
    // is clearable.
    assert_eq!(
        from_args(&["--unkeep".to_string(), "w1".to_string()]),
        Some(0)
    );
    assert!(!home.keep_dir().join("dddd5555-6666-7777.json").exists());
    set(&home, "eeee8888-9999-0000", "eeee8888-9999-0000").unwrap();
    assert_eq!(
        from_args(&["--unkeep".to_string(), "eeee8888-9999-0000".to_string()]),
        Some(0)
    );

    // The three refusals, each exit 2.
    assert_eq!(
        from_args(&["--keep".to_string(), "nosuch".to_string()]),
        Some(2)
    );
    assert_eq!(
        from_args(&["--unkeep".to_string(), "w1".to_string()]),
        Some(2),
        "a row with no mark refuses"
    );
    let mut bare = RegistryEntry::new(None, crate::state::Lineage::unproven("test"));
    bare.name = "bare".into();
    // A row that predates its first turn still carries a resolvable
    // handle (the pid pair); the refusal under test is the missing
    // harness session id, not an invalid row.
    bare.pid = Some(4711);
    bare.pid_start_time = Some(47114711);
    crate::state::update_registry(&reg, |r| r.entries.push(bare)).unwrap();
    assert_eq!(
        from_args(&["--keep".to_string(), "bare".to_string()]),
        Some(2)
    );

    // An inherited mark clears at its source: the row's own id carries
    // no marker, the predecessor does, and --unkeep <row> lifts it.
    let mut child = RegistryEntry::new(
        Some("ffff2222-3333-4444".to_string()),
        crate::state::Lineage::unproven("test"),
    );
    child.name = "w2".into();
    child.harness = Some("claude".into());
    child.harness_session_id = Some("ffff2222-3333-4444".into());
    child.predecessor_session_ids = vec!["eeee8888-9999-0000".into()];
    crate::state::update_registry(&reg, |r| r.entries.push(child)).unwrap();
    set(&home, "eeee8888-9999-0000", "eeee8888-9999-0000").unwrap();
    assert_eq!(
        from_args(&["--unkeep".to_string(), "w2".to_string()]),
        Some(0)
    );
    assert!(!home.keep_dir().join("eeee8888-9999-0000.json").exists());
    let _ = std::env::remove_var("FNO_AGENT_HOME");
    let _ = std::fs::remove_dir_all(&dir);
}
