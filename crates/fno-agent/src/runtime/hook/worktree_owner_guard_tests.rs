use super::*;
use crate::claims::ClaimRecord;

const OWNER: &str = "a0a0a0a0-0000-4000-8000-00000000000a";
const OTHER: &str = "b0b0b0b0-0000-4000-8000-00000000000b";
const NODE: &str = "x-owner-guard-fixture";

type Live = dyn Fn(&ClaimRecord, &str, &Path) -> Option<String>;
type Lineage = dyn Fn(&str) -> bool;

/// `<base>/fno/<node>` with a legacy in-tree manifest naming `owner`, or
/// none when `owner` is empty.
fn tree(owner: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("worktrees");
    let tree = base.join("fno").join(NODE);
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

#[test]
fn a_write_into_a_live_owners_tree_is_refused_with_the_owner_and_handover() {
    let (_dir, base, tree) = tree(OWNER);
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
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
        };
        assert_eq!(verdict(&target, &[base.clone()], me, &probes), None, "{me}");
    }
    let (_dir, base, released) = tree("");
    let probes = Probes {
        descends_from: &unrelated,
        live: &live,
    };
    assert_eq!(verdict(&released.join("a"), &[base], OTHER, &probes), None);
}

#[test]
fn a_path_outside_every_base_never_reads_liveness() {
    let (_dir, _base, tree) = tree(OWNER);
    let probes = Probes {
        descends_from: &|_| panic!("lineage read outside the bases"),
        live: &|_, _, _| panic!("liveness read outside the bases"),
    };
    let elsewhere = tempfile::tempdir().unwrap();
    let bases = vec![elsewhere.path().to_path_buf()];
    assert_eq!(verdict(&tree.join("a"), &bases, OTHER, &probes), None);
}

#[test]
fn bash_commits_and_pushes_resolve_to_the_dir_they_run_in() {
    let cwd = Path::new("/w/here");
    for (command, dirs) in [
        ("git commit -qm x", vec!["/w/here"]),
        (
            "cd /w/tree && git add -A && git commit -m x",
            vec!["/w/tree"],
        ),
        ("git -C /w/a -C b push origin HEAD", vec!["/w/a/b"]),
        ("git commit -C HEAD --amend", vec!["/w/here"]),
        ("cd sub; fno do pr push", vec!["/w/here/sub"]),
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
