use super::*;

#[test]
fn printed_resume_carries_only_the_recorded_mode() {
    let flag = "--permission-mode";
    let row = serde_json::json!({"requested_permission_mode": "acceptEdits"});
    let mut argv = vec!["claude".to_string()];
    carry_recorded_mode(&mut argv, &row);
    assert_eq!(argv, ["claude", flag, "acceptEdits"]);
    carry_recorded_mode(&mut argv, &row);
    assert_eq!(argv.len(), 3);

    let mut bare = vec!["claude".to_string()];
    carry_recorded_mode(&mut bare, &serde_json::json!({}));
    assert_eq!(bare, ["claude"]);
}

fn contract() -> HarnessContract {
    HarnessContract::packaged().expect("packaged harness contract")
}

#[test]
fn refuses_unsupported_and_keeper_thread_routes_with_contract_details() {
    let contract = contract();
    let refusal = contract.conversion("opencode").unwrap().refusal;
    assert_eq!(
        resume_route(
            "opencode",
            Some("thread"),
            false,
            false,
            "o",
            "o-session",
            &contract
        ),
        ResumeRoute::Refused(format!("fno agent session resume: o: {refusal}"))
    );

    // agy carries resume_session_id: the route is the revival.
    assert_eq!(
        resume_route(
            "agy",
            Some("thread"),
            false,
            false,
            "a",
            "actual-cv-session",
            &contract
        ),
        ResumeRoute::KeeperRevive
    );

    // muse is an fno-held host, not a keeper: its conversion stanza
    // routes the thread row to the host revive.
    assert_eq!(
        resume_route(
            "muse",
            Some("thread"),
            false,
            false,
            "m",
            "actual-muse-session",
            &contract
        ),
        ResumeRoute::MuseHostResume
    );

    // pi does not: the refusal names its keeper row and the hand form.
    let ResumeRoute::Refused(keeper_refusal) = resume_route(
        "pi",
        Some("thread"),
        false,
        false,
        "p",
        "actual-pi-session",
        &contract,
    ) else {
        panic!("a keeper lane without a proven revival must refuse");
    };
    assert!(
        keeper_refusal.contains("[harness.pi.keeper] does not carry resume_session_id"),
        "{keeper_refusal}"
    );
    for token in contract
        .render_session_argv_raw("pi", "interactive_resume", Some("actual-pi-session"))
        .unwrap()
    {
        assert!(keeper_refusal.contains(&token), "{keeper_refusal}");
    }
}

#[test]
fn missing_nonthread_terminal_and_unknown_harness_refuse_with_actionable_lines() {
    let contract = contract();
    assert_eq!(
            resume_route(
                "opencode",
                None,
                false,
                false,
                "o",
                "o-session",
                &contract
            ),
            ResumeRoute::Refused("fno agent session resume: o: the opencode resume form is a terminal program and this caller has no terminal; run fno agent session resume o from a terminal".to_string())
        );
    assert_eq!(
        resume_route("claude", None, false, false, "c", "c-session", &contract),
        ResumeRoute::ClientResume,
        "an adopted claude row needs no terminal: the wake route relaunches it"
    );
    assert_eq!(
        resume_route("unknown", None, false, false, "u", "u-session", &contract),
        ResumeRoute::Refused(
            "fno agent session resume: harness 'unknown' resume not supported by this fno version."
                .to_string()
        )
    );
}
