use super::*;

#[test]
fn ac1_ac2_questions_stay_out_the_corpus_rule_stays_exact_and_no_secret_lands() {
    assert!(detect_user("wait, did you run it?", false).is_none());
    assert!(detect_user("actually, why not the other branch?", false).is_none());
    assert!(detect_user("no", true).is_none());
    assert_eq!(
        detect_user("no, use the other branch", false).unwrap().kind,
        "correct"
    );
    assert!(
        detect_user("no, use the other branch", true)
            .unwrap()
            .after_question
    );
    assert_eq!(detect_user("stop", false).unwrap().kind, "reject");
    assert_eq!(reaction_rule("yes go"), Some("approve"));
    assert_eq!(reaction_rule("nope"), Some("reject"));
    assert_eq!(reaction_rule("what about the tests?"), None);

    assert_eq!(
        detect_agent("<fno_mail from=\"p\">No change: ask open</fno_mail>"),
        None
    );
    assert_eq!(detect_agent("No new findings this round."), None);
    assert_eq!(detect_agent("no, the PR is still red"), Some("correct"));
    assert_eq!(
        detect_agent("`@m · id`\nYour fix does not cover pi."),
        Some("correct")
    );
    assert_eq!(detect_agent("Did your fix cover pi? Please check."), None);

    // AC2: the scrub.
    for secret in [
        "sk-abcdefghijklmnopqrstuvwxyz012345",
        "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV",
        "AKIAIOSFODNN7EXAMPLE",
        concat!("xox", "b-123456789-abcdefghijklmnop"),
        "ZAI_API_KEY=0123456789abcdef0123456789abcdef",
    ] {
        let mut counts = ScrubCounts::default();
        let (quote, status) = scrub_quote(&format!("use {secret} now"), &mut counts);
        assert_eq!(status, "kept", "{secret}");
        let quote = quote.unwrap();
        assert!(quote.contains("[redacted]"), "{secret}: {quote}");
        assert!(
            !quote.contains(&secret[secret.len() - 10..]),
            "{secret}: {quote}"
        );
    }
    let mut counts = ScrubCounts::default();
    assert_eq!(
        scrub_quote("no, read ~/.netrc first", &mut counts),
        (None, "dropped")
    );
    assert_eq!(counts.sensitive_drops, 1);
    // A pasted block stays out of the quote.
    let (quote, _) = scrub_quote(
        "no, this:\n<pasted_content>bank</pasted_content>",
        &mut counts,
    );
    assert_eq!(quote.as_deref(), Some("no, this:"));
}

#[test]
fn directives_are_read_and_questions_approvals_and_pastes_are_not() {
    // The motivating shapes: an imperative correction and a work request.
    assert!(detect_directive(
        "stop reporting perceived GitHub rate limits; GraphQL and the App exist"
    ));
    assert!(detect_directive(
        "publish 0.4.8rc1 from release run 42700851689"
    ));
    assert!(detect_directive(
        "turn Tailscale DNS back on for this laptop"
    ));
    assert!(detect_directive(
        "Never use bare git push past the gates. The guard exists for a reason."
    ));
    assert!(detect_directive("please fix the review gate"));
    assert!(detect_directive(
        "May you record the law extension?".trim_end_matches('?')
    ));

    // Questions stay out, whatever they open with.
    assert!(!detect_directive("stop, wait: did you run it?"));
    assert!(!detect_directive("Can you publish 0.4.8rc1?"));

    // Approvals and verdicts on filed work stay out.
    assert!(!detect_directive("ship it"));
    assert!(!detect_directive("merge it"));
    assert!(!detect_directive("go ahead"));
    assert!(!detect_directive("no, use the other branch"));

    // Pastes and quotes never trigger on their first line.
    assert!(!detect_directive("# How to run\n\nRun npm install first."));
    assert!(!detect_directive(
        "> stop doing that\n\n(quoting someone else)"
    ));
    assert!(!detect_directive("- Run the sweep\n- File the node"));

    // Third-person prose is not an order at this session.
    assert!(!detect_directive("the user said to stop the poller"));
    assert!(!detect_directive("I checked the logs already"));
}

#[test]
fn a_judge_split_is_not_a_miss_and_precision_reads_decided_fires_only() {
    let red = "no, the PR is still red";
    let rows = [
        JudgedMail {
            text: red,
            judges: &["correct", "correct"],
        },
        JudgedMail {
            text: red,
            judges: &["inform", "inform"],
        },
        JudgedMail {
            text: red,
            judges: &["correct", "inform"],
        },
        JudgedMail {
            text: "No new findings this round.",
            judges: &["inform", "inform"],
        },
    ];
    let score = score_agent(&rows);
    assert_eq!(
        score,
        AgentScore {
            fires: 3,
            splits: 1,
            right: 1,
            wrong: 1
        }
    );
    assert_eq!(score.precision(), Some(0.5));
    assert_eq!(score_agent(&rows[2..3]).precision(), None);
}

/// A hand-built starting table (5 true, 14 false), not a measured rate: see
/// [`about_fno`]'s own doc comment.
#[test]
fn about_fno_reads_the_two_shapes_and_the_repo_context_veto() {
    for text in [
        "No, fno should never file a node without asking.",
        "Wait, fno must always ask before writing anything.",
        "Actually, fno almost always just needs to ask first.",
        "Fix fno so it never files without asking.",
        "Stop fno from filing unsolicited work items.",
    ] {
        assert!(about_fno(text), "{text}");
    }
    for text in [
        // An ordinary directive, not about fno.
        "Fix the rounding in total() and add a test.",
        // Names this repo's docs: a doc edit, not a complaint about fno.
        "No, fno should update the readme first.",
        "Wrong, fno needs to fix this project's ci pipeline.",
        "Add fno to the README.",
        // A quoted string anywhere in the sentence.
        "No, fno should never file a node without asking, the \"plan\" says otherwise.",
        // fno-app, a path, a URL and the word footnote never count.
        "Patch fno-app's build script before shipping.",
        "Change fno/config.toml before deploying.",
        "Change fno.dev before the next release.",
        "Change fno.sh before the next release.",
        "Stop fno-related complaints during review.",
        "Add a footnote to the report.",
        // No recognized imperative and no modal.
        "Update fno's changelog before the release.",
        // A modal with no leading correction word.
        "fno should never file a node without asking.",
        // A correction word with no fno.
        "No, that's wrong about the build.",
        // Cited allow cases (AC3-UI).
        "Use fno mail to tell r2d2 the build is green.",
    ] {
        assert!(!about_fno(text), "{text}");
    }
}
