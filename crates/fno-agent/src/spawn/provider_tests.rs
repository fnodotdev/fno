// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn create_ctx() -> CreateContext {
    CreateContext {
        name: "worker-A".into(),
        message: "build feature X".into(),
        cwd: PathBuf::from("/tmp/example-repo"),
        from_name: None,
        session_id: None,
        yolo: false,
        reasoning_effort: None,
        append_system_prompt: None,
    }
}

/// The plan grant production resolves for `create_ctx()`'s cwd.
///
/// `plan_content_dir` canonicalizes what it grants, and on macOS `/tmp` is
/// a symlink to `/private/tmp`. A hardcoded `/tmp/...` expectation
/// therefore passes on Linux CI and fails on every developer mac, which
/// reads as a broken checkout rather than a broken assertion. Resolving it
/// the way the code does makes the test say the same thing on both.
fn expected_plan_grant() -> String {
    resolve_allow_missing(&PathBuf::from("/tmp/example-repo/.fno/plans"))
        .to_string_lossy()
        .into_owned()
}

// ---- argv shapes ----

#[test]
fn claude_argv_rows() {
    let argv = ClaudeProvider.create_argv(&create_ctx());
    assert_eq!(
        argv,
        vec![
            "claude",
            "--bg",
            "--name",
            "worker-A",
            "--",
            "build feature X"
        ]
    );
    assert!(!argv.iter().any(|a| a == "-p"), "LD38: never claude -p");

    let ctx = ResumeContext {
        session_id: "7c5dcf5d".into(),
        message: "follow up".into(),
        cwd: PathBuf::from("/x"),
        from_name: None,
        yolo: false,
    };
    assert_eq!(
        ClaudeProvider.resume_argv(&ctx),
        vec!["claude", "-p", "--resume", "7c5dcf5d", "--", "follow up"]
    );

    // The stream-json host lane resumes by the FULL UUID with -p +
    // stream-json IO (the only flags that yield a drivable bidirectional
    // pipe). -p here is the deliberate adoption lane (LD1), distinct from
    // the --bg create path (LD38).
    let argv = claude_stream_json_resume_argv("019e7157-4236-7bb1-b274-ebbac6040ace");
    assert_eq!(
        argv,
        vec![
            "claude",
            "-p",
            "--resume",
            "019e7157-4236-7bb1-b274-ebbac6040ace",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--replay-user-messages",
        ]
    );
}

/// Pin `UV_CACHE_DIR` for one test and restore the prior value on drop,
/// holding the crate-wide env lock the whole time: cache resolution reads
/// process-global env, so an unpinned run depends on the host's real
/// cache. `to_absent` names a missing path, and since `UV_CACHE_DIR` is
/// authoritative, that grants nothing.
struct UvCachePin {
    _guard: std::sync::MutexGuard<'static, ()>,
    prev: Option<std::ffi::OsString>,
}

impl UvCachePin {
    fn to(value: &str) -> Self {
        let guard = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("UV_CACHE_DIR");
        unsafe { std::env::set_var("UV_CACHE_DIR", value) };
        Self {
            _guard: guard,
            prev,
        }
    }

    fn to_absent() -> Self {
        Self::to("/nonexistent-fno-uv-cache-probe")
    }
}

impl Drop for UvCachePin {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => unsafe { std::env::set_var("UV_CACHE_DIR", v) },
            None => unsafe { std::env::remove_var("UV_CACHE_DIR") },
        }
    }
}

#[test]
fn codex_create_argv_defaults_to_workspace_write_sandbox() {
    let _no_uv = UvCachePin::to_absent();
    let argv = CodexProvider.create_argv(&create_ctx());
    assert_eq!(
        argv,
        vec![
            "codex",
            "exec",
            "--json",
            "-C",
            "/tmp/example-repo",
            "--skip-git-repo-check",
            "--sandbox",
            "workspace-write",
            "-c",
            crate::codex_posture::BOUNDED_NETWORK_OVERRIDE,
            "-c",
            "features.memories=false",
            "--add-dir",
            &expected_plan_grant(),
            "--",
            "build feature X"
        ]
    );
}

/// AC7-HP: the Rust headless lane grants git-metadata write too.
///
/// codex's workspace-write policy makes `<project_root>/.git` read-only,
/// so a bounded worker cannot take index.lock and every commit fails. The
/// Python create path grants it; this lane builds its own argv and would
/// otherwise stay broken (a guard on one of N paths is decorative).

#[cfg(unix)]
#[test]
fn codex_create_and_resume_argv_grant_the_resolved_plan_directory() {
    // PATH mutation is process-global: take the lib-wide test mutex so a
    // concurrent PATH-dependent test does not inherit this stub.
    let _path_guard = crate::path_test_guard();

    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let plan_dir = dir.path().join("configured-plans");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    crate::write_exec_stub(
            &bin,
            "fno",
            &format!(
                "#!/bin/sh\n[ \"$*\" = 'do plan path --slug codex-sandbox-grant' ] || exit 64\nprintf '%s\\n' '{}'\n",
                plan_dir.join("probe.md").display()
            ),
        );
    let old_path = std::env::var_os("PATH");
    let prev_bin = std::env::var_os("FNO_BIN");
    unsafe { std::env::set_var("PATH", crate::path_with(std::path::Path::new(&bin))) };
    // The codex lane execs through scrape::fno_bin, which under cfg!(test)
    // answers only a declared FNO_BIN: pin the same stub PATH pins.
    unsafe { std::env::set_var("FNO_BIN", bin.join("fno")) };

    let mut create_ctx = create_ctx();
    create_ctx.cwd = dir.path().to_path_buf();
    let create = CodexProvider.create_argv(&create_ctx);
    let resume = CodexProvider.resume_argv(&ResumeContext {
        session_id: "s1".into(),
        message: "continue".into(),
        cwd: dir.path().to_path_buf(),
        from_name: None,
        yolo: false,
    });

    match old_path {
        Some(path) => unsafe { std::env::set_var("PATH", path) },
        None => unsafe { std::env::remove_var("PATH") },
    }
    match prev_bin {
        Some(v) => unsafe { std::env::set_var("FNO_BIN", v) },
        None => unsafe { std::env::remove_var("FNO_BIN") },
    }

    let grants: Vec<&String> = create
        .iter()
        .enumerate()
        .filter_map(|(i, token)| (token == "--add-dir").then(|| &create[i + 1]))
        .collect();
    // The grant is canonicalized, and a mac tempdir sits under a symlinked
    // /var. Compare against the resolved form or this passes only on Linux.
    let want = resolve_allow_missing(&plan_dir);
    let want = want.to_string_lossy();
    assert!(
        grants.iter().any(|path| *path == &want),
        "plan grant missing: {grants:?} has no {want}"
    );
    let roots = resume
        .iter()
        .find(|arg| arg.starts_with("sandbox_workspace_write.writable_roots="))
        .expect("writable_roots override present");
    assert!(roots.contains(want.as_ref()));
    assert_eq!(
        resume
            .iter()
            .filter(|arg| arg.starts_with("sandbox_workspace_write.writable_roots="))
            .count(),
        1
    );
}

#[test]
fn codex_sandbox_rows() {
    let mut ctx = create_ctx();
    ctx.yolo = true;
    let argv = CodexProvider.create_argv(&ctx);
    assert!(argv.contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
    assert!(!argv.iter().any(|a| a == "--sandbox"));
    // Hook trust rides every posture, but only on a codex that ships the
    // flag.
    let trust = ["--dangerously-bypass-hook-trust".to_string()];
    assert_eq!(crate::codex_ask::hook_trust_tokens(Some("0.162.0")), trust);
    assert_eq!(crate::codex_ask::hook_trust_tokens(Some("0.148.0")), trust);
    assert!(crate::codex_ask::hook_trust_tokens(Some("0.147.9")).is_empty());
    assert!(crate::codex_ask::hook_trust_tokens(None).is_empty());
    // The env pin parses like the Python twin's regex.
    let pin = crate::codex_ask::pinned_version;
    assert_eq!(pin("0.148.0").as_deref(), Some("0.148.0"));
    assert_eq!(pin("codex-cli 0.150.0 (abc)").as_deref(), Some("0.150.0"));
    assert_eq!(pin("0.148"), None);
    assert_eq!(pin(""), None);

    let mut ctx = create_ctx();
    ctx.reasoning_effort = Some("high".into());
    let argv = CodexProvider.create_argv(&ctx);
    assert!(argv
        .windows(2)
        .any(|w| w == ["-c", "model_reasoning_effort=high"]));

    let mut create = create_ctx();
    create.message = "  /fno:target x-aaaa  ".into();
    assert_eq!(
        CodexProvider
            .create_argv(&create)
            .last()
            .map(String::as_str),
        Some("$fno:target x-aaaa")
    );

    let resume = ResumeContext {
        session_id: "uuid-1".into(),
        message: "  /fno:target x-aaaa  ".into(),
        cwd: PathBuf::from("/x"),
        from_name: None,
        yolo: false,
    };
    assert_eq!(
        CodexProvider
            .resume_argv(&resume)
            .last()
            .map(String::as_str),
        Some("$fno:target x-aaaa")
    );

    assert_eq!(
        render_command_seed("  review this\n  code  ", "codex"),
        "  review this\n  code  "
    );

    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let mut ctx = create_ctx();
    ctx.cwd = dir.path().to_path_buf();
    let argv = CodexProvider.create_argv(&ctx);

    let i = argv
        .iter()
        .position(|a| a == "--add-dir")
        .expect("--add-dir");
    assert_eq!(
        std::fs::canonicalize(&argv[i + 1]).unwrap(),
        std::fs::canonicalize(dir.path().join(".git")).unwrap()
    );
}

/// the sigil says WHO WROTE the seed, never which harness runs
/// it. A codex-authored `$fno:command` command reaching a claude target is
/// rewritten to claude's native `/fno:command`; a slash seed is already
/// claude's spelling, and prose or an inline mention is never touched.
#[test]
fn command_rows() {
    let mut create = create_ctx();
    create.message = "  $fno:target x-aaaa  ".into();
    assert_eq!(
        ClaudeProvider
            .create_argv(&create)
            .last()
            .map(String::as_str),
        Some("/fno:target x-aaaa")
    );

    let resume = ResumeContext {
        session_id: "uuid-1".into(),
        message: "  $fno:blueprint x-aaaa  ".into(),
        cwd: PathBuf::from("/x"),
        from_name: None,
        yolo: false,
    };
    assert_eq!(
        ClaudeProvider
            .resume_argv(&resume)
            .last()
            .map(String::as_str),
        Some("/fno:blueprint x-aaaa")
    );

    assert_eq!(
        render_command_seed("/fno:target x", "claude"),
        "/fno:target x"
    );
    assert_eq!(
        render_command_seed("do a $fno:blueprint", "claude"),
        "do a $fno:blueprint"
    );
    assert_eq!(
        render_command_seed("build feature X", "claude"),
        "build feature X"
    );

    for seed in ["/fno:target x-aaaa", "/target x-aaaa", "$fno:target x-aaaa"] {
        assert_eq!(
            render_command_seed(seed, "codex"),
            "$fno:target x-aaaa",
            "seed: {seed}"
        );
    }
    for seed in [
        "/review",
        "/model gpt-5.6-luna",
        "/compact",
        "/usr/bin/script x",
        "/diff",
        "see /fno:review",
        "  review this\n  code  ",
    ] {
        assert_eq!(render_command_seed(seed, "codex"), seed, "seed: {seed}");
    }

    assert_eq!(
        render_command_seed("$fno:blueprint x", "claude"),
        "/fno:blueprint x"
    );
    assert_eq!(
        render_command_seed("$fno:blueprint x", "opencode"),
        "/fno:blueprint x"
    );
    assert_eq!(
        render_command_seed("$fno:blueprint x", "agy"),
        "/blueprint x"
    );
    assert_eq!(render_command_seed("/undo", "opencode"), "/undo");
    assert_eq!(
        render_command_seed("do a $fno:blueprint", "claude"),
        "do a $fno:blueprint"
    );

    assert_eq!(
        render_command_seed("/fno:target resume", "pi"),
        "/skill:target resume"
    );
    assert_eq!(render_command_seed("/target x", "pi"), "/skill:target x");
    assert_eq!(render_command_seed("/name", "pi"), "/name");
    // The other slash surfaces are unchanged by the prefix arm.
    assert_eq!(
        render_command_seed("/fno:target resume", "opencode"),
        "/fno:target resume"
    );
    assert_eq!(
        render_command_seed("/fno:target resume", "claude"),
        "/fno:target resume"
    );
    assert_eq!(
        render_command_seed("/fno:target resume", "agy"),
        "/target resume"
    );

    assert_eq!(parse_command_token("/fno:target"), Some(("target", true)));
    assert_eq!(parse_command_token("$fno:target"), Some(("target", true)));
    assert_eq!(parse_command_token("/target"), Some(("target", false)));
    assert_eq!(parse_command_token("$target"), Some(("target", false)));
    for tok in [
        "/home/u/plan.md",
        "$HOME/x",
        "//fno:x",
        "/Target",
        "review",
        "/fno:",
    ] {
        assert_eq!(parse_command_token(tok), None, "token: {tok}");
    }
}

/// the one renderer reads every sigil spelling and renders per
/// harness. Codex receives `$fno:command` from all three seed spellings;
/// its native commands and foreign prose stay literal.

/// slash surfaces render the namespaced spelling per row; agy
/// strips the namespace it injects natively.

/// pi's skill-command form: a namespaced token AND a bare footnote command
/// render through the row's nonempty `slash_prefix`, while pi's own
/// native command stays literal (AC7-HP, AC7-EDGE).

/// the parse owner reads both sigils with the shared shape rule.

/// The plan-dir grant is independent of git-repo-ness, so even a
/// non-repo cwd re-pins `writable_roots` on resume unless yolo.
#[test]
fn codex_resume_argv_grants_plan_dir_outside_a_repo_unless_yolo() {
    let _no_uv = UvCachePin::to_absent();
    let ctx = ResumeContext {
        session_id: "uuid-1".into(),
        message: "m".into(),
        cwd: PathBuf::from("/x"),
        from_name: None,
        yolo: false,
    };
    // The grant is the cwd-pure set now (state root, claims root, plan
    // dir, cache), never exactly one dir, so the pin is: the argv still
    // re-pins writable_roots for a non-repo bounded resume and the plan
    // dir rides it.
    let argv = CodexProvider.resume_argv(&ctx);
    assert!(
        argv.contains(&"--skip-git-repo-check".to_string()),
        "non-repo cwd still skips the git check: {argv:?}"
    );
    let roots_arg = argv
        .iter()
        .find(|t| t.starts_with("sandbox_workspace_write.writable_roots="))
        .expect("bounded non-yolo resume re-pins writable_roots");
    assert!(
        roots_arg.contains("\"/x/.fno/plans\""),
        "the plan dir rides for a non-repo cwd: {roots_arg}"
    );
}

// ---- interactive argv (host_mode=interactive): host + promote ----

// ---- as_pty type-level routing ----

// ---- ClaudeInteractiveProvider (E1 keystone) ----

// ---- OpencodeProvider ----

#[test]
fn opencode_argv_rows() {
    // The trait's create path is the headless `opencode run` one-shot
    // (never-prompt via --dangerously-skip-permissions); the bare-`opencode`
    // TUI is the PANE form and lives in mux_spawn.build_pane_argv, not here.
    let argv = OpencodeProvider.create_argv(&create_ctx());
    assert_eq!(
        argv,
        vec![
            "opencode",
            "run",
            "--dangerously-skip-permissions",
            "--",
            "build feature X"
        ]
    );

    // A rendered footnote slash command rides `--command <command>` (opencode
    // expands the plugin command) with the rest as args - NOT a prose prompt
    // that `run` would run verbatim (/ codex P1).
    let mut ctx = create_ctx();
    ctx.message = "/fno:target --no-merge x-bbbb".into();
    assert_eq!(
        OpencodeProvider.create_argv(&ctx),
        vec![
            "opencode",
            "run",
            "--dangerously-skip-permissions",
            "--command",
            "fno:target",
            "--",
            "--no-merge",
            "x-bbbb"
        ]
    );

    // Prose rides behind the `--` fence; a bare command has no args tail.
    assert_eq!(
        opencode_run_tail("build feature X"),
        vec!["--", "build feature X"]
    );
    assert_eq!(
        opencode_run_tail("/fno:ship"),
        vec!["--command", "fno:ship"]
    );
    // A non-dash args tail keeps the one-positional shape: multiword
    // free-text args reach the command unsplit (round 11).
    assert_eq!(
        opencode_run_tail("/fno:blueprint my multi word idea"),
        vec!["--command", "fno:blueprint", "my multi word idea"]
    );

    let ctx = ResumeContext {
        session_id: "ses_abc".into(),
        message: "m".into(),
        cwd: PathBuf::from("/x"),
        from_name: None,
        yolo: false,
    };
    assert_eq!(
        OpencodeProvider.resume_argv(&ctx),
        vec![
            "opencode",
            "run",
            "--dangerously-skip-permissions",
            "--session",
            "ses_abc",
            "--",
            "m"
        ]
    );
}

#[test]
fn for_name_round_trips_every_known_provider() {
    // for_name is the LD8 single registration point; a copy-paste slip
    // (e.g. "codex" => GeminiProvider) would pass every other test, so
    // assert each name resolves to a provider reporting that same name.
    // Iterating KNOWN_PROVIDERS (US1 / AC1-FR) makes this the
    // roster-parity gate too: a name added to the const without a
    // for_name arm fails here, and the consolidation can never silently
    // narrow the roster (the old hardcoded list had already drifted —
    // it missed agy).
    for name in KNOWN_PROVIDERS.iter().copied() {
        let p = for_name(name).unwrap_or_else(|| panic!("for_name({name}) returned None"));
        assert_eq!(
            p.name(),
            name,
            "for_name({name}) resolved to wrong provider"
        );
    }
    assert!(for_name("nope").is_none(), "unknown provider must be None");
    // KNOWN_HARNESSES is the one roster: every dispatchable provider is
    // rostered, and every rostered name is lowercase kebab so the
    // setup-doc glob, the parity gate's extractors, and the Python
    // readers all agree on its shape.
    for name in KNOWN_PROVIDERS {
        assert!(
            KNOWN_HARNESSES.contains(name),
            "{name} is dispatchable but absent from KNOWN_HARNESSES"
        );
    }
    assert!(!KNOWN_HARNESSES.is_empty());
    for name in KNOWN_HARNESSES {
        assert!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
            "roster name {name:?} is not lowercase kebab"
        );
    }
    let mut sorted = KNOWN_HARNESSES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), KNOWN_HARNESSES.len(), "duplicate roster name");
    // The bundled capability table's harness rows stay a subset of the
    // one roster. The Python import-time assert that used to hold this
    // moved here, where the table's source lives: the packaged copy the
    // Python tree reads is byte-identical (the freshness gate), so this
    // pin covers it transitively.
    let caps = crate::harness_capabilities::HarnessContract::packaged()
        .expect("the packaged capability table parses");
    for name in caps.harness.keys() {
        assert!(
            KNOWN_HARNESSES.contains(&name.as_str()),
            "capability row {name} is absent from KNOWN_HARNESSES"
        );
    }
}

// ---- claude short-id parse ----

#[test]
fn claude_parse_rows() {
    let ev = ClaudeProvider.parse_stream_event("backgrounded · 7c5dcf5d · worker-A");
    assert_eq!(
        ev,
        ParsedEvent::SessionCreated {
            session_id: "7c5dcf5d".into()
        }
    );

    assert!(matches!(
        ClaudeProvider.parse_stream_event("starting up"),
        ParsedEvent::Unknown { .. }
    ));
    // Uppercase hex is not a claude short-id (lowercase contract).
    assert!(matches!(
        ClaudeProvider.parse_stream_event("ABCDEF12"),
        ParsedEvent::Unknown { .. }
    ));
}

// ---- gemini blob parse ----

// ---- reachability tri-state (HOME-overridden) ----

fn codex_entry(session_id: &str) -> AgentEntry {
    AgentEntry {
        name: "a".into(),
        provider: "codex".into(),
        substrate: None,
        session_id: Some(session_id.into()),
        cwd: PathBuf::from("/x"),
    }
}

#[test]
fn codex_index_present_id_absent_is_false() {
    // The id is NOT in the index -> the session ended (index drops it) ->
    // definitively orphaned, even if a historical session file still exists.
    let tmp = tempdir();
    let idx = tmp.join(".codex").join("session_index.jsonl");
    std::fs::create_dir_all(idx.parent().unwrap()).unwrap();
    std::fs::write(&idx, "{\"id\":\"some-other-uuid\"}\n").unwrap();
    with_home(&tmp, || {
        let entry = codex_entry("019e4958-80d1-7492-8054-2854dfda502c");
        assert_eq!(
            CodexProvider.reachability(&entry, Duration::from_secs(2)),
            Ok(false)
        );
    });
}

#[test]
fn codex_index_absent_is_inconclusive() {
    let tmp = tempdir();
    with_home(&tmp, || {
        let entry = codex_entry("019e4958-80d1-7492-8054-2854dfda502c");
        // No session_index.jsonl (fresh install) -> inconclusive, never orphan.
        assert!(CodexProvider
            .reachability(&entry, Duration::from_secs(2))
            .is_err());
    });
}

// ---- test helpers (no external tempfile dep) ----

fn tempdir() -> PathBuf {
    let mut p = std::env::temp_dir();
    let unique = format!(
        "fno-agent-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    p.push(unique);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Run `f` with $HOME set to `home`, restoring the prior value after. The
/// reachability helpers read HOME on each call; the lock makes the
/// set -> run -> restore window atomic across parallel test threads.
///
/// It takes the crate-wide `test_env_lock`, not a private one. A second
/// mutex over the same process-global environment excludes only its own
/// callers: every other test in this binary, including any that spawns a
/// child inheriting $HOME, kept running straight through this window.
fn with_home(home: &std::path::Path, f: impl FnOnce()) {
    // Poisoning is irrelevant here (the guarded data is unit); recover it.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var_os("HOME");
    let prev_codex = std::env::var_os("CODEX_HOME");
    std::env::set_var("HOME", home);
    // CODEX_HOME reaches past the swapped HOME into whatever fake-daemon
    // home a parallel test has set. The fresh install these tests model
    // has neither, so the codex home is neutralized for the closure.
    std::env::remove_var("CODEX_HOME");
    f();
    match prev {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    match prev_codex {
        Some(v) => std::env::set_var("CODEX_HOME", v),
        None => std::env::remove_var("CODEX_HOME"),
    }
}
