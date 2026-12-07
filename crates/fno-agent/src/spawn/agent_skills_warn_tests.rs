use super::*;

fn argv(t: &[&str]) -> Vec<String> {
    t.iter().map(|s| s.to_string()).collect()
}

fn project_with_agent(body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join(".claude").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("worker.md"), body).unwrap();
    dir
}

/// A listed skill is named in the warning, for the list and string shapes,
/// and an agent with none (or no `--agent`) warns nothing.
#[test]
fn an_agent_listing_skills_warns_and_one_without_does_not() {
    let listed = project_with_agent("---\nname: worker\nskills: [tdd, \"fno:fix\"]\n---\nbody\n");
    let tail = argv(&["t-x", "go", "--", "--agent", "worker"]);
    let warn = warning(&tail, listed.path()).expect("a warning");
    assert!(
        warn.contains("worker") && warn.contains("tdd, fno:fix"),
        "{warn}"
    );

    let csv = project_with_agent("---\nskills: a, b\n---\n");
    let w = warning(&argv(&["--agent=worker"]), csv.path()).expect("a warning");
    assert!(w.contains("(a, b)"), "{w}");

    let none = project_with_agent("---\nname: worker\ntools: [Read]\n---\n");
    assert_eq!(warning(&tail, none.path()), None);
    assert_eq!(warning(&argv(&["t-x", "go"]), listed.path()), None);
    assert_eq!(
        warning(&argv(&["--agent", "fno:archer"]), listed.path()),
        None
    );
}
