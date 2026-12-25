use super::*;

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn pinned_host_reads_the_pin_shapes() {
    // Space and equals forms both pin; a duplicate, a missing value, an
    // empty value, and an @-bearing value are the caller's typos.
    let a = args(&["--machine", "mbp3", "fix", "it"]);
    assert_eq!(pinned_host(&a).expect("plans"), Some("mbp3".to_string()));
    let a = args(&["--machine=mbp3", "fix", "it"]);
    assert_eq!(pinned_host(&a).expect("plans"), Some("mbp3".to_string()));
    // A value with an @ is a typo, not a host.
    let a = args(&["--machine", "a@b", "hi"]);
    assert!(pinned_host(&a).is_err());
    // A duplicate pin is the caller's error.
    let a = args(&["--machine", "mbp3", "--machine", "mac2"]);
    assert!(pinned_host(&a).is_err());
    // The fence hides a --machine the harness owns.
    let a = args(&["hi", "--", "--machine", "mbp3"]);
    assert_eq!(pinned_host(&a).expect("plans"), None);
}

#[test]
fn an_account_bearing_spawn_stays_local() {
    // A machine-local credential id never relays: the remote resolves it
    // against its own store, and one that lacks the id refuses there.
    let with = |pairs: &[(&str, &str)]| {
        let mut map = serde_json::Map::new();
        for (k, v) in pairs {
            map.insert((*k).to_string(), Value::String((*v).to_string()));
        }
        Value::Object(map)
    };
    assert!(stays_local(&with(&[("account", "zai")])));
    assert!(stays_local(&with(&[
        ("harness", "claude"),
        ("dispatch_account", "makers")
    ])));
    assert!(stays_local(&with(&[("account", " zai ")])));
    // No account key, an empty one, and a blank one all relay.
    assert!(!stays_local(&with(&[("harness", "claude")])));
    assert!(!stays_local(&with(&[("account", "")])));
    assert!(!stays_local(&with(&[("account", "  ")])));
    assert!(!stays_local(&Value::Null));
}

#[test]
fn an_eval_workers_own_marker_stays_local() {
    // The eval runner stamps FNO_EVAL_WORKER=1 on the child `fno` process it
    // spawns (crates/fno-agent/src/eval/evals/runner.rs), so this process's
    // own env is the signal: no cross-host relay for any eval attempt,
    // account or not, bare params included.
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var_os(crate::evals::runner::EVAL_WORKER_MARKER);
    std::env::set_var(crate::evals::runner::EVAL_WORKER_MARKER, "1");
    assert!(stays_local(&Value::Null));
    std::env::set_var(crate::evals::runner::EVAL_WORKER_MARKER, "0");
    assert!(!stays_local(&Value::Null));
    match prior {
        Some(v) => std::env::set_var(crate::evals::runner::EVAL_WORKER_MARKER, v),
        None => std::env::remove_var(crate::evals::runner::EVAL_WORKER_MARKER),
    }
}

#[test]
fn ambient_provenance_is_not_a_relay_leg() {
    // The ambient parent capture stamps spawned_by_session on every
    // in-session spawn; only the explicit ssh-leg marker skips placement.
    // Reading the provenance key dropped a pinned --machine onto the
    // local lane instead of relaying.
    let ambient = serde_json::json!({"spawned_by_session": "s-parent"});
    assert!(!relay_leg(&ambient));
    let carried =
        serde_json::json!({"spawned_by_session": "s-parent", "spawned_by_explicit": true});
    assert!(relay_leg(&carried));
    assert!(!relay_leg(&Value::Null));
}

#[test]
fn relay_args_carries_the_name_and_strips_the_caller_geometry() {
    // No --name: the minted name injects at the front as name@host.
    let a = args(&["fix", "it"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc123", THREAD_STRIP),
        args(&["--name", "t-abc123@mbp3", "fix", "it"])
    );
    // A plain --name extends with @host; a --name=q spelling extends in
    // place.
    let a = args(&["--name", "quinlan", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc123", THREAD_STRIP),
        args(&["--name", "quinlan@mbp3", "fix"])
    );
    let a = args(&["--name=quinlan", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc123", THREAD_STRIP),
        args(&["--name=quinlan@mbp3", "fix"])
    );
    // The strip list removes the caller geometry with its value, and the
    // fence hides a harness's own placement flags.
    let a = args(&[
        "--tab",
        "1",
        "--portal=2",
        "-x",
        "down",
        "--from",
        "portal 0",
        "fix",
    ]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "t-abc@mbp3", "fix"])
    );
    let a = args(&["fix", "--", "--tab", "1"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "t-abc@mbp3", "fix", "--", "--tab", "1"])
    );
    // A pane relay keeps its placement flags and drops the caller's
    // mux-session anchor only.
    let a = args(&[
        "--as",
        "pane",
        "--mux-session",
        "sess-1",
        "--tab",
        "1",
        "fix",
    ]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", PANE_STRIP),
        args(&["--name", "t-abc@mbp3", "--as", "pane", "--tab", "1", "fix"])
    );
    // A workspace rides the caller side: stripped so the remote gate's
    // placement validation sees a bare thread, kept in the caller's
    // params for the portal placement after the receipt.
    let a = args(&["--squad", "ops", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "t-abc@mbp3", "fix"])
    );
    let a = args(&["--workspace", "ops", "--portal", "1", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "t-abc@mbp3", "fix"])
    );
    // The consumed --machine pin leaves the tail: the relay plan carries
    // the host, and pin beside an @name is a refusal at the plan.
    let a = args(&["--machine", "mbp3", "--name", "quinlan", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "quinlan@mbp3", "fix"])
    );
    let a = args(&["--machine=mbp3", "fix"]);
    assert_eq!(
        relay_args(&a, "mbp3", "t-abc", THREAD_STRIP),
        args(&["--name", "t-abc@mbp3", "fix"])
    );
}

#[test]
fn pick_ranks_free_then_cpu_and_relays_only_over_local() {
    let mk = |host: &str, free: i64, cpu: Option<f64>| HostPick {
        host: host.to_string(),
        login: None,
        free,
        cpu,
    };
    let one = [mk("a", 4, Some(0.1))];
    let picked = pick(&one, Some(2)).map(|p| p.host.clone());
    assert_eq!(picked.as_deref(), Some("a"));
    let tie = [mk("a", 4, Some(0.3)), mk("b", 4, Some(0.1))];
    let picked = pick(&tie, Some(2)).map(|p| p.host.clone());
    assert_eq!(picked.as_deref(), Some("b"));
    let none_local = [mk("a", 4, Some(0.1))];
    assert!(pick(&none_local, None).is_none());
    let equal_free = [mk("a", 4, Some(0.1))];
    assert!(pick(&equal_free, Some(4)).is_none());
}

// One table-style declaration: the CI delta caps new test declarations.
#[test]
fn local_state_and_leg_pins_table() {
    // The real drain payload rides one quoted token; the sniff matches
    // it there and across split argv, and never past the fence.
    let one = args(&[
        "--route",
        "zai-flash",
        "drain the queue: run fno inbox user status, then ack each",
    ]);
    assert!(reads_local_state(&one));
    let split = args(&["fno", "inbox", "user", "status"]);
    assert!(reads_local_state(&split));
    let claims = args(&["reap stale rows with fno agent claim reap"]);
    assert!(reads_local_state(&claims));
    assert!(!reads_local_state(&args(&["fix the login bug"])));
    assert!(!reads_local_state(&args(&["fix", "--", "inbox operator"])));
    let local = crate::name_ledger::local_bus_host();
    assert!(leg_refuses_pin(Some("some-other-host.example"), true));
    assert!(!leg_refuses_pin(Some(local.as_str()), true));
    assert!(!leg_refuses_pin(Some("some-other-host.example"), false));
    assert!(!leg_refuses_pin(None, true));
}

// One table-style declaration: the CI delta caps new test declarations.
#[test]
fn receipt_line_names_the_host_in_both_shapes() {
    assert_eq!(
        receipt_line("demobox", "pinned", 0),
        "spawn placed on demobox (pinned)"
    );
    assert_eq!(
        receipt_line("demobox", "least-loaded", 0),
        "spawn placed on demobox (least-loaded)"
    );
    assert_eq!(
        receipt_line("demobox", "pinned", 255),
        "spawn to demobox failed (exit 255)"
    );
}
