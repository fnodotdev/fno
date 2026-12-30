use super::*;

#[test]
fn config_toml_hand_writes_warn_and_proceeds() {
    let call = |tool: &str, file_path: &str, command: &str| Payload {
        raw: String::new(),
        tool: tool.to_string(),
        file_path: file_path.to_string(),
        command: command.to_string(),
        cwd: String::new(),
        session_id: String::new(),
        fp_norm: norm(file_path),
        cmd_norm: norm(command),
    };
    // (tool, file_path, command, refused). Fixtures, reads, other config
    // files and the command itself stay allowed.
    let cases = [
        ("Edit", "/Users/x/.fno/config.toml", "", true),
        ("Write", "/repo/.fno//config.toml", "", true),
        ("Bash", "", "echo '[store]' >> ~/.fno/config.toml", true),
        ("Bash", "", "sed -i s/a/b/ \"$HOME/.fno/config.toml\"", true),
        ("Write", "/repo/tests/x/.fno/config.toml", "", false),
        ("Edit", "/repo/.cargo/config.toml", "", false),
        ("Bash", "", "cat ~/.fno/config.toml", false),
        ("Bash", "", "fno config set store.share_backlog true", false),
        (
            "apply_patch",
            "",
            "*** Begin Patch\n*** Update File: .fno/config.toml\n@@\n+x = 1\n*** End Patch",
            true,
        ),
        (
            "apply_patch",
            "",
            "*** Begin Patch\n*** Update File: docs/a.md\n@@\n+see .fno/config.toml\n*** End Patch",
            false,
        ),
    ];
    for (tool, file_path, command, refused) in cases {
        let got = config_toml_write(&call(tool, file_path, command));
        assert_eq!(got, refused, "{tool} {file_path}{command}");
    }
    // The state-file arm reads the same as before the matcher took a path.
    assert!(bash_targets_protected(
        "echo x > ~/.fno/spaces/s/worktrees/w/target-state.md"
    ));
    assert!(!bash_targets_protected("echo x > ~/.fno/config.toml"));
    // A flagged hand edit lands with the note, never a deny.
    let edit = call("Edit", "/Users/x/.fno/config.toml", "");
    assert!(matches!(graph_section(&edit, Path::new("/")), Sec::Warn(_)));
    // The live store sits under db/.
    let store = call("Write", "/Users/x/.fno/db/graph.db", "");
    assert!(matches!(
        graph_edit_write(&store, Path::new("/")),
        Sec::Block(_)
    ));
    // A line that also writes a protected state file still refuses.
    let mut both = call(
        "Bash",
        "",
        "echo x > ~/.fno/config.toml; echo y > ~/.fno/spaces/s/worktrees/w/target-state.md",
    );
    both.raw = both.command.clone();
    assert!(matches!(
        graph_section(&both, Path::new("/")),
        Sec::Block(_)
    ));
}

#[test]
fn a_write_under_a_missing_state_root_folder_warns_and_proceeds() {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fno-write-gate-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("spaces")).unwrap();
    std::fs::write(dir.join("ledger.json"), b"{}\n").unwrap();
    let state = Root {
        spelled: dir.to_string_lossy().into_owned(),
        physical: physicalize(&dir),
    };
    let refuse = |p: &str| clutter_note(&physicalize(Path::new(p)), &[], &state, "");
    // A new one-segment path keeps today's refusal.
    let r =
        refuse(&dir.join("foo.out").to_string_lossy()).expect("a new one-segment path must refuse");
    assert!(r.contains("top-level entry"), "refusal text: {r}");
    // An existing root file stays allowed.
    assert!(refuse(&dir.join("ledger.json").to_string_lossy()).is_none());
    // A write under an existing folder stays allowed.
    assert!(refuse(&dir.join("spaces/x/out.out").to_string_lossy()).is_none());
    // A nested write under a missing folder now refuses, naming it.
    let r2 = refuse(&dir.join("newdir/a/b.json").to_string_lossy())
        .expect("a write under a missing top-level folder must refuse");
    assert!(r2.contains("newdir"), "refusal text: {r2}");
    assert!(r2.contains("job dir"), "refusal text: {r2}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_file_in_the_home_root_refuses_and_an_existing_one_stays_writable() {
    let home =
        physicalize(&std::env::temp_dir().join(format!("fno-home-root-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("code")).unwrap();
    std::fs::write(home.join(".zshrc"), b"\n").unwrap();
    let r = home_root_refusal_in(&home, &home.join("probe.sh"), "")
        .expect("a new top-level file must refuse");
    assert!(r.contains("job dir"), "refusal text: {r}");
    assert!(home_root_refusal_in(&home, &home.join(".zshrc"), "").is_none());
    assert!(home_root_refusal_in(&home, &home.join("code/x.sh"), "").is_none());
    assert!(home_root_refusal_in(&home, &home.join(".claude.json.tmp.1"), "").is_none());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn an_fd_dup_and_a_quoted_heredoc_body_are_not_writes() {
    let dir = std::env::temp_dir().join(format!("fno-write-gate-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("db")).unwrap();
    let state = Root {
        spelled: dir.to_string_lossy().into_owned(),
        physical: physicalize(&dir),
    };
    let cwd = dir.to_string_lossy().into_owned();
    let judge = |cmd: &str| {
        let flat = norm(&shell_surface(cmd).replace('\n', " "));
        config_bash_arm(&flat, &cwd, &[], &state, "")
    };
    let newtop = dir.join("newtop");
    let newtop = newtop.display();
    let dup = "ls -la db/events.db* 2>&1; for db in a b; do echo \"== $db\"; done";
    assert!(matches!(judge(dup), Sec::Allow), "2>&1 is an fd dup");
    let body = format!("python3 - <<'EOF'\nprint('echo x > {newtop}')\nEOF\necho done");
    assert!(matches!(judge(&body), Sec::Allow), "a quoted body is data");
    // The real write still warns, and so does one after the body closes.
    assert!(matches!(judge(&format!("echo x > {newtop}")), Sec::Warn(_)));
    let after = format!("cat <<'EOF'\nhi\nEOF\necho x > {newtop}");
    assert!(matches!(judge(&after), Sec::Warn(_)));
    // An unquoted body expands $(...), so it is still scanned.
    let live = format!("cat <<EOF\n$(echo x > {newtop})\nEOF");
    assert!(matches!(judge(&live), Sec::Warn(_)));
    // A quoted body fed to a shell runs, so it is still scanned too.
    let run = format!("bash <<'EOF'\necho x > {newtop}\nEOF");
    assert!(matches!(judge(&run), Sec::Warn(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sqlite3_open_of_a_missing_state_root_entry_warns_and_proceeds() {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fno-write-gate-sql3-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("db")).unwrap();
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::write(dir.join("db/events.db"), b"x").unwrap();
    std::fs::write(dir.join("agents/events.db"), b"x").unwrap();
    std::fs::write(dir.join("ledger.json"), b"x").unwrap();
    let state = Root {
        spelled: dir.to_string_lossy().into_owned(),
        physical: physicalize(&dir),
    };
    let arm = |cmd: &str| config_bash_arm(&norm(cmd), "", &[], &state, "");
    // The offending invocation is the second of two: the first reads an
    // existing store, the second would create one at the root.
    let r = arm(&format!(
        "sqlite3 {} \".tables\"; sqlite3 {} \".tables\"",
        dir.join("agents/events.db").display(),
        dir.join("events.db").display()
    ));
    let Sec::Warn(text) = r else {
        panic!("a second-invocation open must warn");
    };
    assert!(text.contains("top-level entry"), "refusal text: {text}");
    assert!(text.contains("-readonly"), "refusal text: {text}");
    // The -readonly form, :memory:, and an existing db/ store stay
    // allowed; a read of an existing top-level file too.
    assert!(matches!(
        arm(&format!(
            "sqlite3 -readonly {} .tables",
            dir.join("events.db").display()
        )),
        Sec::Allow
    ));
    assert!(matches!(
        arm(&format!(
            "sqlite3 {} .tables",
            dir.join("db/events.db").display()
        )),
        Sec::Allow
    ));
    assert!(matches!(arm("sqlite3 :memory: 'select 1'"), Sec::Allow));
    // An option that consumes a value does not hide the real filename:
    // every operand of the invocation is judged.
    assert!(matches!(
        arm(&format!(
            "sqlite3 -cmd '.tables' {}",
            dir.join("events.db").display()
        )),
        Sec::Warn(_)
    ));
    assert!(
        matches!(
            arm(&format!("sqlite3 {}", dir.join("ledger.json").display())),
            Sec::Allow
        ),
        "an existing top-level file reads lawfully"
    );
    // Two redirects: the second one is the offender (the families loop
    // is per-match now, not first-match).
    let r2 = arm(&format!(
        "echo a > {}; echo b > {}",
        dir.join("db/x").display(),
        dir.join("junk.out").display()
    ));
    assert!(matches!(r2, Sec::Warn(_)), "a second redirect must warn");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_env_prefix_does_not_change_what_the_regen_runs() {
    // A compiled binary renders from the data baked into its own build, so
    // the guard has to tell the difference from a regen that runs a repo
    // script. The env prefix names a variable, not a program.
    assert!(regen_needs_build(
        "FNO_REGEN_GENERATED_COPIES=1 cargo build --manifest-path crates/fno-agent/Cargo.toml"
    ));
    assert!(regen_needs_build(
        "HELP_ROUTING_BLESS=1 cargo test -p fno-agent help_router"
    ));
    assert!(regen_needs_build("fno doctor schema --markdown --write"));
    assert!(regen_needs_build(
        "crates/fno-agent/target/debug/fno-agent harness-matrix --write"
    ));
    assert!(!regen_needs_build("python3 scripts/sync-codex-agents.py"));
    assert!(!regen_needs_build(
        "bash scripts/ci/regen-config-schema-goldens.sh"
    ));
}

#[test]
fn a_compiled_binary_regen_names_the_build_it_needs() {
    let root = repo_root();
    let judge = generated_judge(&root);
    // The config guide renders from the schema compiled into the front door,
    // so an installed fno writes the previous revision's bytes over it.
    for cmd in [
        "python3 -c \"open('docs/configuration-guide.md','w').write('x')\"",
        "python3 -c \"open('docs/config.example.toml','w').write('x')\"",
    ] {
        match judge(cmd) {
            Sec::Block(reason) => {
                assert!(reason.contains("compiled binary"), "{cmd}: {reason}");
                assert!(reason.contains("previous revision"), "{cmd}: {reason}");
            }
            _ => panic!("must refuse: {cmd}"),
        }
    }
    // A worker barred from cargo is told how to apply the CI patch.
    for (cmd, workflow) in [
        (
            "python3 -c \"open('docs/architecture/help-routing.md','w').write('x')\"",
            "docs-regen",
        ),
        (
            "python3 -c \"open('docs/loops.md','w').write('x')\"",
            "docs-regen",
        ),
        (
            "python3 -c \"open('docs/harnesses/capability-matrix.md','w').write('x')\"",
            "docs-regen",
        ),
        (
            "python3 -c \"open('docs/configuration-guide.md','w').write('x')\"",
            "docs-regen",
        ),
        (
            "python3 -c \"open('crates/fno-proto/schema/ts/x.ts','w').write('x')\"",
            "wire-regen",
        ),
    ] {
        match judge(cmd) {
            Sec::Block(reason) => {
                assert!(
                    reason.contains(&format!("the {workflow} workflow")),
                    "{cmd}: {reason}"
                );
                assert!(
                    reason.contains("prints a command to apply a patch"),
                    "{reason}"
                );
                assert!(reason.contains("commit and push"), "{reason}");
            }
            _ => panic!("must refuse: {cmd}"),
        }
    }
    // A repo-script regen needs no build, so the note stays off it.
    let script = "python3 -c \"open('docs/reference/otel-schema.md','w').write('x')\"";
    match judge(script) {
        Sec::Block(reason) => assert!(!reason.contains("compiled binary"), "{reason}"),
        _ => panic!("must refuse: {script}"),
    }
    // The plain-copy twins keep their build-free helper and take no note.
    let twin = "python3 -c \"open('crates/fno/src/glob.rs','w').write('x')\"";
    match judge(twin) {
        Sec::Block(reason) => {
            assert!(reason.contains("Without a build"), "{reason}");
            assert!(!reason.contains("compiled binary"), "{reason}");
        }
        _ => panic!("must refuse: {twin}"),
    }
}

#[test]
fn only_the_whole_regen_command_passes_the_generated_guard() {
    let regen = "cargo run --bin x -- table > docs/loops.md";
    assert!(runs_the_regen(&format!(" {regen}\n"), regen));
    assert!(!runs_the_regen(&format!("{regen}; rm -rf docs"), regen));
    assert!(!runs_the_regen("echo hand edit > docs/loops.md", regen));
}

#[test]
fn script_regen_that_runs_fno_carries_the_build_note() {
    let dir = synthetic_repo();
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(
        dir.join("scripts/uses-fno.sh"),
        "#!/usr/bin/env bash\n# fno is in a comment\ncapture a 0 fno doctor schema\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("scripts/plain.sh"),
        "#!/usr/bin/env bash\nsed -e s/a/b/ in\n",
    )
    .unwrap();
    let root = dir.to_string_lossy().into_owned();
    assert!(script_regen_runs_fno(&root, "bash scripts/uses-fno.sh"));
    assert!(!script_regen_runs_fno(&root, "bash scripts/plain.sh"));
    assert!(!script_regen_runs_fno(&root, "bash scripts/missing.sh"));
    assert!(!script_regen_runs_fno(&root, "make gen"));
    let rows = vec![(
        "docs/g.txt".to_string(),
        "docs/g".to_string(),
        "src".to_string(),
        "bash scripts/uses-fno.sh".to_string(),
    )];
    let reason = manifest_row_reason(&root, "docs/g.txt", "echo x", Some(&rows))
        .flatten()
        .expect("a hand edit refuses");
    assert!(reason.contains("`fno` on PATH"), "{reason}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn installed_stage_under_install_prefix_is_refused() {
    let path = std::env::temp_dir()
        .join("fno-state/install/plugin-stage/fno/hooks/stop.sh")
        .to_string_lossy()
        .into_owned();
    let reason = generated_target(&path, "", "", &mut CallCache::default())
        .expect("installed stage edits refuse");
    assert!(reason.contains("installed plugin copy"), "{reason}");
    assert!(reason.contains("hooks/stop.sh"), "{reason}");
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/fno-agent sits two levels under the repo root")
        .to_path_buf()
}

fn generated_judge(root: &Path) -> impl Fn(&str) -> Sec + '_ {
    let root_s = root.to_string_lossy().into_owned();
    move |cmd: &str| {
        let p = Payload {
            raw: String::new(),
            tool: "Bash".to_string(),
            file_path: String::new(),
            command: cmd.to_string(),
            cwd: root_s.clone(),
            session_id: String::new(),
            fp_norm: norm(""),
            cmd_norm: norm(cmd),
        };
        generated_section(&p, root)
    }
}

fn synthetic_repo() -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fno-gwg-repo-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(
        dir.join("generated-artifacts.tsv"),
        "docs/gen.md\tdocs/gen.src\tmake gen\n",
    )
    .unwrap();
    std::fs::write(dir.join("docs/gen.md"), "original\n").unwrap();
    let _ = std::process::Command::new("git")
        .args(["-C", dir.to_string_lossy().as_ref(), "init", "-q"])
        .status();
    dir
}

#[test]
fn interpreter_write_calls_refuse_and_reads_and_regens_pass() {
    let root = repo_root();
    let judge = generated_judge(&root);
    // Refuse arms: interpreter write calls pair the call with the path
    // operand, inline and through a heredoc body.
    for cmd in [
            "python3 -c \"open('docs/configuration-guide.md','w').write('x')\"",
            "python3 -c \"from pathlib import Path; Path('docs/configuration-guide.md').write_text('x')\"",
            "node -e \"require('fs').writeFileSync('docs/configuration-guide.md','x')\"",
            "python3 -c \"open(f'docs/configuration-guide.md','w').write('x')\"",
            "python3 - <<'EOF'\nopen('docs/configuration-guide.md','w').write('x')\nEOF",
        ] {
            match judge(cmd) {
                Sec::Block(reason) => {
                    assert!(
                        reason.contains("crates/fno/config_schema.json"),
                        "{cmd}: {reason}"
                    );
                    assert!(
                        reason.contains("fno doctor schema --markdown --write"),
                        "{cmd}: {reason}"
                    );
                }
                _ => panic!("must refuse: {cmd}"),
            }
        }
    // Admit arms: a read, a bare mention, command text that merely carries
    // a write-call literal with no interpreter running, the row regen, and
    // a regen that redirects into its own target.
    for cmd in [
            "python3 -c \"print(open('docs/configuration-guide.md').read())\"",
            "echo docs/configuration-guide.md",
            "rg generated docs/configuration-guide.md",
            "rg \"open('docs/configuration-guide.md', 'w')\" scripts/x.py",
            "bash -c \"echo open('docs/configuration-guide.md','w')\"",
            "fno doctor schema --markdown --write",
            "cargo run --manifest-path crates/fno-agent/Cargo.toml --bin fno-agent -- loops table --markdown > docs/loops.md",
        ] {
            assert!(matches!(judge(cmd), Sec::Allow), "must allow: {cmd}");
        }
}

#[test]
fn invoked_script_contents_join_the_scan_and_chained_regens_refuse() {
    let repo = synthetic_repo();
    let judge = generated_judge(&repo);
    // A repo script whose body writes the copy through open() is judged
    // on its contents.
    let tools = repo.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let script = tools.join("gen.py");
    std::fs::write(&script, "open('docs/gen.md','w').write('x')\n").unwrap();
    match judge("python3 tools/gen.py") {
        Sec::Block(reason) => {
            assert!(reason.contains("docs/gen.src"), "{reason}");
            assert!(reason.contains("make gen"), "{reason}");
        }
        _ => panic!("script contents must refuse"),
    }
    std::fs::write(tools.join("regen.sh"), "echo x > docs/gen.md\n").unwrap();
    assert!(matches!(judge("bash tools/regen.sh"), Sec::Block(_)));
    let patch = |path: &str| {
        let command = format!(
            "*** Begin Patch\n*** Update File: {path}\n@@\n+run: bash tools/regen.sh\n*** End Patch"
        );
        let p = Payload {
            raw: String::new(),
            tool: "apply_patch".into(),
            file_path: String::new(),
            command: command.clone(),
            cwd: repo.to_string_lossy().into_owned(),
            session_id: String::new(),
            fp_norm: String::new(),
            cmd_norm: norm(&command),
        };
        generated_section(&p, &repo)
    };
    assert!(matches!(
        patch(".github/workflows/docs-regen.yml"),
        Sec::Allow
    ));
    assert!(matches!(patch("docs/gen.md"), Sec::Block(_)));
    // A read by an inline script and a bare mention stay allowed.
    assert!(matches!(
        judge("python3 -c \"print(open('docs/gen.md').read())\""),
        Sec::Allow
    ));
    assert!(matches!(judge("echo docs/gen.md"), Sec::Allow));
    // The row regen passes; the same regen chained behind a write does
    // not: runs_the_regen stays whole-command equality.
    assert!(matches!(judge("make gen"), Sec::Allow));
    match judge("make gen; echo x > docs/gen.md") {
        Sec::Block(reason) => assert!(reason.contains("make gen"), "{reason}"),
        _ => panic!("a chained regen must refuse"),
    }
    // An absolute path into a second repo refuses with the payload cwd at
    // the first repo's root: the toplevel comes from each target.
    let repo_b = synthetic_repo();
    let abs_b = repo_b.join("docs/gen.md").to_string_lossy().into_owned();
    let cross = format!("python3 -c \"open('{abs_b}','w').write('x')\"");
    match judge(&cross) {
        Sec::Block(reason) => assert!(reason.contains("docs/gen.src"), "{reason}"),
        _ => panic!("a cross-repo absolute write must refuse"),
    }
    let _ = std::fs::remove_dir_all(&repo_b);
    // A bundle copy named by absolute path refuses.
    let bundle = repo_root()
        .join("skills/blueprint/scripts/validate-plan.sh")
        .to_string_lossy()
        .into_owned();
    let bundled = format!("python3 -c \"open('{bundle}','w').write('x')\"");
    match judge(&bundled) {
        Sec::Block(reason) => assert!(reason.contains("bundled copy"), "{reason}"),
        _ => panic!("an absolute bundle write must refuse"),
    }
    let _ = std::fs::remove_dir_all(&repo);
    // The sanctioned no-build helper is skipped, since writing every row
    // is its purpose.
    let root = repo_root();
    let real = generated_judge(&root);
    assert!(matches!(
        real("python3 scripts/regen-generated-copies.py"),
        Sec::Allow
    ));
    // The bundle regen stays lawful.
    assert!(matches!(
        real("bash scripts/generate-skill-bundles.sh"),
        Sec::Allow
    ));
}

fn bash_payload(command: &str) -> Payload {
    Payload {
        raw: command.to_string(),
        tool: "Bash".to_string(),
        file_path: String::new(),
        command: command.to_string(),
        cwd: String::new(),
        session_id: String::new(),
        fp_norm: String::new(),
        cmd_norm: norm(&command.replace("\\\n", " ").replace('\n', " ; ")),
    }
}

#[test]
fn interpreter_writes_to_state_and_config_files_are_seen_and_reads_pass() {
    let cwd = Path::new("/");
    for cmd in [
        "python3 -c \"open('/Users/x/.fno/graph.db','w').write('x')\"",
        "node -e \"require('fs').writeFileSync('/Users/x/.fno/graph.json','x')\"",
        "python3 - <<'EOF'\nopen('/Users/x/.fno/spaces/s/worktrees/w/target-state.md','w').write('x')\nEOF",
    ] {
        assert!(
            matches!(graph_section(&bash_payload(cmd), cwd), Sec::Block(_)),
            "must refuse: {cmd}"
        );
    }
    let cfg = "python3 -c \"open('/Users/x/.fno/config.toml','w').write('x')\"";
    assert!(matches!(
        graph_section(&bash_payload(cfg), cwd),
        Sec::Warn(_)
    ));
    for cmd in [
        "python3 -c \"print(open('/Users/x/.fno/graph.db').read())\"",
        "rg \"open('/Users/x/.fno/graph.db', 'w')\" scripts/x.py",
        "echo /Users/x/.fno/graph.db",
    ] {
        assert!(
            matches!(graph_section(&bash_payload(cmd), cwd), Sec::Allow),
            "must allow: {cmd}"
        );
    }
}

#[test]
fn a_copy_never_pairs_with_a_protected_path_in_another_clause() {
    let cwd = Path::new("/");
    for cmd in [
        "cp plan.md plan.bak\nsqlite3 -readonly ~/.fno/graph.db .tables",
        "cp plan.md plan.bak; cat ~/.fno/graph.db",
    ] {
        assert!(
            matches!(graph_section(&bash_payload(cmd), cwd), Sec::Allow),
            "must allow: {cmd}"
        );
    }
    for cmd in [
        "cp plan.md ~/.fno/graph.db",
        "cp plan.md ~/.fno/db/graph.db-wal",
        "echo x > $HOME/.fno/db/graph.json",
        "cp -f a \\\n ~/.fno/graph.db",
        "echo hi; cp plan.md ~/.fno/graph.db",
    ] {
        assert!(
            matches!(graph_section(&bash_payload(cmd), cwd), Sec::Block(_)),
            "must refuse: {cmd}"
        );
    }
}
