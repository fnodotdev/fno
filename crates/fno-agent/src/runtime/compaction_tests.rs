use super::*;

fn tmp_home(name: &str) -> AgentsHome {
    let dir =
        std::env::temp_dir().join(format!("fno-compaction-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    AgentsHome::at(dir)
}

fn write_file(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(body.as_bytes()).unwrap();
}

// Real assistant 429 tail, byte-shape from the wild (timestamps kept).
const FOUR29_LINE: &str = r#"{"parentUuid":"p1","isSidechain":false,"type":"assistant","timestamp":"2026-08-17T17:29:20.381Z","message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"API Error: Request rejected (429) · [1308][Usage limit reached for 5 hour. Your limit will reset at 2026-08-18 02:03:44][20260818012920fc56663065714c5e]"}]}}"#;

// Real compact_boundary entry, byte-shape from the wild.
const BOUNDARY_LINE: &str = r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-09-08T17:51:01.245Z","uuid":"edeae8ce-8036-4160-88ab-62c458aa3173","compactMetadata":{"trigger":"auto","preTokens":86169,"postTokens":38476,"durationMs":216579}}"#;

#[test]
fn ac1_hp_a_fresh_stamp_without_a_boundary_reads_compacting_then_not() {
    let home = tmp_home("hp");
    let session = "s-hp";
    let now = now_epoch_secs();
    mark(&home, session, now).unwrap();
    let transcript = home.root().join("t.jsonl");
    write_file(&transcript, &format!("{FOUR29_LINE}\n"));

    let state = compaction_state(&home, "claude", session, Some(&transcript), now + 600);
    assert_eq!(
        state,
        CompactionState::Compacting {
            since_epoch: now,
            since: epoch_to_rfc3339(now),
        }
    );
    assert!(possibly_compacting(
        &home,
        "claude",
        session,
        Some(&transcript),
        now + 600
    ));
    // No stamp: the cheap probe answers without the transcript scan.
    assert!(!possibly_compacting(
        &home,
        "claude",
        "s-unstamped",
        Some(&transcript),
        now + 600
    ));

    // The boundary line lands at T+5m: the compaction is over.
    let mut body = std::fs::read_to_string(&transcript).unwrap();
    body.push_str(&format!(
        "{}\n",
        BOUNDARY_LINE.replace("2026-09-08T17:51:01.245Z", &epoch_to_rfc3339(now + 300))
    ));
    write_file(&transcript, &body);

    let state = compaction_state(&home, "claude", session, Some(&transcript), now + 600);
    assert!(matches!(state, CompactionState::NotCompacting { .. }));
}

#[test]
fn ac1_err_codex_reads_unknown_and_a_stale_stamp_never_reads_not_compacting() {
    let home = tmp_home("err");
    // Codex: no measured marker shape.
    let state = compaction_state(&home, "codex", "s-codex", None, now_epoch_secs());
    assert_eq!(
        state,
        CompactionState::Unknown {
            reason: "no-compaction-marker-for-harness".to_string()
        }
    );

    // Claude with a stamp older than the ceiling and no boundary.
    let session = "s-stale";
    let now = now_epoch_secs();
    mark(&home, session, now - COMPACTING_CEILING_SECS - 60).unwrap();
    let state = compaction_state(&home, "claude", session, None, now);
    assert_eq!(
        state,
        CompactionState::Unknown {
            reason: "stamp-past-ceiling".to_string()
        }
    );
    // And a caller must never treat that as idle.
    assert!(state.possibly_compacting());
}
