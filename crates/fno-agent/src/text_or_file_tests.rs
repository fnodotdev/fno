use super::read_text_arg;

#[test]
fn one_form_reads_and_both_or_unreadable_refuse() {
    assert_eq!(
        read_text_arg(Some("hi"), None, "the prompt"),
        Ok(Some("hi".into()))
    );
    assert_eq!(read_text_arg(None, None, "the prompt"), Ok(None));
    assert_eq!(
        read_text_arg(Some("hi"), Some("f"), "the prompt"),
        Err("error: provide the prompt once - inline or as a file, not both".into())
    );
    let dir = std::env::temp_dir().join(format!("text-or-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("seed.txt");
    std::fs::write(&file, "from a file").unwrap();
    let path = file.to_string_lossy().into_owned();
    assert_eq!(
        read_text_arg(None, Some(&path), "the prompt"),
        Ok(Some("from a file".into()))
    );
    let missing = dir.join("absent.txt").to_string_lossy().into_owned();
    let err = read_text_arg(None, Some(&missing), "the prompt").unwrap_err();
    assert!(
        err.starts_with(&format!("error: cannot read {missing}: ")),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
