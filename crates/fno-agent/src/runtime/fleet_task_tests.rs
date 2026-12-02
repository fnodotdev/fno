use super::*;

fn temp_store(name: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!(
        "ft-{}-{}-{name}",
        std::process::id(),
        now_epoch_secs()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base.join("questions.jsonl")
}

fn now_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn ac1_file_once_twice_holds_one_row_and_duplicates() {
    let store = temp_store("ac1");
    let first = file_once(
        &store,
        "heal",
        "PR 7 rebase conflict",
        "/r",
        "text",
        Some("run"),
        None,
    )
    .unwrap();
    let second = file_once(
        &store,
        "heal",
        "PR 7 rebase conflict",
        "/r",
        "text",
        Some("run"),
        None,
    )
    .unwrap();
    assert!(matches!(first, Filed::New(_)));
    assert_eq!(second, Filed::Duplicate(first.id().to_string()));
    let open = open_tasks(&store).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].lane, "heal");
    assert_eq!(open[0].run, "run");
}

#[test]
fn ac3_err_unreadable_store_errors_and_missing_store_is_created() {
    let store = temp_store("ac3-dir");
    // A DIRECTORY standing in for the store: the path exists, reads fail.
    std::fs::create_dir_all(&store).unwrap();
    let err = file_once(&store, "heal", "k", "/r", "t", None, None).unwrap_err();
    assert!(
        err.contains(&store.display().to_string()),
        "naming path: {err}"
    );
    let missing = temp_store("ac3-missing");
    let filed = file_once(&missing, "heal", "k", "/r", "t", None, None).unwrap();
    assert!(matches!(filed, Filed::New(_)));
    // Writers commit to the event store; the journal sidecar is what
    // gets created, not a live text file.
    assert!(crate::event_store::store_path(&missing).is_file());
}
