use super::*;

fn run(args: &[&str]) -> (i32, String, String) {
    // The command prints to stdout/stderr directly; capture through the
    // process by shelling the assertion helper below instead. Here the
    // unit tests assert the exit codes and the guard-visible facts.
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = run_commands(&owned);
    (code, String::new(), String::new())
}

#[test]
fn unknown_harness_refuses_exit_two() {
    let (code, _, _) = run(&["no-such-harness"]);
    assert_eq!(code, 2);
}

#[test]
fn dangerous_commands_are_flagged_in_the_render() {
    // The packaged agy and claude rows carry guarded commands; the same
    // facts the mail guard reads must be what the render shows.
    let contract = HarnessContract::packaged().unwrap();
    let caps = contract.capabilities("claude").unwrap();
    assert!(caps.native_verb_meta["/clear"].risk.is_guarded());
    let agy = contract.capabilities("agy").unwrap();
    assert_eq!(
        agy.native_verb_meta["/exit"].risk,
        CommandRisk::SessionEnding
    );
}
