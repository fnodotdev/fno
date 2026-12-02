use super::*;

#[test]
fn the_convert_door_refuses_a_parse_that_named_no_thread_substrate() {
    let parsed = parse_conversion_args(&args(&["worker", "--substrate", "thread"]))
        .expect("the flag and the parse agree");
    assert_eq!(parsed.name, "worker");

    // The routing question can be answered yes by an argv the parser
    // then rejects; the door must not trust the router.
    let error = parse_conversion_args(&args(&["worker"])).expect_err("no substrate, no door");
    assert!(error.contains("--substrate thread"), "{error}");
}

fn args(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|t| (*t).to_string()).collect()
}

#[test]
fn resume_parses_account_and_reaches_name_resolution() {
    // Regression for the exit-2 trap: the wake seam appends --account, so
    // `resume <name> --account <id>` must PARSE. A miss at parse printed
    // `unknown resume flag: --account` before the name ever resolved,
    // which broke the wake path three runtime receipts advertise.
    let parsed = parse_resume_args(&args(&["zzz-nonexistent-probe", "--account", "probeacct"]))
        .expect("resume with --account parses");
    assert_eq!(parsed.name, "zzz-nonexistent-probe");
    assert_eq!(parsed.account.as_deref(), Some("probeacct"));
    // The control: no account named still parses (the seam only appends
    // when the caller named none, so both shapes arrive here).
    let parsed = parse_resume_args(&args(&["zzz-nonexistent-probe"])).expect("bare resume parses");
    assert_eq!(parsed.name, "zzz-nonexistent-probe");
    assert_eq!(parsed.account, None);
    // Equals form rides the same expansion every sibling flag uses.
    let parsed = parse_resume_args(&args(&["zzz-nonexistent-probe", "--account=probeacct"]))
        .expect("resume --account= parses");
    assert_eq!(parsed.account.as_deref(), Some("probeacct"));
    // A value-less --account is a usage error, not an unknown flag.
    assert_eq!(
        parse_resume_args(&args(&["zzz-nonexistent-probe", "--account"])),
        Err(2)
    );
}

#[test]
fn route_parses_pair_and_equals_forms() {
    // The re-route value rides the parser as raw text; the reroute step
    // owns the split. Both spellings expand like every sibling flag.
    let parsed = parse_resume_args(&args(&["alpha", "--route", "zai/glm-5.3-flash"]))
        .expect("resume with --route parses");
    assert_eq!(parsed.route.as_deref(), Some("zai/glm-5.3-flash"));
    let parsed = parse_resume_args(&args(&["alpha", "--route=zai/glm-5.3-flash"]))
        .expect("resume --route= parses");
    assert_eq!(parsed.route.as_deref(), Some("zai/glm-5.3-flash"));
    let parsed = parse_resume_args(&args(&["alpha", "--route", "zai,glm-5.3-flash"]))
        .expect("the comma spelling parses unchanged");
    assert_eq!(parsed.route.as_deref(), Some("zai,glm-5.3-flash"));
}

#[test]
fn route_needs_a_value_and_refuses_a_thread_conversion() {
    // A value-less --route is a usage error, not an unknown flag.
    assert_eq!(parse_resume_args(&args(&["alpha", "--route"])), Err(2));
    // The conversion door is a different job: --substrate thread turns a
    // live pane into a thread and never launches a route, so a route
    // there refuses at parse instead of being dropped one fork later.
    assert_eq!(
        parse_resume_args(&args(&[
            "alpha",
            "--substrate",
            "thread",
            "--route",
            "zai/glm-5.3-flash"
        ])),
        Err(2)
    );
}

#[test]
fn resume_args_accept_message_flag_long_and_short() {
    // code-review finding: --message/-m must not die with "unknown resume
    // flag" -- resume auto-routes to this binary by default, so this
    // parser is the only door the claude wake's --message option has.
    let parsed = parse_resume_args(&args(&["alpha", "--message", "continue please"])).unwrap();
    assert_eq!(parsed.name, "alpha");
    assert!(!parsed.print_command);
    assert_eq!(parsed.message.as_deref(), Some("continue please"));
    assert_eq!(parsed.cwd, None);

    let parsed = parse_resume_args(&args(&["-m", "hi", "beta"])).unwrap();
    assert_eq!(parsed.name, "beta");
    assert_eq!(parsed.message.as_deref(), Some("hi"));
    assert_eq!(parsed.cwd, None);

    // No --message given: still parses, message is None (unchanged
    // pre-fix behavior for every other flag combination).
    let parsed = parse_resume_args(&args(&["gamma", "--print-command"])).unwrap();
    assert_eq!(parsed.name, "gamma");
    assert!(parsed.print_command);
    assert_eq!(parsed.message, None);
    assert_eq!(parsed.cwd, None);
}

#[test]
fn substrate_takes_only_thread_and_needs_a_value() {
    // pane and headless are SPAWN substrates. Accepting one here would
    // read as a launch selector and resume something nobody asked for.
    for bad in ["pane", "headless", "bg"] {
        assert_eq!(
            parse_resume_args(&args(&["alpha", "--substrate", bad])),
            Err(2),
            "--substrate {bad} must refuse"
        );
    }
    assert_eq!(parse_resume_args(&args(&["alpha", "--substrate"])), Err(2));
    assert_eq!(
        parse_resume_args(&args(&["alpha", "--substrate", "--dry-run"])),
        Err(2)
    );
}

#[test]
fn the_conversion_only_flags_refuse_on_a_plain_resume() {
    // Dropping them silently is how a caller discovers its --allow-new-id
    // was never carried, one forked session too late.
    assert_eq!(parse_resume_args(&args(&["alpha", "--dry-run"])), Err(2));
    assert_eq!(
        parse_resume_args(&args(&["alpha", "--allow-new-id"])),
        Err(2)
    );
    // The control: both are legal beside --substrate thread.
    assert!(parse_resume_args(&args(&["alpha", "--substrate", "thread", "--dry-run"])).is_ok());
}
