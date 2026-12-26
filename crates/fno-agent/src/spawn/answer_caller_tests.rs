use super::*;
use crate::claims::EnvVarGuard;

#[test]
fn the_grant_admits_only_the_proven_human_and_every_deny() {
    let agent = AnswerCaller::agent("w-fix");
    let unproven = AnswerCaller::unproven();
    let human = AnswerCaller::human();
    let refusal = agent.allow_refusal("allow_once").expect("refused");
    assert!(refusal.contains("only the user"), "{refusal}");
    assert!(refusal.contains("w-fix"), "{refusal}");
    assert!(unproven.allow_refusal("allow_once").is_some());
    assert!(human.allow_refusal("allow_once").is_none());
    // Deny stays open for every caller, and casing cannot dodge the
    // gate: the prefix match is case-insensitive.
    assert!(agent.allow_refusal("deny").is_none());
    assert!(unproven.allow_refusal("deny").is_none());
    assert!(human.allow_refusal("deny").is_none());
    assert!(agent.allow_refusal("ALLOW_ALWAYS").is_some());

    // The codex thread door: a refused grant never reaches the daemon, and
    // what does reach it carries the proven stamp, not a claimed one.
    let gate = |caller: &AnswerCaller, answer: &str| {
        let mut params = serde_json::json!({"answer": answer, "answer_caller": "user"});
        let refusal = crate::codex_ask::gate_thread_answer_from(&mut params, caller);
        (refusal.is_some(), params.pointer("/answer_caller").cloned())
    };
    assert!(gate(&agent, "allow_once").0);
    assert!(gate(&unproven, "allow_always").0);
    assert_eq!(gate(&agent, "deny"), (false, Some("w-fix".into())));
    assert_eq!(gate(&human, "allow_once"), (false, Some("user".into())));
}

#[test]
fn the_stamp_names_worker_user_on_proof_and_unknown() {
    assert_eq!(AnswerCaller::agent("w-fix").stamp(), "w-fix");
    assert_eq!(AnswerCaller::human().stamp(), "user");
    assert_eq!(AnswerCaller::unproven().stamp(), "unknown");
}

#[test]
fn from_env_resolves_the_worker_name() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _agent = AgentSelfFixture::set();
    let caller = AnswerCaller::from_env();
    assert_eq!(caller.agent_name.as_deref(), Some("gate-fixture-worker"));
}

#[test]
fn from_env_demands_the_human_proof_for_the_user_stamp() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _pid = EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let _self = EnvVarGuard::unset("FNO_AGENT_SELF");
    let _attended = EnvVarGuard::unset("CLAUDE_CODE_SESSION_ATTENDED");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    crate::claims::set_test_stdin_tty(Some(true));
    let _tty = crate::claims::proof_tests::TtyGuard;
    // The proven-user arm: a plain shell chain and a terminal.
    let _plain = crate::claims::proof_tests::CensusGuard::chain(&[
        (std::process::id(), ppid, "fno-agent ask w --answer deny"),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let proven = AnswerCaller::from_env();
    // The headless arm: the same chain without a terminal.
    crate::claims::set_test_stdin_tty(Some(false));
    let headless = AnswerCaller::from_env();
    drop(_plain);
    // The held arm: a harness sits at ppid, where the walk starts.
    let _held = crate::claims::proof_tests::CensusGuard::chain(&[
        (std::process::id(), ppid, "fno-agent ask w --answer deny"),
        (ppid, 1, "claude --resume /t/lead.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    crate::claims::set_test_stdin_tty(Some(true));
    let held = AnswerCaller::from_env();
    assert!(
        proven.human_proof,
        "a plain chain and a tty read as the user"
    );
    assert_eq!(proven.stamp(), "user");
    assert!(!headless.human_proof, "no tty, no proof");
    assert_eq!(headless.stamp(), "unknown");
    assert!(held.allow_refusal("allow_once").is_some());
    assert!(!held.human_proof, "a harness at ppid is not the user");
}
