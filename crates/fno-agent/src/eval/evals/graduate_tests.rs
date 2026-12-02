use super::*;

#[test]
fn a_pack_copy_retags_beside_its_canonical_twin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("plugins/acme/skills/packed/evals");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        root.join("plugins/acme/plugin.yaml"),
        "id: acme\nskills:\n  - id: packed\n    source: skills/packed\n",
    )
    .unwrap();
    let copy = root.join("skills/packed/evals");
    std::fs::create_dir_all(&copy).unwrap();
    let body = "id: t\ntier: capability\n";
    std::fs::write(source.join("t.yaml"), body).unwrap();
    std::fs::write(copy.join("t.yaml"), body).unwrap();
    let paths = write_set(root, &copy.join("t.yaml"));
    assert_eq!(paths, vec![source.join("t.yaml"), copy.join("t.yaml")]);
    for p in &paths {
        graduate_task_file(p).unwrap();
        assert!(
            std::fs::read_to_string(p)
                .unwrap()
                .contains("tier: regression"),
            "{}",
            p.display()
        );
    }
}

#[test]
fn a_set_with_one_unretaggable_file_writes_none_of_them() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.yaml");
    let b = dir.path().join("b.yaml");
    std::fs::write(&a, "id: t\ntier: capability\n").unwrap();
    std::fs::write(&b, "id: t\ntier: regression\n").unwrap();
    let err = rewrite_set(&[a.clone(), b.clone()], false).unwrap_err();
    assert!(
        err.to_string().contains("no `tier: capability` line"),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(&a).unwrap(),
        "id: t\ntier: capability\n"
    );
}
