use super::*;

#[test]
fn classify_high_low_unknown() {
    let cfg = BlastCfg::default();
    let (verdict, matched, reason) =
        classify(&["db/migrations/2026.sql".to_string()], &cfg, None, None);
    assert_eq!(verdict, HIGH);
    assert_eq!(matched, vec!["db/migrations/2026.sql".to_string()]);
    assert_eq!(
        reason,
        "high-blast surface: db/migrations/2026.sql ~ **/migrations/**"
    );
    let (verdict, matched, reason) = classify(
        &["src/widget.ts".to_string(), "docs/a.md".to_string()],
        &cfg,
        None,
        None,
    );
    assert_eq!(verdict, LOW);
    assert!(matched.is_empty());
    assert_eq!(reason, "all 2 path(s) outside the blast map");
    let (verdict, _, reason) = classify(&[], &cfg, None, None);
    assert_eq!(verdict, UNKNOWN);
    assert_eq!(reason, "no usable paths in the File Ownership Map");
}

#[test]
fn blast_cfg_fail_safe_to_disabled() {
    let dir = std::env::temp_dir().join(format!("fno-blast-cfg-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::fs::write(
        dir.join(".fno/config.toml"),
        "[target.blast]\nenabled = true\ndowngrade = \"yes\"\n",
    )
    .unwrap();
    assert!(!load_blast_cfg(&dir).enabled);
    std::fs::write(
        dir.join(".fno/config.toml"),
        "[target.blast]\nenabled = true\n",
    )
    .unwrap();
    let cfg = load_blast_cfg(&dir);
    assert!(cfg.enabled);
    assert!(cfg.downgrade);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn modulation_matrix() {
    let (eff, note) = modulate_size("low", false, None, true, &[]);
    assert_eq!(eff.as_deref(), Some("S"));
    assert!(note.unwrap().contains("fast path S"));
    let (eff, note) = modulate_size(
        "high",
        true,
        Some("S"),
        true,
        &["scripts/lib/x.sh".to_string()],
    );
    assert_eq!(eff.as_deref(), Some("M"));
    assert!(note.unwrap().contains("scripts/lib/x.sh"));
    let (eff, _) = modulate_size("high", false, None, true, &[]);
    assert_eq!(eff.as_deref(), Some("M"));
    let (eff, _) = modulate_size("high", true, Some("L"), true, &[]);
    assert_eq!(eff.as_deref(), Some("L"));
    let (eff, note) = modulate_size("low", true, Some("M"), true, &[]);
    assert!(eff.is_none() && note.is_none());
    let (eff, _) = modulate_size("low", false, None, false, &[]);
    assert!(eff.is_none());
    let (eff, _) = modulate_size("high", false, None, false, &[]);
    assert_eq!(eff.as_deref(), Some("M"));
    let (eff, note) = modulate_size("unknown", false, None, true, &[]);
    assert!(eff.is_none() && note.is_none());
    let (eff, note) = modulate_size("high", false, Some("M"), true, &[]);
    assert_eq!(eff.as_deref(), Some("M"));
    assert!(note.unwrap().contains("already at/above floor M"));
}
