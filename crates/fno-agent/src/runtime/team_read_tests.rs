use super::*;

#[test]
fn an_epic_rung_needs_a_readable_graph() {
    assert_eq!(
        agreement(Some(2), Some("x-a"), None),
        (None, Some("graph unreadable".to_string()))
    );
    let mut by_id = HashMap::new();
    by_id.insert("x-a".to_string(), json!({"type": "epic", "status": "done"}));
    assert_eq!(
        agreement(Some(2), Some("x-a"), Some(&by_id)).1.unwrap(),
        "'x-a' status is 'done' (terminal)"
    );
}

#[test]
fn past_leads_lists_bound_terms_oldest_first_with_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("team_names.json");
    let entry = |name: &str,
                 kind: &str,
                 ts: &str,
                 session: Option<&str>|
     -> crate::team_names::NameHistoryEntry {
        crate::team_names::NameHistoryEntry {
            name: name.to_string(),
            scope: "epic-x".to_string(),
            session: session.map(str::to_string),
            kind: kind.to_string(),
            ts: ts.to_string(),
            host: None,
        }
    };
    for (name, kind, ts, sid) in [
        ("rowan", "bound", "2026-09-01T00:00:00Z", Some("sid-rowan")),
        // A drawn-but-unbound name never led.
        ("wren", "drawn", "2026-09-02T00:00:00Z", Some("sid-wren")),
        (
            "lenore",
            "bound",
            "2026-09-03T00:00:00Z",
            Some("sid-lenore"),
        ),
    ] {
        crate::team_names::history_append(&store, entry(name, kind, ts, sid)).unwrap();
    }
    let map = past_leads_by_scope(&store);
    let past = map
        .iter()
        .find(|(scope, _)| scope.as_str() == "epic-x")
        .map(|(_, list)| list)
        .expect("epic-x carries past leads");
    assert_eq!(
        past.len(),
        2,
        "a drawn-but-unbound name never led: {past:?}"
    );
    let rowan = past.first().expect("rowan bound first");
    assert_eq!(rowan.pointer("/name"), Some(&json!("rowan")));
    assert_eq!(rowan.pointer("/session"), Some(&json!("sid-rowan")));
    let lenore = past.get(1).expect("lenore bound second");
    assert_eq!(lenore.pointer("/name"), Some(&json!("lenore")));
    // The table cell renders the names oldest-first.
    assert_eq!(past_cell(&json!({"past_leads": past})), "rowan, lenore");
    // The current holder's own bound row drops out.
    let past = filter_current_holder(past, "Lenore");
    assert_eq!(past.len(), 1);
    let rowan = past.first().expect("rowan remains");
    assert_eq!(rowan.pointer("/name"), Some(&json!("rowan")));
}

#[test]
fn team_read_scoped_graph_rows() {
    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    struct RestoreStateDir(Option<std::ffi::OsString>);
    impl Drop for RestoreStateDir {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("FNO_STATE_DIR", value),
                None => std::env::remove_var("FNO_STATE_DIR"),
            }
        }
    }
    let root = tempfile::tempdir().unwrap();
    let _restore = RestoreStateDir(std::env::var_os("FNO_STATE_DIR"));
    std::env::set_var("FNO_STATE_DIR", root.path());
    let graph = crate::backlog::settings::graph_path_at(Some(root.path()));
    crate::graph_store::seed_rows(
        &graph,
        &[
            json!({"id":"x-epic", "type":"epic", "status":"ready"}),
            json!({"id":"x-feature", "type":"feature", "status":"ready"}),
        ],
    )
    .unwrap();

    let rows =
        graph_index_at(Some(root.path()), &["x-epic".to_string()]).expect("graph is readable");

    assert_eq!(rows.len(), 1);
    assert!(rows.contains_key("x-epic"));
    assert!(graph_index_at(Some(root.path()), &[])
        .expect("empty scope still reads the graph")
        .is_empty());
}

#[test]
fn a_silent_lead_reads_stale_at_two_intervals_and_a_fresh_one_does_not() {
    let interval = 3300;
    let now = 1_000_000_000;
    // Past two intervals: stale, with the served age.
    let (stale, age) = stale_verdict(now, Some(now - (2 * interval + 60)), interval);
    assert!(stale);
    assert_eq!(age, Some(2 * interval + 60));
    // Within two intervals: not stale, the age still serves.
    let (stale, age) = stale_verdict(now, Some(now - interval), interval);
    assert!(!stale);
    assert_eq!(age, Some(interval));
    // No beat journaled: neither stale nor aged - nothing to miss.
    assert_eq!(stale_verdict(now, None, interval), (false, None));
    // The table cell: a stale role reads stale, a fresh one keeps its
    // stored status word.
    let stopped = json!({"status": "live", "stale": true});
    assert!(
        fmt_row(&stopped).contains(" stale "),
        "the STATUS cell reads stale: {}",
        fmt_row(&stopped)
    );
    let fresh = json!({"status": "live", "stale": false});
    assert!(
        fmt_row(&fresh).contains(" live "),
        "a fresh role keeps its status word: {}",
        fmt_row(&fresh)
    );
}
