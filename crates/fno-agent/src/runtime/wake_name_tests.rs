use super::*;

fn staged() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let reg = dir.path().join("registry.json");
    (dir, reg)
}

/// AC1-HP: a stamp then read roundtrips the whole identity, with a
/// re-stamp rewriting the record. AC2-EDGE: a record written before the
/// carry shipped (name only) reads back with a name and no invented
/// field.
#[test]
fn record_then_lookup_roundtrips_and_dedupes() {
    fn full(name: &str, fno: &str, sid: &str, cwd: &str) -> Carried {
        Carried {
            name: name.into(),
            fno_id: Some(fno.into()),
            spawned_by_session: Some(sid.into()),
            spawned_by_harness: Some("claude".into()),
            spawned_by_cwd: Some(cwd.into()),
            node: Some("x-1".into()),
        }
    }
    let (_dir, reg) = staged();
    let file = reg.parent().unwrap().join(FILENAME);
    let uuid = "aaaabbbb-cccc-dddd-eeee-ffff00001111";
    record_at(
        &file,
        uuid,
        &full("t-old", "f-1", "lead-1111", "/lead/dir"),
        1,
    )
    .unwrap();
    record_at(
        &file,
        uuid,
        &full("t-new", "f-2", "lead-2222", "/lead/dir2"),
        2,
    )
    .unwrap();
    record_at(
        &file,
        uuid,
        &full("aaaabbbb", "f-2", "lead-2222", "/lead/dir2"),
        3,
    )
    .unwrap();
    let carried = lookup_beside(&reg, uuid).unwrap();
    assert_eq!(carried.name, "t-new", "the last stop's identity wins");
    assert_eq!(carried.fno_id.as_deref(), Some("f-2"));
    assert_eq!(carried.spawned_by_session.as_deref(), Some("lead-2222"));
    assert_eq!(carried.spawned_by_harness.as_deref(), Some("claude"));
    assert_eq!(carried.spawned_by_cwd.as_deref(), Some("/lead/dir2"));
    assert_eq!(carried.node.as_deref(), Some("x-1"), "the node joins too");
    // An empty uuid or name is refused at the write, so the alias
    // fallback answers instead of a blank record.
    record_at(&file, "", &Carried::named("t"), 3).unwrap();
    record_at(&file, uuid, &Carried::named("  "), 3).unwrap();
    // A pre-carry record (name only, as every drop stamped before the
    // carry) reads back with the name and nothing invented beside it.
    let legacy = json!({ "session_id": "bbbbcccc-0000-0000-0000-000000000001", "name": "t-legacy", "at": 1 });
    crate::rm_tombstone::update_json_array(&file, |mut entries| {
        entries.push(legacy);
        entries
    })
    .unwrap();
    let legacy_read = lookup_beside(&reg, "bbbbcccc-0000-0000-0000-000000000001").unwrap();
    assert_eq!(legacy_read.name, "t-legacy");
    assert_eq!(legacy_read.fno_id, None, "no field is invented");
    assert_eq!(legacy_read.spawned_by_session, None);
    assert_eq!(legacy_read.node, None);
    let raw = std::fs::read_to_string(&file).unwrap();
    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(rows.len(), 2, "the uuid holds one record");
}

/// The transcript rung answers the last non-wake customTitle or
/// agentName: the store that lost both the row and the tombstone still
/// revives under the name the transcript shows.
#[test]
fn transcript_rung_answers_the_last_non_wake_name() {
    let home = tempfile::tempdir().unwrap();
    let claude_home = ClaudeHome::at(home.path());
    // The fixture plants the transcript where the production accessor
    // looks, so a store-layout move follows the accessor, not this test.
    let projects = claude_home.project_dirs()[0].join("work");
    std::fs::create_dir_all(&projects).unwrap();
    let uuid = "7ada6c8a-1111-2222-3333-444444444444";
    std::fs::write(
        projects.join(format!("{uuid}.jsonl")),
        concat!(
            "{\"type\":\"custom-title\",\"customTitle\":\"t-old-name\"}\n",
            "{\"type\":\"user\",\"message\":{}}\n",
            "{\"type\":\"agent-name\",\"agentName\":\"wake-7ada6c8a\"}\n",
            "{\"type\":\"agent-name\",\"agentName\":\"t-rename-later\"}\n",
        ),
    )
    .unwrap();
    assert_eq!(
        lookup_transcript(&claude_home, uuid).as_deref(),
        Some("t-rename-later"),
        "the last non-wake record wins; the wake alias is skipped",
    );
}
