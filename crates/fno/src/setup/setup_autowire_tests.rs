//! Tests for `fno config setup auto-wire`. One declaration on purpose:
//! the suite is shrink-only (test-delta cap 1), so every pure contract this
//! module owes - classify strictness, summary wording, receipt parsing, and
//! the manifest-first wiring order - asserts inside the single fn. Anything
//! that shells to a real harness CLI belongs to a manual pass.

use std::ffi::OsString;

use crate::setup_autowire::*;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

#[test]
fn auto_wire_pure_contracts_hold() {
    // agy gets the staged entries, never the release tree itself.
    let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
    let record = |argv: &[&str]| {
        calls
            .borrow_mut()
            .push(argv.iter().map(|a| a.to_string()).collect());
        Ok(String::new())
    };
    let tree = std::path::Path::new("/no/such/release");
    agy_import(Some(tree), "Stop hook installed".into(), &record);
    let seen = calls.borrow();
    assert!(seen
        .first()
        .is_some_and(|c| c.contains(&"/no/such/release/skills".to_string())));
    let import = seen.get(1).map(|c| c.join(" ")).unwrap_or_default();
    assert!(import.starts_with("agy plugin install ") && import.ends_with("footnote"));
    // classify claims exactly one argv and forwards its neighbors.
    assert_eq!(classify(&os(&["config", "setup", "auto-wire"])), Some(()));
    assert_eq!(classify(&os(&["config", "setup"])), None);
    assert_eq!(classify(&os(&["config", "setup", "wizard"])), None);
    assert_eq!(
        classify(&os(&["config", "setup", "auto-wire", "--json"])),
        None
    );
    assert_eq!(classify(&os(&["mux", "ls"])), None);
    assert_eq!(classify(&os(&["config", "get"])), None);

    // Summary lines carry the wizard's wording, note or no note.
    assert_eq!(
        outcome_line("Claude Code", &Outcome::Installed(String::new())),
        "  Claude Code: installed"
    );
    assert_eq!(
        outcome_line("pi", &Outcome::Failed("no door".into())),
        "  pi: FAILED (no door)"
    );
    // A failure detail of warnings then the error renders as one line: the
    // exit status plus the last line, never the warning wall, and never the
    // command echo (a wrapped argv alone fills the cap).
    assert_eq!(
        outcome_line(
            "OpenCode",
            &Outcome::Failed(
                "`sh -c \"$@\" sh env X=/a/b fno-agent x` exited 1: warn a\nwarn b\n\nboom: no config\n"
                    .into()
            )
        ),
        "  OpenCode: FAILED (exited 1: boom: no config)"
    );
    assert_eq!(one_line("`a b` exited 2: nope"), "exited 2: nope");
    assert_eq!(one_line(&"x".repeat(300)).chars().count(), 243);
    assert_eq!(
        claude_fno_version(
            r#"[{"id": "fno@fno-dev", "version": "9"}, {"id": "fno@fno", "version": "0.4.5"}]"#
        ),
        Some("0.4.5".into())
    );
    assert_eq!(claude_fno_version(r#"[{"id": "fno@skills-dir"}]"#), None);
    assert_eq!(
        outcome_line(
            "Codex CLI",
            &Outcome::Already("fno@fno 0.4.0; start a new Codex session".into())
        ),
        "  Codex CLI: already installed (fno@fno 0.4.0; start a new Codex session)"
    );
    assert_eq!(
        outcome_line(
            "Antigravity CLI",
            &Outcome::Manual("adapter ships in the plugin".into())
        ),
        "  Antigravity CLI: needs a manual finish - adapter ships in the plugin"
    );

    // claude plugin-list rows decide installed; garbage reads as absent.
    assert!(claude_list_has_fno(r#"[{"id": "fno@fno"}, {"id": "x@y"}]"#));
    // An install from before the marketplace rename still counts.
    assert!(claude_list_has_fno(r#"[{"id": "fno@footnote"}]"#));
    assert!(claude_list_has_fno(r#"[{"id": "fno@skills-dir"}]"#));
    assert!(!claude_list_has_fno(r#"[{"id": "x@footnote"}]"#));
    assert!(!claude_list_has_fno("not json"));
    assert!(!claude_list_has_fno("[]"));

    // The skills-dir manifest answers before any spawn.
    let home = std::env::temp_dir().join(format!("fno-autowire-{}", std::process::id()));
    let dest = home.join(".claude").join("skills").join(SKILLS_DROP);
    std::fs::create_dir_all(dest.join(".claude-plugin")).unwrap();
    std::fs::write(dest.join(".claude-plugin").join("plugin.json"), "{}").unwrap();
    assert_eq!(
        claude_wire(&home, "0.0.19", &|argv| {
            let _ = argv;
            Err("spawned during test".into())
        }),
        Outcome::Already("skills-dir".into())
    );
    // A refused marketplace falls back to the skills-dir clone. Drop the
    // manifest first: the block above planted it, and it short-circuits.
    std::fs::remove_dir_all(&dest).ok();
    let run = |argv: &[&str]| {
        if argv.contains(&"clone") {
            Ok(String::new())
        } else {
            Err("claude plugin: boom".into())
        }
    };
    assert_eq!(
        claude_wire(&home, "0.0.19", &run),
        Outcome::Installed("skills-dir; no `claude plugin update`".into())
    );
    // A transient marketplace-add failure recovers on its one retry: the
    // preferred path still installs clean, with no failure to report.
    let retries = std::cell::RefCell::new(0usize);
    let recovers = |argv: &[&str]| {
        if argv.contains(&"marketplace") {
            *retries.borrow_mut() += 1;
            if *retries.borrow() == 1 {
                Err("marketplace: boom".into())
            } else {
                Ok(String::new())
            }
        } else {
            Ok(String::new())
        }
    };
    assert_eq!(
        claude_wire(&home, "0.0.19", &recovers),
        Outcome::Installed(String::new())
    );
    assert_eq!(*retries.borrow(), 2);
    // A step that still fails after its retry falls back to skills-dir, and
    // the note names the failed step, its error, and the finishing command -
    // never a silent "Installed" that hides the degraded path.
    let stuck_install = |argv: &[&str]| {
        if argv.contains(&"clone") {
            Ok(String::new())
        } else if argv.contains(&"install") {
            Err("`claude plugin install fno@fno` exited 1: network unreachable".into())
        } else {
            Ok(String::new())
        }
    };
    assert!(matches!(
        claude_wire(&home, "0.0.19", &stuck_install),
        Outcome::Installed(note)
            if note.contains("network unreachable")
                && note.contains("finish it yourself")
                && note.contains("claude plugin install fno@fno")
    ));
    // A listed fno@fno at another version is stale: the leg refreshes the
    // catalog, updates, and re-reads. A matching version changes nothing,
    // and an update that leaves the old version fails naming the fix.
    let listed = std::cell::Cell::new("0.4.5");
    let calls = std::cell::RefCell::new(Vec::<String>::new());
    let upgrading = |argv: &[&str]| {
        calls.borrow_mut().push(argv.join(" "));
        match argv {
            [_, _, "list", "--json"] => Ok(format!(
                r#"[{{"id": "fno@fno", "version": "{}"}}]"#,
                listed.get()
            )),
            [_, _, "update", "fno@fno"] => {
                listed.set("0.0.19");
                Ok(String::new())
            }
            _ => Ok(String::new()),
        }
    };
    assert_eq!(
        claude_wire(&home, "0.0.19", &upgrading),
        Outcome::Installed("upgraded 0.4.5 -> 0.0.19; restart Claude Code".into())
    );
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "claude plugin list --json",
            "claude plugin marketplace update fno",
            "claude plugin update fno@fno",
            "claude plugin list --json"
        ]
    );
    assert_eq!(
        claude_wire(&home, "0.0.19", &upgrading),
        Outcome::Already(String::new())
    );
    listed.set("0.4.5");
    let stuck = |argv: &[&str]| match argv {
        [_, _, "list", "--json"] => Ok(r#"[{"id": "fno@fno", "version": "0.4.5"}]"#.to_string()),
        _ => Ok(String::new()),
    };
    assert!(matches!(
        claude_wire(&home, "0.0.19", &stuck),
        Outcome::Failed(m) if m.contains("still 0.4.5") && m.contains("claude plugin update fno@fno")
    ));
    // An rc program installs from its own catalog, `fno-rc`, at its own tag.
    // `fno@fno` goes off only after `fno@fno-rc` installed, so one plugin is
    // on at every end state, and the public `fno` entry is never touched.
    let calls = std::cell::RefCell::new(Vec::<String>::new());
    let rows = std::cell::Cell::new(r#"[{"id": "fno@fno", "version": "0.0.25"}]"#);
    let broken = std::cell::Cell::new("");
    let claude = |argv: &[&str]| {
        let line = argv.join(" ");
        calls.borrow_mut().push(line.clone());
        if argv.contains(&"list") {
            Ok(rows.get().to_string())
        } else if !broken.get().is_empty() && line.contains(broken.get()) {
            Err("boom".to_string())
        } else {
            Ok(String::new())
        }
    };
    let add = "claude plugin marketplace add fnodotdev/fno#v0.0.26rc1 --sparse .claude-plugin plugin-dist";
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Installed(note) if note.contains("fno@fno-rc")
    ));
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "claude plugin list --json",
            add,
            "claude plugin install fno@fno-rc",
            "claude plugin disable fno@fno"
        ]
    );
    // A failed install leaves the stable plugin on and the candidate out.
    calls.borrow_mut().clear();
    broken.set("install fno@fno-rc");
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Failed(m) if m.contains("fno@fno is on")
    ));
    assert!(calls
        .borrow()
        .iter()
        .any(|c| c == "claude plugin enable fno@fno"));
    assert!(!calls.borrow().iter().any(|c| c.contains("disable fno@fno")));
    broken.set("");
    // A failed add never turns on a stable plugin the person turned off.
    calls.borrow_mut().clear();
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.25", "enabled": false}]"#);
    broken.set("install fno@fno-rc");
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Failed(m) if m.contains("as you set it")
    ));
    assert!(!calls
        .borrow()
        .iter()
        .any(|c| c == "claude plugin enable fno@fno"));
    broken.set("");
    // An installed candidate the person turned off stays off.
    calls.borrow_mut().clear();
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.25", "enabled": false}, {"id": "fno@fno-rc", "version": "0.0.26rc1", "enabled": false}]"#);
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Manual(m) if m.contains("claude plugin enable fno@fno-rc")
    ));
    assert_eq!(calls.borrow().as_slice(), ["claude plugin list --json"]);
    // A candidate that will not turn on leaves the stable plugin on.
    calls.borrow_mut().clear();
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.25"}, {"id": "fno@fno-rc", "version": "0.0.26rc1", "enabled": false}]"#);
    broken.set("plugin enable fno@fno-rc");
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Failed(m) if m.contains("fno@fno stays on")
    ));
    assert!(!calls.borrow().iter().any(|c| c.contains("disable")));
    broken.set("");
    // A stable plugin that will not turn on keeps the candidate and the record.
    let record = home.join(".fno/install/claude-stable-off");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, "").unwrap();
    calls.borrow_mut().clear();
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.26", "enabled": false}, {"id": "fno@fno-rc", "version": "0.0.26rc1"}]"#);
    broken.set("plugin enable fno@fno");
    assert!(matches!(
        claude_wire(&home, "0.0.26", &claude),
        Outcome::Failed(m) if m.contains("the candidate stays")
    ));
    assert!(!calls.borrow().iter().any(|c| c.contains("remove")));
    assert!(record.exists());
    std::fs::remove_file(&record).unwrap();
    broken.set("");
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.25"}]"#);
    // Replacing an older candidate: a failed add puts the older one back.
    let known = home.join(".claude/plugins/known_marketplaces.json");
    std::fs::create_dir_all(known.parent().unwrap()).unwrap();
    std::fs::write(&known, r#"{"fno-rc": {"source": {"ref": "v0.0.26rc1"}}}"#).unwrap();
    rows.set(r#"[{"id": "fno@fno-rc", "version": "0.0.26rc1"}]"#);
    calls.borrow_mut().clear();
    broken.set("#v0.0.26rc2");
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.2", &claude),
        Outcome::Failed(m) if m.contains("v0.0.26rc1 is back")
    ));
    assert!(calls.borrow().ends_with(&[
        add.to_string(),
        "claude plugin install fno@fno-rc".to_string()
    ]));
    broken.set("");
    rows.set(r#"[{"id": "fno@fno", "version": "0.0.25"}]"#);
    // A ref a person set by hand stays, and the message names it.
    std::fs::write(&known, r#"{"fno-rc": {"source": {"source": "github", "repo": "fnodotdev/fno", "ref": "my-branch"}}}"#).unwrap();
    calls.borrow_mut().clear();
    assert!(matches!(
        claude_wire(&home, "0.0.26-rc.1", &claude),
        Outcome::Manual(m) if m.contains("my-branch")
    ));
    assert_eq!(calls.borrow().as_slice(), ["claude plugin list --json"]);
    // A stable program leaves the candidate: the stable plugin first, then
    // the candidate catalog goes. It turns `fno@fno` on because fno's own
    // record says fno turned it off.
    std::fs::create_dir_all(home.join(".fno/install")).unwrap();
    std::fs::write(home.join(".fno/install/claude-stable-off"), "").unwrap();
    std::fs::write(&known, r#"{"fno-rc": {"source": {"ref": "v0.0.26rc1"}}}"#).unwrap();
    rows.set(r#"[{"id": "fno@fno-rc", "version": "0.0.26rc1"}]"#);
    calls.borrow_mut().clear();
    assert!(matches!(
        claude_wire(&home, "0.0.26", &claude),
        Outcome::Installed(note) if note.contains("left the candidate")
    ));
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "claude plugin list --json",
            "claude plugin marketplace add fnodotdev/fno",
            "claude plugin install fno@fno",
            "claude plugin enable fno@fno",
            "claude plugin marketplace remove fno-rc"
        ]
    );
    std::fs::remove_dir_all(&home).ok();

    // The gemini and opencode legs install from the tree the Claude leg left:
    // the registry row names it, a row whose path is gone reads absent, and
    // the skills-dir drop answers when the registry holds nothing.
    let tree_home = std::env::temp_dir().join(format!("fno-autowire-tree-{}", std::process::id()));
    let cached = tree_home.join(".claude/plugins/cache/fno/fno/0.0.18");
    std::fs::create_dir_all(cached.join(".claude-plugin")).unwrap();
    std::fs::write(cached.join(".claude-plugin/plugin.json"), "{}").unwrap();
    assert_eq!(claude_tree(&tree_home), None);
    let registry = tree_home.join(".claude/plugins/installed_plugins.json");
    let rows = |path: &std::path::Path| {
        format!(
            r#"{{"plugins": {{"x@y": [{{"installPath": "/elsewhere"}}], "fno@fno": [{{"installPath": "/gone"}}, {{"installPath": "{}"}}]}}}}"#,
            path.display()
        )
    };
    std::fs::write(&registry, rows(&cached)).unwrap();
    assert_eq!(claude_tree(&tree_home), Some(cached.clone()));
    // A candidate reads its own row, and that row only.
    assert_eq!(claude_tree_for(&tree_home, "0.0.26-rc.1"), None);
    std::fs::write(&registry, rows(&cached).replace("fno@fno", "fno@fno-rc")).unwrap();
    assert_eq!(
        claude_tree_for(&tree_home, "0.0.26-rc.1"),
        Some(cached.clone())
    );
    std::fs::write(&registry, rows(std::path::Path::new("/gone"))).unwrap();
    assert_eq!(claude_tree(&tree_home), None);
    let drop = tree_home.join(".claude/skills").join(SKILLS_DROP);
    std::fs::create_dir_all(drop.join(".claude-plugin")).unwrap();
    std::fs::write(drop.join(".claude-plugin/plugin.json"), "{}").unwrap();
    assert_eq!(claude_tree(&tree_home), Some(drop));
    // With a tree, gemini installs by --path and opencode gets the plugin-root
    // hint; without one, gemini keeps the URL and opencode takes no hint.
    let seen = std::cell::RefCell::new(Vec::<String>::new());
    let record = |argv: &[&str]| {
        seen.borrow_mut().push(argv.join(" "));
        Err("recorded".to_string())
    };
    let tree = std::path::Path::new("/t");
    std::fs::create_dir_all(&tree_home).unwrap();
    std::fs::write(tree_home.join("gemini-extension.json"), "{}").unwrap();
    gemini_wire(Some(tree_home.as_path()), &record);
    gemini_wire(Some(tree), &record);
    opencode_wire(std::path::Path::new("fno-agent"), Some(tree), &record);
    opencode_wire(std::path::Path::new("fno-agent"), None, &record);
    let seen = seen.into_inner();
    let at = |i: usize, f: &dyn Fn(&str) -> bool| seen.get(i).is_some_and(|row| f(row));
    assert!(at(1, &|r| r.ends_with(&format!(
        "--path \"$1\" sh {}",
        tree_home.display()
    ))));
    assert!(at(3, &|r| r.ends_with("https://github.com/fnodotdev/fno")));
    // The install rides a wrapper that reads the door's exit 3 (partial: the
    // person's edited files kept) as success, so the receipt decides.
    let wrap = "sh -c \"$@\"; s=$?; [ \"$s\" -eq 3 ] && exit 0; exit \"$s\" sh ";
    assert!(at(5, &|r| r.starts_with(&format!(
        "{wrap}env CLAUDE_PLUGIN_ROOT=/t fno-agent plugin-install --json opencode"
    ))));
    assert!(at(7, &|r| r.starts_with(&format!(
        "{wrap}fno-agent plugin-install --json opencode"
    ))));
    std::fs::remove_dir_all(&tree_home).ok();

    // The footnote receipt line names the link; a failed install stays failed.
    let linked =
        |_: &[&str]| Ok("plugin install footnote: linked L -> S; local checkout C\n".into());
    assert_eq!(
        footnote_wire(std::path::Path::new("fno-agent"), &linked),
        Outcome::Installed("linked L -> S; local checkout C".into())
    );
    let refused = |_: &[&str]| Err("refused: L is not a symlink".into());
    assert_eq!(
        footnote_wire(std::path::Path::new("fno-agent"), &refused),
        Outcome::Failed("refused: L is not a symlink".into())
    );

    // The codex receipt maps status to outcome; non-JSON reads failed.
    assert_eq!(
        parse_codex_receipt(r#"{"status": "installed", "note": "n1"}"#),
        Outcome::Installed("n1".into())
    );
    // A success that prints the hook-trust line ahead of its receipt is
    // still a success: the receipt is the last JSON-object line.
    assert_eq!(
        parse_codex_receipt(
            "codex hook trust: ok (3 fno hooks trusted)\n{\"status\": \"installed\", \"note\": \"n2\"}\n"
        ),
        Outcome::Installed("n2".into())
    );
    assert_eq!(
        parse_codex_receipt(r#"{"status": "already-installed"}"#),
        Outcome::Already(String::new())
    );
    assert_eq!(
        parse_codex_receipt(r#"{"status": "failed", "note": "channel: x"}"#),
        Outcome::Failed("channel: x".into())
    );
    assert_eq!(
        parse_codex_receipt("not json"),
        Outcome::Failed("unreadable receipt from the codex arm".into())
    );
    // Setup names the hooks it approved, and claims nothing it did not do.
    let line = codex_hooks_line(&Outcome::Installed("fno@fno 0.4.0".into())).unwrap();
    assert!(line.contains("approved its own hooks in Codex"), "{line}");
    assert!(line.contains("`trusted_hash` lines"), "{line}");
    let refused = "codex hook trust FAILED: Codex refuses 2 of 42 fno hooks";
    assert_eq!(codex_hooks_line(&Outcome::Already(refused.into())), None);
    assert_eq!(codex_hooks_line(&Outcome::Failed("no codex".into())), None);

    // The opencode receipt decides by status, note rendered either way.
    assert_eq!(
        parse_opencode_receipt(
            r#"{"status": "installed", "written": 3, "version": "0.4.0", "config_dir": "/cfg"}"#
        ),
        Outcome::Installed("3 file(s) (footnote 0.4.0) -> /cfg".into())
    );
    assert_eq!(
        parse_opencode_receipt(r#"{"status": "failed"}"#),
        Outcome::Failed("0 file(s) (footnote ?) -> ?".into())
    );

    // A CLI-only install (the release tarball ships binaries only) carries
    // no plugin tree: the pi wire materializes the embedded copy into the
    // install assets, and a tree copy still wins when one exists.
    let pi_root = std::env::temp_dir().join(format!("fno-autowire-pi-{}", std::process::id()));
    let asset = pi_root.join("install/assets/pi/footnote.ts");
    let treeless = std::path::Path::new("/nonexistent/fno-pi-tree/footnote.ts");
    assert_eq!(pi_extension_src_at(treeless, &asset), Some(asset.clone()));
    assert_eq!(
        std::fs::read(&asset).unwrap(),
        PI_EXTENSION_EMBEDDED.as_bytes()
    );
    // A stale asset copy refreshes to the shipped bytes.
    std::fs::write(&asset, "// stale\n").unwrap();
    assert_eq!(pi_extension_src_at(treeless, &asset), Some(asset.clone()));
    assert_eq!(
        std::fs::read(&asset).unwrap(),
        PI_EXTENSION_EMBEDDED.as_bytes()
    );
    // An unwritable asset home keeps the failure honest rather than guessing.
    std::fs::write(pi_root.join("file"), "x").unwrap();
    assert_eq!(
        pi_extension_src_at(treeless, &pi_root.join("file").join("footnote.ts")),
        None
    );
    std::fs::remove_dir_all(&pi_root).ok();
    // The plugin tree keeps precedence over the materialized copy.
    let tree = pi_root.join("tree").join("footnote.ts");
    std::fs::create_dir_all(tree.parent().unwrap()).unwrap();
    std::fs::write(&tree, "// tree\n").unwrap();
    assert_eq!(pi_extension_src_at(&tree, &asset), Some(tree.clone()));
    std::fs::remove_dir_all(&pi_root).ok();

    // The vendored copy stays byte-identical to the repo asset; the repo
    // file is the one edit source (the state-root TSV pattern).
    assert_eq!(
        PI_EXTENSION_EMBEDDED,
        include_str!("../../../../cli/src/fno/setup/assets/pi/footnote.ts")
    );

    // A codex run that outlives its cap names the command that finishes it.
    let wedged = |_: &[&str]| Err("timed out after 600s: /a/fno-agent plugin-install".to_string());
    assert_eq!(
        codex_wire(std::path::Path::new("fno-agent"), &wedged),
        Outcome::Failed(
            "timed out after 600s; finish it with `fno config plugin install codex --release`"
                .into()
        )
    );

    // The pi install carries the Claude leg's tree as the plugin-root hint,
    // and takes none when there is no tree.
    let pi_seen = std::cell::RefCell::new(Vec::<String>::new());
    let pi_record = |argv: &[&str]| {
        pi_seen.borrow_mut().push(argv.join(" "));
        Err("recorded".to_string())
    };
    let agents = std::path::Path::new("fno-agent");
    pi_wire(
        "pi",
        agents,
        Some("/e.ts"),
        Some(std::path::Path::new("/t")),
        &pi_record,
    );
    pi_wire("omp", agents, Some("/e.ts"), None, &pi_record);

    // An installed extension with unresolved skills installs again only when a
    // tree can resolve them.
    let no_skills = |argv: &[&str]| {
        if argv.contains(&"--status") {
            Ok(r#"{"installed":true,"skills":"unresolved: none"}"#.to_string())
        } else {
            Err("reinstalled".to_string())
        }
    };
    let tree = Some(std::path::Path::new("/t"));
    assert!(matches!(
        pi_wire("pi", agents, Some("/e.ts"), tree, &no_skills),
        Outcome::Failed(_)
    ));
    assert_eq!(
        pi_wire("pi", agents, Some("/e.ts"), None, &no_skills),
        Outcome::Already("skills: unresolved: none".into())
    );
    let pi_seen = pi_seen.into_inner();
    assert_eq!(
        pi_seen.get(1).map(String::as_str),
        Some("env CLAUDE_PLUGIN_ROOT=/t fno-agent plugin-install pi --extension-src /e.ts --json")
    );
    assert_eq!(
        pi_seen.get(3).map(String::as_str),
        Some("fno-agent plugin-install omp --extension-src /e.ts --json")
    );
}
