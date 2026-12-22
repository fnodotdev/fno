use super::carry_author_session_forward;

#[test]
fn never_carries_a_foreign_pr_author() {
    // The project events file holds every PR's rows. A scan without the
    // pr filter carries the newest author ON THE FILE - another PR's
    // session - and a foreign attester on this PR then compares equal to
    // it and reads as the author's own. Only this PR's rows may answer.
    let events = concat!(
            "{\"type\":\"review_coverage\",\"data\":{\"pr\":9,\"author_session_id\":\"sess-foreign\"}}\n",
            "{\"type\":\"review_coverage\",\"data\":{\"pr\":1}}\n",
        );
    assert_eq!(
        carry_author_session_forward(events, 1, "", &Default::default()),
        None
    );
    assert_eq!(
        carry_author_session_forward(events, 9, "", &Default::default()).as_deref(),
        Some("sess-foreign")
    );
}

#[test]
fn same_number_authors_are_scoped_with_rename_aliases() {
    let events = concat!(
        "{\"type\":\"review_coverage\",\"data\":{\"pr\":9,\"repo\":\"github.com/old/docs\",\"author_session_id\":\"docs-author\"}}\n",
        "{\"type\":\"review_coverage\",\"data\":{\"pr\":9,\"repo\":\"github.com/Code/Repo\",\"author_session_id\":\"code-author\"}}\n",
    );
    let aliases = std::collections::BTreeMap::from([("old/docs".into(), "new/docs".into())]);
    assert_eq!(
        carry_author_session_forward(events, 9, "github.com/new/docs", &aliases).as_deref(),
        Some("docs-author")
    );
    assert_eq!(
        carry_author_session_forward(events, 9, "github.com/other/repo", &aliases),
        None
    );
}
