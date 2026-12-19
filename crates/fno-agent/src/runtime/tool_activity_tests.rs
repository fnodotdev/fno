use super::*;

const CALL: &str = r#"{"message":{"content":[{"type":"tool_use"}]}}"#;

fn rows() -> Vec<(String, String)> {
    vec![("s1".to_string(), "claude".to_string())]
}

/// AC4: a fold whose cached path still exists is counted without a
/// store lookup.
#[test]
fn a_cached_path_skips_the_store_lookup() {
    let dir = std::env::temp_dir().join(format!("tool-scan-hit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s1.jsonl");
    std::fs::write(&path, format!("{CALL}\n")).unwrap();
    let mut folds = HashMap::new();
    let mut finds = 0;
    let mut find = |_: &str, _: &str| {
        finds += 1;
        Some(path.clone())
    };
    count_rows(&rows(), &mut folds, &mut find);
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(finds, 1, "the second pass reuses the path");
    assert_eq!(counts.get("s1"), Some(&(1, 0, 0, None)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The fold counts the harness's own held-mail queue from the
/// transcript: an `enqueue` parks one, a `dequeue`/`remove` releases it,
/// and the net is what the sideline paints. A release past a fold reset
/// floors at zero, never negative, and carries no oldest-wait stamp.
#[test]
fn the_fold_nets_enqueue_against_release_for_the_held_count() {
    let dir = std::env::temp_dir().join(format!("tool-scan-held-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s1.jsonl");
    let enqueue = r#"{"type":"queue-operation","operation":"enqueue","content":"m1"}"#;
    let dequeue = r#"{"type":"queue-operation","operation":"dequeue","content":"m1"}"#;
    let remove = r#"{"type":"queue-operation","operation":"remove","content":"m2"}"#;
    std::fs::write(&path, format!("{CALL}\n{enqueue}\n{enqueue}\n")).unwrap();
    let mut folds = HashMap::new();
    let mut find = |_: &str, _: &str| Some(path.clone());
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(1, 0, 2, None)),
        "two held submissions"
    );
    std::fs::write(
        &path,
        format!("{CALL}\n{enqueue}\n{enqueue}\n{dequeue}\n{remove}\n"),
    )
    .unwrap();
    // The same path grew: the fold absorbs only the appended rows, so
    // the two releases net the two enqueues back to zero.
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(1, 0, 0, None)),
        "releases clear the count"
    );
    // Release-only history (the enqueue aged out of the fold): floors 0.
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, format!("{dequeue}\n")).unwrap();
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(0, 0, 0, None)),
        "a release past the fold never goes negative"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The oldest held submission's wall stamp rides the count: the front
/// enqueue's own `timestamp` at second precision, held until its own
/// release. A `dequeue` pops the front; a `remove` takes the entry its
/// content names, so the stamp clears when the queue empties.
#[test]
fn the_oldest_held_stamp_survives_until_its_release() {
    let dir = std::env::temp_dir().join(format!("tool-scan-stamp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s1.jsonl");
    let row = |op: &str, content: &str, ts: &str| {
        serde_json::to_string(&serde_json::json!({
            "type": "queue-operation",
            "operation": op,
            "content": content,
            "timestamp": ts,
        }))
        .unwrap()
    };
    // Each write ends in a newline: absorb defers a partial tail, so
    // the last row of a bare `.join("\n")` would wait for the next pass.
    std::fs::write(
        &path,
        [
            row("enqueue", "m1", "2026-11-10T10:00:00.500Z"),
            row("enqueue", "m2", "2026-11-10T10:05:00Z"),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let mut folds = HashMap::new();
    let mut find = |_: &str, _: &str| Some(path.clone());
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(0, 0, 2, Some("2026-11-10T10:00:00Z".to_string()))),
        "the front enqueue's stamp, millis truncated"
    );
    std::fs::write(
        &path,
        [
            row("enqueue", "m1", "2026-11-10T10:00:00.500Z"),
            row("enqueue", "m2", "2026-11-10T10:05:00Z"),
            row("dequeue", "m1", "2026-11-10T10:06:00Z"),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(0, 0, 1, Some("2026-11-10T10:05:00Z".to_string()))),
        "the stamp moves to the next entry on a front release"
    );
    std::fs::write(
        &path,
        [
            row("enqueue", "m1", "2026-11-10T10:00:00.500Z"),
            row("enqueue", "m2", "2026-11-10T10:05:00Z"),
            row("dequeue", "m1", "2026-11-10T10:06:00Z"),
            row("remove", "m2", "2026-11-10T10:20:00Z"),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(
        counts.get("s1"),
        Some(&(0, 0, 0, None)),
        "a remove by content clears the count and the stamp"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC4: a cached path that was removed resolves again, and the counts
/// come from the new file.
#[test]
fn a_removed_path_resolves_again_and_recounts() {
    let dir = std::env::temp_dir().join(format!("tool-scan-gone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.jsonl");
    let new = dir.join("new.jsonl");
    std::fs::write(&old, format!("{CALL}\n{CALL}\n")).unwrap();
    let mut folds = HashMap::new();
    let mut finds = 0;
    let mut find = |_: &str, _: &str| {
        finds += 1;
        Some(if finds == 1 { old.clone() } else { new.clone() })
    };
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(counts.get("s1"), Some(&(2, 0, 0, None)));
    std::fs::remove_file(&old).unwrap();
    std::fs::write(&new, format!("{CALL}\n")).unwrap();
    let counts = count_rows(&rows(), &mut folds, &mut find);
    assert_eq!(counts.get("s1"), Some(&(1, 0, 0, None)));
    assert_eq!(finds, 2);
    let _ = std::fs::remove_dir_all(&dir);
}
