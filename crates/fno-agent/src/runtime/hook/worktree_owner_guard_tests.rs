use super::*;
use crate::claims::ClaimRecord;
use crate::state::RegistryEntry;

const OWNER: &str = "a0a0a0a0-0000-4000-8000-00000000000a";
const OTHER: &str = "b0b0b0b0-0000-4000-8000-00000000000b";
const NODE: &str = "x-owner-guard-fixture";

type Live = dyn Fn(&ClaimRecord, &str, &Path) -> Option<String>;
type Lineage = dyn Fn(&str) -> bool;

/// `<base>/repo/<node>` with a legacy in-tree manifest naming `owner`, or
/// none when `owner` is empty.
fn tree(owner: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("worktrees");
    let tree = base.join("repo").join(NODE);
    std::fs::create_dir_all(tree.join(".fno")).unwrap();
    if !owner.is_empty() {
        let manifest = format!("---\nharness: claude\nharness_session_id: {owner}\n---\n");
        std::fs::write(tree.join(".fno/target-state.md"), manifest).unwrap();
    }
    (dir, base, tree)
}

fn payload(tool: &str, cwd: &Path, input: serde_json::Value) -> Payload {
    serde_json::from_value(serde_json::json!({
        "tool_name": tool, "cwd": cwd, "session_id": OTHER, "tool_input": input,
    }))
    .unwrap()
}

fn live(_: &ClaimRecord, _: &str, _: &Path) -> Option<String> {
    Some("a claude process runs it".to_string())
}

fn dead(_: &ClaimRecord, _: &str, _: &Path) -> Option<String> {
    None
}

fn unrelated(_: &str) -> bool {
    false
}

fn no_registry() -> Option<Vec<RegistryEntry>> {
    Some(Vec::new())
}

/// The registry row the spawn door records for a worker.
fn row(name: &str, session: &str, cwd: &Path) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        harness_session_id: Some(session.to_string()).filter(|s| !s.is_empty()),
        cwd: cwd.to_string_lossy().into_owned(),
        ..Default::default()
    }
}

/// The brief `fno backlog join` writes into the tree before it spawns.
fn join_brief(tree: &Path, node: &str) {
    std::fs::create_dir_all(tree.join(".fno/join-briefs")).unwrap();
    std::fs::write(
        tree.join(format!(".fno/join-briefs/{node}.md")),
        "# brief\n",
    )
    .unwrap();
}

#[test]
fn a_write_into_a_live_owners_tree_is_refused_with_the_owner_and_handover() {
    let (_dir, base, tree) = tree(OWNER);
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
        registry: &no_registry,
    };
    let bases = || vec![base.clone()];
    let edit = payload(
        "Edit",
        Path::new("/"),
        serde_json::json!({"file_path": tree.join("src/new.rs")}),
    );
    let commit = payload(
        "Bash",
        Path::new("/"),
        serde_json::json!({"command": format!("cd {} && git add a && git commit -qm x", tree.display())}),
    );
    for call in [edit, commit] {
        let why = judge(&call, &bases, &probes).expect("refused");
        assert!(why.contains(OWNER), "{why}");
        assert!(
            why.contains(&format!("fno do target start {NODE}")),
            "{why}"
        );
    }
}

#[test]
fn the_owner_its_descendant_a_dead_owner_and_a_released_tree_all_write() {
    let (_dir, base, owned) = tree(OWNER);
    let target = owned.join("README.md");
    let descends = |owner: &str| owner == OWNER;
    let cases: [(&str, &Lineage, &Live); 3] = [
        (OWNER, &unrelated, &live),
        (OTHER, &descends, &live),
        (OTHER, &unrelated, &dead),
    ];
    for (me, descends_from, live) in cases {
        let probes = Probes {
            descends_from,
            live,
            registry: &no_registry,
        };
        assert_eq!(verdict(&target, &[base.clone()], me, &probes), None, "{me}");
    }
    let (_dir, base, released) = tree("");
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
        registry: &no_registry,
    };
    assert_eq!(verdict(&released.join("a"), &[base], OTHER, &probes), None);
}

#[test]
fn a_path_outside_every_base_never_reads_liveness() {
    let (_dir, _base, tree) = tree(OWNER);
    let probes = Probes {
        descends_from: &|_| panic!("lineage read outside the bases"),
        live: &|_, _, _| panic!("liveness read outside the bases"),
        registry: &|| panic!("registry read outside the bases"),
    };
    let elsewhere = tempfile::tempdir().unwrap();
    let bases = vec![elsewhere.path().to_path_buf()];
    assert_eq!(verdict(&tree.join("a"), &bases, OTHER, &probes), None);
}

#[test]
fn bash_commits_and_pushes_resolve_to_the_dir_they_run_in() {
    let cwd = Path::new("/w/here");
    for (command, dirs) in [
        ("cd sub && git add -A; fno do pr push", vec!["/w/here/sub"]),
        ("git -C /w/a -C b push origin HEAD", vec!["/w/a/b"]),
        ("git commit -C HEAD --amend", vec!["/w/here"]),
        ("git status && git log -1 && echo 'git commit'", vec![]),
    ] {
        let got = crate::hook::git_protection::commit_push_dirs(command, cwd);
        let want: Vec<PathBuf> = dirs.into_iter().map(PathBuf::from).collect();
        assert_eq!(got, want, "{command}");
    }
}

#[test]
fn lineage_follows_clear_and_fork_lines_through_sibling_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let line = |via: &str, id: &str| {
        format!(
            "{{\"type\":\"derived-from\",\"v\":1,\"sessions\":[{{\"type\":\"unknown\",\"id\":null,\"via\":\"launch\"}},{{\"type\":\"claude_code_session\",\"id\":\"{id}\",\"via\":\"{via}\"}}]}}\n"
        )
    };
    let me = dir.path().join("c.jsonl");
    std::fs::write(
        &me,
        format!("{{\"type\":\"user\"}}\n{}", line("clear", "b")),
    )
    .unwrap();
    std::fs::write(dir.path().join("b.jsonl"), line("fork", OWNER)).unwrap();
    assert_eq!(ancestors(&me), vec!["b".to_string()]);
    assert!(descends_from(&me, OWNER));
    assert!(!descends_from(&me, OTHER));
    assert!(!descends_from(&dir.path().join("missing.jsonl"), OWNER));
}

#[test]
fn a_recorded_joiner_writes_with_the_partition_sandbox_on_or_off() {
    let (_dir, base, tree) = tree(OWNER);
    join_brief(&tree, NODE);
    let joiner = format!("jn-t-{NODE}-2");
    let rows = || Some(vec![row(&joiner, OTHER, &tree)]);
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
        registry: &rows,
    };
    let target = tree.join("src/band.rs");
    assert_eq!(verdict(&target, &[base.clone()], OTHER, &probes), None);
    std::fs::create_dir_all(tree.join(".fno/join-partition")).unwrap();
    assert_eq!(verdict(&target, &[base.clone()], OTHER, &probes), None);
    let unrecorded = || Some(vec![row(&joiner, "", &tree)]);
    let unreadable = || -> Option<Vec<RegistryEntry>> { None };
    let doubts: [&dyn Fn() -> Option<Vec<RegistryEntry>>; 2] = [&unreadable, &unrecorded];
    for registry in doubts {
        let doubt = Probes {
            descends_from: &unrelated,
            live: &live,
            registry,
        };
        assert_eq!(verdict(&target, &[base.clone()], OTHER, &doubt), None);
    }
}

#[test]
fn a_joiner_of_a_holder_tree_named_for_no_node_writes() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("worktrees");
    let tree = base.join("repo").join("pr-1653-clippy");
    std::fs::create_dir_all(tree.join(".fno")).unwrap();
    let manifest = format!("---\nharness: claude\nharness_session_id: {OWNER}\n---\n");
    std::fs::write(tree.join(".fno/target-state.md"), manifest).unwrap();
    join_brief(&tree, NODE);
    let joiner = format!("jn-t-{NODE}-1");
    let rows = || Some(vec![row(&joiner, OTHER, &tree)]);
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
        registry: &rows,
    };
    let target = tree.join("src/band.rs");
    assert_eq!(verdict(&target, &[base.clone()], OTHER, &probes), None);
    let stranger = "c0c0c0c0-0000-4000-8000-00000000000c";
    let why = verdict(&target, &[base], stranger, &probes);
    assert!(why.is_some_and(|w| w.contains(OWNER)));
}

#[test]
fn a_stranger_with_a_joiner_name_or_a_row_elsewhere_is_still_refused() {
    let (_dir, base, tree) = tree(OWNER);
    let elsewhere = tempfile::tempdir().unwrap();
    let joiner = format!("jn-t-{NODE}-2");
    let target = tree.join("src/band.rs");
    let cases: [(bool, Vec<RegistryEntry>); 4] = [
        (false, vec![row(&joiner, OTHER, &tree)]),
        (true, vec![row(&joiner, OWNER, &tree)]),
        (true, vec![row("t-x-other-1", OTHER, &tree)]),
        (true, vec![row(&joiner, OTHER, elsewhere.path())]),
    ];
    for (brief, rows) in cases {
        if brief {
            join_brief(&tree, NODE);
        }
        let registry = || Some(rows.clone());
        let probes = Probes {
            descends_from: &unrelated,
            live: &live,
            registry: &registry,
        };
        let why = verdict(&target, &[base.clone()], OTHER, &probes);
        assert!(why.is_some_and(|w| w.contains(OWNER)), "{brief} {rows:?}");
    }
}
