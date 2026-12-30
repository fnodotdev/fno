use super::super::engine::prompt_refusal;
use super::*;
use serde_json::json;

const WORKER: &str = "1a2b3c4d-0000-4000-8000-000000000001";
const STARTER: &str = "9f8e7d6c-0000-4000-8000-000000000002";
const OTHER: &str = "5e6f7a8b-0000-4000-8000-000000000003";

fn registry() -> Vec<Value> {
    vec![
        json!({"name": "worker-a", "harness_session_id": WORKER, "spawned_by_session": STARTER}),
        json!({"name": "starter-a", "harness_session_id": STARTER}),
        json!({"name": "other-a", "harness_session_id": OTHER}),
    ]
}

fn send(id: &str, from: &str, to: &str) -> Value {
    let body = format!("`@worker-a · {id}`\nx");
    json!({"id": id, "kind": "send", "from": from, "to": to, "from_session": WORKER, "body": body})
}

fn set(row: &mut Value, key: &str, value: &str) {
    let fields = row.as_object_mut().unwrap();
    fields.insert(key.to_string(), json!(value));
}

/// Only the session recorded as the sender's starter may be woken, and only a
/// refusal that typed nothing is tried again.
fn only_the_starter_of_the_sender_is_woken() {
    let rows = registry();
    let pair = Some(format!("{WORKER} {STARTER}"));
    for to in [STARTER, "starter-a"] {
        assert_eq!(wake_target(&rows, &send("m", "worker-a", to)), pair);
    }
    let rowless: Vec<Value> = rows.iter().take(1).cloned().collect();
    assert_eq!(wake_target(&rowless, &send("m", "worker-a", STARTER)), pair);

    let mut twice = registry();
    twice.push(json!({"name": "worker-a", "harness_session_id": OTHER}));
    let mut forged = send("m", "worker-a", STARTER);
    set(&mut forged, "from_session", OTHER);
    for (registry, row) in [
        (&rows, send("m", "nobody-a", STARTER)),
        (&rows, send("m", "other-a", STARTER)),
        (&rows, send("m", "worker-a", "other-a")),
        (&rows, forged),
        (&twice, send("m", "worker-a", STARTER)),
    ] {
        assert_eq!(wake_target(registry, &row), None, "{row}");
    }

    let own = send("m", "worker-a", STARTER);
    assert!(header_names_sender(&rows, &own));
    for body in ["`@other-a · m`\nx", "`@worker-a · n`\nx", "x"] {
        let mut row = own.clone();
        set(&mut row, "body", body);
        assert!(!header_names_sender(&rows, &row), "{body}");
    }

    for reason in [
        "user-typing",
        "option-prompt",
        "prompt-unread",
        "x; io-error",
    ] {
        assert!(retry_later(reason), "{reason}");
    }
    for reason in ["not-confirmed", "io-error; not-confirmed", "bus-only"] {
        assert!(!retry_later(reason), "{reason}");
    }
    // A screen the daemon cannot read gets no typing; a sender's own try does.
    let asking = r#"{"text": "Run it? [y/N]"}"#;
    assert_eq!(prompt_refusal(Some(0), asking, true), Some("option-prompt"));
    for (status, stdout) in [
        (Some(1), ""),
        (None, ""),
        (Some(0), "torn"),
        (Some(0), "{}"),
    ] {
        assert_eq!(prompt_refusal(status, stdout, true), Some("prompt-unread"));
        assert_eq!(prompt_refusal(status, stdout, false), None);
    }
    assert_eq!(prompt_refusal(Some(0), r#"{"text": "ready"}"#, true), None);
}

fn places(root: &Path) -> Places {
    let places = Places {
        bus: root.join("bus"),
        ledger: root.join("agents").join("mail-wake").join("ledger.json"),
        chats: root.join("chats"),
    };
    std::fs::create_dir_all(places.folder()).unwrap();
    places
}

fn ask(places: &Places, rows: &[Value]) {
    use std::io::Write as _;
    let mut bus = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(places.bus.join("messages.jsonl"))
        .unwrap();
    for row in rows {
        writeln!(bus, "{row}").unwrap();
        std::fs::write(places.file(text(row, "id"), "ask"), b"").unwrap();
    }
    take(places);
}

/// One pass whose every delivery ends in `state`; answers the ids it tried.
fn run(places: &Places, now: u64, state: DeliveryState) -> Vec<String> {
    let mut tried = Vec::new();
    pass(places, now, Some(&registry()), &mut |id| {
        tried.push(id.to_string());
        state.clone()
    });
    tried
}

fn stopped(places: &Places, id: &str) -> Option<String> {
    let state = newest_state(&bus_rows(&places.bus).unwrap(), id);
    state.reason().map(str::to_string)
}

/// Only the starter is woken. A taken message starts at most one turn, waits
/// for a busy starter in order, and says on the bus when the daemon gives up.
#[test]
fn the_starter_alone_is_woken_at_most_once_per_message() {
    only_the_starter_of_the_sender_is_woken();
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let start = 10_000;
    let two = [
        send("m1", "worker-a", STARTER),
        send("m2", "worker-a", STARTER),
    ];
    ask(&places, &two);

    // A request left by a sender that died is removed, never taken.
    let left = places.file("m0", "ask");
    let file = std::fs::File::create(&left).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(STALE_ASK_S + 1))
        .unwrap();
    take(&places);
    assert!(!left.exists() && !places.file("m0", "taken").exists());

    let busy = DeliveryState::failed("user-typing");
    assert_eq!(run(&places, start, busy.clone()), ["m1"]);
    assert!(places.file("m1", "taken").exists() && places.file("m2", "taken").exists());
    assert!(!due(&places, start + 14) && due(&places, start + 15));

    assert_eq!(
        run(&places, start + 15, DeliveryState::Injected),
        ["m1", "m2"]
    );
    assert!(!places.file("m1", "taken").exists() && !places.file("m2", "taken").exists());
    // Asked for again, a delivered message types nothing.
    ask(&places, &two[..1]);
    assert!(run(&places, start + 20, DeliveryState::Injected).is_empty());

    ask(&places, &[send("m3", "worker-a", STARTER)]);
    let unsure = DeliveryState::failed("not-confirmed");
    assert_eq!(run(&places, start + 30, unsure), ["m3"]);
    assert!(stopped(&places, "m3").unwrap().contains("not-confirmed"));

    let mut hosted = send("m4", "worker-a", STARTER);
    set(&mut hosted, "delivery", "hosted");
    ask(&places, &[send("m4", "worker-a", STARTER), hosted]);
    assert!(run(&places, start + 40, DeliveryState::Injected).is_empty());
    assert_eq!(stopped(&places, "m4"), None);

    ask(&places, &[send("m5", "worker-a", STARTER)]);
    assert_eq!(run(&places, start + 50, busy), ["m5"]);
    assert!(run(&places, start + 50 + HOUR_S, DeliveryState::Injected).is_empty());
    assert!(stopped(&places, "m5").unwrap().contains("1 hour"));
    ends_without_typing(&places, start + 3 * HOUR_S);
}

/// A daemon that died while typing, and a pair past its hourly limit.
fn ends_without_typing(places: &Places, now: u64) {
    let pair = format!("{WORKER} {STARTER}");
    let mut ledger = Ledger::default();
    ledger.asks.insert(
        "m6".to_string(),
        Ask {
            asked_at: now,
            typing: true,
            ..Ask::default()
        },
    );
    ledger.wakes.insert(pair, vec![now; WAKES_PER_HOUR]);
    save_ledger(&places.ledger, &ledger).unwrap();
    ask(
        places,
        &[
            send("m6", "worker-a", STARTER),
            send("m7", "worker-a", STARTER),
        ],
    );
    assert!(run(places, now, DeliveryState::Injected).is_empty());
    assert!(stopped(places, "m6").unwrap().contains("while it typed"));
    assert!(stopped(places, "m7").unwrap().contains("wake limit"));

    // A ledger that cannot be parsed starts no turn.
    std::fs::write(&places.ledger, "{torn").unwrap();
    ask(places, &[send("m8", "worker-a", STARTER)]);
    assert!(run(places, now, DeliveryState::Injected).is_empty());
}

/// A release retry that meets a newer hold types nothing: the gate reads the
/// session id, and the digest gets no own-send pass from the timer's stamp.
#[test]
fn a_held_digest_stays_out_of_a_pane_under_a_new_hold() {
    use crate::mail_hold::tests::{registry_row, with_hold_env, write_registry};
    const SID: &str = "ffffabcd-1111-2222-3333-444455556666";
    with_hold_env(|dir| {
        write_registry(dir, serde_json::json!([registry_row("worker", SID)]));
        let _name = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
        let _sid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", SID);
        crate::mail_hold::put_hold(
            SID,
            chrono::Duration::minutes(5),
            false,
            fno_mail::hold::SetBy::Conversation,
            "conversation",
        )
        .unwrap();
        let entry = serde_json::json!({
            "harness_session_id": SID,
            "mux": {"session": "main", "pane_id": 3},
        });
        let digest = "1 held messages · sent 13:23 · held 3m\n`@a · fmail-1`\nhi";
        let mut reasons = Vec::new();
        let state =
            super::super::engine::mail_inject_pane(&entry, digest, Some(&mut reasons), true);
        assert!(!state.reached());
        assert_eq!(reasons, ["bus-only"]);
    });
}
