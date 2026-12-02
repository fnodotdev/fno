use super::*;
use crate::store_remote::test_primary;

fn line(id: &str, from: &str, to: &str, ts: &str) -> String {
    json!({"v": 1, "type": "message", "kind": "send", "id": id, "ts": ts,
            "from": from, "to": to, "to_key": to, "body": format!("body {id}")})
    .to_string()
}

fn machine(id: &str, host: &str, dir: &tempfile::TempDir) -> Me {
    Me {
        machine: id.into(),
        host: host.into(),
        owner: "u".into(),
        chats: dir.path().join("mail").join("chats"),
        seen: ["pulled".to_string()].into_iter().collect(),
        registry: vec![
            json!({"name": "ivy", "session_id": "aaaa1111-0000-0000-0000-000000000000"}),
        ],
    }
}

fn write_chat(me: &Me, lines: &[String]) {
    let dir = me.chats.join("chat-1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("messages.jsonl"), lines.join("\n")).unwrap();
}

/// A same-machine pair crosses to another machine's fold; bus mail,
/// broadcasts and system rows stay home; a peer reads only another
/// machine's rows of its own person with a good signature; expiry
/// deletes only the writer's own rows.
#[test]
fn same_machine_mail_crosses_and_bus_mail_stays_home() {
    let primary = test_primary::start();
    let remote = &primary.remote;
    ensure_schema(remote).unwrap();
    crate::mail_bus::ensure_schema(remote).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let a = machine("m-A", "mac2", &dir);
    let now = chrono::Utc::now();
    let ts = |ago: i64| {
        (now - chrono::Duration::seconds(ago))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    };
    let mut announce: Value = serde_json::from_str(&line("ann", "ivy", "oak", &ts(5))).unwrap();
    announce["kind"] = json!("announce");
    write_chat(
        &a,
        &[
            line("local", "aaaa1111", "oak", &ts(10)),
            line("to-bus", "ivy", "milo@linux1", &ts(9)),
            line("from-bus", "u:linux1/milo", "ivy", &ts(8)),
            line("pulled", "milo", "ivy", &ts(7)),
            line("system", "fno/questions", "ivy", &ts(6)),
            announce.to_string(),
            line("old", "ivy", "oak", &ts(RETAIN_SECS + 100)),
        ],
    );
    let mut cursor = Cursor::default();
    let first = beat(remote, &a, &mut cursor).unwrap();
    assert_eq!(first.published, 1, "only the same-machine pair rides");
    assert_eq!(beat(remote, &a, &mut cursor).unwrap().published, 0);
    let stamp = std::fs::read_to_string(stamp_path(&a.chats)).unwrap();
    assert_eq!(stamp, "0 0 0", "no other machine's mail yet");

    let rows = read_peer_rows(remote, "m-B", 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].from_name.as_str(), rows[0].to_name.as_str()),
        ("ivy", "oak")
    );
    let pins = dir.path().join("pins.json");
    let folded = trusted(&rows, "m-B", "u", &["mbp".into()], &pins);
    assert_eq!(folded.len(), 1);
    assert_eq!(folded[0].from_id, "u:mac2/ivy");
    let mut projection = json!({"participants": [], "threads": []});
    let here = ["mbp".to_string()];
    let fold = crate::mail_threads::fold_fleet_rows;
    fold(
        &mut projection,
        &folded,
        &here,
        &HashSet::new(),
        &[],
        "carrier",
    );
    let thread = &projection["threads"][0];
    assert_eq!(thread["participants"], json!(["ivy@mac2", "oak@mac2"]));
    assert_eq!(thread["rows"][0]["origin"], "carrier");
    assert!(
        trusted(&rows, "m-A", "u", &[], &pins).is_empty(),
        "own rows"
    );
    assert!(
        trusted(&rows, "m-B", "eve", &[], &pins).is_empty(),
        "another person"
    );
    let mut edited = rows.clone();
    edited[0].body = "rm -rf".into();
    assert!(
        trusted(&edited, "m-B", "u", &[], &pins).is_empty(),
        "tampered"
    );

    // Machine B sees A's row move its stamp; expiry spares A's rows.
    let b_dir = tempfile::tempdir().unwrap();
    let b = machine("m-B", "mbp", &b_dir);
    primary
        .db
        .lock()
        .unwrap()
        .execute("UPDATE fleet_chat SET created_at = 1", [])
        .unwrap();
    let expired = beat(remote, &b, &mut Cursor::default()).unwrap().expired;
    assert_eq!(expired, 0, "B never deletes A's row");
    assert!(std::fs::read_to_string(stamp_path(&b.chats))
        .unwrap()
        .starts_with("1 1 "));
    assert_eq!(beat(remote, &a, &mut cursor).unwrap().expired, 1);
}
