use super::*;

/// The refusal names EVERY session with its timestamp and selects none.
#[test]
fn the_duplicate_refusal_names_every_session_and_picks_none() {
    let files = vec![
        PathBuf::from("/s/2026-08-28T20-58-10-768Z_race.jsonl"),
        PathBuf::from("/s/2026-08-28T20-58-10-817Z_race.jsonl"),
    ];
    let lookup = SessionLookup::Duplicate { files };
    let message = duplicate_resume_refusal(Path::new("/repo"), "race", &lookup)
        .expect("a duplicate must refuse");
    assert!(message.contains("2026-08-28T20-58-10-768Z"), "{message}");
    assert!(message.contains("2026-08-28T20-58-10-817Z"), "{message}");
    assert!(message.contains("None was selected"), "{message}");
}

/// The attach argv always carries an explicit model. Omitting it is trap 2:
/// pi falls through to a Bedrock model and reports an expired AWS SSO
/// session, which names the wrong cloud entirely.
#[test]
fn the_attach_argv_always_pins_provider_and_model() {
    let argv = pi_attach_argv("s-1");
    assert_eq!(argv[..3], ["pi", "--session-id", "s-1"]);
    assert!(argv.contains(&"--model".to_string()), "{argv:?}");
    assert!(argv.contains(&"--provider".to_string()), "{argv:?}");
    assert!(
        !argv.contains(&"--mode".to_string()),
        "the pane lane is the plain TUI, never --mode rpc: {argv:?}"
    );
}

/// An attach into a live create is a second CREATE, not a join, and the
/// session store cannot say so: pi writes its file at the first turn
/// ATTEMPT, so the lookup reads `None` for a session being made right now.
/// The claim is the only instrument that sees that window, so a held one
/// blocks the attach and nothing else does.
#[test]
fn a_held_create_claim_blocks_an_attach_and_nothing_else_does() {
    use crate::claims::ClaimState;

    assert!(attach_blocked_by_create(ClaimState::Live));
    // Suspect is an unexpired TTL whose holder is not provably alive. The
    // acquire path refuses to steal one, so an attach must not walk into a
    // window acquire itself will not enter.
    assert!(attach_blocked_by_create(ClaimState::Suspect));

    assert!(!attach_blocked_by_create(ClaimState::Free));
    assert!(!attach_blocked_by_create(ClaimState::Stale));
    // A damaged claim file is evidence of nothing, and refusing an
    // operator's attach over one would fail closed on the wrong fact.
    assert!(!attach_blocked_by_create(ClaimState::Corrupted));
}

/// AC15-HP: a `provider/id` model stays `--model` only, effort maps to
/// `--thinking`; AC15-ERR: a bare model carries the fno provider beside
/// it.
#[test]
fn pi_route_maps_explicit_axes() {
    let route = pi_route("anthropic/claude-sonnet-5", "high", "", "");
    assert_eq!(
        route.tokens,
        vec![
            "--model".to_string(),
            "anthropic/claude-sonnet-5".to_string(),
            "--thinking".to_string(),
            "high".to_string(),
        ]
    );
    let route = pi_route("gpt-5.5", "", "", "");
    assert_eq!(
        route.tokens,
        vec![
            "--provider".to_string(),
            pi_provider(),
            "--model".to_string(),
            "gpt-5.5".to_string(),
        ]
    );
    // Tool axes map to pi's own flags when carried.
    let route = pi_route("", "", "read,edit", "bash");
    assert_eq!(
        route.tokens,
        vec![
            "--provider".to_string(),
            pi_provider(),
            "--model".to_string(),
            pi_model(),
            "--tools".to_string(),
            "read,edit".to_string(),
            "--exclude-tools".to_string(),
            "bash".to_string(),
        ]
    );
}
