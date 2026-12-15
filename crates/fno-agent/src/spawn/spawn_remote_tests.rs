use super::*;

// One table-style declaration: the CI delta caps new test declarations.
#[test]
fn spawn_relay_plans_its_shapes() {
    // Cross-host: the ssh argv runs the remote machine's own front door
    // with the @host part stripped and every other word in order.
    let plan = spawn_plan(
        &[
            "--name".to_string(),
            "quinlan@mbp3".to_string(),
            "fix".to_string(),
            "it".to_string(),
        ],
        "mac2",
    )
    .expect("plans");
    assert!(!plan.same_host);
    assert_eq!(plan.host, "mbp3");
    let line = crate::mail_remote::ssh_argv(&plan.host, &plan.words).join(" ");
    assert!(line.contains("'agents' 'spawn'"));
    assert!(line.contains("'--name' 'quinlan'"));
    assert!(
        !line.contains("'quinlan@mbp3'"),
        "the host part never rides"
    );
    // `@host` alone mints remotely: the flag disappears, no @ rides.
    let plan = spawn_plan(
        &["--name".to_string(), "@mbp3".to_string(), "hi".to_string()],
        "mac2",
    )
    .expect("plans");
    assert!(!plan.words.contains(&"--name".to_string()));
    assert!(!plan.words.iter().any(|w| w.contains('@')));
    // Same-host: the stripped words carry no @, so the forward cannot
    // re-enter this relay.
    let plan = spawn_plan(
        &[
            "--name".to_string(),
            "q@MBP3.local".to_string(),
            "hi".to_string(),
        ],
        "mbp3",
    )
    .expect("plans");
    assert!(plan.same_host);
    assert!(!plan.words.iter().any(|w| w.contains('@')));
    assert!(plan.words.contains(&"q".to_string()));
    // A second plain --name rides untouched beside the cross-host one.
    let plan = spawn_plan(
        &[
            "--name".to_string(),
            "q@mbp3".to_string(),
            "--name".to_string(),
            "plain".to_string(),
        ],
        "mac2",
    )
    .expect("plans");
    assert!(
        !plan.same_host,
        "the @-name carries the address; the plain one rides"
    );
    assert!(plan.words.contains(&"q".to_string()));
    assert!(plan.words.contains(&"plain".to_string()));
    // The typer equals spelling parses the same as the bare form.
    let plan = spawn_plan(&["--name=q@mbp3".to_string(), "hi".to_string()], "mac2").expect("plans");
    assert!(!plan.same_host);
    assert!(plan.words.contains(&"q".to_string()));
    assert!(!plan.words.iter().any(|w| w.contains('@')));
    // A thread's placement never rides the direct hop. A pane's does.
    let placed = |tail: &[&str]| {
        let tail: Vec<String> = tail.iter().map(|w| w.to_string()).collect();
        thread_placement_flag(&tail).map(str::to_string)
    };
    assert_eq!(
        placed(&["--name", "q@b", "--tab=1"]).as_deref(),
        Some("--tab")
    );
    assert_eq!(placed(&["--tab", "1", "--as", "pane"]), None);
    assert_eq!(placed(&["hi", "--", "--tab", "1"]), None);
    // Each refusal shape: no @ name, a double @, empty host, bare @,
    // missing value.
    assert!(spawn_plan(&["hi".to_string()], "x").is_err());
    assert!(spawn_plan(&["--name".to_string(), "q@a@b".to_string()], "x").is_err());
    assert!(spawn_plan(&["--name".to_string(), "q@".to_string()], "x").is_err());
    assert!(spawn_plan(&["--name".to_string(), "@".to_string()], "x").is_err());
    assert!(spawn_plan(&["--name".to_string()], "x").is_err());
    // --machine pins the host and keeps the default name: the flag and
    // its value are stripped and the relayed words carry no name, so the
    // remote slug mint answers.
    let plan = spawn_plan(
        &[
            "--machine".to_string(),
            "mbp3".to_string(),
            "fix".to_string(),
            "it".to_string(),
        ],
        "mac2",
    )
    .expect("plans");
    assert!(!plan.same_host);
    assert_eq!(plan.host, "mbp3");
    assert!(plan.words.contains(&"fix".to_string()));
    assert!(!plan.words.contains(&"--machine".to_string()));
    assert!(!plan.words.iter().any(|w| w.contains('@')));
    // --machine beside a plain --name is legal: the name rides, the pin
    // carries the host.
    let plan = spawn_plan(
        &[
            "--machine".to_string(),
            "mbp3".to_string(),
            "--name".to_string(),
            "quinlan".to_string(),
            "hi".to_string(),
        ],
        "mac2",
    )
    .expect("plans");
    assert!(!plan.same_host);
    assert_eq!(plan.host, "mbp3");
    assert!(plan.words.contains(&"quinlan".to_string()));
    assert!(plan.words.contains(&"--name".to_string()));
    assert!(!plan.words.contains(&"--machine".to_string()));
    // The typer equals spelling pins the same way.
    let plan =
        spawn_plan(&["--machine=mbp3".to_string(), "hi".to_string()], "mac2").expect("plans");
    assert_eq!(plan.host, "mbp3");
    // Each --machine refusal shape: duplicate pin, @-bearing or empty
    // value, missing value, and --machine beside an @-name.
    assert!(spawn_plan(&["--machine".to_string()], "x").is_err());
    assert!(spawn_plan(&["--machine".to_string(), "a@b".to_string()], "x").is_err());
    assert!(spawn_plan(
        &[
            "--machine".to_string(),
            "mbp3".to_string(),
            "--name".to_string(),
            "q@mbp3".to_string()
        ],
        "x"
    )
    .is_err());
}

// One table-style declaration: the CI delta caps new test declarations.
#[test]
fn the_relay_carries_a_resolved_parent_edge_over_the_hop() {
    // A resolved session rides as the explicit argument, sh-quoted into
    // the remote line so the far front door parses it.
    let mut words = spawn_plan(
        &[
            "--name".to_string(),
            "quinlan@mbp3".to_string(),
            "hi".to_string(),
        ],
        "mac2",
    )
    .expect("plans")
    .words;
    words.extend(parent_edge_args(Some(" s-parent ")));
    let line = crate::mail_remote::ssh_argv("mbp3", &words).join(" ");
    assert!(line.contains("'--spawned-by' 's-parent'"));
    // No resolved session adds no words: the relay stays byte-verbatim
    // and the remote row keeps its refusal reason.
    let mut plain = spawn_plan(
        &["--name".to_string(), "@mbp3".to_string(), "hi".to_string()],
        "mac2",
    )
    .expect("plans")
    .words;
    let before = plain.clone();
    plain.extend(parent_edge_args(None));
    assert_eq!(plain, before);
    // An empty or whitespace session is no edge.
    assert!(parent_edge_args(Some("  ")).is_empty());
}

/// The relay crosses the shared launch-gate helper before it plans the
/// hop: a held fleet stop answers the fleet-stop code where the plan
/// validation's usage error stood. Both pins keep every arm off the
/// network: the pre-gate run dies at plan validation (exit 2, no ssh
/// command built), and the post-gate run refuses at the helper first.
/// The admit arm proves the helper is not a blanket refusal: the same
/// usage error answers with no worker identity.
#[test]
fn run_refuses_a_held_stop_before_the_hop() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-gate-relay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    std::fs::write(
        crate::paths::AgentsHome::from_env().fleet_stop_json(),
        r#"{"version":1,"state":"stopped","generation":1,"changed_at":"2026-12-11T00:00:00Z","changed_by":"relay-gate-test","reason":"relay-gate-test","holds":["spawns"]}"#,
    )
    .unwrap();

    let args: Vec<String> = [
        "--machine",
        "far-host",
        "--name",
        "t-relay@far-host",
        "--",
        "echo",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let relay_run = |self_set: bool| -> i32 {
        let prior_self = std::env::var_os("FNO_AGENT_SELF");
        if self_set {
            std::env::set_var("FNO_AGENT_SELF", "gate-fixture-worker");
        } else {
            std::env::remove_var("FNO_AGENT_SELF");
        }
        let got = run(&args);
        match prior_self {
            Some(value) => std::env::set_var("FNO_AGENT_SELF", value),
            None => std::env::remove_var("FNO_AGENT_SELF"),
        }
        got
    };

    let refused = relay_run(true);
    assert_eq!(
        refused,
        crate::spawn::spawn_gate::EXIT_FLEET_STOP,
        "a held fleet stop refuses the relay before the hop"
    );
    let admitted = relay_run(false);
    assert_eq!(
        admitted,
        crate::spawn::pane_spawn::EXIT_REFUSAL,
        "no identity markers: the usage error answers, and no hop runs"
    );

    match prior_home {
        Some(value) => std::env::set_var("FNO_AGENT_HOME", value),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
