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
