use super::*;

#[test]
fn show_admits_the_recipient_whose_handle_the_row_stores() {
    // A hosted row stores the recipient as its 8-character handle; the
    // caller resolves to the full session id and still reads its mail.
    let row = serde_json::json!({
        "from": "e78df019", "from_session": "e78df019-1d40-4132-b6f5-8704d38c0fc9",
        "to": "aa2f99d7", "to_key": "aa2f99d7",
        "meta": {"to_session": "aa2f99d7-9155-4fca-9eca-adf9ca1aafb2"}
    });
    let reads = |caller: &str| caller_in_message(&row, caller);
    assert!(reads("aa2f99d7-9155-4fca-9eca-adf9ca1aafb2"));
    assert!(reads("e78df019-1d40-4132-b6f5-8704d38c0fc9"));
    assert!(!reads("bb2eb475-0000-4000-8000-000000000000"));
    // A sibling in the same clock bucket shares the head, not the full id.
    assert!(!reads("aa2f99d7-0000-4000-8000-000000000000"));
}

#[test]
fn show_admits_the_header_the_prompt_hook_delivered() {
    // The hook delivers a row whose bus `to` is this session's key, even
    // when the stored `to_session` names another session. Show must read
    // that same row, or the hook's header points at a refusal.
    let caller = "fd47d906-428e-4125-aaf7-f52e448a5507";
    let root = temp_root("delivered-header");
    let chats = root.join("chats");
    let db = root.join("db").join("chats.db");
    let chat_id = chat_id_for_pair("jordan", caller);
    std::fs::create_dir_all(chats.join(&chat_id)).unwrap();
    let row = serde_json::json!({
        "type": "message", "chat_id": chat_id, "id": "fmail-4f159d562cfc",
        "ts": "2026-12-01T16:00:00Z", "from": "jordan", "from_session": "jordan",
        "to": caller, "to_session": "0c0c0c0c-0000-4000-8000-000000000000",
        "body": "fleet-wide order",
    });
    std::fs::write(
        chats.join(&chat_id).join("messages.jsonl"),
        format!("{row}\n"),
    )
    .unwrap();
    let q = ShowQuery {
        thread: false,
        json: false,
        all: false,
        limit: 50,
        caller: Some(caller.to_string()),
    };
    let shown = show_at(&chats, &db, "fmail-4f159d562cfc", &q).unwrap();
    assert!(shown.contains("fleet-wide order"), "{shown}");
    std::fs::remove_dir_all(&root).ok();
}

/// One temp root per test; env-mutating tests share the process, so the
/// mutex keeps FNO_* pins from racing.
static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "chats-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bus_line(id: &str, from: &str, to: &str, kind: &str) -> Value {
    serde_json::json!({
        "v": 1, "id": id, "ts": "2026-10-01T19:00:00Z", "thread": id,
        "from": from, "from_session": from, "to": to, "kind": kind, "body": "hello",
    })
}

#[test]
fn a_chat_recorded_beside_the_bus_folds_into_the_store_once() {
    let root = temp_root("fold");
    let (chats, bus_dir) = (root.join("chats"), root.join("bus"));
    let stray = bus_dir.join("chat-00000000000000aa");
    std::fs::create_dir_all(&stray).unwrap();
    let held = r#"{"type":"message","id":"m1","ts":"2026-10-29T01:00:00Z"}"#;
    let lost = r#"{"type":"message","id":"m2","ts":"2026-10-29T02:00:00Z"}"#;
    std::fs::write(stray.join("messages.jsonl"), format!("{held}\n{lost}\n")).unwrap();
    let target = chats.join("chat-00000000000000aa");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("messages.jsonl"), format!("{held}\n")).unwrap();
    fold_stray_chats(&chats, &bus_dir);
    fold_stray_chats(&chats, &bus_dir);
    let text = std::fs::read_to_string(target.join("messages.jsonl")).unwrap();
    assert_eq!(text, format!("{held}\n{lost}\n"), "one copy of each line");
    assert!(!stray.exists(), "the stray dir leaves the bus dir");
    assert!(bus_dir.join(".folded-chats/chat-00000000000000aa").exists());
    // An old sender records the same chat beside the bus again: it
    // folds and parks beside the first copy.
    let late = r#"{"type":"message","id":"m3","ts":"2026-10-29T03:00:00Z"}"#;
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("messages.jsonl"), format!("{late}\n")).unwrap();
    fold_stray_chats(&chats, &bus_dir);
    let text = std::fs::read_to_string(target.join("messages.jsonl")).unwrap();
    assert!(text.ends_with(&format!("{late}\n")), "{text}");
    assert!(!stray.exists(), "the second stray parks too");
    assert!(bus_dir
        .join(".folded-chats/chat-00000000000000aa.1")
        .exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn chats_store_contracts() {
    // The read/show surface renders what the Messages tab delivers: the
    // law form shows the body once, whole, under a two-field header; a
    // legacy framed body is cleaned before render.
    let dup = render_message(&serde_json::json!({
        "type": "message", "from": "folio", "id": "fmail-0badc0de1234",
        "body": "Fix the gate. Details follow."
    }));
    assert_eq!(
        dup,
        "`@folio · fmail-0badc0de1234`\nFix the gate. Details follow."
    );
    let cut = render_message(&serde_json::json!({
        "type": "message", "from": "folio", "id": "fmail-0badc0de1234",
        "body": "one two three four five six seven eight nine ten eleven twelve thirteen. Rest here."
    }));
    assert!(cut.ends_with("twelve thirteen. Rest here."), "{cut}");
    let framed = render_message(&serde_json::json!({
        "type": "message", "from": "folio", "id": "fmail-0badc0de1234",
        "body": "<fno_mail from=\"quill\" id=\"fmail-1\">legacy body text</fno_mail>"
    }));
    // A whole-body legacy envelope reads as its inner text at render
    // (the operator's 2026-10-05 ask); the bytes at rest only change
    // when "chats migrate --envelopes" runs.
    assert!(framed.contains("legacy body text"), "{framed}");
    assert!(!framed.contains("<fno_mail"), "{framed}");
    // The recipient-key read resolves the registry through AgentsHome;
    // pin a declared test root or the home-fallback fence fires.
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home_pin = std::env::temp_dir().join(format!("chats-test-home-{}", std::process::id()));
    std::fs::create_dir_all(&home_pin).unwrap();
    std::env::set_var("FNO_AGENT_HOME", &home_pin);

    // --- derivation: pair symmetry, width, channel divergence (AC3).
    let ab = chat_id_for_pair("alpha", "beta");
    assert_eq!(
        ab,
        chat_id_for_pair("beta", "alpha"),
        "pair(a,b) == pair(b,a)"
    );
    assert!(ab.starts_with("chat-"));
    assert_eq!(ab.len(), "chat-".len() + 16);
    let chan = chat_id_for_channel("dev");
    assert_ne!(ab, chan, "channel ids are never pair-derived");
    assert_eq!(chan, chat_id_for_channel("dev"), "one scope, one chat");
    assert_ne!(chan, chat_id_for_channel("ops"), "two scopes, two chats");

    // --- record: message line shape + owner-only modes (AC1-HP, AC7-HP).
    let root = temp_root("record");
    let chats = root.join("chats");
    let db = root.join("db").join("chats.db");
    let bus = root.join("bus").join("messages.jsonl");
    let line = bus_line("fmail-aaaaaaaaaaaa", "sess-a", "sess-b", "send");
    let Recorded::Message { chat_id } = record_at(&chats, &db, &bus, &line).unwrap() else {
        panic!("expected a message record");
    };
    assert_eq!(chat_id, chat_id_for_pair("sess-a", "sess-b"));
    let file = chats.join(&chat_id).join("messages.jsonl");
    let text = std::fs::read_to_string(&file).unwrap();
    let rec: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(rec["type"], "message");
    assert_eq!(rec["chat_id"], *chat_id);
    assert_eq!(rec["id"], "fmail-aaaaaaaaaaaa");
    assert_eq!(text.lines().count(), 1, "one line per send");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(chats.join(&chat_id))
            .unwrap()
            .permissions()
            .mode();
        let file_mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(dir_mode & 0o777, 0o700, "chat dirs are owner-only");
        assert_eq!(file_mode & 0o777, 0o600, "chat files are owner-only");
    }

    // --- record: a note kind is a message, and a reply finds its parent's
    // thread, kind and sender in the stored row (no markdown render).
    let note = bus_line("fmail-abcabcabcabc", "web", "fno", "heads-up");
    assert!(matches!(
        record_at(&chats, &db, &bus, &note).unwrap(),
        Recorded::Message { .. }
    ));
    let parent = message_row_at(&chats, &db, "fmail-abcabcabcabc").expect("note recorded");
    assert_eq!(parent["kind"], "heads-up");
    assert_eq!(parent["from"], "web");
    assert_eq!(parent["thread"], "fmail-abcabcabcabc");
    assert!(message_row_at(&chats, &db, "fmail-ffffffffffff").is_none());

    // --- record: announce scopes diverge; unregistered addressee keys raw;
    // control rows and receipts for unknown ids skip (AC3-ERR, AC1-ERR).
    let mut dev = bus_line("fmail-bbbbbbbbbbbb", "op", "fleet:dev", "announce");
    dev["meta"] = serde_json::json!({"scope": "dev"});
    let mut ops = dev.clone();
    ops["id"] = serde_json::json!("fmail-cccccccccccc");
    ops["meta"] = serde_json::json!({"scope": "ops"});
    let Recorded::Message { chat_id: dev_id } = record_at(&chats, &db, &bus, &dev).unwrap() else {
        panic!()
    };
    let Recorded::Message { chat_id: ops_id } = record_at(&chats, &db, &bus, &ops).unwrap() else {
        panic!()
    };
    assert_ne!(dev_id, ops_id);
    assert_eq!(dev_id, chat_id_for_channel("dev"));
    let stranger = bus_line("fmail-eeeeeeeeeeee", "sess-a", "stranger@nowhere", "send");
    let Recorded::Message {
        chat_id: fallback_id,
    } = record_at(&chats, &db, &bus, &stranger).unwrap()
    else {
        panic!()
    };
    assert_eq!(fallback_id, chat_id_for_pair("sess-a", "stranger@nowhere"));
    assert_eq!(
        record_at(&chats, &db, &bus, &stranger).unwrap(),
        Recorded::Skipped,
        "a send stored before its live attempt records once"
    );
    let mut withdraw = bus_line("msg-000002", "a", "b", "withdraw");
    withdraw["meta"] = serde_json::json!({"withdraws": "msg-000003"});
    assert_eq!(
        record_at(&chats, &db, &bus, &withdraw).unwrap(),
        Recorded::Skipped
    );
    let orphan = serde_json::json!({
        "v": 1, "id": "msg-000004", "ts": "2026-10-01T19:02:00Z",
        "from": "a", "to": "b", "kind": "landed",
        "body": "", "meta": {"landed": "fmail-000000000000", "session": "b"},
    });
    assert_eq!(
        record_at(&chats, &db, &bus, &orphan).unwrap(),
        Recorded::Skipped,
        "a receipt for an unrecorded id has no chat to land in"
    );

    // --- reads: delivery join, prefix unique/ambiguous/miss (AC2-HP, AC5-ERR).
    let landed = serde_json::json!({
        "v": 1, "id": "msg-000001", "ts": "2026-10-01T19:01:00Z",
        "from": "sess-a", "to": "sess-b", "kind": "landed",
        "body": "", "meta": {"landed": "fmail-aaaaaaaaaaaa", "session": "sess-b"},
    });
    let delivered = record_at(&chats, &db, &bus, &landed).unwrap();
    assert_eq!(
        delivered,
        Recorded::Delivery {
            chat_id: chat_id.clone()
        }
    );
    let last: Value = serde_json::from_str(
        std::fs::read_to_string(chats.join(&chat_id).join("messages.jsonl"))
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(last["type"], "delivery");
    assert_eq!(last["how"], "landed");
    let other = bus_line("fmail-111111112222", "sess-a", "sess-c", "send");
    record_at(&chats, &db, &bus, &other).unwrap();
    let other2 = bus_line("fmail-111111111133", "sess-a", "sess-d", "send");
    record_at(&chats, &db, &bus, &other2).unwrap();
    let err = resolve_prefix_at(&db, &chats, "fmail-11111111", &|t| t.into()).unwrap_err();
    assert!(err.contains("ambiguous"), "{err}");
    let dd = bus_line("fmail-dddddddddddd", "sess-a", "sess-e", "send");
    record_at(&chats, &db, &bus, &dd).unwrap();
    let ok = resolve_prefix_at(&db, &chats, "fmail-dddddddddddd", &|t| t.into()).unwrap();
    assert_eq!(ok.id, "fmail-dddddddddddd");
    assert_eq!(ok.from_key, "sess-a", "the reply adapter reads from_key");
    let none = resolve_prefix_at(&db, &chats, "fmail-99999999", &|t| t.into());
    assert!(none.is_err());

    // --- hosted and typed sends: one row records message + delivery
    // (AC1: unrecorded id gets both lines; AC2: recorded id gets only
    // the delivery line); migrate --missing backfills and is idempotent
    // (AC3); show gates bodies on the caller and reads in ts order
    // (AC4, AC5, AC6).
    let root = temp_root("hosted");
    let chats = root.join("chats");
    let db = root.join("db").join("chats.db");
    let bus = root.join("bus").join("messages.jsonl");
    std::fs::create_dir_all(bus.parent().unwrap()).unwrap();
    let mut hosted = bus_line("fmail-111111111111", "sess-a", "sess-b", "send");
    hosted["delivery"] = serde_json::json!("hosted");
    assert_eq!(
        record_at(&chats, &db, &bus, &hosted).unwrap(),
        Recorded::Delivery {
            chat_id: chat_id_for_pair("sess-a", "sess-b")
        }
    );
    let text = std::fs::read_to_string(
        chats
            .join(chat_id_for_pair("sess-a", "sess-b"))
            .join("messages.jsonl"),
    )
    .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "message line then delivery line");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    let second: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(first["type"], "message");
    assert_eq!(second["type"], "delivery");
    assert_eq!(second["how"], "hosted");
    assert_eq!(
        resolve_prefix_at(&db, &chats, "fmail-111111111111", &|t| t.into())
            .unwrap()
            .id,
        "fmail-111111111111",
        "the hosted send's id resolves"
    );

    // AC2: an id already recorded as a message takes only the delivery line.
    let plain = bus_line("fmail-222222222222", "sess-a", "sess-b", "send");
    let Recorded::Message { .. } = record_at(&chats, &db, &bus, &plain).unwrap() else {
        panic!("expected a message record");
    };
    let mut hosted2 = plain.clone();
    hosted2["delivery"] = serde_json::json!("typed");
    assert_eq!(
        record_at(&chats, &db, &bus, &hosted2).unwrap(),
        Recorded::Delivery {
            chat_id: chat_id_for_pair("sess-a", "sess-b")
        }
    );
    let text = std::fs::read_to_string(
        chats
            .join(chat_id_for_pair("sess-a", "sess-b"))
            .join("messages.jsonl"),
    )
    .unwrap();
    let messages_for: usize = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "message" && v["id"] == "fmail-222222222222")
        .count();
    assert_eq!(messages_for, 1, "the message is never duplicated");
    let lines: Vec<&str> = text.lines().collect();
    let last: Value = serde_json::from_str(lines[lines.len() - 1]).unwrap();
    assert_eq!(last["type"], "delivery");
    assert_eq!(last["how"], "typed");

    // AC3: the backfill imports unrecorded ids and is idempotent.
    let mut rows = Vec::new();
    for pair in ["sess-c", "sess-d", "sess-e"] {
        let id = format!("fmail-3333333333{}", pair.chars().last().unwrap());
        let mut row = bus_line(&id, "sess-a", pair, "send");
        row["delivery"] = serde_json::json!("hosted");
        rows.push(row);
    }
    let recorded_plain = bus_line("fmail-444444444444", "sess-a", "sess-f", "send");
    let Recorded::Message { .. } = record_at(&chats, &db, &bus, &recorded_plain).unwrap() else {
        panic!("expected a message record");
    };
    rows.push(recorded_plain.clone());
    std::fs::write(
        &bus,
        rows.iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let first_run = migrate_missing(&chats, &db, &bus).unwrap();
    assert_eq!(first_run.messages, 3, "three hosted sends import");
    assert_eq!(first_run.deliveries, 3);
    assert_eq!(first_run.skipped, 1, "the recorded plain send skips");
    let second_run = migrate_missing(&chats, &db, &bus).unwrap();
    assert_eq!(second_run.messages, 0, "a second run imports none");
    assert_eq!(second_run.skipped, 4);
    let backfilled = std::fs::read_to_string(
        chats
            .join(chat_id_for_pair("sess-a", "sess-c"))
            .join("messages.jsonl"),
    )
    .unwrap();
    assert_eq!(
        backfilled.lines().count(),
        2,
        "message then its delivery line"
    );

    // show: the sender reads header plus body; a stranger does not; an
    // ambiguous prefix names candidates; the thread reads in ts order.
    let q = |caller: Option<&str>, thread: bool| ShowQuery {
        thread,
        json: false,
        all: false,
        limit: 50,
        caller: caller.map(str::to_string),
    };
    let shown = show_at(&chats, &db, "fmail-444444444444", &q(Some("sess-a"), false)).unwrap();
    assert!(
        shown.starts_with("`@sess-a · fmail-444444444444`\n"),
        "{shown}"
    );
    assert!(
        shown.contains("hello"),
        "the body follows the header: {shown}"
    );
    let amb = show_at(&chats, &db, "fmail-3333333333", &q(Some("sess-a"), false));
    assert!(amb.unwrap_err().contains("ambiguous"));
    // A typed short number names its hash before the prefix match, so it never
    // reads as an ambiguous hex prefix.
    let by_number = resolve_prefix_at(&db, &chats, "fmail-4", &|t| {
        if t == "fmail-4" {
            "fmail-444444444444".into()
        } else {
            t.into()
        }
    })
    .unwrap();
    assert_eq!(by_number.id, "fmail-444444444444");
    let stranger = show_at(&chats, &db, "fmail-444444444444", &q(Some("sess-z"), false));
    assert!(stranger
        .unwrap_err()
        .contains("not addressed to or from the caller"));
    // show --json layers the reply identity over the stored row: the
    // registry-resolved name and short_id, the session id, and the fmail
    // id. The row's fields stay verbatim underneath.
    crate::registry_store::seed_raw(
        home_pin.join("registry.json"),
        r#"{"schema_version":1,"agents":[{"name":"rowan","cwd":"/x","session_id":"sess-a","harness_session_id":"sess-a","harness":"claude","short_id":"rowan-short"}]}"#,
    );
    let jq = |caller: &str| ShowQuery {
        thread: false,
        json: true,
        all: false,
        limit: 50,
        caller: Some(caller.to_string()),
    };
    let view: Value =
        serde_json::from_str(&show_at(&chats, &db, "fmail-444444444444", &jq("sess-a")).unwrap())
            .unwrap();
    assert_eq!(view["name"], "rowan", "a registry row names its sender");
    assert_eq!(view["short_id"], "rowan-short");
    assert_eq!(view["session_id"], "sess-a");
    assert_eq!(view["fno_mail_id"], "fmail-444444444444");
    assert_eq!(view["body"], "hello", "the stored row rides underneath");
    // A send addressed to a registry name records the resolved session
    // key as to_key, so the recipient reads their mail by their own
    // session id.
    crate::registry_store::seed_raw(
        home_pin.join("registry.json"),
        r#"{"schema_version":1,"agents":[{"name":"rowan","cwd":"/x","harness_session_id":"sess-b-uuid","harness":"claude"}]}"#,
    );
    let named = bus_line("fmail-777777777777", "sess-a", "rowan", "send");
    let Recorded::Message {
        chat_id: named_chat,
    } = record_at(&chats, &db, &bus, &named).unwrap()
    else {
        panic!("expected a message record");
    };
    assert_eq!(named_chat, chat_id_for_pair("sess-a", "sess-b-uuid"));
    let stored = std::fs::read_to_string(chats.join(&named_chat).join("messages.jsonl"))
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_string();
    let rec: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(rec["to_key"], "sess-b-uuid", "the resolved key is stored");
    let shown = show_at(
        &chats,
        &db,
        "fmail-777777777777",
        &q(Some("sess-b-uuid"), false),
    )
    .unwrap();
    assert!(
        shown.contains("hello"),
        "the recipient reads by id: {shown}"
    );
    let ids_ts = [
        ("fmail-555555555553", "2026-10-03T19:03:00Z"),
        ("fmail-555555555551", "2026-10-03T19:01:00Z"),
        ("fmail-555555555552", "2026-10-03T19:02:00Z"),
    ];
    for (id, ts) in ids_ts {
        let mut row = bus_line(id, "sess-a", "sess-g", "send");
        row["ts"] = serde_json::json!(ts);
        let Recorded::Message { .. } = record_at(&chats, &db, &bus, &row).unwrap() else {
            panic!("expected a message record");
        };
    }
    let thread = show_at(&chats, &db, "fmail-555555555551", &q(Some("sess-a"), true)).unwrap();
    let (i1, i2, i3) = (
        thread.find("fmail-555555555551").unwrap(),
        thread.find("fmail-555555555552").unwrap(),
        thread.find("fmail-555555555553").unwrap(),
    );
    assert!(i1 < i2 && i2 < i3, "the thread reads in ts order: {thread}");
    let mut excluded = bus_line("fmail-666666666666", "sess-x", "sess-y", "send");
    excluded["ts"] = serde_json::json!("2026-10-03T20:00:00Z");
    let Recorded::Message { .. } = record_at(&chats, &db, &bus, &excluded).unwrap() else {
        panic!("expected a message record");
    };
    let list = show_list_at(&chats, &q(Some("sess-a"), false)).unwrap();
    assert!(
        list.contains("sess-f"),
        "the caller's own sends list: {list}"
    );
    assert!(
        !list.contains("sess-y"),
        "another pair's mail stays out of the caller's listing"
    );
    let mut q_all = q(Some("sess-z"), false);
    q_all.all = true;
    let list_all = show_list_at(&chats, &q_all).unwrap();
    assert!(
        list_all.contains("sess-y"),
        "--all lifts the scope: {list_all}"
    );
    let _ = std::fs::remove_dir_all(&root);

    // --- migration + index: import once, cutover refuses, lost index
    // rebuilds identically, hand-edited rollup is overwritten
    // (AC4-HP, AC4-ERR, AC5-ERR, AC6-HP).
    let root = temp_root("index");
    let chats = root.join("chats");
    let db = root.join("db").join("chats.db");
    let bus = root.join("bus").join("messages.jsonl");
    std::fs::create_dir_all(bus.parent().unwrap()).unwrap();
    std::fs::write(
        &bus,
        format!(
            "{}\n",
            serde_json::to_string(&bus_line("msg-abcdef", "sess-a", "sess-b", "send")).unwrap()
        ),
    )
    .unwrap();
    ensure_ready_at(&chats, &db, &bus).unwrap();
    let imported = std::fs::read_to_string(
        chats
            .join(chat_id_for_pair("sess-a", "sess-b"))
            .join("messages.jsonl"),
    )
    .unwrap();
    assert!(imported.contains("\"type\":\"message\""));
    assert!(imported.contains("msg-abcdef"), "original id kept");
    let conn = open_index(&db).unwrap();
    assert!(migrated_at(&conn).unwrap().is_some(), "cutover stamped");
    drop(conn);
    std::fs::remove_file(&db).unwrap();
    let full = resolve_prefix_at(&db, &chats, "msg-abcdef", &|t| t.into())
        .unwrap()
        .id;
    assert_eq!(full, "msg-abcdef", "old 6-hex ids keep resolving");
    let rebuilt = rebuild_index_at(&db, &chats).unwrap();
    assert!(rebuilt.contains("1 chat"), "{rebuilt}");
    let hand_edited = open_index(&db).unwrap();
    hand_edited
        .execute("UPDATE chats SET msg_count = 999", [])
        .unwrap();
    drop(hand_edited);
    let full2 = resolve_prefix_at(&db, &chats, "msg-abc", &|t| t.into())
        .unwrap()
        .id;
    assert_eq!(full2, "msg-abcdef", "the index is never authoritative");
    let _ = std::fs::remove_dir_all(&root);

    // --- envelope migration: one-time rewrite of stored legacy bodies
    // into the header form, with a backup, and a stamp that refuses the
    // second run (AC5-HP, AC5-ERR).
    let root = temp_root("envelopes");
    let chats = root.join("chats");
    let db = root.join("db").join("chats.db");
    let chat = chats.join(chat_id_for_pair("sess-a", "sess-b"));
    std::fs::create_dir_all(&chat).unwrap();
    let legacy_body = "<fno_mail from=\"candor\" id=\"msg-1\">Build green. Details.</fno_mail>";
    let row = serde_json::json!({
        "type": "message", "id": "msg-1", "from": "candor", "body": legacy_body,
        "ts": "2026-10-01T19:00:00Z",
    });
    std::fs::write(chat.join("messages.jsonl"), format!("{row}\n")).unwrap();
    let receipt = migrate_envelopes_at(&chats, &db).unwrap();
    assert!(receipt.contains("\"rewritten\":1"), "{receipt}");
    assert!(receipt.contains("\"skipped\":0"), "{receipt}");
    let migrated = std::fs::read_to_string(chat.join("messages.jsonl")).unwrap();
    let rec: Value = serde_json::from_str(migrated.trim()).unwrap();
    assert_eq!(
        rec["body"].as_str().unwrap(),
        "`@candor \u{b7} msg-1`\nBuild green. Details."
    );
    // The backup holds the original bytes.
    let backup_dir = receipt
        .split("\"backup\":\"")
        .nth(1)
        .unwrap()
        .split("\",\"index\"")
        .next()
        .unwrap()
        .to_string();
    let original = std::fs::read_to_string(
        std::path::Path::new(&backup_dir)
            .join(chat.file_name().unwrap())
            .join("messages.jsonl"),
    )
    .unwrap();
    assert!(original.contains("<fno_mail"), "{original}");
    // A second run refuses on the stamp.
    let err = migrate_envelopes_at(&chats, &db).unwrap_err();
    assert!(err.contains("already migrated"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}
