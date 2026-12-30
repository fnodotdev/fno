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
    assert!(line.contains("'agent' 'spawn'"));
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

#[test]
fn the_spawned_by_edge_rides_before_the_prompt_not_after() {
    // The prompt ("fix", "it") sits at the tail of plan.words, verbatim.
    // A spawn-owned flag after it refuses on the far side, so the edge
    // must splice in right after `agent spawn`, never at the end.
    let plan = spawn_plan(
        &[
            "--name".to_string(),
            "quinlan@mbp3".to_string(),
            "fix".to_string(),
            "it".to_string(),
        ],
        "mac2",
    )
    .expect("plan");
    let words = relay_words(&plan.words, Some("s-parent"));
    assert_eq!(
        words,
        vec![
            "agent",
            "spawn",
            "--spawned-by",
            "s-parent",
            "--name",
            "quinlan",
            "fix",
            "it",
        ]
    );
    // No resolved session splices in nothing: the words are unchanged.
    assert_eq!(relay_words(&plan.words, None), plan.words);
}

#[test]
fn raw_name_flag_reads_the_caller_typed_at_host_value_unstripped() {
    let args = |words: &[&str]| -> Vec<String> { words.iter().map(|w| w.to_string()).collect() };
    assert_eq!(
        raw_name_flag(&args(&["--name", "w@studio64", "fix", "it"])),
        Some("w@studio64".to_string())
    );
    assert_eq!(
        raw_name_flag(&args(&["--name=w@studio64", "fix"])),
        Some("w@studio64".to_string())
    );
    // A `--` fence hides a harness flag of the same spelling.
    assert_eq!(raw_name_flag(&args(&["--", "--name", "x@y"])), None);
    assert_eq!(raw_name_flag(&args(&["fix", "it"])), None);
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
        let got = run(&args, None);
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

/// A fake ssh first on `PATH`. It writes its target down, then hangs, refuses
/// like sshd, or runs the joined words in a local shell the way the far login
/// shell does. No test here reads an ssh config or reaches a host.
struct FakeSsh {
    _env: Vec<crate::claims::EnvVarGuard>,
    dir: tempfile::TempDir,
}

impl FakeSsh {
    /// The caller holds the env lock.
    fn start() -> Self {
        use crate::claims::EnvVarGuard;
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display().to_string();
        let _env = vec![
            EnvVarGuard::set("FAKE_SSH_DIR", &at),
            EnvVarGuard::set("PATH", &format!("{at}:/usr/bin:/bin")),
            EnvVarGuard::set("FNO_AGENT_HOME", &at),
            EnvVarGuard::unset("FNO_AGENT_SELF"),
        ];
        let fake = Self { _env, dir };
        // `-lc` would reset PATH and lose the fakes, so the fake runs `-c`.
        fake.script(
            "ssh",
            r#"#!/bin/sh
while [ "$1" = "-o" ]; do shift 2; done
echo "$1" >> "$FAKE_SSH_DIR/targets"
[ -e "$FAKE_SSH_DIR/hang" ] && exec sleep 30
if [ -e "$FAKE_SSH_DIR/refuse" ]; then
  echo "$1: Permission denied (publickey)." >&2
  exit 255
fi
shift 2
exec sh -c "$(echo "$*" | sed 's/^sh -lc/sh -c/')"
"#,
        );
        fake
    }

    fn script(&self, name: &str, body: &str) {
        crate::write_exec_stub(self.dir.path(), name, body);
    }

    /// The targets since the last call.
    fn targets(&self) -> Vec<String> {
        let path = self.dir.path().join("targets");
        let seen = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, "").unwrap();
        seen.lines().map(str::to_string).collect()
    }
}

#[test]
fn a_host_takes_a_worker_by_its_map_login_or_the_spawn_stays_here() {
    use crate::spawn_place::{eligible, ready_or_here, HostPick};

    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fake = FakeSsh::start();
    let here = fake.dir.path().display().to_string();
    let ask = |cwd: Option<&str>| refusal("jn@far", cwd, READY_SECS);

    // No fno on the far side, then no such folder, then a clean yes.
    let why = ask(None).unwrap();
    assert!(why.contains("no fno"), "{why}");
    fake.script("fno", "#!/bin/sh\nexit 7\n");
    let gone = format!("{here}/it's gone");
    let why = ask(Some(&gone)).unwrap();
    assert!(why.contains(&gone), "{why}");
    assert_eq!(ask(Some(&here)), None);
    assert_eq!(fake.targets(), ["jn@far"; 3]);

    // The relay goes to the same target and answers with the far exit code.
    // With no login, or one ssh could misread, the bare host goes out.
    let tail = ["--name", "w@far", "hi"].map(String::from);
    for (login, target) in [
        (Some("jn"), "jn@far"),
        (Some("a.b-c_9"), "a.b-c_9@far"),
        (None, "far"),
        (Some(""), "far"),
        (Some("-l"), "far"),
        (Some("-oProxyCommand=x"), "far"),
        (Some("a b"), "far"),
        (Some("a@b"), "far"),
        (Some("$(id)"), "far"),
    ] {
        assert_eq!(run(&tail, login), 7);
        assert_eq!(fake.targets(), [target]);
    }

    // A host name that ssh could read as an option is never picked.
    let machine = |host: &str| crate::fleet_beacon::Machine {
        host: host.into(),
        takes_work: true,
        cap: Some(9),
        ..Default::default()
    };
    assert!(eligible(&machine("far"), 0));
    assert!(!eligible(&machine("-oX=y"), 0));

    // A ready host keeps the pick.
    let pick = HostPick {
        host: "far".into(),
        login: Some("jn".into()),
        free: 9,
        cpu: None,
    };
    assert_eq!(ready_or_here(pick.clone(), false, None), Some(pick.clone()));

    // A host that refuses gives the spawn back. A pin is never asked, so its
    // refusal stays the relay's own.
    fake.script("refuse", "");
    let why = ask(None).unwrap();
    assert!(why.contains("Permission denied (publickey)."), "{why}");
    assert_eq!(ready_or_here(pick.clone(), false, None), None);
    fake.targets();
    assert_eq!(ready_or_here(pick.clone(), true, None), Some(pick));
    assert_eq!(fake.targets(), Vec::<String>::new());
    assert_eq!(run(&tail, Some("jn")), 255);

    // A host that takes the connection and then says nothing hits the limit.
    fake.script("hang", "");
    let asked = std::time::Instant::now();
    let why = refusal("jn@far", None, 1);
    assert_eq!(why.as_deref(), Some("no answer in 1s"));
    assert!(asked.elapsed().as_secs() < 20);
}
