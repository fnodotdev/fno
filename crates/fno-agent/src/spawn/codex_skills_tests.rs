use super::*;
use std::os::unix::fs::symlink;

fn skill(dir: &Path, name: &str, front: &str) {
    std::fs::create_dir_all(dir.join(name)).unwrap();
    std::fs::write(dir.join(name).join("SKILL.md"), front).unwrap();
}

#[test]
fn metadata_names_every_unusable_shape() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        ("a", "no fence", "no frontmatter block"),
        ("b", "---\nname: b\n", "frontmatter never closes"),
        ("c", "---\nname: [b\n---\n", "invalid YAML"),
        ("d", "---\nname: d\n---\n", "description missing"),
        (
            "e",
            "---\ndescription: TODO later\n---\n",
            "placeholder text",
        ),
        (
            "f",
            "---\nname: other\ndescription: real words\n---\n",
            "does not match canonical 'f'",
        ),
    ];
    for (name, text, want) in cases {
        skill(dir.path(), name, text);
        let got = metadata_problems(&dir.path().join(name).join("SKILL.md"), Some(name)).join("; ");
        assert!(got.contains(want), "{name}: {got}");
    }
    skill(
        dir.path(),
        "g",
        "---\nname: g\ndescription: Ship it.\n---\n",
    );
    assert!(metadata_problems(&dir.path().join("g/SKILL.md"), Some("g")).is_empty());
}

#[test]
fn inventory_flags_duplicates_and_curate_spares_our_links() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let ok = "---\nname: x\ndescription: Real words.\n---\n";
    skill(&repo.join("skills"), "x", ok);
    skill(&repo.join("skills"), "y", &ok.replace("name: x", "name: y"));
    let cache = dir.path().join("cache");
    for v in ["0.9.0", "0.10.0"] {
        let p = cache.join("footnote/fno").join(v);
        skill(&p.join("skills"), "x", ok);
        std::fs::write(p.join("plugin.json"), r#"{"skills": "./skills/"}"#).unwrap();
    }
    let plugin = find_plugin(&cache).unwrap();
    assert_eq!(plugin.version, "0.10.0");
    let root = dir.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    symlink(repo.join("skills/x"), root.join("plugin--fno--x")).unwrap();
    symlink(dir.path().join("elsewhere"), root.join("foreign")).unwrap();
    let rows = inventory(&repo, &root, Some(&plugin));
    let status: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r.name.clone(), r.status.clone()))
        .collect();
    assert!(
        status.contains(&("x".into(), "duplicate".into())),
        "{status:?}"
    );
    assert!(
        status.contains(&("y".into(), "absent-from-plugin".into())),
        "{status:?}"
    );
    assert!(
        status.contains(&("foreign".into(), "broken".into())),
        "{status:?}"
    );
    let removed = curate(&root, &repo, true);
    assert_eq!(removed.len(), 1);
    assert!(
        !root.join("foreign").symlink_metadata().is_ok() && root.join("plugin--fno--x").exists()
    );
}
