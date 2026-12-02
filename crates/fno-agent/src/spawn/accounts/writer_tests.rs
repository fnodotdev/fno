use super::*;

#[test]
fn a_write_keeps_comments_and_refuses_an_unparseable_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, "# keep me\n[review]\nmax_rounds = 2 # inline\n").unwrap();
    let save = |path: &Path, active: Option<&str>| {
        mutate(path, |doc| {
            set_records(doc, &[], active);
            Ok::<(), ()>(())
        })
    };
    save(&path, Some("work")).unwrap().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# keep me") && text.contains("max_rounds = 2 # inline"),
        "{text}"
    );
    assert!(text.contains("active = \"work\""), "{text}");
    assert!(lock_path(&path).is_file());

    std::fs::write(&path, "[review\n").unwrap();
    let err = save(&path, None).unwrap_err().to_string();
    assert!(
        err.starts_with("Cannot save: config file failed to parse ("),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[review\n");

    // An edit that refuses writes nothing.
    std::fs::write(&path, "x = 1\n").unwrap();
    let refused = mutate(&path, |doc| {
        doc.insert("y", toml_edit::value(2_i64));
        Err::<(), _>("refused")
    });
    assert_eq!(refused.unwrap(), Err("refused"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 1\n");

    // A write that cannot land leaves the file as it was (root ignores modes).
    if unsafe { libc::geteuid() } != 0 {
        use std::os::unix::fs::PermissionsExt;
        let ro = tmp.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::write(ro.join("config.toml"), "x = 1\n").unwrap();
        let writable = std::fs::metadata(&ro).unwrap().permissions();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = save(&ro.join("config.toml"), Some("work"));
        std::fs::set_permissions(&ro, writable).unwrap();
        assert!(matches!(failed, Err(WriteError::Io(_))), "{failed:?}");
        assert_eq!(
            std::fs::read_to_string(ro.join("config.toml")).unwrap(),
            "x = 1\n"
        );
    }
}
