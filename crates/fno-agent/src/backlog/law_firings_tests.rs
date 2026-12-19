use super::*;
use chrono::{Duration, Utc};

#[test]
fn counts_only_the_named_law_since_the_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LOG_FILE);
    let now = Utc::now();
    record(
        &path,
        &["d-aaaaaaaa"],
        "blueprint",
        now - Duration::hours(2),
    );
    record(&path, &["d-aaaaaaaa", "d-bbbbbbbb"], "blueprint", now);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"not json\n")
        .unwrap();
    let cutoff = now - Duration::hours(1);
    assert_eq!(count_since(&path, "d-aaaaaaaa", cutoff), 1);
    assert_eq!(count_since(&path, "d-bbbbbbbb", cutoff), 1);
    assert_eq!(
        count_since(&path.with_extension("none"), "d-aaaaaaaa", cutoff),
        0
    );
}
