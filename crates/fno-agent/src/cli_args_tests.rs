use super::*;
use clap::CommandFactory;

/// AC1-REGISTRY: every canonical long flag on `path`'s command carries a
/// nonblank help string, and the command's long names are unique. A
/// failure names the command path and the offending flag.
fn assert_flag_registry(cmd: &clap::Command, path: &str) {
    let mut seen = std::collections::BTreeSet::new();
    for arg in cmd.get_arguments() {
        if let Some(long) = arg.get_long() {
            assert!(
                seen.insert(long.to_string()),
                "{path} declares --{long} twice"
            );
            if arg.is_hide_set() {
                continue; // hidden compatibility spellings own no help copy
            }
            let help = arg.get_help().map(|h| h.to_string()).unwrap_or_default();
            assert!(
                !help.trim().is_empty(),
                "{path} --{long}: empty help; the registry help is the only copy"
            );
        }
    }
}

#[test]
fn registry_flags_have_help_and_no_duplicates() {
    assert_flag_registry(&RestartArgs::command(), "fno-agent restart");
    assert_flag_registry(&ScratchArgs::command(), "fno-agent scratch");
    assert_flag_registry(&ReviewSummaryArgs::command(), "fno-agent review-summary");
    for sub in ScratchArgs::command().get_subcommands() {
        assert_flag_registry(sub, &format!("fno-agent scratch {}", sub.get_name()));
    }
}

#[test]
fn restart_parses_the_python_adapter_invocation() {
    // this exact argv (post-command) is what `fno agent restart` passes
    // on; the dispatch strips the command before the parser runs.
    let a = RestartArgs::try_parse_from(["--json"]).expect("--json parses");
    assert!(a.json.json);
    assert!(!a.force);
    let a = RestartArgs::try_parse_from(["--force"]).expect("--force parses");
    assert!(a.force);
    assert!(!a.json.json);
    let a = RestartArgs::try_parse_from(["--if-drifted"]).expect("--if-drifted parses");
    assert!(a.if_drifted);
    assert!(!a.force);
    let a = RestartArgs::try_parse_from(["--keepers-only"]).expect("--keepers-only parses");
    assert!(a.keepers_only);
    assert!(!a.mux, "the keeper-only leg implies no mux leg");
    let a = RestartArgs::try_parse_from(["-J"]).expect("-J is the json alias");
    assert!(a.json.json);
}

#[test]
fn scratch_malformed_numeric_is_a_refusal_not_a_default() {
    let err = ScratchArgs::try_parse_from(["sweep", "--threshold", "abc"])
        .expect_err("malformed numeric refuses");
    let line = refusal_line("fno-agent scratch sweep", &err);
    assert!(
        line.starts_with("fno-agent scratch sweep: "),
        "one command-qualified line: {line}"
    );
    assert!(line.contains("--threshold"), "names the flag: {line}");
    let err =
        ScratchArgs::try_parse_from(["sweep", "--since-days"]).expect_err("missing value refuses");
    assert!(refusal_line("fno-agent scratch sweep", &err).contains("--since-days"));
}

#[test]
fn review_summary_requires_all_three() {
    let a = ReviewSummaryArgs::try_parse_from([
        "--events=e.jsonl",
        "--branch",
        "feature/x",
        "--head",
        "abc1234",
    ])
    .expect("all three parse, equals form included");
    assert_eq!(a.events, Some(PathBuf::from("e.jsonl")));
    assert_eq!(a.branch.as_deref(), Some("feature/x"));
    assert_eq!(a.head.as_deref(), Some("abc1234"));
    assert!(!a.evidence);
    for partial in [
        vec![],
        vec!["--events", "e.jsonl"],
        vec!["--events", "e.jsonl", "--branch", "b"],
    ] {
        let argv: Vec<&str> = partial;
        assert!(
            ReviewSummaryArgs::try_parse_from(argv).is_err(),
            "a partial triplet is a parse failure (the caller stays silent)"
        );
    }
    // The declared-round mode is paired: either half alone is a parse
    // failure, so a mode with no input flags can never stamp silently.
    let paired = ReviewSummaryArgs::try_parse_from([
        "--declared-round",
        "--flags",
        r#"["--verify-fixes"]"#,
        "--branch",
        "b",
        "--head",
        "abc1234",
    ])
    .expect("the paired mode parses");
    assert!(paired.declared_round);
    assert_eq!(paired.flags.as_deref(), Some(r#"["--verify-fixes"]"#));
    assert!(ReviewSummaryArgs::try_parse_from(["--declared-round"]).is_err());
    assert!(ReviewSummaryArgs::try_parse_from([
        "--flags",
        r#"["--verify-fixes"]"#,
        "--branch",
        "b",
        "--head",
        "abc1234"
    ])
    .is_err());
}

#[test]
fn review_summary_evidence_replaces_branch_and_head() {
    let a = ReviewSummaryArgs::try_parse_from(["--evidence"]).expect("evidence alone parses");
    assert!(a.evidence);
    assert_eq!(a.branch, None);
    assert_eq!(a.head, None);
    let both = ReviewSummaryArgs::try_parse_from(["--evidence", "--branch", "b", "--head", "h"])
        .expect("evidence tolerates the display flags");
    assert!(both.evidence && both.branch.is_some() && both.head.is_some());
    // A bare call still refuses: neither the display triplet nor evidence.
    assert!(ReviewSummaryArgs::try_parse_from(["--events", "e.jsonl"]).is_err());
}

#[test]
fn duplicate_scalar_flag_refuses() {
    let err =
        RestartArgs::try_parse_from(["--force", "--force"]).expect_err("duplicate scalar refuses");
    assert!(refusal_line("fno-agent restart", &err).contains("--force"));
}

#[test]
fn spawn_axes_parse_the_live_spellings() {
    let toks: Vec<String> = ["--route", "zai/glm", "--account=makers", "-H", "codex"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (axes, fence) = SpawnAxes::scan(&toks).expect("live axes parse");
    assert_eq!(axes.route.as_deref(), Some("zai/glm"));
    assert_eq!(axes.account.as_deref(), Some("makers"));
    assert_eq!(axes.harness.as_deref(), Some("codex"));
    assert_eq!(fence, toks.len());
}

#[test]
fn spawn_resume_rides_the_passthrough_law() {
    // --resume in every spelling survives scan, so the harness argv it
    // joins decides whether it carries (claude --bg --resume is a real
    // form; the codex thread lane refuses by name). The fence still
    // keeps a post-argv -r provider payload opaque.
    for form in [vec!["--resume", "6501096a"], vec!["--resume=6501096a"]] {
        let toks: Vec<String> = form.iter().map(|s| s.to_string()).collect();
        let (axes, fence) = SpawnAxes::scan(&toks).expect("a resume-bearing spawn rides");
        assert_eq!(axes.route, None);
        let kept = SpawnAxes::strip_axes(&toks, fence);
        assert_eq!(kept, toks, "the resume tokens survive the strip");
    }
    let fenced: Vec<String> = ["--argv", "--", "claude", "-r", "x"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(
        SpawnAxes::scan(&fenced).is_ok(),
        "a post-fence -r stays provider argv"
    );
}

#[test]
fn spawn_axes_fence_keeps_provider_payload_opaque() {
    let toks: Vec<String> = [
        "--account",
        "makers",
        "--harness=claude",
        "--argv",
        "--",
        "claude",
        "--model",
        "sonnet",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (axes, fence) = SpawnAxes::scan(&toks).expect("fenced argv parses");
    assert_eq!(axes.account.as_deref(), Some("makers"));
    assert_eq!(axes.harness.as_deref(), Some("claude"));
    assert_eq!(fence, 3);
    // strip_axes keeps the fence and the payload byte-exact.
    let stripped = SpawnAxes::strip_axes(&toks, fence);
    assert_eq!(
        stripped,
        ["--argv", "--", "claude", "--model", "sonnet"]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
}

#[test]
fn spawn_axes_missing_value_refuses() {
    for bad in [
        vec!["--account"],
        vec!["--account", "--force"],
        vec!["--route", "--argv", "--", "claude"],
    ] {
        let toks: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
        let err = SpawnAxes::scan(&toks).expect_err("missing value refuses");
        assert!(err.ends_with("needs a value"), "{err}");
    }
}

#[test]
fn phone_long_dashes_fold_into_flags_until_the_fence() {
    let fold = |items: &[&str]| -> Vec<String> {
        fold_phone_dashes(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    // A phone-typed flag (iOS turns -- into one em dash) folds to --.
    assert_eq!(
        fold(&["\u{2014}model=glm", "w", "msg"]),
        ["--model=glm", "w", "msg"]
    );
    // An en dash run folds the same way.
    assert_eq!(fold(&["\u{2013}\u{2013}resume=abc"]), ["--resume=abc"]);
    // The fence itself typed as one long dash folds, then the payload
    // stays byte-exact: no token after it folds.
    assert_eq!(
        fold(&["w", "\u{2014}", "echo", "\u{2014}model=x"]),
        ["w", "--", "echo", "\u{2014}model=x"]
    );
    // --argv stops the fold the same way.
    assert_eq!(
        fold(&["--argv", "claude", "\u{2014}model"]),
        ["--argv", "claude", "\u{2014}model"]
    );
    // Plain argv passes through untouched.
    assert_eq!(fold(&["w", "msg"]), ["w", "msg"]);
}
