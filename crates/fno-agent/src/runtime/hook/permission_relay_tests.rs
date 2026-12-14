use super::*;

/// The hook's wait under a pid that is alive (this test process), answered
/// from the ask side on another thread.
fn relay(dir: &Path, answer: &str) -> (bool, Option<String>) {
    let waiter_dir = dir.to_path_buf();
    let waiter = std::thread::spawn(move || {
        wait_answer(
            &waiter_dir,
            std::process::id(),
            "Bash",
            Duration::from_secs(10),
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while live_requests(dir).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let handed = hand_to(dir, answer, Duration::from_secs(5));
    (handed, waiter.join().unwrap())
}

#[test]
fn a_holder_answer_reaches_the_waiting_hook_as_its_decision() {
    let tmp = tempfile::tempdir().unwrap();
    for (answer, behavior) in [("allow_once", "allow"), ("deny", "deny")] {
        let dir = tmp.path().join(answer);
        let (handed, got) = relay(&dir, answer);
        assert!(handed, "{answer}: the hook took the answer");
        let out = decision(&got.unwrap()).unwrap();
        let d = &out["hookSpecificOutput"]["decision"];
        assert_eq!(d["behavior"], behavior);
        if behavior == "deny" {
            assert!(d["message"]
                .as_str()
                .unwrap()
                .contains("session holder from fno"));
        }
        assert!(!dir.exists(), "{answer}: the hook removed its request");
    }
    assert!(
        decision("allow_always").is_none(),
        "allow_always keeps the key path"
    );
}

#[test]
fn no_answer_inside_the_bound_leaves_the_prompt_and_no_request() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sid");
    assert_eq!(
        wait_answer(&dir, std::process::id(), "Bash", Duration::ZERO),
        None
    );
    assert!(!dir.exists(), "the timed-out hook removed its request");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(
        !hand_to(&dir, "allow_once", Duration::ZERO),
        "no waiter: key path"
    );
}

#[test]
fn an_untaken_or_ambiguous_answer_is_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let me = std::process::id();
    std::fs::write(dir.join(format!("{me}.json")), "{}").unwrap();
    assert!(
        !hand_to(dir, "deny", Duration::from_millis(100)),
        "nobody took it"
    );
    assert!(
        !dir.join(format!("{me}.answer")).exists(),
        "the answer was taken back"
    );
    std::fs::write(dir.join("1.json"), "{}").unwrap();
    assert!(
        !hand_to(dir, "deny", Duration::ZERO),
        "two live waiters: key path"
    );
    assert!(session_dir(dir, "../x").is_none());
}
