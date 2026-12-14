use super::*;
use std::fs;

/// A minimal stage for the muse bundling tests: two skills and the
/// Claude manifest the muse manifest derives its name and version from.
fn muse_stage(dir: &Path) -> PathBuf {
    let stage = dir.join("stage");
    fs::create_dir_all(stage.join("skills/alpha")).unwrap();
    fs::create_dir_all(stage.join("skills/beta")).unwrap();
    fs::write(stage.join("skills/alpha/SKILL.md"), "alpha\n").unwrap();
    fs::write(stage.join("skills/beta/SKILL.md"), "beta\n").unwrap();
    for rel in MUSE_HOOK_FILES {
        fs::create_dir_all(stage.join(rel).parent().unwrap()).unwrap();
        fs::write(stage.join(rel), "#!/bin/sh\n").unwrap();
    }
    fs::create_dir_all(stage.join(".claude-plugin")).unwrap();
    fs::write(
        stage.join(".claude-plugin/plugin.json"),
        r#"{"name":"fno","version":"1.2.3"}"#,
    )
    .unwrap();
    stage
}

/// AC1-HP: the bundle staging writes the native manifest and real skill
/// copies, and a second staging swaps over the live bundle unchanged.
#[test]
fn stage_muse_bundle_writes_manifest_and_copies() {
    let dir = tempfile::tempdir().unwrap();
    let stage = muse_stage(dir.path());
    let bundle = dir.path().join("fno-muse");
    stage_muse_bundle(&bundle, &stage).unwrap();
    let manifest = std::fs::read_to_string(bundle.join(".muse-plugin/plugin.json")).unwrap();
    assert!(manifest.contains(r#""name":"fno""#), "{manifest}");
    assert!(manifest.contains(r#""version":"1.2.3""#), "{manifest}");
    assert!(
        manifest.contains(r#""path":"skills/alpha/SKILL.md""#),
        "{manifest}"
    );
    assert_eq!(
        std::fs::read_to_string(bundle.join("skills/alpha/SKILL.md")).unwrap(),
        "alpha\n"
    );
    let parsed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    let hook = parsed.pointer("/capabilities/hooks/0").unwrap();
    assert_eq!(hook["event"], "Stop", "{manifest}");
    assert_eq!(
        hook.pointer("/command/0").and_then(|v| v.as_str()),
        MUSE_HOOK_FILES.first().copied(),
        "{manifest}"
    );
    for rel in MUSE_HOOK_FILES {
        assert!(bundle.join(rel).is_file(), "{rel} copied into the bundle");
    }
    // Second run swaps over the live bundle without disturbing it.
    stage_muse_bundle(&bundle, &stage).unwrap();
    assert_eq!(
        std::fs::read_to_string(bundle.join("skills/beta/SKILL.md")).unwrap(),
        "beta\n"
    );
}

/// AC1-ERR: a real file at the bundle path refuses, naming the path and
/// writing nothing.
#[test]
fn stage_muse_bundle_refuses_real_file_at_bundle_path() {
    let dir = tempfile::tempdir().unwrap();
    let stage = muse_stage(dir.path());
    let bundle = dir.path().join("fno-manifest-target");
    std::fs::write(&bundle, "occupied").unwrap();
    let err = stage_muse_bundle(&bundle, &stage).unwrap_err();
    let text = err.to_string();
    assert!(text.contains(&bundle.display().to_string()), "{text}");
    assert!(text.contains("real file"), "{text}");
    assert_eq!(
        std::fs::read(&bundle).unwrap(),
        b"occupied",
        "no bytes written"
    );
}

/// AC1-ERR: a stage manifest that does not parse refuses before any
/// bundle byte lands, naming the manifest path.
#[test]
fn muse_manifest_refuses_unparseable_stage_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let stage = muse_stage(dir.path());
    std::fs::write(stage.join(".claude-plugin/plugin.json"), "{not json").unwrap();
    let bundle = dir.path().join("fno-muse");
    let err = stage_muse_bundle(&bundle, &stage).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("does not parse"), "{text}");
    assert!(text.contains(".claude-plugin/plugin.json"), "{text}");
    assert!(!bundle.exists(), "nothing staged");
}
