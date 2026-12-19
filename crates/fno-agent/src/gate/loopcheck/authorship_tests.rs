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
    assert_eq!(carry_author_session_forward(events, 1), None);
    assert_eq!(
        carry_author_session_forward(events, 9).as_deref(),
        Some("sess-foreign")
    );
}
