use super::*;

/// A fresh temp dir, removed on drop so parallel tests never share one.
struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("fno-publish-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stage_page(tag: &str, body: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(tag);
    let page = dir.0.join("index.html");
    std::fs::write(&page, body).unwrap();
    (dir, page)
}

#[test]
fn exec_targets_refuse_without_a_slot_or_on_a_nonzero_exit() {
    let (_stage, page) = stage_page("exec", "data");
    let stage = page.parent().unwrap();
    let err = publish_exec(stage, "cp nowhere").unwrap_err();
    assert!(err.contains("{file}"), "{err}");
    publish_exec(stage, "test -f {file}").unwrap();
    let err = publish_exec(stage, "test -f {file} && exit 7").unwrap_err();
    assert!(
        err.contains("exited 7") && err.contains("nothing else was published"),
        "{err}"
    );
    // The staged path rides as `$1`, so a temp dir whose name carries a
    // single quote reaches the uploader intact; the old splice turned
    // that name into a shell syntax error. The wrapped `'{file}'`
    // spelling keeps working beside the bare one.
    let dir = std::env::temp_dir().join(format!("fno-publish-quote'dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "data").unwrap();
    publish_exec(&dir, "test -f {file}").unwrap();
    publish_exec(&dir, "test -f '{file}'").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_receipt_check_fails_closed() {
    assert_eq!(
        check_receipt(r#"{"written":[{"path":"/x","cards":3}]}"#, 0).unwrap(),
        3
    );
    let err = check_receipt(r#"{"failed":[{"path":"/x","error":"boom"}]}"#, 0).unwrap_err();
    assert!(err.contains("boom"), "{err}");
    let err = check_receipt("not json", 2).unwrap_err();
    assert!(err.contains("fno doctor update --rust"), "{err}");
    let err = check_receipt(r#"{"written":[]}"#, 0).unwrap_err();
    assert!(err.contains("wrote nothing"), "{err}");
}
