use super::*;
use std::io::Write;

fn dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("truth-cursor-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn line(kind: &str, ts: &str, text: &str) -> String {
    format!(
        r#"{{"type":"{kind}","timestamp":"{ts}","message":{{"role":"{kind}","content":"{text}"}}}}"#
    ) + "\n"
}

fn summary(cursors: &mut TruthCursors, path: &Path) -> TailSummary {
    cursors
        .summary(path, &super::super::folder_for("claude"))
        .unwrap()
}

/// AC2: a transcript that grows by one record between reads parses only
/// the appended bytes on the second read and answers the new state.
#[test]
fn a_growing_transcript_parses_only_the_appended_bytes() {
    let dir = dir("grow");
    let path = dir.join("t.jsonl");
    let first = line("assistant", "2026-10-08T10:00:00Z", "reading");
    std::fs::write(&path, &first).unwrap();
    let mut cursors = TruthCursors::new();
    assert_eq!(summary(&mut cursors, &path).last_role(), Some("assistant"));
    assert_eq!(cursors.last_bytes_read(), first.len() as u64);
    let second = line("user", "2026-10-08T10:01:00Z", "next");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(second.as_bytes())
        .unwrap();
    assert_eq!(summary(&mut cursors, &path).last_role(), Some("user"));
    assert_eq!(cursors.last_bytes_read(), second.len() as u64);
    assert_eq!(summary(&mut cursors, &path).last_role(), Some("user"));
    assert_eq!(
        cursors.last_bytes_read(),
        0,
        "an unchanged file reads nothing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC3: truncation or an inode swap resets the cursor, and the answer
/// equals a fresh rebuild.
#[test]
fn a_truncated_or_replaced_transcript_rebuilds() {
    let dir = dir("reset");
    let path = dir.join("t.jsonl");
    let a = line("assistant", "2026-10-08T10:00:00Z", "one");
    let b = line("user", "2026-10-08T10:01:00Z", "two");
    std::fs::write(&path, format!("{a}{b}")).unwrap();
    let mut cursors = TruthCursors::new();
    assert_eq!(summary(&mut cursors, &path).records(), 2);
    std::fs::write(&path, &a).unwrap();
    assert_eq!(
        summary(&mut cursors, &path).records(),
        1,
        "truncation resets"
    );
    std::fs::rename(&path, dir.join("old.jsonl")).unwrap();
    std::fs::write(&path, format!("{b}{b}{b}")).unwrap();
    assert_eq!(
        summary(&mut cursors, &path).records(),
        3,
        "a new inode resets"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A rebuild stops at the cap: a long history ahead of the window is
/// never read.
#[test]
fn a_rebuild_reads_no_more_than_the_cap() {
    let dir = dir("cap");
    let path = dir.join("t.jsonl");
    let mut body = String::new();
    while body.len() < 1 << 20 {
        body.push_str(&line("assistant", "2026-10-08T10:00:00Z", "old turn"));
    }
    body.push_str(&line(
        "assistant",
        "2026-10-08T11:00:00Z",
        "<promise>DONE</promise>",
    ));
    std::fs::write(&path, &body).unwrap();
    let mut cursors = TruthCursors::new();
    let s = summary(&mut cursors, &path);
    assert!(cursors.last_bytes_read() <= REBUILD_CAP);
    assert_eq!(s.last_role(), Some("assistant"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_relist_of_an_unchanged_store_reads_no_project_dir() {
    let root = dir("relist-same");
    for d in ["-a", "-b"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        std::fs::write(root.join(d).join(format!("{d}x.jsonl")), "{}\n").unwrap();
    }
    let roots = vec![root.clone()];
    let mut cursors = TruthCursors::new();
    let first: Vec<PathBuf> = cursors
        .claude_hits(&roots, MISS_BEAT)
        .iter()
        .map(|h| h.path.clone())
        .collect();
    assert_eq!(cursors.claude_dirs_read(), 2);
    let full: Vec<PathBuf> = crate::claude_transcript_paths::store_listing(&root)
        .into_iter()
        .map(|h| h.path)
        .collect();
    assert_eq!(first, full, "the cursor lists what a full walk lists");
    cursors.expire_beat_for_test();
    assert_eq!(cursors.claude_hits(&roots, MISS_BEAT).len(), 2);
    assert_eq!(cursors.claude_dirs_read(), 2, "no dir moved, none read");
    let _ = std::fs::remove_dir_all(&root);
}
